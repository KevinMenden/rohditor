//! `bayer_v1` packed-Bayer raw demosaic + denoise execution.
//!
//! Runs fixed `T×T` packed `[1, 4, T, T]` tiles (2× sensor resolution output
//! `[1, 3, 2T, 2T]`) as declared by darktable `.dtmodel` `rawdenoise`
//! manifests (`BayerContract`), with optional white-balance normalization,
//! color-balanced `match_gain` rescaling, and linear ramp blending across tile
//! overlaps so per-tile gain variation produces seamless outputs.

#[cfg(test)]
mod tests;

use rohditor_image::{
    BayerPattern, CfaColor, LinearRgbImage, LinearRgbSpace, MosaicImage, allocate_zeroed_f32,
};

use crate::layout::mirror;
use crate::manifest::{
    BayerContract, BayerEdgePad, BayerOrientation, OutputScale, WhiteBalanceNorm,
};
use crate::pack::Balance;
use crate::runner::{TileRunner, TileTensor};
use crate::{NeuralError, SIZE_MULTIPLE};

/// Default overlap between adjacent packed `bayer_v1` tiles (64 sensor px).
pub const DEFAULT_BAYER_OVERLAP_PACKED: usize = 32;

/// Reconstruct a normalized Bayer mosaic under a `bayer_v1` [`BayerContract`].
pub(crate) fn reconstruct(
    runner: &dyn TileRunner,
    mosaic: &MosaicImage<f32>,
    contract: BayerContract,
    overlap_packed: usize,
    as_shot: [f32; 3],
    daylight: Option<[f32; 3]>,
    cancelled: &dyn Fn() -> bool,
) -> Result<LinearRgbImage<f32>, NeuralError> {
    let (width, height) = (mosaic.width(), mosaic.height());
    if width < 2 || height < 2 {
        return Err(NeuralError::invalid_input(
            "bayer_v1 demosaicing requires at least 2x2 samples",
        ));
    }
    validate_tiling(contract.tile_size, overlap_packed)?;

    let balance = resolve_balance(contract.wb_norm, as_shot, daylight)?;
    let (x0, y0) = origin_for(mosaic.pattern(), contract.orientation);
    let (mir_x_lo, mir_x_hi) = mirror_bounds(width, x0, contract);
    let (mir_y_lo, mir_y_hi) = mirror_bounds(height, y0, contract);

    let step = contract.tile_size - 2 * overlap_packed;
    let packed_w = width.saturating_sub(x0).div_ceil(2);
    let packed_h = height.saturating_sub(y0).div_ceil(2);
    let cols = packed_w.div_ceil(step).max(1);
    let rows = packed_h.div_ceil(step).max(1);

    let sensor_t = contract
        .tile_size
        .checked_mul(2)
        .ok_or_else(|| NeuralError::invalid_input("bayer_v1 tile size overflowed"))?;
    let sensor_o = 2 * overlap_packed;
    let sensor_step = 2 * step;

    let stride = width
        .checked_mul(3)
        .ok_or_else(|| NeuralError::invalid_input("RGB stride overflowed"))?;
    let elements = stride
        .checked_mul(height)
        .ok_or_else(|| NeuralError::invalid_input("RGB sample count overflowed"))?;
    let mut output = allocate_zeroed_f32(elements)?;

    let plane_colors = plane_color_indices(mosaic.pattern(), x0, y0);
    let plane_gains = plane_colors.map(|ch| balance.gains()[ch]);
    let inv_gains = balance.gains().map(f32::recip);

    let span = tracing::info_span!(
        "neural.bayer_v1",
        width,
        height,
        tile_size = contract.tile_size,
        overlap_packed,
        tiles = cols * rows
    );
    let _guard = span.enter();

    let mut tile_in_buf = vec![0.0_f32; 4 * contract.tile_size * contract.tile_size];
    let mut src_x_lut = vec![0_usize; sensor_t];
    let mut src_y_lut = vec![0_usize; sensor_t];
    let mut wx_lut = Vec::with_capacity(sensor_t);

    for ty in 0..rows {
        let base_y = y0 as isize + (ty * sensor_step) as isize;
        let sr0_origin = base_y - sensor_o as isize;
        fill_mirror_lut(sr0_origin, mir_y_lo, mir_y_hi, &mut src_y_lut);

        for tx in 0..cols {
            if cancelled() {
                return Err(NeuralError::Cancelled);
            }

            let base_x = x0 as isize + (tx * sensor_step) as isize;
            let sc0_origin = base_x - sensor_o as isize;
            fill_mirror_lut(sc0_origin, mir_x_lo, mir_x_hi, &mut src_x_lut);

            pack_tile(
                mosaic,
                contract.tile_size,
                &src_x_lut,
                &src_y_lut,
                plane_gains,
                &mut tile_in_buf,
            );

            let input = TileTensor::new(
                4,
                contract.tile_size,
                contract.tile_size,
                std::mem::take(&mut tile_in_buf),
            )?;
            let rgb = runner.run_tile(&input)?;

            validate_tile_output(&rgb, sensor_t)?;
            let gain = match contract.output_scale {
                OutputScale::Absolute => 1.0_f32,
                OutputScale::MatchGain => {
                    compute_match_gain(&input, &rgb, plane_colors, contract.tile_size, sensor_t)
                }
            };
            tile_in_buf = input.into_data();
            let channel_scale = [
                gain * inv_gains[0],
                gain * inv_gains[1],
                gain * inv_gains[2],
            ];

            let geom = TileAccumGeometry {
                cols,
                rows,
                tx,
                ty,
                base_x,
                base_y,
                sc0_origin,
                sr0_origin,
                sensor_t,
                sensor_o: sensor_o as isize,
                sensor_step: sensor_step as isize,
                width,
                height,
                stride,
            };
            accumulate_tile(&rgb, &geom, channel_scale, &mut wx_lut, &mut output);
        }
    }

    if cancelled() {
        return Err(NeuralError::Cancelled);
    }
    if let Some(index) = output.iter().position(|value| !value.is_finite()) {
        return Err(NeuralError::Runtime {
            reason: format!(
                "the model produced a non-finite value at ({}, {})",
                (index / 3) % width,
                index / stride
            ),
        });
    }

    Ok(LinearRgbImage::new(
        width,
        height,
        stride,
        LinearRgbSpace::CameraNative,
        output,
    )?)
}

