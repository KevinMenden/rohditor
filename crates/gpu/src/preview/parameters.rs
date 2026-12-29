//! The uniform parameter block of the preview shaders.

use rohditor_color::{CHROMA_COMPRESS_EPSILON, CHROMA_COMPRESS_SEARCH_ITERATIONS};
use rohditor_core::{
    LINEAR_REC2020_TO_XYZ_D65, Matrix3, OutputGeometry, OutputPolicy, ProfileLook,
    ResolvedCameraColor, XYZ_D65_TO_LINEAR_SRGB,
};
use rohditor_detail::PresenceSizes;
use rohditor_edit::{
    CurveChannel, EditRecipe, EffectsAdjustments, RenderingProfileSelection, ToneCurve,
};
use rohditor_image::{DisplayColorSpace, Homography, RgbPrimaries, WhiteBalanceGains};
use rohditor_lut::CubeLut;

use crate::masks::tables::{self};
use crate::presence::PresenceSliders;

// Keep this in sync with PreviewParameters in preview.wgsl. Words 10 and 11 hold the
// rendition (`set_extended_rendition`). Words 12, 18 and
// 19 are unused (they held the integer orientation and crop origin before the
// geometry became a matrix). Output policy/version occupy words 20 and 21. Words 22 and 23 carry the
// shared chroma-compression search contract; vec4 values begin at word 24.
// Words 52..84 hold eight HSL vec4s (controls + shared hue center), 84..96
// hold grading vec4s, 96..100 hold flags and shared numerical constants,
// 100..110 hold the black and white mixer, its switch and its strength (110 and
// 111 are unused), and 112..144 hold the DCP table headers and the ProPhoto matrices. Words 144..149
// are the mask words (masks/tables.rs), 149..157 the effects words, word 157 is
// the output gamut, padded to word 160, 160..172 hold the rows of the
// output-to-developed homography (OutputGeometry::to_developed), and 172..208
// hold the output matrices (Rec.2020 to output, output to sRGB, sRGB to output). Words
// 208..228 are the LUT's (`write_lut`), and 228..235 the presence words (`write_presence`),
// padded to word 236.
pub(crate) const PARAMETER_WORDS: usize = 236;
/// Shift from the bit of an active curve to the one for a moved first point; the same in
/// `preview.wgsl`.
const CURVE_START_MOVED_SHIFT: u32 = 3;
const RENDITION_WORD: usize = 10;
const EFFECTS_WORD: usize = 149;
const OUTPUT_GAMUT_WORD: usize = 157;
pub(crate) const TO_DEVELOPED_WORD: usize = 160;
const OUTPUT_MATRICES_WORD: usize = 172;
const LUT_WORD: usize = 208;
const PRESENCE_WORD: usize = 228;

/// Float capacity of one DCP table in the shared table buffer: the largest
/// table the profile parser accepts, three floats per entry. The shader
/// derives its look-table offset from the same number.
pub(crate) const PROFILE_LOOK_TABLE_OFFSET_FLOATS: usize = rohditor_core::MAX_TABLE_ENTRIES * 3;

/// The camera color a GPU render applies: white balance, the camera to linear
/// Rec.2020 matrix, and the DCP look tables. The look is `None` for a source
/// built from a CPU base, which already applied it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RenderColor {
    pub(crate) white_balance_gains: WhiteBalanceGains,
    pub(crate) camera_to_linear_rec2020: Matrix3,
    pub(crate) profile_look: Option<ProfileLook>,
}

impl RenderColor {
    /// No conversion, for a source that is in the working space already.
    pub(crate) fn working_space() -> Self {
        Self {
            white_balance_gains: WhiteBalanceGains::identity(),
            camera_to_linear_rec2020: Matrix3::identity(),
            profile_look: None,
        }
    }
}

impl From<ResolvedCameraColor> for RenderColor {
    fn from(resolved: ResolvedCameraColor) -> Self {
        Self {
            white_balance_gains: resolved.white_balance_gains,
            camera_to_linear_rec2020: resolved.camera_to_linear_rec2020,
            profile_look: resolved.profile_look,
        }
    }
}

