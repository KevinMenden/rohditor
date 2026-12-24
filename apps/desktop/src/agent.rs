//! Live MCP bridge: connects the background [`SocketServer`] to GPUI's [`Session`] and [`Library`].

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use gpui::{App, Context, Entity, Task};
use rohditor_core::RenderOptions;
use rohditor_edit::EditRecipe;
use rohditor_engine::WakeFn;
use rohditor_engine::pipeline::session_pipeline;
use rohditor_engine::presets::Preset;
use rohditor_engine::style_skills::StyleSkill;
use rohditor_mcp::{
    HistoryOutcome, HostError, LiveApp, LiveAppState, LiveApplyOutcome, LiveDocumentSnapshot,
    LiveHost, PresetListing, SocketServer,
};
use rohditor_raw::RawlerDecoder;

use crate::library::Library;
use crate::session::Session;
use crate::wake;
use crate::workspace::Workspace;

/// How long a tool call waits for the main thread before failing, so a stalled UI (a modal, long
/// synchronous work) cannot park the call's thread forever. A request that is answered after
/// the timeout is still carried out by the app; only its reply is dropped.
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

enum AgentRequest {
    State(mpsc::SyncSender<LiveAppState>),
    ActiveDocument(mpsc::SyncSender<Option<LiveDocumentSnapshot>>),
    ApplyRecipe {
        path: PathBuf,
        expected_revision: u64,
        recipe: EditRecipe,
        label: String,
        reply: mpsc::SyncSender<LiveApplyOutcome>,
    },
    Undo {
        path: Option<PathBuf>,
        reply: mpsc::SyncSender<Result<HistoryOutcome, HostError>>,
    },
    Redo {
        path: Option<PathBuf>,
        reply: mpsc::SyncSender<Result<HistoryOutcome, HostError>>,
    },
    Presets(mpsc::SyncSender<PresetListing>),
    SavePreset {
        preset: Preset,
        reply: mpsc::SyncSender<Result<(), HostError>>,
    },
    PackedStyleSkills(mpsc::SyncSender<Vec<StyleSkill>>),
    SidecarSaved(PathBuf),
}

struct DesktopLiveApp {
    sender: mpsc::Sender<AgentRequest>,
    wake: WakeFn,
}

impl DesktopLiveApp {
    fn call<T>(
        &self,
        build: impl FnOnce(mpsc::SyncSender<T>) -> AgentRequest,
    ) -> Result<T, HostError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.sender
            .send(build(reply_tx))
            .map_err(|_| HostError::Unsupported("the desktop app is closing"))?;
        (self.wake)();
        reply_rx
            .recv_timeout(REPLY_TIMEOUT)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => {
                    HostError::Unsupported("the desktop app did not answer in time")
                }
                mpsc::RecvTimeoutError::Disconnected => {
                    HostError::Unsupported("the desktop app is closing")
                }
            })
    }
}

impl LiveApp for DesktopLiveApp {
    fn state(&self) -> Result<LiveAppState, HostError> {
        self.call(AgentRequest::State)
    }

    fn active_document(&self) -> Result<Option<LiveDocumentSnapshot>, HostError> {
        self.call(AgentRequest::ActiveDocument)
    }

    fn apply_recipe(
        &self,
        path: &Path,
        expected_revision: u64,
        recipe: EditRecipe,
        label: &str,
    ) -> Result<LiveApplyOutcome, HostError> {
        self.call(|reply| AgentRequest::ApplyRecipe {
            path: path.to_path_buf(),
            expected_revision,
            recipe,
            label: label.to_owned(),
            reply,
        })
    }

    fn undo(&self, path: Option<&Path>) -> Result<HistoryOutcome, HostError> {
        self.call(|reply| AgentRequest::Undo {
            path: path.map(Path::to_path_buf),
            reply,
        })?
    }

    fn redo(&self, path: Option<&Path>) -> Result<HistoryOutcome, HostError> {
        self.call(|reply| AgentRequest::Redo {
            path: path.map(Path::to_path_buf),
            reply,
        })?
    }

    fn presets(&self) -> Result<PresetListing, HostError> {
        self.call(AgentRequest::Presets)
    }

    fn save_preset(&self, preset: Preset) -> Result<(), HostError> {
        self.call(|reply| AgentRequest::SavePreset { preset, reply })?
    }

    fn packed_style_skills(&self) -> Result<Vec<StyleSkill>, HostError> {
        self.call(AgentRequest::PackedStyleSkills)
    }

    fn notify_sidecar_saved(&self, path: &Path) {
        if self
            .sender
            .send(AgentRequest::SidecarSaved(path.to_path_buf()))
            .is_ok()
        {
            (self.wake)();
        }
    }
}

/// Owns the optional [`SocketServer`] and processes [`LiveApp`] requests on GPUI's main thread.
pub struct AgentBridge {
    session: Entity<Session>,
    library: Entity<Library>,
    app: Arc<DesktopLiveApp>,
    /// Shared with [`LiveHost`] so changes to demosaic or gamut settings apply to the next call.
    render_options: Arc<Mutex<RenderOptions>>,
    /// Runtime identity used to restart the host after plugin lifecycle changes.
    plugin_provenance: String,
    requests: mpsc::Receiver<AgentRequest>,
    server: Option<SocketServer>,
    _wake: Task<()>,
}