pub(crate) fn validate_tiling(tile_size: usize, overlap_packed: usize) -> Result<(), NeuralError> {
    if overlap_packed == 0 {
        return Err(NeuralError::invalid_input(
            "bayer_v1 overlap must be at least 1 packed pixel",
        ));
    }
    if tile_size < 4 * overlap_packed || !tile_size.is_multiple_of(SIZE_MULTIPLE) {
        return Err(NeuralError::invalid_input(format!(
            "bayer_v1 tile size {tile_size} must be >= {} and a multiple of {SIZE_MULTIPLE}",
            4 * overlap_packed
        )));
    }
    Ok(())
}

fn resolve_balance(
    wb_norm: WhiteBalanceNorm,
    as_shot: [f32; 3],
    daylight: Option<[f32; 3]>,
) -> Result<Balance, NeuralError> {
    match wb_norm {
        WhiteBalanceNorm::None => Ok(Balance::IDENTITY),
        WhiteBalanceNorm::AsShot => Balance::new(as_shot),
        WhiteBalanceNorm::Daylight => Balance::new(daylight.unwrap_or(as_shot)),
    }
}

fn origin_for(pattern: BayerPattern, orientation: BayerOrientation) -> (usize, usize) {
    match orientation {
        BayerOrientation::Native => (0, 0),
        BayerOrientation::ForceRggb => (0..4)
            .map(|i| (i & 1, i >> 1))
            .find(|&(x, y)| pattern.color_at(x, y) == CfaColor::Red)
            .unwrap_or((0, 0)),
    }
}

