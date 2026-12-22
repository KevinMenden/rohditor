use rohditor_image::resample::catmull_rom_weight;

use crate::OpticsError;

pub(crate) fn cubic_sample(
    data: &[f32],
    row_stride: usize,
    width: usize,
    height: usize,
    channel: usize,
    x: f32,
    y: f32,
) -> Result<f32, OpticsError> {
    if !x.is_finite() || !y.is_finite() {
        return Err(OpticsError::Correction {
            reason: "non-finite cubic source coordinate".to_owned(),
        });
    }
    let floor_x = x.floor() as isize;
    let floor_y = y.floor() as isize;
    if floor_x - 1 < 0
        || floor_y - 1 < 0
        || floor_x + 2 >= width as isize
        || floor_y + 2 >= height as isize
    {
        return Err(OpticsError::InvalidFootprint);
    }
    let mut value = 0.0_f32;
    for offset_y in -1..=2 {
        let weight_y = catmull_rom_weight(y - (floor_y + offset_y) as f32);
        let source_y = (floor_y + offset_y) as usize;
        for offset_x in -1..=2 {
            let weight = weight_y * catmull_rom_weight(x - (floor_x + offset_x) as f32);
            let source_x = (floor_x + offset_x) as usize;
            value += data[source_y * row_stride + source_x * 3 + channel] * weight;
        }
    }
    if !value.is_finite() {
        return Err(OpticsError::Correction {
            reason: "cubic resampling produced a non-finite pixel".to_owned(),
        });
    }
    Ok(value)
}

/// [`cubic_sample`] that repeats the border pixels where the filter reaches past the frame.
pub(crate) fn cubic_sample_extended(
    data: &[f32],
    row_stride: usize,
    width: usize,
    height: usize,
    channel: usize,
    x: f32,
    y: f32,
) -> Result<f32, OpticsError> {
    if !x.is_finite() || !y.is_finite() {
        return Err(OpticsError::Correction {
            reason: "non-finite cubic source coordinate".to_owned(),
        });
    }
    let (floor_x, floor_y) = (x.floor(), y.floor());
    let mut value = 0.0_f32;
    for offset_y in -1..=2 {
        let tap_y = floor_y + offset_y as f32;
        let weight_y = catmull_rom_weight(y - tap_y);
        let source_y = tap_y.clamp(0.0, (height - 1) as f32) as usize;
        for offset_x in -1..=2 {
            let tap_x = floor_x + offset_x as f32;
            let weight = weight_y * catmull_rom_weight(x - tap_x);
            let source_x = tap_x.clamp(0.0, (width - 1) as f32) as usize;
            value += data[source_y * row_stride + source_x * 3 + channel] * weight;
        }
    }
    if !value.is_finite() {
        return Err(OpticsError::Correction {
            reason: "cubic resampling produced a non-finite pixel".to_owned(),
        });
    }
    Ok(value)
}
