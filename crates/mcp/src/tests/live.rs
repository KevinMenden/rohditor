//! Tests for [`LiveHost`] against an in-memory [`OpenDocument`] and over [`crate::SocketServer`].

use std::sync::{Arc, Mutex};

use rohditor_edit::EditRecipe;
use rohditor_engine::models::{ActiveDemosaicModel, ModelListing};
use rohditor_engine::open_document::OpenDocument;
use rohditor_engine::pipeline::session_pipeline;
use rohditor_engine::presets::{PackListing, Preset, PresetStore};
use rohditor_engine::settings::AppSettings;
use rohditor_engine::style_skills::{StyleSkill, StyleSkills};
use rohditor_raw::RawDecoder as _;
use rohditor_sidecar::{PhotoId, load_recipe};

use super::*;
use crate::{
    HistoryOutcome, ListedPreset, LiveApp, LiveAppState, LiveApplyOutcome, LiveDocumentSnapshot,
    LiveHost, PhotoEdits, PresetListing, is_agent_step, photo_path,
};

pub(super) struct TestLiveApp {
    state: Mutex<LiveAppState>,
    document: Mutex<Option<OpenDocument>>,
    sidecars_notified: Mutex<Vec<PhotoId>>,
    config_dir: PathBuf,
    packed_styles: Mutex<Vec<StyleSkill>>,
    /// How many more `apply_recipe` calls report a `RevisionConflict` before one succeeds.
    conflicts_to_report: Mutex<usize>,
    /// Makes `apply_recipe` report `NotOpen`, as if the user closed the photo mid-call.
    report_not_open: Mutex<bool>,
}

impl TestLiveApp {
    /// The app with `active` open.
    fn new(shoot: &Shoot, active: PhotoId) -> Self {
        let decoder = FixtureDecoder;
        let frame = Arc::new(decoder.decode(active.path()).unwrap());
        let saved = load_recipe(&active).unwrap().unwrap_or_default();
        let mut doc =
            OpenDocument::opening(1, active.path.clone(), saved, None).with_copy(active.copy());
        doc.info = Some(frame.info.clone());
        doc.frame = Some(frame);

        let state = LiveAppState {
            current_folder: Some(shoot.root.clone()),
            library_roots: vec![shoot.root.clone()],
            open_tabs: vec![active.clone()],
            active_photo: Some(active.clone()),
            selection: vec![active, PhotoId::original(shoot.root.join("b.ARW"))],
        };
        Self {
            state: Mutex::new(state),
            document: Mutex::new(Some(doc)),
            sidecars_notified: Mutex::new(Vec::new()),
            config_dir: shoot.root.join(".config"),
            packed_styles: Mutex::default(),
            conflicts_to_report: Mutex::new(0),
            report_not_open: Mutex::new(false),
        }
    }
}

impl TestLiveApp {
    /// The exposure of the open document, with unsaved edits.
    pub(super) fn open_exposure(&self) -> f32 {
        let document = self.document.lock().unwrap();
        document.as_ref().unwrap().edits.recipe().light.exposure_ev
    }

    /// The photos whose sidecars the host said it wrote.
    pub(super) fn notified(&self) -> Vec<PhotoId> {
        self.sidecars_notified.lock().unwrap().clone()
    }
}

impl LiveApp for TestLiveApp {
    fn state(&self) -> Result<LiveAppState, HostError> {
        Ok(self.state.lock().unwrap().clone())
    }

    fn active_document(&self) -> Result<Option<LiveDocumentSnapshot>, HostError> {
        let guard = self.document.lock().unwrap();
        Ok(guard.as_ref().map(|doc| {
            let defaults = doc.default_recipe();
            let has_edits = doc.is_dirty() || doc.edits.recipe() != &defaults;
            LiveDocumentSnapshot {
                id: doc.photo_id(),
                revision: doc.edits.revision(),
                recipe: doc.edits.recipe().clone(),
                defaults,
                has_edits,
                info: doc.info.clone(),
                read_only: doc.read_only,
                frame: doc.frame.clone(),
            }
        }))
    }

