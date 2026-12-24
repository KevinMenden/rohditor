//! A candidate photo in the comparison lane.

use std::sync::Weak;

use rohditor_core::CpuPipeline;
use rohditor_raw::RawFrame;

use super::*;
use crate::coordinator::test_support::{PathDecoder, sized_frame};

/// Camera gains unlike the edited fixture's, so the two photos' defaults differ.
fn warm_frame() -> RawFrame {
    let mut frame = sized_frame(10, 6);
    frame.info.as_shot_white_balance = [Some(2.0), Some(1.0), Some(1.4), Some(1.0)];
    frame
}

fn candidates() -> RenderCoordinator {
    let decoder = PathDecoder::default()
        .with("wide.arw", warm_frame())
        .with("tall.arw", sized_frame(6, 8));
    RenderCoordinator::new_with_decoder(
        crate::wake::noop(),
        Arc::new(decoder),
        None,
        Default::default(),
    )
    .unwrap()
}

/// A candidate with saved edits, built as the app opens a photo.
pub(super) fn candidate(id: u64, path: &str, exposure: f32) -> OpenDocument {
    let mut recipe = default_recipe(None);
    recipe.light.exposure_ev = exposure;
    OpenDocument::opening(id, PathBuf::from(path), recipe, None)
}

/// Run until the comparison shows its latest request and nothing more is to happen to it.
pub(super) fn show(document: &mut OpenDocument, coordinator: &RenderCoordinator) -> Delivered {
    let mut delivered = Delivered::default();
    document.follow_comparison(coordinator, PreviewOptions::default());
    drain(document, coordinator, &mut delivered, |document, _| {
        document.is_comparison_settled()
    });
    delivered
}

fn candidate_frame(document: &OpenDocument) -> Weak<RawFrame> {
    let frame = document.candidate().and_then(|c| c.frame.as_ref());
    Arc::downgrade(frame.expect("decoded"))
}