fn mirror_bounds(dim: usize, origin: usize, contract: BayerContract) -> (usize, usize) {
    if contract.orientation == BayerOrientation::ForceRggb
        && contract.edge_pad == BayerEdgePad::MirrorCropped
    {
        let lo = origin;
        let mut hi = dim;
        if !(hi - lo).is_multiple_of(2) {
            hi -= 1;
        }
        if hi >= lo + 2 {
            return (lo, hi);
        }
    }
    (0, dim)
}

fn mirror_in_range(i: isize, lo: usize, hi: usize) -> usize {
    lo + mirror(i - lo as isize, hi - lo)
}

fn fill_mirror_lut(origin: isize, lo: usize, hi: usize, lut: &mut [usize]) {
    for (idx, dst) in lut.iter_mut().enumerate() {
        *dst = mirror_in_range(origin + idx as isize, lo, hi);
    }
}

fn plane_color_indices(pattern: BayerPattern, x0: usize, y0: usize) -> [usize; 4] {
    [0, 1, 2, 3].map(|k| {
        let dr = (k >> 1) & 1;
        let dc = k & 1;
        pattern.color_at(x0 + dc, y0 + dr).channel_index()
    })
}

fn pack_tile(
    mosaic: &MosaicImage<f32>,
    tile_size: usize,
    src_x: &[usize],
    src_y: &[usize],
    plane_gains: [f32; 4],
    data: &mut [f32],
) {
    let stride = mosaic.row_stride();
    let samples = mosaic.data();
    let plane = tile_size * tile_size;

    for py in 0..tile_size {
        let row0 = &samples[src_y[2 * py] * stride..];
        let row1 = &samples[src_y[2 * py + 1] * stride..];
        let out_row = py * tile_size;
        for px in 0..tile_size {
            let sx0 = src_x[2 * px];
            let sx1 = src_x[2 * px + 1];
            let idx = out_row + px;
            data[idx] = row0[sx0].clamp(0.0, 1.0) * plane_gains[0];
            data[plane + idx] = row0[sx1].clamp(0.0, 1.0) * plane_gains[1];
            data[2 * plane + idx] = row1[sx0].clamp(0.0, 1.0) * plane_gains[2];
            data[3 * plane + idx] = row1[sx1].clamp(0.0, 1.0) * plane_gains[3];
        }
    }
}

fn validate_tile_output(rgb: &TileTensor, sensor_t: usize) -> Result<(), NeuralError> {
    let expected = [3, sensor_t, sensor_t];
    if [rgb.channels(), rgb.height(), rgb.width()] != expected {
        return Err(NeuralError::UnexpectedOutputShape {
            expected,
            actual: rgb.shape().to_vec(),
        });
    }
    if rgb.data().iter().any(|value| !value.is_finite()) {
        return Err(NeuralError::Runtime {
            reason: "the model produced a non-finite value".to_owned(),
        });
    }
    Ok(())
}

/// Scalar gain matching weighted equally across `[R, G, B]` so the two green
/// input planes do not bias brightness toward green-heavy tiles.
fn compute_match_gain(
    input: &TileTensor,
    output: &TileTensor,
    plane_colors: [usize; 4],
    tile_size: usize,
    sensor_t: usize,
) -> f32 {
    let in_plane = (tile_size * tile_size) as f64;
    let mut in_sum = [0.0_f64; 3];
    let mut in_planes = [0_u32; 3];
    for (k, &ch) in plane_colors.iter().enumerate() {
        let sum: f64 = input.plane(k).iter().map(|&v| f64::from(v)).sum();
        in_sum[ch] += sum;
        in_planes[ch] += 1;
    }

    let mut in_mean = 0.0_f64;
    let mut active_channels = 0_u32;
    for ch in 0..3 {
        if in_planes[ch] > 0 {
            in_mean += in_sum[ch] / (f64::from(in_planes[ch]) * in_plane);
            active_channels += 1;
        }
    }
    if active_channels > 0 {
        in_mean /= f64::from(active_channels);
    }

    let out_total = (3 * sensor_t * sensor_t) as f64;
    let out_sum: f64 = output.data().iter().map(|&v| f64::from(v)).sum();
    let out_mean = out_sum / out_total;

    let threshold = (1e-6 * in_mean.abs()).max(1e-12);
    if out_mean.abs() > threshold {
        let gain = (in_mean / out_mean) as f32;
        if gain.is_finite() { gain } else { 1.0 }
    } else {
        1.0
    }
}

