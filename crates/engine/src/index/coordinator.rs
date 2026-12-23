//! Dedicated background thread owning the SQLite [`CatalogIndex`] connection.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

use rohditor_catalog::index::{CatalogIndex, IndexError, IndexQuery};
use rohditor_raw::{RawDecoder, RawlerDecoder};
use rohditor_sidecar::marks::PhotoMarks;

use super::IndexEvent;
use crate::wake::{EventSink, WakeFn};

#[derive(Debug)]
enum IndexRequest {
    ScanRoots(Vec<PathBuf>),
    Rebuild(Vec<PathBuf>),
    ScanFolder(PathBuf),
    UpdatePhotoSidecar {
        path: PathBuf,
        marks: PhotoMarks,
        keywords: Vec<String>,
    },
    RefreshPhotoSidecar(rohditor_sidecar::PhotoId),
    Query {
        request_id: u64,
        query: IndexQuery,
    },
    RefreshFacets,
    Shutdown,
}

/// Handle to the background catalog index worker thread.
pub struct IndexCoordinator {
    requests: mpsc::Sender<IndexRequest>,
    events: mpsc::Receiver<IndexEvent>,
    worker: Option<JoinHandle<()>>,
    /// Set on drop so a running scan stops instead of finishing a whole library.
    cancel: Arc<AtomicBool>,
}

impl IndexCoordinator {
    /// Start the index worker backed by the SQLite file at `db_path`, or an
    /// in-memory database when `db_path` is `None`.
    pub fn new(wake: WakeFn, db_path: Option<PathBuf>) -> Result<Self, String> {
        Self::new_with_decoder(wake, db_path, Arc::new(RawlerDecoder::default()))
    }

    pub fn new_with_decoder(
        wake: WakeFn,
        db_path: Option<PathBuf>,
        decoder: Arc<dyn RawDecoder>,
    ) -> Result<Self, String> {
        let (request_sender, request_receiver) = mpsc::channel();
        let (event_sender, event_receiver) = mpsc::channel();
        let sink = EventSink::new(event_sender, wake);
        let stopped_sink = sink.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);

        let worker = thread::Builder::new()
            .name("rohditor-index-worker".to_owned())
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    index_worker_loop(request_receiver, sink, db_path, decoder, &worker_cancel);
                }));
                if let Err(payload) = result {
                    stopped_sink.send(IndexEvent::WorkerStopped {
                        message: format!(
                            "The background index worker stopped unexpectedly: {}",
                            panic_message(payload.as_ref())
                        ),
                    });
                }
            })
            .map_err(|error| format!("could not start the index worker: {error}"))?;

        Ok(Self {
            requests: request_sender,
            events: event_receiver,
            worker: Some(worker),
            cancel,
        })
    }

    /// Incrementally scan all library root folders.
    pub fn scan_roots(&self, roots: Vec<PathBuf>) -> Result<(), String> {
        self.send(IndexRequest::ScanRoots(roots))
    }

    /// Re-probe every file in all library root folders, ignoring stored file stamps.
    pub fn rebuild(&self, roots: Vec<PathBuf>) -> Result<(), String> {
        self.send(IndexRequest::Rebuild(roots))
    }

    /// Incrementally scan the direct RAW files of one opened folder.
    pub fn scan_folder(&self, folder: PathBuf) -> Result<(), String> {
        self.send(IndexRequest::ScanFolder(folder))
    }

    /// Update the marks and keywords of one indexed photo after saving its sidecar.
    pub fn update_photo_sidecar(
        &self,
        path: PathBuf,
        marks: PhotoMarks,
        keywords: Vec<String>,
    ) -> Result<(), String> {
        self.send(IndexRequest::UpdatePhotoSidecar {
            path,
            marks,
            keywords,
        })
    }

    /// Re-read a photo's or virtual copy's `.rohdit` sidecar on disk and update its index row.
    pub fn refresh_photo_sidecar(&self, id: rohditor_sidecar::PhotoId) -> Result<(), String> {
        self.send(IndexRequest::RefreshPhotoSidecar(id))
    }

    /// Run a search query asynchronously.
    pub fn query(&self, request_id: u64, query: IndexQuery) -> Result<(), String> {
        self.send(IndexRequest::Query { request_id, query })
    }

    /// Reload distinct camera, lens, and keyword facets and stats.
    pub fn refresh_facets(&self) -> Result<(), String> {
        self.send(IndexRequest::RefreshFacets)
    }

    pub fn try_events(&self) -> impl Iterator<Item = IndexEvent> + '_ {
        self.events.try_iter()
    }

    fn send(&self, request: IndexRequest) -> Result<(), String> {
        self.requests
            .send(request)
            .map_err(|_| "the background index worker stopped unexpectedly".to_owned())
    }
}

impl Drop for IndexCoordinator {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        drop(self.requests.send(IndexRequest::Shutdown));
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished)
            && let Some(worker) = self.worker.take()
        {
            drop(worker.join());
        }
    }
}