fn wait_until_freed(frame: &Weak<RawFrame>) {
    let deadline = Instant::now() + TIMEOUT;
    while frame.upgrade().is_some() {
        assert!(Instant::now() < deadline, "the frame is still held");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn rendered(frame: &RawFrame, recipe: &EditRecipe) -> (usize, usize, Vec<u8>) {
    let image = CpuPipeline::default()
        .render_preview(frame, recipe, PreviewOptions::default())
        .unwrap()
        .image;
    (image.width(), image.height(), image.into_data())
}

#[test]
fn a_candidate_is_rendered_in_the_comparison_lane_with_its_own_recipe() {
    let coordinator = candidates();
    let mut document = document();
    let mut darker = document.edits.recipe().clone();
    darker.light.exposure_ev = -1.0;
    assert!(document.edits.set_discrete(darker));

    document.set_candidate(&coordinator, candidate(8, "wide.arw", 0.6));
    assert!(document.is_comparing());
    assert!(!document.is_settled());
    let image = show(&mut document, &coordinator).before.expect("shown");

    let shown = document.candidate().unwrap();
    assert_eq!(shown.id, 8);
    let frame = shown.frame.clone().expect("decoded");
    let pixels = (image.width, image.height, image.pixels);
    assert_eq!(pixels, rendered(&frame, shown.edits.recipe()));
    assert_ne!(pixels, rendered(&frame, document.edits.recipe()));
    let comparison = document.comparison().unwrap();
    assert!(comparison.is_current());
    assert_eq!(comparison.preview().ticket(0).document_id, document.id);
}

#[test]
fn a_new_candidate_starts_from_its_own_files_default_recipe() {
    let coordinator = candidates();
    let mut document = document();
    let mut new = OpenDocument::opening(8, PathBuf::from("wide.arw"), default_recipe(None), None);
    new.mark_new_photo(false);
    document.set_candidate(&coordinator, new);
    show(&mut document, &coordinator);

    let mut own = OpenDocument::opening(9, PathBuf::from("wide.arw"), default_recipe(None), None);
    own.raw_ready(Arc::new(warm_frame()));
    let balance = own.default_recipe().color.white_balance;
    let shown = document.candidate().unwrap();
    assert_eq!(shown.edits.recipe().color.white_balance, balance);
    assert_ne!(balance, document.default_recipe().color.white_balance);
    assert!(!shown.is_dirty());
}

#[test]
fn the_edit_never_renders_the_candidate_again() {
    let coordinator = candidates();
    let options = PreviewOptions::default();
    let mut document = document();
    document.set_candidate(&coordinator, candidate(8, "wide.arw", 0.0));
    show(&mut document, &coordinator);
    let shown = revision(&document);
    let unchanged = |document: &mut OpenDocument| {
        assert!(!document.follow_comparison(&coordinator, options));
        assert_eq!(revision(document), shown);
        assert!(document.comparison().unwrap().is_current());
    };

    let mut edited = document.edits.recipe().clone();
    edited.light.exposure_ev = 1.0;
    edited.geometry.crop = crop();
    assert!(document.edits.set_discrete(edited));
    unchanged(&mut document);
    document.preview.request_full_frame(true);
    unchanged(&mut document);
    document.edits.begin_gesture();
    let mut dragged = document.edits.recipe().clone();
    dragged.geometry.crop = None;
    assert!(document.edits.set_during_gesture(dragged));
    unchanged(&mut document);
}

#[test]
fn rendering_a_candidate_leaves_the_edits_cache_alone() {
    let coordinator = candidates();
    let mut document = document();
    let mut delivered = Delivered::default();
    queue_edit(&document, &coordinator);
    drain(&mut document, &coordinator, &mut delivered, |_, d| d.edit);

    document.set_candidate(&coordinator, candidate(8, "wide.arw", 0.0));
    show(&mut document, &coordinator);

    let mut delivered = Delivered::default();
    queue_edit(&document, &coordinator);
    drain(&mut document, &coordinator, &mut delivered, |_, d| d.edit);
    assert_eq!(
        delivered.edit_cache_hits,
        Some(PreviewCacheHits {
            decoded: true,
            reconstructed: true,
            demosaiced: true,
            plugin_input: false,
            adjusted: true,
        })
    );
}

#[test]
fn replacing_the_candidate_drops_the_old_one() {
    let coordinator = candidates();
    let mut document = document();
    document.set_candidate(&coordinator, candidate(8, "wide.arw", 0.0));
    assert_eq!(show(&mut document, &coordinator).before_sizes, [(10, 6)]);
    let old = candidate_frame(&document);
    let shown = revision(&document);

    document.set_candidate(&coordinator, candidate(9, "tall.arw", 0.0));
    assert!(document.comparison().unwrap().preview().source.is_none());
    assert_eq!(show(&mut document, &coordinator).before_sizes, [(6, 8)]);
    assert!(revision(&document) > shown);
    wait_until_freed(&old);
}

#[test]
fn a_candidate_replaced_while_decoding_is_never_shown() {
    let coordinator = candidates();
    let mut document = document();
    document.set_candidate(&coordinator, candidate(8, "wide.arw", 0.0));
    document.set_candidate(&coordinator, candidate(9, "tall.arw", 0.0));
    assert_eq!(show(&mut document, &coordinator).before_sizes, [(6, 8)]);
}

#[test]
fn clearing_the_candidate_shows_the_before_and_stopping_frees_it() {
    let coordinator = candidates();
    let mut document = document();
    document.clear_candidate(&coordinator);
    assert!(!document.is_comparing(), "there was no candidate");

    document.set_candidate(&coordinator, candidate(8, "wide.arw", 0.0));
    show(&mut document, &coordinator);
    let first = candidate_frame(&document);
    document.clear_candidate(&coordinator);
    assert!(document.candidate().is_none());
    assert_eq!(show(&mut document, &coordinator).before_sizes, [(4, 4)]);
    wait_until_freed(&first);

    document.set_candidate(&coordinator, candidate(9, "tall.arw", 0.0));
    show(&mut document, &coordinator);
    let second = candidate_frame(&document);
    document.stop_comparison(&coordinator);
    assert!(document.candidate().is_none());
    assert!(!document.is_comparing());
    wait_until_freed(&second);
}

#[test]
fn a_candidate_that_cannot_be_opened_is_a_warning_of_the_edit() {
    let coordinator = candidates();
    let mut document = document();
    document.open_status = None;
    document.preview.histogram_revision = Some(document.edits.revision());
    document.set_candidate(&coordinator, candidate(8, "missing.arw", 0.0));
    assert!(!document.is_settled());
    show(&mut document, &coordinator);

    assert!(document.is_settled());
    assert!(document.error.is_none());
    assert!(document.candidate().unwrap().error.is_some());
    let warning = document.warning.as_deref().expect("warned");
    assert!(
        warning.starts_with("The comparison could not be rendered: Could not open missing.arw"),
        "{warning}"
    );
}
