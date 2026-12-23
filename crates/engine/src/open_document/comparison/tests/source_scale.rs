//! A candidate at Source 1:1. The frames are longer than the fitted preview's 2560 pixels, so its
//! size tells the two apart.

use super::candidate::{candidate, show};
use super::*;
use crate::coordinator::test_support::{PathDecoder, sized_frame};
use crate::coordinator::{PreviewResolution, WorkerPreviewDiagnostics};
use crate::document::PreviewTicket;
use crate::preview::PreviewSource;
use crate::view::{CandidateFrame, SourceScaleFrame};

const WIDE: (usize, usize) = (3_000, 6);
const WIDE_FITTED: (usize, usize) = (2_560, 5);
const TALL: (usize, usize) = (6, 2_800);

fn large_photos() -> RenderCoordinator {
    let decoder = PathDecoder::default()
        .with("wide.arw", sized_frame(WIDE.0, WIDE.1))
        .with("tall.arw", sized_frame(TALL.0, TALL.1));
    RenderCoordinator::new_with_decoder(
        crate::wake::noop(),
        Arc::new(decoder),
        None,
        Default::default(),
    )
    .unwrap()
}

/// An edit compared with the fitted wide photo.
fn compared(coordinator: &RenderCoordinator) -> OpenDocument {
    let mut document = document();
    document.set_candidate(coordinator, candidate(8, "wide.arw", 0.0));
    assert_eq!(show(&mut document, coordinator).before_sizes, [WIDE_FITTED]);
    document
}

fn source(document: &OpenDocument) -> Option<PreviewSource> {
    document.comparison().and_then(|one| one.preview().source)
}

/// The ticket of the comparison's latest request.
fn latest_ticket(document: &OpenDocument) -> PreviewTicket {
    let revision = revision(document).expect("requested");
    document.comparison().unwrap().preview().ticket(revision)
}

#[test]
fn a_linked_candidate_is_rendered_at_source_scale_with_the_edit_and_released_with_it() {
    let coordinator = large_photos();
    let options = PreviewOptions::default();
    let mut document = compared(&coordinator);

    assert!(document.preview.request_actual_size());
    assert!(document.follow_comparison(&coordinator, options));
    let state = |document: &OpenDocument| document.candidate_source_scale();
    assert_eq!(state(&document), Some(SourceScaleFrame::Awaited));
    assert!(
        source(&document).is_some_and(|shown| !shown.is_source_scale()),
        "the fitted frame stays until then"
    );
    assert_eq!(show(&mut document, &coordinator).before_sizes, [WIDE]);
    assert_eq!(source(&document), Some(PreviewSource::OneToOneCpu));
    assert_eq!(state(&document), Some(SourceScaleFrame::Shown));
    assert!(!document.follow_comparison(&coordinator, options));

    assert!(document.preview.request_fit());
    assert_eq!(
        show(&mut document, &coordinator).before_sizes,
        [WIDE_FITTED]
    );
    assert!(source(&document).is_some_and(|shown| !shown.is_source_scale()));
    assert_eq!(state(&document), None);
}

#[test]
fn leaving_source_scale_before_the_frame_arrives_drops_it() {
    let coordinator = large_photos();
    let options = PreviewOptions::default();
    let mut document = compared(&coordinator);
    assert!(document.preview.request_actual_size());
    assert!(document.follow_comparison(&coordinator, options));
    let late = latest_ticket(&document);

    assert!(document.preview.request_fit());
    assert!(document.follow_comparison(&coordinator, options));
    // The worker may have finished it just before it was cancelled.
    let event = WorkerEvent::PreviewReady {
        ticket: late,
        resolution: PreviewResolution::SourceScale,
        image: WorkerImage {
            width: WIDE.0,
            height: WIDE.1,
            pixels: Vec::new(),
        },
        histogram: Box::default(),
        diagnostics: WorkerPreviewDiagnostics::new(
            crate::coordinator::PreviewBackend::Cpu,
            PreviewResolution::SourceScale,
            options.render.demosaic,
            PreviewCacheHits::default(),
        ),
    };
    assert!(matches!(
        document.comparison_worker_event(event),
        ComparisonEvent::Handled { image: None }
    ));
    assert_eq!(
        show(&mut document, &coordinator).before_sizes,
        [WIDE_FITTED]
    );
}

