//! Opening a photo: its metadata, embedded preview and sensor data.

use std::path::PathBuf;
use std::sync::Arc;

use rohditor_core::{OpticsService, embedded_lens_profile, optics_query_from_info};
use rohditor_image::{Orientation, orient_rgb8};
use rohditor_raw::{RawDecoder, RawSession};
use tracing::{info, info_span};

use super::{JobKind, WorkerEvent, WorkerImage, display_file_name, range_jobs};
use crate::open_document::LensProfiles;
use crate::wake::EventSink;

/// A photo to open: its metadata, embedded preview and sensor data are read in turn.
#[derive(Debug)]
pub struct OpenJob {
    pub(super) document_id: u64,
    pub(super) path: PathBuf,
    /// Stale once the document is closed, also while this job still waits.
    pub(super) liveness: range_jobs::Liveness,
}

/// Read the photo at `path` and report each part as soon as it is known. Somebody who pages
/// through photos closes most of them before their turn comes, so the work stops between its
/// slow parts once the document is closed.
pub(super) fn process_open(
    job: &OpenJob,
    sink: &EventSink<WorkerEvent>,
    decoder: &dyn RawDecoder,
    optics: Option<&OpticsService>,
) {
    let OpenJob {
        document_id,
        ref path,
        ref liveness,
    } = *job;
    if liveness.is_stale() {
        return;
    }
    let file_name = display_file_name(path);
    let span = info_span!("desktop.open", document_id, file = %file_name);
    let _guard = span.enter();
    sink.progress(
        document_id,
        JobKind::Open,
        None,
        None,
        "Reading RAW metadata",
    );
    let mut session = match decoder.open(path) {
        Ok(session) => session,
        Err(error) => {
            sink.failure(
                document_id,
                JobKind::Open,
                None,
                None,
                format!("Could not open {file_name}: {error}"),
            );
            return;
        }
    };
    let info = match session.probe() {
        Ok(info) => info,
        Err(error) => {
            sink.failure(
                document_id,
                JobKind::Open,
                None,
                None,
                format!("Could not open {file_name}: {error}"),
            );
            return;
        }
    };
    sink.send(WorkerEvent::MetadataReady {
        document_id,
        info: Box::new(info.clone()),
    });
    let embedded = embedded_lens_profile(&info).map(|profile| profile.summary());
    let profiles = match optics {
        Some(optics) => {
            let query = optics_query_from_info(&info);
            LensProfiles {
                embedded,
                matched: Some(optics.profile_match(&query)),
                choices: optics.manual_candidates(&query),
                database: Some(optics.database_provenance().clone()),
                error: None,
            }
        }
        None => LensProfiles {
            embedded,
            error: Some("The bundled Lensfun database is unavailable".to_owned()),
            ..LensProfiles::default()
        },
    };
    sink.send(WorkerEvent::LensProfilesReady {
        document_id,
        profiles,
    });

    if liveness.is_stale() {
        return;
    }
    process_embedded_placeholder(document_id, info.orientation, session.as_mut(), sink);

    if liveness.is_stale() {
        return;
    }
    sink.progress(
        document_id,
        JobKind::Open,
        None,
        None,
        "Decoding sensor data",
    );
    match session.decode() {
        Ok(frame) => {
            info!(
                width = frame.info.width,
                height = frame.info.height,
                "RAW decoded"
            );
            sink.send(WorkerEvent::RawReady {
                document_id,
                frame: Arc::new(frame),
            });
        }
        Err(error) => sink.failure(
            document_id,
            JobKind::Open,
            None,
            None,
            format!("Could not decode {file_name}: {error}"),
        ),
    }
}

pub(super) fn process_embedded_placeholder(
    document_id: u64,
    orientation: Orientation,
    session: &mut dyn RawSession,
    sink: &EventSink<WorkerEvent>,
) {
    sink.progress(
        document_id,
        JobKind::Open,
        None,
        None,
        "Loading embedded preview",
    );
    match session.embedded_preview() {
        Ok(Some(preview)) => match decode_placeholder(&preview.bytes, orientation) {
            Ok(image) => sink.send(WorkerEvent::PlaceholderReady { document_id, image },
            ),
            Err(error) => sink.send(WorkerEvent::Warning {
                    document_id,
                    message: format!(
                        "The embedded preview could not be displayed ({error}); RAW development will continue."
                    ),
                },
            ),
        },
        Ok(None) => {}
        Err(error) => sink.send(WorkerEvent::Warning {
                document_id,
                message: format!(
                    "The embedded preview could not be extracted ({error}); RAW development will continue."
                ),
            },
        ),
    }
}

pub(super) fn decode_placeholder(
    bytes: &[u8],
    orientation: Orientation,
) -> Result<WorkerImage, String> {
    let decoded = image::load_from_memory(bytes)
        .map_err(|error| format!("JPEG decoding failed: {error}"))?
        .to_rgb8();
    let (samples, width, height) = orient_rgb8(
        decoded.as_raw(),
        decoded.width() as usize,
        decoded.height() as usize,
        orientation,
    )
    .map_err(|error| error.to_string())?;
    WorkerImage::from_rgb(width, height, samples)
}