impl AgentBridge {
    pub fn new(
        session: Entity<Session>,
        library: Entity<Library>,
        cx: &mut Context<Workspace>,
    ) -> Self {
        let (wake, woken) = wake::channel();
        let (sender, requests) = mpsc::channel();
        let app = Arc::new(DesktopLiveApp { sender, wake });
        let render_options = Arc::new(Mutex::new(session.read(cx).settings().render_options()));
        let plugin_provenance = session.read(cx).plugin_runtime_provenance();
        let _wake = woken.run(cx, Workspace::process_agent_requests);
        let mut bridge = Self {
            session,
            library,
            app,
            render_options,
            plugin_provenance,
            requests,
            server: None,
            _wake,
        };
        bridge.sync(cx);
        bridge
    }

    /// Start or stop the MCP socket server to match `allow_agent_edits`, and keep its render
    /// options in step with the session's settings.
    pub fn sync(&mut self, cx: &App) {
        let session = self.session.read(cx);
        let plugin_provenance = session.plugin_runtime_provenance();
        if plugin_provenance != self.plugin_provenance {
            self.plugin_provenance = plugin_provenance;
            // LiveHost owns its pipeline. Restart it so no request keeps an older plugin
            // generation after an install, update, removal, enable or fault.
            self.server = None;
        }
        *self
            .render_options
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = session.settings().render_options();
        let enabled = session.settings().allow_agent_edits();
        if enabled && self.server.is_none() {
            if let Some(socket) = session.mcp_socket() {
                let host = LiveHost::new(
                    Arc::clone(&self.app) as Arc<dyn LiveApp>,
                    Arc::new(RawlerDecoder::default()),
                    session_pipeline(session.neural_demosaicer())
                        .with_plugins(session.plugin_set()),
                )
                .with_shared_render_options(Arc::clone(&self.render_options))
                .with_config_directory(session.config_directory().map(Path::to_path_buf))
                .with_mask_models(session.mask_models());
                match SocketServer::start(socket.to_path_buf(), Arc::new(host)) {
                    Ok(server) => self.server = Some(server),
                    Err(error) => log::warn!(
                        "could not start the MCP socket at {}: {error}",
                        socket.display()
                    ),
                }
            }
        } else if !enabled && self.server.is_some() {
            self.server = None;
        }
    }

    /// Drain pending agent requests on the GPUI main thread.
    pub fn process(&mut self, cx: &mut App) {
        while let Ok(request) = self.requests.try_recv() {
            match request {
                AgentRequest::State(reply) => {
                    let session = self.session.read(cx);
                    let library = self.library.read(cx);
                    let state = LiveAppState {
                        current_folder: library.folder().map(Path::to_path_buf),
                        library_roots: library.library_roots().to_vec(),
                        open_tabs: session
                            .tabs()
                            .ids()
                            .iter()
                            .map(|id| id.path.clone())
                            .collect(),
                        active_photo: session.document().map(|doc| doc.path.clone()),
                        selection: library
                            .selected_photos()
                            .into_iter()
                            .map(|id| id.path)
                            .collect(),
                    };
                    let _ = reply.send(state);
                }
                AgentRequest::ActiveDocument(reply) => {
                    let session = self.session.read(cx);
                    let snapshot = session.document().map(|doc| {
                        let defaults = doc.default_recipe();
                        let has_edits = doc.is_dirty() || doc.edits.recipe() != &defaults;
                        LiveDocumentSnapshot {
                            path: doc.path.clone(),
                            revision: doc.edits.revision(),
                            recipe: doc.edits.recipe().clone(),
                            defaults,
                            has_edits,
                            info: doc.info.clone(),
                            read_only: doc.read_only,
                            frame: doc.frame.clone(),
                        }
                    });
                    let _ = reply.send(snapshot);
                }
                AgentRequest::ApplyRecipe {
                    path,
                    expected_revision,
                    recipe,
                    label,
                    reply,
                } => {
                    let outcome = self.session.update(cx, |session, cx| {
                        session.apply_agent_recipe(&path, expected_revision, recipe, &label, cx)
                    });
                    let _ = reply.send(outcome);
                }
                AgentRequest::Undo { path, reply } => {
                    let outcome = self
                        .session
                        .update(cx, |session, cx| session.agent_undo(path.as_deref(), cx));
                    let _ = reply.send(outcome);
                }
                AgentRequest::Redo { path, reply } => {
                    let outcome = self
                        .session
                        .update(cx, |session, cx| session.agent_redo(path.as_deref(), cx));
                    let _ = reply.send(outcome);
                }
                AgentRequest::Presets(reply) => {
                    let listing = self.session.read(cx).agent_presets();
                    let _ = reply.send(listing);
                }
                AgentRequest::SavePreset { preset, reply } => {
                    let outcome = self
                        .session
                        .update(cx, |session, cx| session.save_agent_preset(preset, cx));
                    let _ = reply.send(outcome);
                }
                AgentRequest::PackedStyleSkills(reply) => {
                    let styles = self.session.read(cx).packed_style_skills().to_vec();
                    let _ = reply.send(styles);
                }
                AgentRequest::SidecarSaved(path) => {
                    self.library.update(cx, |library, _| {
                        library.notify_sidecar_saved(rohditor_sidecar::PhotoId::original(path))
                    });
                }
            }
        }
    }
}