fn index_worker_loop(
    requests: mpsc::Receiver<IndexRequest>,
    sink: EventSink<IndexEvent>,
    db_path: Option<PathBuf>,
    decoder: Arc<dyn RawDecoder>,
    cancel: &AtomicBool,
) {
    let mut index = match db_path {
        Some(path) => match CatalogIndex::open(&path) {
            Ok(index) => index,
            Err(error) => {
                sink.send(IndexEvent::Failed {
                    operation: "open",
                    reason: error.to_string(),
                });
                return;
            }
        },
        None => match CatalogIndex::open_in_memory() {
            Ok(index) => index,
            Err(error) => {
                sink.send(IndexEvent::Failed {
                    operation: "open",
                    reason: error.to_string(),
                });
                return;
            }
        },
    };

    let stats = index.stats().unwrap_or_default();
    let facets = index.facets().unwrap_or_default();
    sink.send(IndexEvent::Ready {
        needs_rebuild: index.needs_rebuild(),
        stats,
        facets,
    });

    while let Ok(request) = requests.recv() {
        match request {
            IndexRequest::ScanRoots(roots) => {
                sink.send(IndexEvent::ScanStarted { rebuild: false });
                let mut emit_progress = |progress| {
                    sink.send(IndexEvent::ScanProgress(progress));
                };
                match index.scan_roots(&roots, decoder.as_ref(), cancel, &mut emit_progress) {
                    Ok(report) => {
                        let stats = index.stats().unwrap_or_default();
                        let facets = index.facets().unwrap_or_default();
                        sink.send(IndexEvent::ScanFinished {
                            report,
                            stats,
                            facets,
                        });
                    }
                    // The coordinator is shutting down; nobody is waiting for a result.
                    Err(IndexError::Cancelled) => {}
                    Err(error) => sink.send(IndexEvent::Failed {
                        operation: "scan",
                        reason: error.to_string(),
                    }),
                }
            }
            IndexRequest::Rebuild(roots) => {
                sink.send(IndexEvent::ScanStarted { rebuild: true });
                let mut emit_progress = |progress| {
                    sink.send(IndexEvent::ScanProgress(progress));
                };
                match index.rebuild(&roots, decoder.as_ref(), cancel, &mut emit_progress) {
                    Ok(report) => {
                        let stats = index.stats().unwrap_or_default();
                        let facets = index.facets().unwrap_or_default();
                        sink.send(IndexEvent::ScanFinished {
                            report,
                            stats,
                            facets,
                        });
                    }
                    Err(IndexError::Cancelled) => {}
                    Err(error) => sink.send(IndexEvent::Failed {
                        operation: "rebuild",
                        reason: error.to_string(),
                    }),
                }
            }
            IndexRequest::ScanFolder(folder) => {
                match index.scan_folder(&folder, decoder.as_ref()) {
                    Ok(report) => {
                        if report.changed() {
                            let stats = index.stats().unwrap_or_default();
                            let facets = index.facets().unwrap_or_default();
                            sink.send(IndexEvent::IndexChanged { stats, facets });
                        }
                    }
                    Err(error) => sink.send(IndexEvent::Failed {
                        operation: "folder scan",
                        reason: error.to_string(),
                    }),
                }
            }
            IndexRequest::UpdatePhotoSidecar {
                path,
                marks,
                keywords,
            } => match index.update_photo_sidecar(&path, marks, &keywords) {
                Ok(true) => {
                    let stats = index.stats().unwrap_or_default();
                    let facets = index.facets().unwrap_or_default();
                    sink.send(IndexEvent::IndexChanged { stats, facets });
                }
                Ok(false) => {}
                Err(error) => sink.send(IndexEvent::Failed {
                    operation: "sidecar update",
                    reason: error.to_string(),
                }),
            },
            IndexRequest::RefreshPhotoSidecar(id) => match index.refresh_photo_sidecar_for(&id) {
                Ok(true) => {
                    let stats = index.stats().unwrap_or_default();
                    let facets = index.facets().unwrap_or_default();
                    sink.send(IndexEvent::IndexChanged { stats, facets });
                }
                Ok(false) => {}
                Err(error) => sink.send(IndexEvent::Failed {
                    operation: "sidecar refresh",
                    reason: error.to_string(),
                }),
            },
            IndexRequest::Query { request_id, query } => match index.query(&query) {
                Ok(photos) => sink.send(IndexEvent::QueryResult {
                    request_id,
                    query,
                    photos,
                }),
                Err(error) => sink.send(IndexEvent::Failed {
                    operation: "query",
                    reason: error.to_string(),
                }),
            },
            IndexRequest::RefreshFacets => {
                let stats = index.stats().unwrap_or_default();
                let facets = index.facets().unwrap_or_default();
                sink.send(IndexEvent::FacetsLoaded { stats, facets });
            }
            IndexRequest::Shutdown => break,
        }
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic payload".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use rohditor_image::Orientation;
    use rohditor_raw::{
        CaptureMetadata, CfaPattern, EncodedPreview, LevelPattern, PhotometricInterpretation,
        RawError, RawFileInfo, RawFrame, RawSession,
    };
    use rohditor_sidecar::marks::{ColorLabel, PickFlag};

    use super::*;
    use crate::index::IndexState;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("rohditor-engine-index-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct FixedDecoder;
    struct FixedSession;

    impl RawSession for FixedSession {
        fn probe(&mut self) -> Result<RawFileInfo, RawError> {
            Ok(RawFileInfo {
                format: "ARW".to_owned(),
                make: "Sony".to_owned(),
                model: "ILCE-7M4".to_owned(),
                clean_make: "Sony".to_owned(),
                clean_model: "ILCE-7M4".to_owned(),
                source_size_bytes: 16,
                source_identity: None,
                width: 100,
                height: 100,
                components_per_pixel: 1,
                source_bits_per_sample: Some(14),
                decoded_bits_per_sample: 14,
                compression: None,
                active_area: None,
                crop_area: None,
                photometric_interpretation: PhotometricInterpretation::Cfa {
                    pattern: CfaPattern {
                        name: "RGGB".to_owned(),
                        width: 2,
                        height: 2,
                    },
                },
                black_levels: LevelPattern {
                    values: vec![0.0; 4],
                    repeat_width: 2,
                    repeat_height: 2,
                    components_per_pixel: 1,
                },
                white_levels: vec![16383.0],
                as_shot_white_balance: [Some(1.0); 4],
                xyz_to_camera: [[1.0, 0.0, 0.0]; 4],
                color_matrices: Vec::new(),
                orientation: Orientation::Normal,
                capture: CaptureMetadata {
                    iso: Some(800),
                    captured_at: Some("2025:05:10 12:00:00".to_owned()),
                    lens_model: Some("FE 35mm F1.8".to_owned()),
                    ..CaptureMetadata::default()
                },
                embedded_preview: None,
                embedded_lens_correction: None,
                baseline_exposure: None,
            })
        }

        fn decode(&mut self) -> Result<RawFrame, RawError> {
            unreachable!("index never decodes")
        }

        fn embedded_preview(&mut self) -> Result<Option<EncodedPreview>, RawError> {
            unreachable!("index never extracts previews")
        }
    }

    impl RawDecoder for FixedDecoder {
        fn open(&self, _path: &Path) -> Result<Box<dyn RawSession>, RawError> {
            Ok(Box::new(FixedSession))
        }
    }

    fn wait_for_event(
        coordinator: &IndexCoordinator,
        mut matches: impl FnMut(&IndexEvent) -> bool,
    ) -> IndexEvent {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            for event in coordinator.try_events() {
                if matches(&event) {
                    return event;
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for index event");
    }

    #[test]
    fn worker_scans_updates_sidecar_and_answers_queries() {
        let dir = TestDir::new();
        let root = dir.0.join("photos");
        fs::create_dir_all(&root).expect("create root");
        let photo = root.join("shot.arw");
        fs::write(&photo, b"raw").expect("write raw");
        let db = dir.0.join("catalog.sqlite");

        let coordinator =
            IndexCoordinator::new_with_decoder(Arc::new(|| {}), Some(db), Arc::new(FixedDecoder))
                .expect("start worker");

        let mut state = IndexState::default();
        let ready = wait_for_event(&coordinator, |e| matches!(e, IndexEvent::Ready { .. }));
        state.apply_event(&ready);
        assert!(state.needs_rebuild);

        coordinator.scan_roots(vec![root]).expect("scan");
        let finished = wait_for_event(&coordinator, |e| {
            matches!(e, IndexEvent::ScanFinished { .. })
        });
        assert!(state.apply_event(&finished));
        assert_eq!(state.stats.photo_count, 1);
        assert_eq!(state.facets.cameras, vec!["Sony ILCE-7M4"]);

        coordinator
            .update_photo_sidecar(
                photo.clone(),
                PhotoMarks {
                    rating: 5,
                    label: Some(ColorLabel::Green),
                    flag: PickFlag::Picked,
                },
                vec!["Keeper".to_owned()],
            )
            .expect("update sidecar");
        let changed = wait_for_event(&coordinator, |e| {
            matches!(e, IndexEvent::IndexChanged { .. })
        });
        assert!(state.apply_event(&changed));
        assert_eq!(state.facets.keywords, vec!["Keeper"]);

        coordinator
            .query(
                42,
                IndexQuery {
                    min_rating: 5,
                    keyword: Some("keeper".to_owned()),
                    ..IndexQuery::default()
                },
            )
            .expect("query");
        let result = wait_for_event(&coordinator, |e| {
            matches!(e, IndexEvent::QueryResult { request_id: 42, .. })
        });
        match result {
            IndexEvent::QueryResult { photos, .. } => {
                assert_eq!(photos.len(), 1);
                assert_eq!(photos[0].path, photo);
            }
            _ => unreachable!(),
        }
    }
}