/// The parameters `camera_to_working` reads (white balance, camera matrix and profile tables),
/// with every other word 0.
pub(crate) fn camera_color_parameters(color: &RenderColor) -> [u32; PARAMETER_WORDS] {
    let RenderColor {
        white_balance_gains,
        camera_to_linear_rec2020,
        profile_look,
    } = color;
    let mut words = [0_u32; PARAMETER_WORDS];
    words[24] = white_balance_gains.red.to_bits();
    words[25] = white_balance_gains.green.to_bits();
    words[26] = white_balance_gains.blue.to_bits();
    write_matrix_rows(&mut words[28..40], *camera_to_linear_rec2020);
    if let Some(look) = profile_look {
        for (slot, table) in [(112, &look.hue_sat_map), (116, &look.look_table)] {
            if let Some(table) = table {
                words[slot] = table.hue_divisions;
                words[slot + 1] = table.sat_divisions;
                words[slot + 2] = table.val_divisions;
                words[slot + 3] = u32::from(table.srgb_encoded);
            }
        }
        write_matrix_rows(
            &mut words[120..132],
            Matrix3::new(look.to_prophoto.values()),
        );
        write_matrix_rows(
            &mut words[132..144],
            Matrix3::new(look.from_prophoto.values()),
        );
    }
    words
}

/// The parameters of one SDR render. `lut` is the LUT to apply and its amount
/// ([`rohditor_core::LutSet::active`]).
pub(crate) fn build_parameters(
    source_dimensions: (u32, u32),
    output_geometry: OutputGeometry,
    recipe: &EditRecipe,
    output_policy: OutputPolicy,
    color_space: DisplayColorSpace,
    color: &RenderColor,
    lut: Option<(&CubeLut, f32)>,
) -> [u32; PARAMETER_WORDS] {
    let rec2020_to_srgb = LINEAR_REC2020_TO_XYZ_D65.then(XYZ_D65_TO_LINEAR_SRGB);
    let mut words = camera_color_parameters(color);
    words[0] = recipe.light.exposure_ev.exp2().to_bits();
    words[1] = rendering_profile_code(recipe.rendering.profile);
    words[2] = recipe.color.saturation.to_bits();
    words[3] = recipe.color.vibrance.to_bits();
    words[4] = recipe.light.highlights.to_bits();
    words[5] = recipe.light.shadows.to_bits();
    words[6] = recipe.light.whites.to_bits();
    words[7] = recipe.light.blacks.to_bits();
    // The curves themselves are LUTs in adjustment_tables.
    let curve_bits = |curve: &ToneCurve| {
        u32::from(!curve.is_identity()) | u32::from(curve.start_moved()) << CURVE_START_MOVED_SHIFT
    };
    words[8] = curve_bits(&recipe.light.tone_curve);
    // The same bits for each channel, one apart; words 10 and 11 stay 0 for the SDR rendition.
    words[9] = CurveChannel::ALL.iter().fold(0, |bits, &channel| {
        bits | curve_bits(recipe.light.channel_curves.curve(channel)) << channel.index()
    });
    words[13] = source_dimensions.0;
    words[14] = source_dimensions.1;
    let output_dimensions = output_geometry.output_dimensions();
    words[15] =
        u32::try_from(output_dimensions.0).expect("GPU output width was validated as a u32");
    words[16] =
        u32::try_from(output_dimensions.1).expect("GPU output height was validated as a u32");
    words[20] = output_policy_code(output_policy);
    words[21] = u32::from(output_policy.algorithm_version().unwrap_or(0));
    words[22] = CHROMA_COMPRESS_SEARCH_ITERATIONS;
    words[23] = CHROMA_COMPRESS_EPSILON.to_bits();
    write_matrix_rows(&mut words[40..52], rec2020_to_srgb);
    for (index, channel) in recipe.color.hsl.channels.iter().enumerate() {
        let offset = 52 + index * 4;
        words[offset..offset + 4].copy_from_slice(
            &[
                channel.hue,
                channel.saturation,
                channel.luminance,
                rohditor_core::HSL_CHANNEL_CENTERS[index],
            ]
            .map(f32::to_bits),
        );
    }
    let grading = &recipe.color.grading;
    for (index, channels) in [grading.shadows, grading.midtones, grading.highlights]
        .into_iter()
        .enumerate()
    {
        let offset = 84 + index * 4;
        words[offset..offset + 3].copy_from_slice(&channels.map(f32::to_bits));
    }
    words[96] = if recipe.color.hsl.is_neutral() {
        0.0_f32
    } else {
        1.0_f32
    }
    .to_bits();
    words[97] = if grading.is_neutral() {
        0.0_f32
    } else {
        1.0_f32
    }
    .to_bits();
    words[98] = rohditor_core::HSL_HUE_SHIFT_PER_FULL_VALUE.to_bits();
    words[99] = f32::EPSILON.to_bits();
    let black_and_white = &recipe.color.black_and_white;
    words[100..108].copy_from_slice(&black_and_white.mixer.map(f32::to_bits));
    words[108] = f32::from(u8::from(black_and_white.enabled)).to_bits();
    words[109] = rohditor_core::BLACK_AND_WHITE_MIX_STOPS.to_bits();
    let masks = tables::parameter_words(recipe);
    words[tables::PARAMETER_WORD..tables::PARAMETER_WORD + masks.len()].copy_from_slice(&masks);
    let EffectsAdjustments { vignette, grain } = recipe.effects;
    let effects = [
        vignette.amount,
        vignette.midpoint,
        vignette.roundness,
        vignette.feather,
        vignette.highlights,
        grain.amount,
        grain.size,
        grain.roughness,
    ];
    words[EFFECTS_WORD..EFFECTS_WORD + effects.len()].copy_from_slice(&effects.map(f32::to_bits));
    write_homography_rows(
        &mut words[TO_DEVELOPED_WORD..TO_DEVELOPED_WORD + 12],
        output_geometry.to_developed(),
    );
    write_output_space(&mut words, color_space);
    if let Some((lut, amount)) = lut {
        write_lut(&mut words, lut, amount, rec2020_to_srgb);
    }
    write_presence(&mut words, recipe, source_dimensions);
    words
}

