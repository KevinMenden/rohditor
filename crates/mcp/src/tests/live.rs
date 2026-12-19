//! Tests for [`LiveHost`] against an in-memory [`OpenDocument`] and over [`SocketServer`].

use std::sync::{Arc, Mutex};

use rohditor_edit::EditRecipe;
use rohditor_engine::open_document::OpenDocument;
use rohditor_engine::persistence::load_recipe;
use rohditor_engine::pipeline::session_pipeline;
use rohditor_engine::presets::{PackListing, Preset, PresetStore};
use rohditor_raw::RawDecoder as _;

use super::*;
use crate::{
    HistoryOutcome, ListedPreset, LiveApp, LiveAppState, LiveApplyOutcome, LiveDocumentSnapshot,
    LiveHost, PhotoEdits, PresetListing, SocketServer,
};

struct TestLiveApp {
    state: Mutex<LiveAppState>,
    document: Mutex<Option<OpenDocument>>,
    sidecars_notified: Mutex<Vec<PathBuf>>,
    config_dir: PathBuf,
}

impl TestLiveApp {
    fn new(shoot: &Shoot) -> Self {
        let active = shoot.root.join("a.ARW");
        let decoder = FixtureDecoder;
        let frame = Arc::new(decoder.decode(&active).unwrap());
        let saved = load_recipe(&active).unwrap().unwrap_or_default();
        let mut doc = OpenDocument::opening(1, active.clone(), saved, None);
        doc.info = Some(frame.info.clone());
        doc.frame = Some(frame);

        let state = LiveAppState {
            current_folder: Some(shoot.root.clone()),
            library_roots: vec![shoot.root.clone()],
            open_tabs: vec![active.clone()],
            active_photo: Some(active.clone()),
            selection: vec![active, shoot.root.join("b.ARW")],
        };
        Self {
            state: Mutex::new(state),
            document: Mutex::new(Some(doc)),
            sidecars_notified: Mutex::new(Vec::new()),
            config_dir: shoot.root.join(".config"),
        }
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
                path: doc.path.clone(),
                revision: doc.edits.revision(),
                recipe: doc.edits.recipe().clone(),
                defaults,
                has_edits,
                info: doc.info.clone(),
                frame: doc.frame.clone(),
            }
        }))
    }

    fn apply_recipe(
        &self,
        path: &Path,
        expected_revision: u64,
        recipe: EditRecipe,
        label: &str,
    ) -> Result<LiveApplyOutcome, HostError> {
        let mut guard = self.document.lock().unwrap();
        let Some(doc) = guard.as_mut() else {
            return Ok(LiveApplyOutcome::NotOpen);
        };
        if doc.path != path {
            return Ok(LiveApplyOutcome::NotOpen);
        }
        if doc.edits.revision() != expected_revision {
            return Ok(LiveApplyOutcome::RevisionConflict);
        }
        let changed = doc.edits.set_discrete_labelled(recipe, label);
        let defaults = doc.default_recipe();
        let has_edits = doc.is_dirty() || doc.edits.recipe() != &defaults;
        let edits = Box::new(PhotoEdits {
            path: doc.path.clone(),
            saved: has_edits.then(|| doc.edits.recipe().clone()),
            defaults,
        });
        Ok(LiveApplyOutcome::Applied { changed, edits })
    }

    fn undo(&self, photo: Option<&Path>) -> Result<HistoryOutcome, HostError> {
        let mut guard = self.document.lock().unwrap();
        let Some(doc) = guard.as_mut() else {
            return Err(HostError::Unsupported("no open photo"));
        };
        if let Some(requested) = photo
            && requested != doc.path
        {
            return Err(HostError::Unsupported("not the active photo"));
        }
        let label = doc.edits.undo_label().map(str::to_owned);
        let changed = doc.edits.undo();
        Ok(HistoryOutcome {
            path: doc.path.display().to_string(),
            changed,
            label: changed.then_some(label).flatten(),
            can_undo: doc.edits.can_undo(),
            can_redo: doc.edits.can_redo(),
        })
    }

    fn redo(&self, photo: Option<&Path>) -> Result<HistoryOutcome, HostError> {
        let mut guard = self.document.lock().unwrap();
        let Some(doc) = guard.as_mut() else {
            return Err(HostError::Unsupported("no open photo"));
        };
        if let Some(requested) = photo
            && requested != doc.path
        {
            return Err(HostError::Unsupported("not the active photo"));
        }
        let label = doc.edits.redo_label().map(str::to_owned);
        let changed = doc.edits.redo();
        Ok(HistoryOutcome {
            path: doc.path.display().to_string(),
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

    fn notify_sidecar_saved(&self, path: &Path) {
        self.sidecars_notified.lock().unwrap().push(path.to_owned());
    }
}

fn live_host(shoot: &Shoot) -> (Arc<TestLiveApp>, Arc<LiveHost>) {
    let app = Arc::new(TestLiveApp::new(shoot));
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
    let sidecar_before = load_recipe(&active_path).unwrap();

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
        load_recipe(&active_path).unwrap(),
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
    let saved_other = load_recipe(&other_path).unwrap().unwrap();
    assert!((saved_other.light.contrast - 0.25).abs() < 1e-3);
    assert_eq!(
        app.sidecars_notified.lock().unwrap().as_slice(),
        &[other_path]
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn socket_server_serves_mcp_over_unix_socket_with_user_only_permissions() {
    use std::os::unix::fs::PermissionsExt as _;

    let shoot = Shoot::new();
    let (_app, host) = live_host(&shoot);
    let socket_dir = tempfile::tempdir().unwrap();
    let socket_path = socket_dir.path().join("mcp.sock");

    let server = SocketServer::start(socket_path.clone(), host).unwrap();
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