    fn apply_recipe(
        &self,
        photo: &PhotoId,
        expected_revision: u64,
        recipe: EditRecipe,
        label: &str,
    ) -> Result<LiveApplyOutcome, HostError> {
        if *self.report_not_open.lock().unwrap() {
            return Ok(LiveApplyOutcome::NotOpen);
        }
        {
            let mut conflicts = self.conflicts_to_report.lock().unwrap();
            if *conflicts > 0 {
                *conflicts -= 1;
                return Ok(LiveApplyOutcome::RevisionConflict);
            }
        }
        let mut guard = self.document.lock().unwrap();
        let Some(doc) = guard.as_mut() else {
            return Ok(LiveApplyOutcome::NotOpen);
        };
        if doc.photo_id() != *photo {
            return Ok(LiveApplyOutcome::NotOpen);
        }
        if doc.edits.revision() != expected_revision {
            return Ok(LiveApplyOutcome::RevisionConflict);
        }
        let changed = doc.edits.set_discrete_labelled(recipe, label);
        let defaults = doc.default_recipe();
        let has_edits = doc.is_dirty() || doc.edits.recipe() != &defaults;
        let edits = Box::new(PhotoEdits {
            id: doc.photo_id(),
            saved: has_edits.then(|| doc.edits.recipe().clone()),
            defaults,
        });
        Ok(LiveApplyOutcome::Applied { changed, edits })
    }

    fn undo(&self, photo: Option<&PhotoId>) -> Result<HistoryOutcome, HostError> {
        let mut guard = self.document.lock().unwrap();
        let Some(doc) = guard.as_mut() else {
            return Err(HostError::Unsupported("no open photo"));
        };
        if let Some(requested) = photo
            && *requested != doc.photo_id()
        {
            return Err(HostError::Unsupported("not the active photo"));
        }
        let label = doc.edits.undo_label().map(str::to_owned);
        if !is_agent_step(label.as_deref()) {
            return Ok(HistoryOutcome {
                path: photo_path(&doc.photo_id()).display().to_string(),
                changed: false,
                label: None,
                can_undo: doc.edits.can_undo(),
                can_redo: doc.edits.can_redo(),
            });
        }
        let changed = doc.edits.undo();
        Ok(HistoryOutcome {
            path: photo_path(&doc.photo_id()).display().to_string(),
            changed,
            label: changed.then_some(label).flatten(),
            can_undo: doc.edits.can_undo(),
            can_redo: doc.edits.can_redo(),
        })
    }

    fn redo(&self, photo: Option<&PhotoId>) -> Result<HistoryOutcome, HostError> {
        let mut guard = self.document.lock().unwrap();
        let Some(doc) = guard.as_mut() else {
            return Err(HostError::Unsupported("no open photo"));
        };
        if let Some(requested) = photo
            && *requested != doc.photo_id()
        {
            return Err(HostError::Unsupported("not the active photo"));
        }
        let label = doc.edits.redo_label().map(str::to_owned);
        if !is_agent_step(label.as_deref()) {
            return Ok(HistoryOutcome {
                path: photo_path(&doc.photo_id()).display().to_string(),
                changed: false,
                label: None,
                can_undo: doc.edits.can_undo(),
                can_redo: doc.edits.can_redo(),
            });
        }
        let changed = doc.edits.redo();
        Ok(HistoryOutcome {
            path: photo_path(&doc.photo_id()).display().to_string(),
            changed,
            label: changed.then_some(label).flatten(),
            can_undo: doc.edits.can_undo(),
            can_redo: doc.edits.can_redo(),
        })
    }

    fn presets(&self) -> Result<PresetListing, HostError> {
        let store = PresetStore::load(Some(&self.config_dir));
        let packs = PackListing::default();
        Ok(PresetListing {
            presets: store
                .presets()
                .iter()
                .map(|preset| ListedPreset {
                    id: preset.name().to_owned(),
                    preset: preset.clone(),
                    plugin: None,
                })
                .collect(),
            warnings: [store.warnings(), &packs.warnings].concat(),
        })
    }

    fn save_preset(&self, preset: Preset) -> Result<(), HostError> {
        let name = preset.name().to_owned();
        PresetStore::load(Some(&self.config_dir))
            .save(preset)
            .map_err(|error| HostError::PresetNotSaved {
                name,
                reason: error.to_string(),
            })
    }

    fn packed_style_skills(&self) -> Result<Vec<StyleSkill>, HostError> {
        Ok(self.packed_styles.lock().unwrap().clone())
    }

    fn notify_sidecar_saved(&self, photo: &PhotoId) {
        self.sidecars_notified.lock().unwrap().push(photo.clone());
    }
}