struct TileAccumGeometry {
    cols: usize,
    rows: usize,
    tx: usize,
    ty: usize,
    base_x: isize,
    base_y: isize,
    sc0_origin: isize,
    sr0_origin: isize,
    sensor_t: usize,
    sensor_o: isize,
    sensor_step: isize,
    width: usize,
    height: usize,
    stride: usize,
}

fn seam_weight(
    coord: isize,
    base: isize,
    end: isize,
    sensor_o: isize,
    has_prev: bool,
    has_next: bool,
) -> f32 {
    let seam_width = (2 * sensor_o) as f32;
    if has_prev && coord < base + sensor_o {
        ((coord - (base - sensor_o)) as f32 + 0.5) / seam_width
    } else if has_next && coord >= end - sensor_o {
        1.0 - ((coord - (end - sensor_o)) as f32 + 0.5) / seam_width
    } else {
        1.0
    }
}

fn accumulate_tile(
    rgb: &TileTensor,
    geom: &TileAccumGeometry,
    channel_scale: [f32; 3],
    wx_lut: &mut Vec<f32>,
    output: &mut [f32],
) {
    let has_left = geom.tx > 0;
    let has_right = geom.tx + 1 < geom.cols;
    let has_top = geom.ty > 0;
    let has_bot = geom.ty + 1 < geom.rows;

    let end_x = geom.base_x + geom.sensor_step;
    let end_y = geom.base_y + geom.sensor_step;

    let x_start = if has_left {
        ((geom.base_x - geom.sensor_o).max(0) as usize).min(geom.width)
    } else {
        0
    };
    let x_end = if has_right {
        ((end_x + geom.sensor_o).max(0) as usize).min(geom.width)
    } else {
        geom.width
    };
    let y_start = if has_top {
        ((geom.base_y - geom.sensor_o).max(0) as usize).min(geom.height)
    } else {
        0
    };
    let y_end = if has_bot {
        ((end_y + geom.sensor_o).max(0) as usize).min(geom.height)
    } else {
        geom.height
    };

    if x_start >= x_end || y_start >= y_end {
        return;
    }

    wx_lut.clear();
    wx_lut.extend((x_start..x_end).map(|x| {
        seam_weight(
            x as isize,
            geom.base_x,
            end_x,
            geom.sensor_o,
            has_left,
            has_right,
        )
    }));

    let tx_start = (x_start as isize - geom.sc0_origin) as usize;
    let span_x = x_end - x_start;
    let p0 = rgb.plane(0);
    let p1 = rgb.plane(1);
    let p2 = rgb.plane(2);
    let [s0, s1, s2] = channel_scale;

    for y in y_start..y_end {
        let wy = seam_weight(
            y as isize,
            geom.base_y,
            end_y,
            geom.sensor_o,
            has_top,
            has_bot,
        );
        let ty_s = (y as isize - geom.sr0_origin) as usize;
        let src_row_off = ty_s * geom.sensor_t + tx_start;
        let r_row = &p0[src_row_off..src_row_off + span_x];
        let g_row = &p1[src_row_off..src_row_off + span_x];
        let b_row = &p2[src_row_off..src_row_off + span_x];
        let dst_row = &mut output[y * geom.stride + x_start * 3..y * geom.stride + x_end * 3];

        for (i, &wx) in wx_lut.iter().enumerate() {
            let w = wx * wy;
            let dst = &mut dst_row[i * 3..i * 3 + 3];
            dst[0] += w * s0 * r_row[i];
            dst[1] += w * s1 * g_row[i];
            dst[2] += w * s2 * b_row[i];
        }
    }
}