#[test]
fn the_next_candidate_cancels_the_frame_and_is_rendered_at_source_scale_itself() {
    let coordinator = large_photos();
    let options = PreviewOptions::default();
    let mut document = compared(&coordinator);
    assert!(document.preview.request_actual_size());
    assert!(document.follow_comparison(&coordinator, options));
    let late = latest_ticket(&document);

    document.set_candidate(&coordinator, candidate(9, "tall.arw", 0.0));
    assert!(!document.comparison().unwrap().accepts(late));
    assert_eq!(show(&mut document, &coordinator).before_sizes, [TALL]);
    assert_eq!(source(&document), Some(PreviewSource::OneToOneCpu));
}

#[test]
fn an_unlinked_candidate_has_a_source_scale_of_its_own() {
    let coordinator = large_photos();
    let options = PreviewOptions::default();
    let mut document = compared(&coordinator);
    document.link_candidate(false);

    assert!(document.preview.request_actual_size());
    assert!(!document.follow_comparison(&coordinator, options));
    document.request_candidate_source_scale(true);
    assert_eq!(show(&mut document, &coordinator).before_sizes, [WIDE]);
    assert!(document.preview.request_fit());
    assert!(!document.follow_comparison(&coordinator, options));

    // The next candidate takes its place, still unlinked. Linked again it follows the edit.
    document.set_candidate(&coordinator, candidate(9, "tall.arw", 0.0));
    assert_eq!(show(&mut document, &coordinator).before_sizes, [TALL]);
    document.link_candidate(true);
    assert_eq!(show(&mut document, &coordinator).before_sizes, [(5, 2_560)]);
}

#[test]
fn a_candidate_that_cannot_be_rendered_at_source_scale_is_shown_fitted() {
    let coordinator = large_photos();
    let options = PreviewOptions::default();
    let mut document = compared(&coordinator);
    let fail = |document: &mut OpenDocument, revision| {
        document.comparison_worker_event(WorkerEvent::Failed {
            document_id: document.id,
            job: JobKind::Comparison,
            revision,
            export_id: None,
            message: "too large".to_owned(),
        })
    };

    assert!(document.preview.request_actual_size());
    assert!(document.follow_comparison(&coordinator, options));
    let request = revision(&document);
    fail(&mut document, request.map(|revision| revision - 1));
    assert!(!document.comparison().unwrap().source_scale_refused());
    assert!(matches!(
        fail(&mut document, request),
        ComparisonEvent::Handled { image: None }
    ));
    assert!(document.comparison().unwrap().source_scale_refused());
    assert!(document.error.is_none());
    let warning = document.warning.as_deref().expect("warned");
    assert!(warning.ends_with("too large"), "{warning}");
    assert_eq!(
        show(&mut document, &coordinator).before_sizes,
        [WIDE_FITTED]
    );
    // Asking again changes nothing until it is left.
    document.request_candidate_source_scale(true);
    assert!(!document.follow_comparison(&coordinator, options));
    assert_eq!(
        document.candidate_source_scale(),
        Some(SourceScaleFrame::Refused)
    );

    // The next time Source 1:1 is asked for it is tried again.
    assert!(document.preview.request_fit());
    document.follow_comparison(&coordinator, options);
    assert!(!document.comparison().unwrap().source_scale_refused());
    assert!(document.preview.request_actual_size());
    assert_eq!(show(&mut document, &coordinator).before_sizes, [WIDE]);
}

#[test]
fn the_view_learns_the_full_size_of_a_cropped_candidate_from_every_frame() {
    let coordinator = large_photos();
    let mut document = document();
    let mut recipe = default_recipe(None);
    recipe.geometry.crop = Some(NormalizedCropRect {
        left: 0.0,
        top: 0.0,
        right: 0.9,
        bottom: 1.0,
    });
    let cropped = OpenDocument::opening(8, PathBuf::from("wide.arw"), recipe, None);
    document.set_candidate(&coordinator, cropped);
    let shown = |document: &mut OpenDocument| {
        let image = show(document, &coordinator).before.expect("shown");
        document.candidate_frame(&image).expect("a candidate")
    };

    let fitted = shown(&mut document);
    assert_eq!(fitted.source_long_edge, 2_700.0);
    assert!(fitted.size[0] < 2_700.0 && !fitted.source_scale);
    assert!(document.preview.request_actual_size());
    let expected = CandidateFrame {
        size: [2_700.0, 6.0],
        source_long_edge: 2_700.0,
        source_scale: true,
    };
    assert_eq!(shown(&mut document), expected);
}

#[test]
fn the_before_is_always_fitted() {
    let coordinator = large_photos();
    let mut document = document();
    document.raw_ready(Arc::new(sized_frame(WIDE.0, WIDE.1)));
    document.start_comparison(BeforeBaseline::Default);
    assert!(document.preview.request_actual_size());
    assert_eq!(
        show(&mut document, &coordinator).before_sizes,
        [WIDE_FITTED]
    );
}