pub(super) fn live_host(shoot: &Shoot) -> (Arc<TestLiveApp>, Arc<LiveHost>) {
    live_host_showing(shoot, PhotoId::original(shoot.root.join("a.ARW")))
}

/// Like [`live_host`], with `active` as the open photo.
pub(super) fn live_host_showing(
    shoot: &Shoot,
    active: PhotoId,
) -> (Arc<TestLiveApp>, Arc<LiveHost>) {
    let app = Arc::new(TestLiveApp::new(shoot, active));
    let host = Arc::new(LiveHost::new(
        Arc::clone(&app) as Arc<dyn LiveApp>,
        Arc::new(FixtureDecoder),
        session_pipeline(None),
    ));
    (app, host)
}

#[tokio::test(flavor = "multi_thread")]
async fn live_host_exposes_history_tools_and_selection_in_list_photos() {
    let shoot = Shoot::new();
    let (_app, host) = live_host(&shoot);
    let client = connect(host).await;

    let tools = client.list_all_tools().await.unwrap();
    let names: Vec<_> = tools.iter().map(|t| t.name.as_ref()).collect();
    assert!(names.contains(&"undo"), "{names:?}");
    assert!(names.contains(&"redo"), "{names:?}");

    let listed = structured(call(&client, "list_photos", json!({})).await);
    assert_eq!(
        listed["active"],
        shoot.root.join("a.ARW").display().to_string()
    );
    assert_eq!(
        listed["selection"],
        json!([
            shoot.root.join("a.ARW").display().to_string(),
            shoot.root.join("b.ARW").display().to_string(),
        ])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn live_edits_update_open_document_with_undo_labels_without_writing_sidecar() {
    let shoot = Shoot::new();
    let (app, host) = live_host(&shoot);
    let client = connect(host).await;
    let active_path = shoot.root.join("a.ARW");
    let sidecar_before = load_recipe(&PhotoId::original(&active_path)).unwrap();

    // Edit the open photo: updates in-memory document, sets undo label, does NOT write sidecar.
    let res = structured(
        call(
            &client,
            "set_parameters",
            json!({
                "paths": [active_path.display().to_string()],
                "parameters": { "light.exposure": 1.25 }
            }),
        )
        .await,
    );
    assert_eq!(res["photos"][0]["changed"], true);
    assert_eq!(
        load_recipe(&PhotoId::original(&active_path)).unwrap(),
        sidecar_before,
        "live edit must not bypass the app to write the sidecar"
    );

    {
        let doc = app.document.lock().unwrap();
        let doc = doc.as_ref().unwrap();
        assert!((doc.edits.recipe().light.exposure_ev - 1.25).abs() < 1e-4);
        assert_eq!(doc.edits.undo_label(), Some("Agent: set exposure"));
    }

    // get_edits and render_preview see the live unsaved edits.
    let edits = structured(
        call(
            &client,
            "get_edits",
            json!({ "path": active_path.display().to_string() }),
        )
        .await,
    );
    let exposure = edits["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "light.exposure")
        .unwrap()["value"]
        .as_f64()
        .unwrap();
    assert!((exposure - 1.25).abs() < 1e-3);

    let preview = call(
        &client,
        "render_preview",
        json!({ "path": active_path.display().to_string(), "max_long_edge": 128 }),
    )
    .await;
    assert_ne!(preview.is_error, Some(true));

    // Undo and redo tools step the document's history.
    let undone = structured(call(&client, "undo", json!({})).await);
    assert_eq!(undone["changed"], true);
    assert_eq!(undone["label"], "Agent: set exposure");
    assert_eq!(undone["can_undo"], false);
    assert_eq!(undone["can_redo"], true);

    let redone = structured(call(&client, "redo", json!({})).await);
    assert_eq!(redone["changed"], true);
    assert_eq!(redone["label"], "Agent: set exposure");
    assert_eq!(redone["can_undo"], true);
    assert_eq!(redone["can_redo"], false);

    // Editing a non-open photo writes its sidecar on disk and notifies the app.
    let other_path = shoot.root.join("b.ARW");
    let res = structured(
        call(
            &client,
            "set_parameters",
            json!({
                "paths": [other_path.display().to_string()],
                "parameters": { "light.contrast": 0.25 }
            }),
        )
        .await,
    );
    assert_eq!(res["photos"][0]["changed"], true);
    assert_eq!(res["photos"][0]["values"]["light.contrast"], 0.25);
    let saved_other = load_recipe(&PhotoId::original(&other_path))
        .unwrap()
        .unwrap();
    assert!((saved_other.light.contrast - 0.25).abs() < 1e-3);
    assert_eq!(
        app.sidecars_notified.lock().unwrap().as_slice(),
        &[PhotoId::original(other_path)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn live_history_leaves_non_agent_steps_untouched() {
    let shoot = Shoot::new();
    let (app, host) = live_host(&shoot);
    let client = connect(host).await;

    {
        let mut guard = app.document.lock().unwrap();
        let doc = guard.as_mut().unwrap();
        let mut recipe = doc.edits.recipe().clone();
        recipe.light.exposure_ev += 0.5;
        assert!(doc.edits.set_discrete_labelled(recipe, "Exposure"));
    }
    let revision = app
        .document
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .edits
        .revision();

    let undone = structured(call(&client, "undo", json!({})).await);
    assert_eq!(undone["changed"], false);
    assert!(undone["label"].is_null(), "{undone}");
    assert_eq!(undone["can_undo"], true);
    assert_eq!(undone["can_redo"], false);
    {
        let guard = app.document.lock().unwrap();
        let doc = guard.as_ref().unwrap();
        assert_eq!(doc.edits.revision(), revision);
        assert_eq!(doc.edits.undo_label(), Some("Exposure"));
        assert!((doc.edits.recipe().light.exposure_ev - 1.5).abs() < 1e-4);
    }

    // Put the non-agent step on the redo stack directly; the redo tool must leave it there too.
    {
        let mut guard = app.document.lock().unwrap();
        let doc = guard.as_mut().unwrap();
        assert!(doc.edits.undo());
        assert_eq!(doc.edits.redo_label(), Some("Exposure"));
    }
    let revision = app
        .document
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .edits
        .revision();

    let redone = structured(call(&client, "redo", json!({})).await);
    assert_eq!(redone["changed"], false);
    assert!(redone["label"].is_null(), "{redone}");
    assert_eq!(redone["can_undo"], false);
    assert_eq!(redone["can_redo"], true);
    let guard = app.document.lock().unwrap();
    let doc = guard.as_ref().unwrap();
    assert_eq!(doc.edits.revision(), revision);
    assert_eq!(doc.edits.redo_label(), Some("Exposure"));
    assert!((doc.edits.recipe().light.exposure_ev - 1.0).abs() < 1e-4);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn socket_server_serves_mcp_over_unix_socket_with_user_only_permissions() {
    use std::os::unix::fs::PermissionsExt as _;

    let shoot = Shoot::new();
    let (_app, host) = live_host(&shoot);
    let socket_dir = tempfile::tempdir().unwrap();
    let socket_path = socket_dir.path().join("mcp.sock");

    let server = crate::SocketServer::start(socket_path.clone(), host).unwrap();
    let mode = fs::metadata(&socket_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let stream = tokio::net::UnixStream::connect(&socket_path).await.unwrap();
    let client = ().serve(stream).await.unwrap();
    let listed = structured(call(&client, "list_photos", json!({})).await);
    assert_eq!(
        listed["active"],
        shoot.root.join("a.ARW").display().to_string()
    );

    drop(client);
    drop(server);
    assert!(
        !socket_path.exists(),
        "socket file should be removed on drop"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn socket_server_drop_does_not_wait_for_blocked_handler() {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    struct BlockingApp {
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl LiveApp for BlockingApp {
        fn state(&self) -> Result<LiveAppState, HostError> {
            let _ = self.entered.send(());
            let _ = self.release.lock().unwrap().recv();
            Err(HostError::Unsupported("closing"))
        }
        fn active_document(&self) -> Result<Option<LiveDocumentSnapshot>, HostError> {
            Ok(None)
        }
        fn apply_recipe(
            &self,
            _: &PhotoId,
            _: u64,
            _: EditRecipe,
            _: &str,
        ) -> Result<LiveApplyOutcome, HostError> {
            Ok(LiveApplyOutcome::NotOpen)
        }
        fn undo(&self, _: Option<&PhotoId>) -> Result<HistoryOutcome, HostError> {
            Err(HostError::Unsupported("unused"))
        }
        fn redo(&self, _: Option<&PhotoId>) -> Result<HistoryOutcome, HostError> {
            Err(HostError::Unsupported("unused"))
        }
        fn presets(&self) -> Result<PresetListing, HostError> {
            Ok(PresetListing::default())
        }
        fn save_preset(&self, _: Preset) -> Result<(), HostError> {
            Ok(())
        }
        fn packed_style_skills(&self) -> Result<Vec<StyleSkill>, HostError> {
            Ok(Vec::new())
        }
        fn notify_sidecar_saved(&self, _: &PhotoId) {}
    }

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let app = Arc::new(BlockingApp {
        entered: entered_tx,
        release: Mutex::new(release_rx),
    });
    let host = Arc::new(LiveHost::new(
        app,
        Arc::new(FixtureDecoder),
        session_pipeline(None),
    ));
    let socket_dir = tempfile::tempdir().unwrap();
    let socket_path = socket_dir.path().join("mcp.sock");
    let server = crate::SocketServer::start(socket_path.clone(), host).unwrap();

    let stream = tokio::net::UnixStream::connect(&socket_path).await.unwrap();
    let client = ().serve(stream).await.unwrap();
    let call_task = tokio::spawn(async move {
        let _ = call(&client, "list_photos", json!({})).await;
    });

    // Wait until the handler is blocked inside `state()`, then drop the server without releasing.
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let start = Instant::now();
    drop(server);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "SocketServer::drop blocked on in-flight handler"
    );
    assert!(!socket_path.exists());

    // Now unblock the handler so the spawned client task finishes cleanly.
    let _ = release_tx.send(());
    let _ = call_task.await;
}

#[cfg(unix)]
#[test]
fn forward_stdio_to_missing_socket_reports_not_running() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("does-not-exist.sock");
    assert_eq!(
        crate::forward_stdio_to_socket(&missing).unwrap(),
        crate::ForwardOutcome::NotRunning
    );
}

/// Sets one parameter on `path` through the server and returns the tool result.
async fn set_exposure(
    client: &RunningService<RoleClient, ()>,
    path: &Path,
    ev: f64,
) -> CallToolResult {
    call(
        client,
        "set_parameters",
        json!({
            "paths": [path.display().to_string()],
            "parameters": { "light.exposure": ev }
        }),
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_open_photo_with_a_newer_versions_edit_is_not_copied_from() {
    let shoot = Shoot::new();
    let (app, host) = live_host(&shoot);
    let active = shoot.root.join("a.ARW");
    let photo = PhotoId::original(&active);
    let sidecar = rohditor_sidecar::save_recipe(&photo, &EditRecipe::default()).unwrap();
    let ours = std::fs::read_to_string(&sidecar).unwrap();
    let newer = ours.replacen("\"format_version\": ", "\"format_version\": 9", 1);
    std::fs::write(&sidecar, newer).unwrap();
    let mut document = app.document.lock().unwrap();
    document.as_mut().unwrap().mark_read_only();
    drop(document);

    let cancel = rohditor_core::CancellationToken::new();
    assert!(host.edits(&active, &cancel).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn live_edit_retries_after_revision_conflicts() {
    let shoot = Shoot::new();
    let (app, host) = live_host(&shoot);
    let client = connect(host).await;
    let active_path = shoot.root.join("a.ARW");

    // Fewer conflicts than the retry limit: the edit still lands as one undo step.
    *app.conflicts_to_report.lock().unwrap() = 2;
    let result = set_exposure(&client, &active_path, 0.5).await;
    assert_ne!(result.is_error, Some(true));
    let doc = app.document.lock().unwrap();
    let doc = doc.as_ref().unwrap();
    assert!((doc.edits.recipe().light.exposure_ev - 0.5).abs() < 1e-4);
}

#[tokio::test(flavor = "multi_thread")]
async fn live_edit_fails_cleanly_when_every_retry_conflicts() {
    let shoot = Shoot::new();
    let (app, host) = live_host(&shoot);
    let client = connect(host).await;
    let active_path = shoot.root.join("a.ARW");

    let before = app
        .document
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .edits
        .recipe()
        .clone();
    *app.conflicts_to_report.lock().unwrap() = usize::MAX;
    let result = set_exposure(&client, &active_path, 0.5).await;
    let reply = structured(result);
    let error = reply["photos"][0]["error"].as_str().unwrap();
    assert!(error.contains("changed concurrently"), "{error}");
    let doc = app.document.lock().unwrap();
    let doc = doc.as_ref().unwrap();
    assert_eq!(
        doc.edits.recipe(),
        &before,
        "a failed edit must leave the document untouched"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn live_edit_falls_back_to_sidecar_when_photo_closes_mid_call() {
    let shoot = Shoot::new();
    let (app, host) = live_host(&shoot);
    let client = connect(host).await;
    let active_path = shoot.root.join("a.ARW");

    *app.report_not_open.lock().unwrap() = true;
    let result = set_exposure(&client, &active_path, 0.75).await;
    assert_ne!(result.is_error, Some(true));
    let saved = load_recipe(&PhotoId::original(&active_path))
        .unwrap()
        .unwrap();
    assert!((saved.light.exposure_ev - 0.75).abs() < 1e-4);
    assert_eq!(
        app.sidecars_notified.lock().unwrap().as_slice(),
        &[PhotoId::original(active_path)]
    );
}

/// A one-shot client sends its request and closes stdin; the answer must still arrive.
#[tokio::test(flavor = "multi_thread")]
async fn forwarding_delivers_the_response_after_stdin_closes() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let (client_side, mut app_side) = tokio::io::duplex(64);
    let app = tokio::spawn(async move {
        // Answer only once the client has half-closed its side, like a request/response server.
        let mut request = Vec::new();
        app_side.read_to_end(&mut request).await.unwrap();
        assert_eq!(request, b"request");
        app_side.write_all(b"response").await.unwrap();
    });

    let mut stdout = Vec::new();
    crate::socket::forward_streams(client_side, &b"request"[..], &mut stdout)
        .await
        .unwrap();
    app.await.unwrap();
    assert_eq!(stdout, b"response");
}

/// When the app closes first, forwarding returns even though stdin never ends.
#[tokio::test(flavor = "multi_thread")]
async fn forwarding_stops_when_the_app_closes_first() {
    let (client_side, app_side) = tokio::io::duplex(64);
    drop(app_side);
    let (_stdin_writer, stdin) = tokio::io::duplex(64);

    let mut stdout = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        crate::socket::forward_streams(client_side, stdin, &mut stdout),
    )
    .await
    .expect("forwarding must not wait for stdin")
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mask_added_to_the_open_photo_is_one_undo_step() {
    let shoot = Shoot::new();
    let app = Arc::new(TestLiveApp::new(
        &shoot,
        PhotoId::original(shoot.root.join("a.ARW")),
    ));
    let host = LiveHost::new(
        Arc::clone(&app) as Arc<dyn LiveApp>,
        Arc::new(FixtureDecoder),
        session_pipeline(None),
    )
    .with_mask_models(Arc::new(super::masks::StubMasks::default()));
    let client = connect(Arc::new(host)).await;
    let active_path = shoot.root.join("a.ARW");
    let sidecar_before = load_recipe(&PhotoId::original(&active_path)).unwrap();

    let added = structured(
        call(
            &client,
            "add_mask",
            json!({"path": active_path.display().to_string(), "kind": "sky"}),
        )
        .await,
    );
    let layer = added["layer"].as_u64().unwrap();
    {
        let doc = app.document.lock().unwrap();
        let doc = doc.as_ref().unwrap();
        assert_eq!(doc.edits.recipe().local.layers.len(), 1);
        assert_eq!(doc.edits.undo_label(), Some("Agent: add sky mask"));
    }
    assert_eq!(
        load_recipe(&PhotoId::original(&active_path)).unwrap(),
        sidecar_before
    );

    // The overlay renders from the open document's unsaved recipe.
    let tinted = call(
        &client,
        "render_preview",
        json!({"path": active_path.display().to_string(), "mask_layer": layer}),
    )
    .await;
    assert_ne!(tinted.is_error, Some(true), "{tinted:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn neural_demosaic_and_masks_work_with_shared_render_options() {
    use rohditor_core::RenderOptions;
    use rohditor_demosaic::DemosaicAlgorithm;
    use rohditor_neural::{ModelId, NeuralDemosaicer, NeuralError, TileRunner, TileTensor, Tiling};

    struct Flat;
    impl TileRunner for Flat {
        fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
            let (h, w) = (2 * input.height(), 2 * input.width());
            TileTensor::new(3, h, w, vec![0.25; 3 * h * w])
        }
    }

    let shoot = Shoot::new();
    let app = Arc::new(TestLiveApp::new(
        &shoot,
        PhotoId::original(shoot.root.join("a.ARW")),
    ));
    let render_options = Arc::new(Mutex::new(RenderOptions::default()));
    let demosaic_model = ActiveDemosaicModel::from(Some(Arc::new(
        NeuralDemosaicer::new(
            Box::new(Flat),
            ModelId {
                contract_version: 1,
                sha256: [3; 32],
            },
        )
        .with_tiling(Tiling::new(16, 16).unwrap()),
    )));
    let host = LiveHost::new(
        Arc::clone(&app) as Arc<dyn LiveApp>,
        Arc::new(FixtureDecoder),
        session_pipeline(None),
    )
    .with_demosaic_model(demosaic_model.clone())
    .with_shared_render_options(Arc::clone(&render_options))
    .with_mask_models(Arc::new(super::masks::StubMasks::default()));
    let client = connect(Arc::new(host)).await;
    let active_path = shoot.root.join("a.ARW");

    // Switch demosaic to neural after the host has already started.
    render_options.lock().unwrap().demosaic = DemosaicAlgorithm::Neural;

    let preview = call(
        &client,
        "render_preview",
        json!({"path": active_path.display().to_string()}),
    )
    .await;
    assert_ne!(preview.is_error, Some(true), "{preview:?}");

    let added = call(
        &client,
        "add_mask",
        json!({"path": active_path.display().to_string(), "kind": "sky"}),
    )
    .await;
    assert_ne!(added.is_error, Some(true), "{added:?}");
    let layer = structured(added)["layer"].as_u64().unwrap();

    let tinted = call(
        &client,
        "render_preview",
        json!({"path": active_path.display().to_string(), "mask_layer": layer}),
    )
    .await;
    assert_ne!(tinted.is_error, Some(true), "{tinted:?}");

    // Once the user has removed the model, the next call develops the photo without it.
    assert!(demosaic_model.choose(&ModelListing::default(), &AppSettings::default(), false));
    let removed = call(
        &client,
        "render_preview",
        json!({"path": active_path.display().to_string()}),
    )
    .await;
    assert_ne!(removed.is_error, Some(true), "{removed:?}");
    assert_ne!(removed.content, preview.content);

    // Without the neural model loaded, the photo is developed with the fallback.
    let without_neural = LiveHost::new(
        app as Arc<dyn LiveApp>,
        Arc::new(FixtureDecoder),
        session_pipeline(None),
    )
    .with_render_options(RenderOptions {
        demosaic: DemosaicAlgorithm::Neural,
        ..RenderOptions::default()
    });
    let fallback = connect(Arc::new(without_neural)).await;
    let shown = call(
        &fallback,
        "render_preview",
        json!({"path": active_path.display().to_string()}),
    )
    .await;
    assert_ne!(shown.is_error, Some(true), "{shown:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_style_skill_is_made_from_the_open_photos_unsaved_edits_and_listed_beside_packed_ones() {
    let shoot = Shoot::new();
    let app = Arc::new(TestLiveApp::new(
        &shoot,
        PhotoId::original(shoot.root.join("a.ARW")),
    ));
    let host = LiveHost::new(
        Arc::clone(&app) as Arc<dyn LiveApp>,
        Arc::new(FixtureDecoder),
        session_pipeline(None),
    )
    .with_config_directory(Some(app.config_dir.clone()));
    let client = connect(Arc::new(host)).await;
    let path = shoot.root.join("a.ARW");
    structured(set_exposure(&client, &path, 0.4).await);

    let arguments = json!({
        "name": "mine", "description": "A look", "instructions": "Keep white balance.",
        "paths": [path.display().to_string()], "sections": ["tone"],
    });
    structured(call(&client, "save_style_skill", arguments).await);
    let own = StyleSkills::load(Some(&app.config_dir));
    let applied = own
        .find("mine")
        .unwrap()
        .preset
        .apply(&EditRecipe::default(), &Default::default());
    assert_eq!(applied.light.exposure_ev, 0.4);

    // A plugin's pack is enabled while the server runs.
    let mut packed = own.skills[0].clone();
    packed.name = "packed".to_owned();
    packed.plugin = Some("Film looks".to_owned());
    *app.packed_styles.lock().unwrap() = vec![packed];
    let list = structured(call(&client, "list_style_skills", json!({})).await);
    let listed: Vec<_> = (list["styles"].as_array().unwrap().iter())
        .map(|style| (style["name"].as_str().unwrap(), style["plugin"].as_str()))
        .collect();
    assert_eq!(listed, [("mine", None), ("packed", Some("Film looks"))]);
}
