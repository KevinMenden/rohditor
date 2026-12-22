//! CPU/GPU parity of exports with retouch spots, on the direct and the staged (resize) path.

use super::tests::{processor, textured_frame};
use super::*;
use crate::preview::test_support::{gpu_test_guard, neutral_recipe, retouch_spots};
use crate::test_support::Comparison;
use crate::test_support::tolerances;
use rohditor_image::Orientation;

#[test]
#[ignore = "requires a GPU adapter; retouched exports against the CPU reference"]
fn retouched_exports_match_cpu_with_orientation_and_crop() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export device");
    let cpu = CpuPipeline::default();
    let frame = textured_frame(301, 197, Orientation::Rotate90);
    let mut recipe = neutral_recipe();
    recipe.geometry.crop = Some(rohditor_edit::NormalizedCropRect {
        left: 0.05,
        top: 0.1,
        right: 0.95,
        bottom: 0.9,
    });
    recipe.retouch.spots = retouch_spots();
    for (size, tolerance) in [
        (OutputSize::Original, tolerances::export as fn(_) -> _),
        (
            OutputSize::LongEdge { pixels: 120 },
            tolerances::export_resized,
        ),
    ] {
        for depth in [OutputBitDepth::Eight, OutputBitDepth::Sixteen] {
            let label = format!("retouched {size:?} {depth:?}");
            let options = RenderOptions::default();
            let reference = |recipe| {
                cpu.render_export(
                    &frame,
                    recipe,
                    options,
                    depth,
                    DitherMode::None,
                    size,
                    None,
                    ExportColorSpace::Srgb,
                )
                .expect("CPU export")
                .image
            };
            let expected = reference(&recipe);
            let actual = gpu
                .render(
                    &cpu,
                    &frame,
                    &recipe,
                    options,
                    depth,
                    DitherMode::None,
                    size,
                    None,
                    ExportColorSpace::Srgb,
                    &CancellationToken::new(),
                )
                .expect("GPU export");
            assert!(actual.preparation.retouch > Duration::ZERO, "{label}");
            let mut unretouched = recipe.clone();
            unretouched.retouch.spots.clear();
            let change = Comparison::exports(&expected, &reference(&unretouched));
            change.assert(
                format_args!("{label}: the spots must visibly act"),
                change.max() > 8.0,
            );
            Comparison::exports(&actual.image, &expected).assert_within(label, tolerance(depth));
        }
    }
}
