//! The worker job that renders the proxy a segmentation model is run on.
//!
//! It is short (tens of milliseconds) and reads the cached preview base, so it runs here, next
//! to the other jobs that read the developed image, instead of decoding the photo a second time
//! on the mask inference thread. Only the *inference* is slow, and that never touches the preview
//! worker (see [`crate::mask_inference`]).
//!
//! The base carries the recipe's white balance and raw settings, but the proxy is rendered
//! without any later edit, and the mask cache keys on the photo and proxy size only. A white
//! balance change therefore does not invalidate a cached mask, which is harmless for segmentation.

use std::sync::{Arc, mpsc};

use rohditor_core::{CancellationToken, CpuPipeline, PreviewOptions, render_mask_proxy};
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;

use super::range_jobs::{Liveness, with_base};
use super::{WorkerEvent, send_event};
use crate::document::PreviewTicket;
use crate::preview_cache::PreviewCache;
use crate::wake::WakeFn;

/// Long edge of the proxy, in pixels. The models squash their input to a square of 1024 or less
/// anyway, so a bigger proxy would only cost time and memory.
pub const MASK_PROXY_LONG_EDGE: usize = 1024;

/// Render the proxy of one photo.
#[derive(Debug)]
pub struct MaskProxyJob {
    pub(super) ticket: PreviewTicket,
    pub(super) frame: Arc<RawFrame>,
    /// Only the settings that shape the base matter; see the module docs.
    pub(super) recipe: EditRecipe,
    pub(super) options: PreviewOptions,
    pub(super) liveness: Liveness,
}

pub(super) fn process_mask_proxy(
    job: MaskProxyJob,
    sender: &mpsc::Sender<WorkerEvent>,
    wake: &WakeFn,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) {
    if job.liveness.is_stale() {
        return;
    }
    let cancellation: &CancellationToken = &job.liveness.cancellation;
    let result = with_base(
        job.ticket,
        &job.frame,
        &job.recipe,
        job.options,
        cancellation,
        pipeline,
        preview_cache,
        |base| {
            render_mask_proxy(
                base.image(),
                base.source_orientation(),
                MASK_PROXY_LONG_EDGE,
                cancellation,
            )
            .map_err(|error| format!("Could not render the image for the mask: {error}"))
        },
    );
    if job.liveness.is_stale() {
        return;
    }
    let event = match result {
        Ok(proxy) => WorkerEvent::MaskProxyReady {
            ticket: job.ticket,
            proxy: Arc::new(proxy),
        },
        Err(message) => WorkerEvent::MaskProxyFailed {
            ticket: job.ticket,
            message,
        },
    };
    send_event(sender, wake, event);
}

#[cfg(test)]
mod tests {
    use rohditor_image::{DisplayColorSpace, Orientation};

    use super::super::range_jobs::RangeJobControl;
    use super::super::tests::fake_frame;
    use super::*;

    fn ticket() -> PreviewTicket {
        PreviewTicket {
            document_id: 31,
            revision: 2,
            sequence: 2,
        }
    }

    /// 8x4, not square, and stored sideways: displayed upright it is 4 wide and 8 tall.
    fn sideways_frame() -> Arc<RawFrame> {
        let mut frame = fake_frame();
        frame.info.width = 8;
        frame.info.height = 4;
        frame.info.orientation = Orientation::Rotate90;
        frame.row_stride = 8;
        frame.mosaic = Arc::from(vec![30_000_u16; 8 * 4]);
        Arc::new(frame)
    }

    fn job(frame: &Arc<RawFrame>, control: &RangeJobControl) -> MaskProxyJob {
        MaskProxyJob {
            ticket: ticket(),
            frame: Arc::clone(frame),
            recipe: EditRecipe::default(),
            options: PreviewOptions::default(),
            liveness: control.proxy(ticket().document_id),
        }
    }

    fn run(job: MaskProxyJob) -> Vec<WorkerEvent> {
        let (sender, receiver) = mpsc::channel();
        process_mask_proxy(
            job,
            &sender,
            &crate::wake::noop(),
            &CpuPipeline::default(),
            &mut PreviewCache::default(),
        );
        receiver.try_iter().collect()
    }

    #[test]
    fn the_proxy_is_a_small_upright_srgb_render() {
        let frame = sideways_frame();
        let events = run(job(&frame, &RangeJobControl::default()));
        let [WorkerEvent::MaskProxyReady { ticket: got, proxy }] = &events[..] else {
            panic!("expected the proxy, got {events:?}");
        };
        assert_eq!(*got, ticket());
        let image = &proxy.image;
        assert!(image.width().max(image.height()) <= MASK_PROXY_LONG_EDGE);
        assert_eq!(image.color_space(), DisplayColorSpace::SRGB);
        // The sideways frame is shown upright: taller than wide.
        assert!(
            image.height() > image.width(),
            "{}x{}",
            image.width(),
            image.height()
        );
    }

    #[test]
    fn a_proxy_for_an_abandoned_document_is_dropped() {
        let frame = sideways_frame();
        let control = RangeJobControl::default();
        let queued = job(&frame, &control);
        control.cancel_document(ticket().document_id);
        assert!(run(queued).is_empty());
    }

    #[test]
    fn a_failure_is_reported_with_its_ticket() {
        let frame = sideways_frame();
        let mut broken = job(&frame, &RangeJobControl::default());
        // An invalid recipe cannot prepare a base.
        broken.recipe.light.exposure_ev = f32::NAN;
        let events = run(broken);
        assert!(
            matches!(&events[..], [WorkerEvent::MaskProxyFailed { ticket: got, .. }] if *got == ticket()),
            "{events:?}"
        );
    }
}