/// The global texture, clarity and dehaze, and what they derive from the size of the image.
fn write_presence(words: &mut [u32; PARAMETER_WORDS], recipe: &EditRecipe, source: (u32, u32)) {
    let sizes = PresenceSizes::new(source.0 as usize, source.1 as usize);
    let presence = [
        recipe.presence.texture.to_bits(),
        recipe.presence.clarity.to_bits(),
        recipe.presence.dehaze.to_bits(),
        (sizes.haze.cell as f32).to_bits(),
        sizes.texture.amount_scale.to_bits(),
        sizes.clarity.amount_scale.to_bits(),
        PresenceSliders::of(recipe).bits(),
    ];
    words[PRESENCE_WORD..PRESENCE_WORD + presence.len()].copy_from_slice(&presence);
}

/// The LUT's input range and amount, and the way back from the sRGB it works in, the inverse of
/// `rec2020_to_srgb`. The table itself is a texture (`lut/mod.rs`).
fn write_lut(
    words: &mut [u32; PARAMETER_WORDS],
    lut: &CubeLut,
    amount: f32,
    rec2020_to_srgb: Matrix3,
) {
    let (low, high) = lut.domain();
    words[LUT_WORD..LUT_WORD + 3].copy_from_slice(&low.map(f32::to_bits));
    words[LUT_WORD + 3] = amount.to_bits();
    words[LUT_WORD + 4..LUT_WORD + 7].copy_from_slice(&high.map(f32::to_bits));
    let srgb_to_rec2020 = (rec2020_to_srgb.inverse()).expect("a constant invertible matrix");
    write_matrix_rows(&mut words[LUT_WORD + 8..LUT_WORD + 20], srgb_to_rec2020);
}

