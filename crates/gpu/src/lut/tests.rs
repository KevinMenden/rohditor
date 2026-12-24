use rohditor_core::{
    CancellationToken, CpuPipeline, CpuPreviewWorkspace, OutputPolicy, PreviewOptions,
};
use rohditor_edit::{LocalSettings, MaskMode};
use rohditor_image::Orientation;

use super::test_luts::{LUT_SIZES, test_luts, with_lut};
use super::*;
use crate::masks::test_recipes::{colored_frame, component, layer, radial};
use crate::preview::test_support::{gpu_test_guard, gpu_test_processor, standard_dynamic_recipe};
use crate::test_support::Comparison;
use crate::test_support::tolerances::DISPLAY;

const POLICY: OutputPolicy = OutputPolicy::ClipToSrgb;

#[test]
#[ignore = "requires a GPU adapter; LUTs in the fit preview, and when their table is uploaded"]
fn lut_previews_match_the_cpu_and_upload_only_another_table() {
    let _guard = gpu_test_guard();
    let mut processor = gpu_test_processor().expect("GPU adapter");
    let cpu = CpuPipeline::default().with_luts(test_luts());
    let token = CancellationToken::new();
    let plain = standard_dynamic_recipe();
    let base = cpu
        .prepare_preview_base(
            &colored_frame(46, 31, Orientation::Normal),
            &plain,
            PreviewOptions::default(),
            &token,
        )
        .expect("preview base");
    let source = processor.upload_base(&base).expect("GPU source");
    let render = |processor: &crate::GpuPreviewProcessor, recipe: &EditRecipe| {
        let frame = processor
            .render(&source, recipe, POLICY, None)
            .expect("GPU preview");
        processor.readback_display(&frame).expect("readback")
    };

    // Before the LUTs are loaded, the recipe renders as if it had none.
    let [small, large] = LUT_SIZES;
    let without = render(&processor, &plain);
    let empty = processor.lut_view();
    let missing = render(&processor, &with_lut(plain.clone(), small, 1.0));
    assert_eq!(missing.rgba, without.rgba);
    assert_eq!(processor.lut_view(), empty);

    processor.set_luts(test_luts());
    let mut brighter = with_lut(plain.clone(), small, 0.35);
    brighter.light.exposure_ev = 0.7;
    // A mask layer takes another path through the shader.
    let mut masked = with_lut(plain.clone(), small, 0.8);
    masked.local.layers = vec![layer(
        vec![component(MaskMode::Add, false, radial())],
        LocalSettings {
            exposure_ev: 1.2,
            ..Default::default()
        },
    )];
    // Each recipe, and whether it needs another table than the one before.
    let steps = [
        (with_lut(plain.clone(), small, 1.0), true),
        (with_lut(plain.clone(), small, 0.35), false),
        (brighter, false),
        // Switching the LUT off and on again keeps the table.
        (plain.clone(), false),
        (with_lut(plain.clone(), small, 0.0), false),
        (with_lut(plain.clone(), small, 0.8), false),
        (masked, false),
        (with_lut(plain.clone(), large, 0.8), true),
        (with_lut(plain.clone(), small, 0.8), true),
    ];
    let mut table = empty;
    for (index, (recipe, uploads)) in steps.iter().enumerate() {
        let actual = render(&processor, recipe);
        let expected = cpu
            .render_preview_from_base(
                &base,
                recipe,
                POLICY,
                &mut CpuPreviewWorkspace::default(),
                &token,
            )
            .expect("CPU reference")
            .image;
        Comparison::display(&actual, expected.data())
            .assert_within(format!("LUT preview {index}"), &DISPLAY);
        let active = test_luts().active(recipe).is_some();
        if active {
            assert_ne!(actual.rgba, without.rgba, "step {index} shows no LUT");
        }
        // Every upload creates a texture, so the same view means that nothing was uploaded.
        let current = processor.lut_view();
        assert_eq!(current != table, *uploads, "step {index}");
        table = current;
    }
}

#[test]
#[ignore = "requires a GPU adapter; a LUT table that does not fit the GPU budget"]
fn a_table_over_budget_is_a_routing_answer_and_leaves_no_table() {
    let _guard = gpu_test_guard();
    let processor = gpu_test_processor().expect("GPU adapter");
    let (device, queue) = (&processor.device, &processor.queue);
    let mut table = LutTable::new(device);
    let empty = table.view().clone();
    let luts = test_luts();
    let [small, large] = LUT_SIZES.map(|size| with_lut(EditRecipe::default(), size, 1.0));
    let budget = crate::memory::MemoryPool::Preview.budget();

    table
        .update(device, queue, &luts, &small, budget)
        .expect("the small table fits");
    assert_ne!(*table.view(), empty);
    let error = table
        .update(device, queue, &luts, &large, budget.with_limit(1024))
        .expect_err("a table of megabytes in a budget of 1 KiB");
    assert!(error.is_routing(), "{error}");
    // Not the small table: a later render must not take it for the large one.
    assert_eq!(*table.view(), empty);
    table
        .update(device, queue, &luts, &large, budget)
        .expect("the large table fits");
    assert_ne!(*table.view(), empty);
}