/// The storage buffer for a DCP profile's tables, filled by [`write_profile_tables`].
pub(crate) fn create_profile_tables(device: &wgpu::Device) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rohditor DCP profile tables"),
        size: (2 * PROFILE_LOOK_TABLE_OFFSET_FLOATS * size_of::<f32>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Upload a DCP profile's tables. The shader reads the header words in the
/// parameter block, so stale table data is harmless when a profile without
/// tables follows: its headers mark both tables absent.
pub(crate) fn write_profile_tables(queue: &wgpu::Queue, tables: &wgpu::Buffer, look: &ProfileLook) {
    for (table, float_offset) in [
        (&look.hue_sat_map, 0),
        (&look.look_table, PROFILE_LOOK_TABLE_OFFSET_FLOATS),
    ] {
        if let Some(table) = table {
            queue.write_buffer(
                tables,
                (float_offset * size_of::<f32>()) as u64,
                bytemuck::cast_slice(&table.deltas),
            );
        }
    }
}

/// Switch `words` to the extended-range (HDR) rendition up to the linear `headroom`, which
/// the caller validated: the shaders use the extended base-rendering table and Light tone,
/// and the output stage writes linear values gamut-mapped into `0..=headroom`. The second word is
/// the OKLab lightness ceiling the CPU's chroma compression derives from the headroom.
pub(crate) fn set_extended_rendition(words: &mut [u32; PARAMETER_WORDS], headroom: f32) {
    words[RENDITION_WORD] = headroom.to_bits();
    words[RENDITION_WORD + 1] = headroom.cbrt().to_bits();
}

/// The homography in `f32`. Orientation and crop stay exact: their entries are small integers.
fn write_homography_rows(destination: &mut [u32], homography: Homography) {
    for (row_index, row) in homography.rows().into_iter().enumerate() {
        for (column, value) in row.into_iter().enumerate() {
            destination[row_index * 4 + column] = (value as f32).to_bits();
        }
    }
}

/// The output primaries and the matrices `encode_output` maps through. The
/// matrices are the ones the CPU uses, so both encode the same values.
fn write_output_space(words: &mut [u32; PARAMETER_WORDS], color_space: DisplayColorSpace) {
    use rohditor_color as color;
    let identity = color::Matrix3::identity();
    let (code, to_output, output_to_srgb, srgb_to_output) = match color_space.primaries {
        RgbPrimaries::Srgb => (0, color::XYZ_D65_TO_LINEAR_SRGB, identity, identity),
        RgbPrimaries::DisplayP3 => (
            1,
            color::XYZ_D65_TO_LINEAR_DISPLAY_P3,
            color::LINEAR_DISPLAY_P3_TO_LINEAR_SRGB,
            color::LINEAR_SRGB_TO_LINEAR_DISPLAY_P3,
        ),
    };
    words[OUTPUT_GAMUT_WORD] = code;
    let matrices = [
        color::LINEAR_REC2020_TO_XYZ_D65.then(to_output),
        output_to_srgb,
        srgb_to_output,
    ];
    for (index, matrix) in matrices.into_iter().enumerate() {
        let offset = OUTPUT_MATRICES_WORD + index * 12;
        write_matrix_rows(
            &mut words[offset..offset + 12],
            Matrix3::new(matrix.values()),
        );
    }
}

fn output_policy_code(output_policy: OutputPolicy) -> u32 {
    match output_policy {
        OutputPolicy::ClipToSrgb => 0,
        OutputPolicy::ChromaCompressToSrgb => 1,
    }
}

fn rendering_profile_code(profile: RenderingProfileSelection) -> u32 {
    match profile {
        RenderingProfileSelection::RohditorNeutral => 0,
        RenderingProfileSelection::RohditorStandard { .. }
        | RenderingProfileSelection::RohditorMatched { .. } => 1,
    }
}

fn write_matrix_rows(destination: &mut [u32], matrix: Matrix3) {
    for (row_index, row) in matrix.values().into_iter().enumerate() {
        let offset = row_index * 4;
        destination[offset] = row[0].to_bits();
        destination[offset + 1] = row[1].to_bits();
        destination[offset + 2] = row[2].to_bits();
        destination[offset + 3] = 0;
    }
}
