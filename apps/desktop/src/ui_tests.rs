//! Drives the real workspace with GPUI's headless renderer.
//!
//! Ignored by default: they need a wgpu adapter, and `ROHDITOR_RAW` for the ones that open a
//! photo. The photo is copied to a scratch folder first, so sidecars never end up next to the
//! original. `ROHDITOR_SHOTS=DIR` writes a PNG per scenario. `driver` runs a text script
//! instead of a compiled scenario.

mod agent;
mod agent_panel;
mod ai_masks;
mod albums;
mod batch_export;
mod black_and_white;
mod color;
mod comparison;
mod conflict_copies;
mod copy_paste;
mod crop;
mod detail;
mod disk_change;
mod driver;
mod export;
mod files;
mod filmstrip;
mod gallery;
mod headroom;
mod light;
mod luts;
mod masks;
mod merge_photos;
mod metadata;
mod optics;
mod photo_pair;
mod plugin_commands;
mod plugin_models;
mod plugins;
mod presets;
mod publish;
mod rating;
mod retouch;
mod search;
mod settings;
mod smart_previews;
mod snapshots;
mod viewport;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AppContext, Bounds, Entity, HeadlessAppContext, KeyUpEvent, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta,
    ScrollEvent, ScrollSource, Size, TouchPhase, WindowHandle, point, px, size,
};
use rohditor_engine::catalog::library::LibrarySort;
use rohditor_engine::mask_inference::MaskModelProvider;
use rohditor_engine::open_document::ExportActivity;
use rohditor_engine::preview::{PreviewSource, WgpuContext};
use rohditor_gpu::{GpuPreviewProcessor, GpuSensorProcessor, GpuSpatialProcessor};

use crate::library::{Library, LibraryWorker};
use crate::session::{Display, Session, SessionWorkers, StartupSettings};
use crate::ui::test_id::recorded;
use crate::workspace::Workspace;
use crate::{actions, assets, device};

const WINDOW: Size<Pixels> = size(px(1440.0), px(900.0));
const EXPOSURE: &str = "adjustment:Exposure";

struct Harness {
    cx: HeadlessAppContext,
    window: WindowHandle<Workspace>,
    size: Size<Pixels>,
    session: Entity<Session>,
    library: Entity<Library>,
    /// The session's configuration directory.
    config: PathBuf,
}

impl Harness {
    fn new() -> Self {
        Self::sized(WINDOW)
    }

    fn sized(window: Size<Pixels>) -> Self {
        Self::start(window, device::engine_context)
    }

    /// The neural demosaic selected, with the model at `ROHDITOR_NEURAL_MODEL`, or else the
    /// tiny test model of `rohditor-neural`.
    fn with_neural_model(window: Size<Pixels>) -> Self {
        let path = std::env::var_os("ROHDITOR_NEURAL_MODEL").map_or_else(
            || {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../crates/neural/tests/data/tiny.onnx")
            },
            PathBuf::from,
        );
        let model = rohditor_neural::NeuralDemosaicer::load(&path, rohditor_neural::Backend::Gpu)
            .expect("the neural model loads");
        Self::start_with(window, device::engine_context, Some(Arc::new(model)), None)
    }

    /// Previews render on the device of `gpu`, or on the CPU without one.
    fn start(window: Size<Pixels>, gpu: fn() -> Option<WgpuContext>) -> Self {
        Self::start_with(window, gpu, None, None)
    }

    /// With a `neural` model, the neural demosaic is the selected one. `mask_models` is where
    /// the AI masks get their models from; without, none is installed.
    fn start_with(
        window: Size<Pixels>,
        gpu: fn() -> Option<WgpuContext>,
        neural: Option<Arc<rohditor_neural::NeuralDemosaicer>>,
        mask_models: Option<Arc<dyn MaskModelProvider>>,
    ) -> Self {
        Self::start_in(scratch_config(), window, gpu, neural, mask_models)
    }

    /// The default window with the plugins `install` puts in the plugins folder it is given.
    fn with_plugins(install: impl FnOnce(&Path)) -> Self {
        let config = scratch_config();
        install(&config.join("data/plugins"));
        Self::start_in(config, WINDOW, device::engine_context, None, None)
    }

    /// Start with `config` as the configuration folder; the data folder is inside it.
    fn start_in(
        config: PathBuf,
        window: Size<Pixels>,
        gpu: fn() -> Option<WgpuContext>,
        neural: Option<Arc<rohditor_neural::NeuralDemosaicer>>,
        mask_models: Option<Arc<dyn MaskModelProvider>>,
    ) -> Self {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_renderer_wgpu::CosmicTextSystem::new("Noto Sans")),
            Arc::new(assets::Assets),
            gpui_platform::current_headless_renderer,
        );
        // Worker threads run in real time.
        cx.allow_parking();
        cx.update(actions::bind_keys);
        let luts = rohditor_engine::luts::LutLibrary::new(Some(&config));
        let mut created = None;
        let size = window;
        let window = cx
            .open_window(size, |window, cx| {
                let session = cx.new(|cx| {
                    let mut settings = rohditor_engine::settings::AppSettings::default();
                    if neural.is_some() {
                        settings.set_demosaic(rohditor_demosaic::DemosaicAlgorithm::Neural);
                    }
                    let model_id = neural
                        .as_ref()
                        .map(|model| model.model_id())
                        .ok_or_else(|| "no model is installed".to_owned());
                    let plugins = rohditor_engine::plugins::PluginRegistry::discover(
                        Some(&config.join("data/plugins")),
                        Some(&config.join("plugin-cache")),
                        &settings,
                    );
                    let mask_models = mask_models.clone().unwrap_or_else(|| {
                        rohditor_engine::mask_inference::installed_mask_models_with_plugins(
                            Some(&config.join("data")),
                            false,
                            plugins.models(),
                        )
                    });
                    let workers = SessionWorkers::start_with_plugins(
                        neural.clone(),
                        mask_models,
                        Some(config.join("noise")),
                        Some(config.join("camera-looks")),
                        &plugins,
                        luts.clone(),
                    )
                    .expect("the engine starts");
                    let settings = StartupSettings {
                        settings,
                        processor: rohditor_engine::preview::ProcessorPreference::Auto,
                        config: Some(config.clone()),
                        // The neural model is installed next to the settings.
                        data: Some(config.join("data")),
                        neural: model_id,
                        plugins,
                        mcp_socket: Some(config.join("mcp.sock")),
                        publish_records: Some(config.join("data/publish")),
                        warning: None,
                    };
                    let profiles =
                        rohditor_engine::camera_profiles::CameraProfileRegistry::default();
                    let presets = rohditor_engine::presets::PresetStore::load(Some(&config));
                    Session::new(workers, settings, profiles, presets, gpu(), cx)
                });
                let library = cx.new(|cx| {
                    let worker =
                        LibraryWorker::start(None, Some(config.join("data/catalog.sqlite")), luts)
                            .expect("the catalog starts");
                    Library::new(worker, Some(scratch_config()), &session, cx)
                });
                created = Some((session.clone(), library.clone()));
                cx.new(|cx| Workspace::new(session, library, window, cx))
            })
            .expect("headless window");
        // Only an active window tells elements that they lost the focus.
        cx.update_window(window.into(), |_, window, _| window.activate_window())
            .expect("window is open");
        cx.run_until_parked();
        let (session, library) = created.expect("the window was built");
        Self {
            cx,
            window,
            size,
            session,
            library,
            config,
        }
    }

    fn with_session<R>(
        &mut self,
        change: impl FnOnce(&mut Session, &mut gpui::Context<Session>) -> R,
    ) -> R {
        let session = self.session.clone();
        self.cx.update(|cx| session.update(cx, change))
    }

    /// Let workers and timers run until `done`.
    fn wait_until(&mut self, what: &str, done: impl Fn(&Session) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.with_session(|session, cx| session.tick(cx));
            self.cx.run_until_parked();
            if self.with_session(|session, _| done(session)) {
                return;
            }
            let problem = self.with_session(|session, _| {
                session
                    .document()
                    .and_then(|document| document.error.clone())
            });
            assert_eq!(problem, None, "while waiting for {what}");
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_for_library(&mut self, what: &str, done: impl Fn(&Library) -> bool) {
        let library = self.library.clone();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !self.cx.update(|cx| done(library.read(cx))) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.cx.update(|cx| library.update(cx, Library::tick));
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn send(&mut self, event: PlatformInput) {
        self.cx
            .update_window(self.window.into(), |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .expect("window is open");
        self.cx.run_until_parked();
    }

    /// The bounds of the element with this test id, if it is shown.
    fn lookup(&mut self, name: &str) -> Option<Bounds<Pixels>> {
        // Cached panels record nothing, so lay out everything anew.
        recorded::clear();
        self.cx
            .update_window(self.window.into(), |_, window, cx| {
                window.refresh();
                drop(window.draw(cx));
            })
            .expect("window is open");
        recorded::get(name)
    }

    /// Every named element that is laid out inside the window, by name.
    fn visible(&mut self) -> Vec<(String, Bounds<Pixels>)> {
        self.lookup("");
        let window = Bounds::new(point(px(0.0), px(0.0)), self.size);
        let mut all: Vec<_> = recorded::all()
            .into_iter()
            .filter(|(_, bounds)| bounds.intersects(&window))
            .collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }

    fn find(&mut self, name: &str) -> Bounds<Pixels> {
        self.lookup(name)
            .unwrap_or_else(|| panic!("{name} is not shown"))
    }

    fn click(&mut self, name: &str) {
        let position = self.find(name).center();
        self.press(position, 1);
        self.release(position);
    }

    /// How often the files and develop panels were rendered.
    fn panel_renders(&mut self) -> (usize, usize) {
        let window = self.window;
        self.cx
            .update(|cx| window.update(cx, |workspace, _, cx| workspace.panel_renders(cx)))
            .expect("window is open")
    }

    /// Draw a frame if something changed, as the window would.
    fn draw(&mut self) {
        self.cx
            .update_window(self.window.into(), |_, window, cx| drop(window.draw(cx)))
            .expect("window is open");
    }

    fn right_click(&mut self, name: &str) {
        let position = self.find(name).center();
        self.send(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Right,
            position,
            click_count: 1,
            ..Default::default()
        }));
    }

    /// Click with keys held, such as the secondary key (Ctrl, or Cmd on macOS).
    /// Just the secondary key (Cmd on macOS, else Ctrl) held, as the platform defines it.
    fn secondary(&mut self) -> Modifiers {
        self.cx.update(|cx| Modifiers::secondary_key(cx))
    }

    /// Click with the secondary key held, to add to or take from the selection.
    fn click_secondary(&mut self, name: &str) {
        let secondary = self.secondary();
        self.click_with(name, secondary);
    }

    fn click_with(&mut self, name: &str, modifiers: Modifiers) {
        let position = self.find(name).center();
        self.send(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count: 1,
            ..Default::default()
        }));
        self.send(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count: 1,
        }));
    }

    /// Add a folder to the tree and wait until it is listed.
    fn open_folder(&mut self, folder: &Path) {
        let library = self.library.clone();
        let root = folder.to_path_buf();
        self.cx
            .update(|cx| library.update(cx, |library, cx| library.open_folder(root, cx)));
        // In the tree and, as the filmstrip shows it, scanned.
        self.wait_for_library("the folder in the tree", |library| {
            let rows = library.tree().rows();
            library.folder() == Some(folder)
                && !library.scanning()
                && rows
                    .iter()
                    .any(|row| row.path.parent() == Some(folder) && row.is_photo())
        });
        self.draw();
    }

    fn press(&mut self, position: Point<Pixels>, click_count: usize) {
        self.send(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        }));
    }

    /// Move the pointer without a button held.
    fn hover(&mut self, position: Point<Pixels>) {
        self.send(PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
    }

    /// Turn the wheel at `position`; `delta` is in pixels, positive y scrolls up.
    fn scroll(&mut self, position: Point<Pixels>, delta: Point<Pixels>) {
        self.send(PlatformInput::Scroll(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(delta),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        }));
    }

    /// Move the pointer with the button held, and let the next frame begin.
    fn drag_to(&mut self, position: Point<Pixels>) {
        self.move_held(position);
        self.begin_frame();
    }

    fn begin_frame(&mut self) {
        self.cx
            .update_window(self.window.into(), |_, window, cx| {
                window.simulate_next_frame(cx);
            })
            .expect("window is open");
        self.cx.run_until_parked();
    }

    fn move_held(&mut self, position: Point<Pixels>) {
        self.send(PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        }));
    }

    fn release(&mut self, position: Point<Pixels>) {
        self.send(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count: 1,
            ..Default::default()
        }));
    }

    fn keys(&mut self, keys: &str) {
        let os = self.cx.update(|cx| cx.platform_info().os);
        for key in keys.split(' ') {
            let mut keystroke = Keystroke::parse_with_os(key, os).expect("valid keystroke");
            let secondary = self.cx.update(|cx| keystroke.modifiers.secondary(cx));
            if keystroke.key.len() == 1 && !secondary {
                keystroke.key_char = Some(keystroke.key.clone());
            }
            self.cx
                .update_window(self.window.into(), |_, window, cx| {
                    window.dispatch_keystroke(keystroke.clone(), cx);
                    window.draw(cx).clear(cx);
                    // Buttons react to the release.
                    window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
                })
                .expect("window is open");
            self.cx.run_until_parked();
        }
    }

    fn screenshot(&mut self) -> image::RgbaImage {
        self.cx.run_until_parked();
        self.cx
            .capture_screenshot(self.window.into())
            .expect("screenshot")
    }

    fn capture(&mut self, name: &str) -> image::RgbaImage {
        let shot = self.screenshot();
        if let Some(directory) = std::env::var_os("ROHDITOR_SHOTS") {
            shot.save(Path::new(&directory).join(format!("{name}.png")))
                .expect("screenshot is written");
        }
        shot
    }

    /// Open a photo and wait for its first complete preview.
    fn open(&mut self, path: PathBuf) {
        self.with_session(|session, cx| session.open_file(path, cx));
        // The camera look is fitted in the background, or rejected in favor of the typical look.
        self.wait_until("the developed preview with its camera look", |session| {
            session.display().is_some_and(Display::is_developed)
                && frame_shown(session)
                && session.preview_settled()
        });
    }

    fn exposure(&mut self) -> f32 {
        self.with_session(|session, _| {
            let document = session.document().expect("a photo is open");
            document.edits.recipe().light.exposure_ev
        })
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.with_session(|session, cx| session.shut_down(cx));
    }
}

/// A new configuration directory.
fn scratch_config() -> PathBuf {
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let folder = std::env::temp_dir().join(format!("rohditor-desktop-config-{count}"));
    drop(std::fs::remove_dir_all(&folder));
    folder
}

/// A scratch folder holding copies of `ROHDITOR_RAW` under two names.
fn scratch_photos(name: &str) -> Option<(PathBuf, PathBuf)> {
    let raw = PathBuf::from(std::env::var_os("ROHDITOR_RAW")?);
    let folder = std::env::temp_dir().join(format!("rohditor-desktop-{name}"));
    drop(std::fs::remove_dir_all(&folder));
    std::fs::create_dir_all(&folder).expect("scratch folder");
    let copy = |name: &str| {
        let target = folder.join(name);
        std::fs::copy(&raw, &target).expect("photo is copied");
        target
    };
    Some((copy("A.ARW"), copy("B.ARW")))
}

fn opened(name: &str) -> Option<(Harness, PathBuf, PathBuf)> {
    opened_in(WINDOW, name)
}

fn opened_in(window: Size<Pixels>, name: &str) -> Option<(Harness, PathBuf, PathBuf)> {
    let (first, second) = scratch_photos(name)?;
    let mut harness = Harness::sized(window);
    harness.open(first.clone());
    Some((harness, first, second))
}

/// The GPU frame and its histogram are current.
fn settled(session: &Session) -> bool {
    gpu_frame_shown(session)
        && session.document().is_some_and(|document| {
            document.preview.status.is_none()
                && document.preview.histogram_revision == Some(document.edits.revision())
        })
}

/// The engine's GPU frame is on screen. A frame shown as a copy is once the copy of the engine's
/// displayed frame arrived.
fn gpu_frame_shown(session: &Session) -> bool {
    let copied = || {
        session.document().is_some_and(|document| {
            document
                .preview
                .diagnostics
                .is_some_and(|diagnostics| diagnostics.gpu_display_copy.is_some())
        })
    };
    session
        .display()
        .is_some_and(|display| display.is_zero_copy() || (display.is_gpu() && copied()))
}

/// The displayed frame is the engine's current one: a GPU frame shown as a copy only once its
/// copy arrived.
fn frame_shown(session: &Session) -> bool {
    let gpu = session
        .document()
        .is_some_and(|document| document.preview.source.is_some_and(PreviewSource::is_gpu));
    !gpu || gpu_frame_shown(session)
}

/// The brightness of the photo around `center`.
fn brightness(shot: &image::RgbaImage, center: Point<Pixels>) -> f64 {
    let scale = shot.width() as f32 / WINDOW.width.as_f32();
    let pixel = |logical: Pixels| (logical.as_f32() * scale) as u32;
    let (cx, cy) = (pixel(center.x), pixel(center.y));
    let mut sum = 0.0;
    for y in cy - 100..cy + 100 {
        for x in cx - 100..cx + 100 {
            let pixel = shot.get_pixel(x, y);
            sum += f64::from(pixel[0]) + f64::from(pixel[1]) + f64::from(pixel[2]);
        }
    }
    sum / (200.0 * 200.0 * 3.0)
}

/// The size of the shown frame.
fn shown(harness: &mut Harness) -> (u32, u32) {
    harness.with_session(|session, _| {
        let display = session.display().expect("a frame is shown");
        (display.width, display.height)
    })
}

/// The zoom the status bar shows.
fn zoom_label(harness: &mut Harness) -> String {
    let window = harness.window;
    let zoom = harness.cx.update(|cx| {
        window.update(cx, |workspace, window, cx| {
            workspace.viewport().read(cx).zoom(window, cx)
        })
    });
    zoom.expect("window is open")
        .expect("a photo is shown")
        .label()
}

/// Where the fitted photo is on screen.
fn photo(harness: &mut Harness) -> Bounds<Pixels> {
    let area = harness.find("viewport");
    let (width, height) = shown(harness);
    let padded = area.size - size(px(40.0), px(40.0));
    let scale = (padded.width / width as f32).min(padded.height / height as f32);
    Bounds::centered_at(
        area.center(),
        size(scale * width as f32, scale * height as f32),
    )
}

/// Drag from one image position to another, starting `grab` pixels beside the first.
fn drag(harness: &mut Harness, from: (f32, f32), to: (f32, f32), grab: Pixels) {
    let photo = photo(harness);
    let at = |(x, y): (f32, f32)| {
        photo.origin + point(photo.size.width * x + grab, photo.size.height * y + grab)
    };
    harness.press(at(from), 1);
    harness.drag_to(at(((from.0 + to.0) / 2.0, (from.1 + to.1) / 2.0)));
    harness.drag_to(at(to));
    harness.release(at(to));
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_engine_pipelines_build_on_gpuis_device() {
    let _harness = Harness::new();
    let WgpuContext {
        adapter,
        device,
        queue,
        target_format,
    } = device::shared_context().expect("GPUI published its device");
    GpuPreviewProcessor::new(&adapter, &device, &queue, target_format).expect("preview");
    GpuSpatialProcessor::new(&device, &queue).expect("spatial");
    GpuSensorProcessor::new(&adapter, &device, &queue).expect("sensor");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn starts_without_a_photo() {
    let mut harness = Harness::new();
    let shot = harness.capture("welcome");
    let background = shot.get_pixel(shot.width() / 2, shot.height() / 4);
    let (left, right) = (shot.width() * 2 / 5, shot.width() * 3 / 5);
    let has_text = (left..right).any(|x| {
        let rows = shot.height() * 2 / 5..shot.height() * 3 / 5;
        rows.into_iter().any(|y| shot.get_pixel(x, y) != background)
    });
    assert!(has_text, "the welcome commands are drawn in the middle");
    assert!(harness.with_session(|session, _| session.display().is_none()));
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn dragging_a_slider_is_one_undo_step_and_is_saved() {
    let Some((mut harness, first, _)) = opened("slider") else {
        return;
    };
    let before = harness.capture("photo");
    let center = harness.find("viewport").center();
    let dark = brightness(&before, center);

    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    harness.drag_to(start + point(px(10.0), px(0.0)));
    harness.drag_to(start + point(px(30.0), px(0.0)));
    harness.release(start + point(px(30.0), px(0.0)));
    let exposure = harness.exposure();
    assert!((0.9..1.3).contains(&exposure), "exposure is {exposure}");
    harness.wait_until("the edited preview", settled);
    let after = harness.capture("photo-edited");
    assert!(
        brightness(&after, center) > dark * 1.2,
        "the frame follows the edit"
    );

    harness.wait_until("the autosave", |session| {
        session
            .document()
            .is_some_and(|document| !document.is_dirty())
    });
    let saved = rohditor_sidecar::load_recipe(&rohditor_sidecar::PhotoId::original(&first))
        .expect("sidecar is readable");
    assert_eq!(saved.expect("sidecar exists").light.exposure_ev, exposure);

    harness.keys("secondary-z");
    assert_eq!(harness.exposure(), 0.0);
    harness.wait_until("the undone preview", settled);
    let undone = brightness(&harness.capture("photo-undone"), center);
    assert!((undone - dark).abs() < 1.0);
    harness.keys("secondary-shift-z");
    assert_eq!(harness.exposure(), exposure);

    harness.click("button:undo");
    assert_eq!(harness.exposure(), 0.0);
    harness.click("button:redo");
    assert_eq!(harness.exposure(), exposure);

    harness.press(start, 2);
    assert_eq!(harness.exposure(), 0.0);
    harness.release(start);

    // A press selects the slider for the arrow keys; one on the photo gives them back.
    harness.press(start, 1);
    harness.release(start);
    harness.capture("selected");
    harness.keys("right right");
    assert_eq!(harness.exposure(), 0.1);
    harness.press(center, 1);
    harness.release(center);
    harness.keys("right");
    let open = harness.with_session(|session, _| session.document().map(|d| d.path.clone()));
    assert_ne!(open, Some(first), "the arrow changed the photo");
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_palette_runs_commands_and_arrows_change_photos() {
    let Some((mut harness, first, second)) = opened("palette") else {
        return;
    };
    let open = |harness: &mut Harness| {
        harness.with_session(|session, _| session.document().map(|open| open.path.clone()))
    };
    harness.wait_for_library("the folder", |library| library.len() == 2);

    harness.keys("secondary-shift-p");
    harness.keys("n e x t");
    harness.capture("palette");
    assert_eq!(
        open(&mut harness).as_ref(),
        Some(&first),
        "typing runs nothing"
    );
    harness.keys("x backspace enter");
    assert_eq!(open(&mut harness).as_ref(), Some(&second));
    harness.wait_until("the second photo", settled);
    harness.draw();
    harness.wait_for_library("the thumbnails", |library| {
        [&first, &second]
            .iter()
            .all(|path| library.thumbnail(path).is_some())
    });
    harness.capture("filmstrip-photos");

    harness.keys("left");
    assert_eq!(open(&mut harness).as_ref(), Some(&first));
    harness.wait_until("the first photo again", settled);
    harness.capture("switched");
    harness.click("button:close-tab:A.ARW");
    assert_eq!(
        open(&mut harness).as_ref(),
        Some(&second),
        "the neighbor opens"
    );
    harness.click("button:close-tab:B.ARW");
    assert_eq!(open(&mut harness), None);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn photos_open_as_tabs_that_switch_and_close() {
    let Some((mut harness, first, second)) = opened("tabs") else {
        return;
    };
    let state = |harness: &mut Harness| {
        harness.with_session(|session, _| {
            (
                session
                    .tabs()
                    .ids()
                    .iter()
                    .map(|id| id.path.clone())
                    .collect::<Vec<_>>(),
                session.document().map(|document| document.path.clone()),
            )
        })
    };
    harness.open(second.clone());
    harness.capture("two-tabs");
    assert_eq!(
        state(&mut harness),
        (vec![first.clone(), second.clone()], Some(second.clone())),
        "a new photo opens right of the active tab"
    );

    harness.click("photo-tab:A.ARW");
    harness.wait_until("the first photo again", settled);
    assert_eq!(state(&mut harness).1.as_ref(), Some(&first));

    // Closing a tab that is not active leaves the photo alone.
    harness.click("button:close-tab:B.ARW");
    assert_eq!(state(&mut harness), (vec![first.clone()], Some(first)));
    harness.click("button:close-tab:A.ARW");
    assert_eq!(state(&mut harness), (Vec::new(), None));
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn actual_pixels_renders_the_source_resolution_and_fit_returns() {
    let Some((mut harness, ..)) = opened("source-scale") else {
        return;
    };
    let shown = |harness: &mut Harness| {
        harness.with_session(|session, _| {
            let display = session.display().expect("a frame is shown");
            (display.width, display.height)
        })
    };
    let fitted = shown(&mut harness);
    // A share of the photo's own pixels, not of the smaller preview's.
    let photo_width = harness.with_session(|session, _| {
        let geometry = session.output_geometry(session.document()?)?;
        Some(geometry.output_dimensions().0 as f32)
    });
    let device_pixels = harness.screenshot().width() as f32 / WINDOW.width.as_f32();
    let on_screen = photo(&mut harness).size.width.as_f32() * device_pixels;
    let share = on_screen / photo_width.expect("the size is known") * 100.0;
    let fit_label = format!("Fit {share:.0}%");
    assert_eq!(zoom_label(&mut harness), fit_label);

    harness.keys("secondary-1");
    harness.wait_until("the source-resolution frame", |session| {
        frame_shown(session)
            && session.document().is_some_and(|document| {
                document.preview.status.is_none()
                    && document
                        .preview
                        .source
                        .is_some_and(PreviewSource::is_source_scale)
            })
    });
    let source = shown(&mut harness);
    assert!(
        source.0 > fitted.0 && source.1 > fitted.1,
        "{source:?} should be larger than the fitted {fitted:?}"
    );
    let at_100 = harness.with_session(|session, _| {
        session
            .document()
            .is_some_and(|document| document.preview.view.is_actual_size())
    });
    assert!(at_100, "one photo pixel per device pixel");
    assert_eq!(zoom_label(&mut harness), "100%");
    harness.capture("source-scale");

    harness.keys("secondary-0");
    harness.wait_until("the fitted frame again", settled);
    assert_eq!(shown(&mut harness), fitted);
    assert_eq!(zoom_label(&mut harness), fit_label);
    let fit = harness.with_session(|session, _| {
        session
            .document()
            .is_some_and(|document| document.preview.view.is_fit())
    });
    assert!(fit);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn panels_redraw_only_for_their_own_changes() {
    let Some((mut harness, first, second)) = opened("redraw") else {
        return;
    };
    harness.open_folder(first.parent().expect("a folder"));
    harness.wait_for_library("the folder", |library| library.len() == 2);
    let viewport = harness.find("viewport").center();
    let exposure = harness.find(EXPOSURE).center();
    harness.draw();

    // GPUI redraws the whole window for a press and a release, so only count what is between.
    harness.press(viewport, 1);
    harness.draw();
    let before = harness.panel_renders();
    for step in 1..=3 {
        harness.drag_to(viewport + point(px(step as f32 * 5.0), px(0.0)));
        harness.draw();
    }
    assert_eq!(harness.panel_renders(), before, "panning redraws no panel");
    harness.release(viewport);

    harness.press(exposure, 1);
    harness.draw();
    let before = harness.panel_renders();
    for step in 1..=3 {
        harness.drag_to(exposure + point(px(step as f32 * 5.0), px(0.0)));
        harness.draw();
    }
    let after = harness.panel_renders();
    assert_eq!(after.0, before.0, "a slider does not redraw the files");
    assert!(after.1 >= before.1 + 3, "a slider redraws its own panel");
    harness.release(exposure);

    harness.keys("escape");
    let before = harness.panel_renders();
    harness.keys("right");
    harness.draw();
    assert!(harness.panel_renders().0 > before.0, "the highlight moves");
    harness.click("file:A.ARW");
    let open = harness.with_session(|session, _| session.document().map(|d| d.path.clone()));
    assert_ne!(open, Some(second));

    harness.wait_until("the photo again", settled);
    harness.click("section:Tone");
    assert_eq!(harness.lookup(EXPOSURE), None, "the section collapsed");
    harness.click("button:toggle-files");
    assert_eq!(harness.lookup("file:A.ARW"), None, "the panel closed");
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn menus_and_the_filter_work_on_the_sliders() {
    let Some((mut harness, ..)) = opened("menus") else {
        return;
    };
    harness.click("toggle:edited-only");
    assert_eq!(harness.lookup(EXPOSURE), None, "nothing is edited");
    harness.click("toggle:edited-only");
    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    harness.drag_to(start + point(px(30.0), px(0.0)));
    harness.release(start + point(px(30.0), px(0.0)));
    harness.click("toggle:edited-only");
    harness.find(EXPOSURE);
    assert_eq!(harness.lookup("adjustment:Contrast"), None);
    harness.capture("edited-only");

    harness.right_click(EXPOSURE);
    harness.capture("context-menu");
    harness.keys("escape");
    assert_eq!(harness.lookup("menu:Reset"), None, "Escape closes the menu");
    harness.right_click(EXPOSURE);
    harness.click("menu:Reset");
    assert_eq!(harness.exposure(), 0.0);
    assert_eq!(harness.lookup("menu:Reset"), None, "the menu closed");

    let fit = |session: &Session| session.document().map(|d| d.preview.view.is_fit());
    harness.click("dropdown:zoom");
    harness.capture("dropdown");
    // Zoom to fit is checked, so that the arrow selects the next entry.
    harness.keys("down enter");
    // 1:1 shows once its frame is rendered.
    harness.wait_until("actual pixels", |session| fit(session) == Some(false));
    harness.click("dropdown:zoom");
    let beside = harness.find("viewport").center();
    harness.press(beside, 1);
    assert_eq!(
        harness.lookup("menu:Zoom to fit"),
        None,
        "a press beside it closes it"
    );
    harness.keys("secondary-0");
    assert_eq!(harness.with_session(|session, _| fit(session)), Some(true));
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_section_shows_that_it_is_edited_and_resets() {
    let Some((mut harness, ..)) = opened("sections") else {
        return;
    };
    const CONTRAST: &str = "adjustment:Contrast";
    const CLARITY: &str = "adjustment:Clarity";
    const MARKER: &str = "changed:Tone";
    let drag = |harness: &mut Harness, name: &str| {
        let start = harness.find(name).center();
        harness.press(start, 1);
        harness.drag_to(start + point(px(30.0), px(0.0)));
        harness.release(start + point(px(30.0), px(0.0)));
        harness.draw();
    };
    let recipe = |harness: &mut Harness| {
        harness.with_session(|session, _| {
            let document = session.document().expect("a photo is open");
            document.edits.recipe().clone()
        })
    };
    let original = recipe(&mut harness);
    assert_eq!(harness.lookup(MARKER), None, "a fresh photo is unedited");
    assert_eq!(harness.lookup("changed:NoiseReduction"), None);

    drag(&mut harness, EXPOSURE);
    drag(&mut harness, CONTRAST);
    drag(&mut harness, CLARITY);
    let edited = recipe(&mut harness);
    harness.find(MARKER);
    harness.capture("section-edited");
    // A collapsed section still shows it.
    harness.click("section:Tone");
    assert_eq!(harness.lookup(EXPOSURE), None);
    harness.find(MARKER);
    harness.click("section:Tone");
    // So does a collapsed group, which is not marked while its sections are listed.
    const GROUP_MARKER: &str = "changed:group-Light";
    assert_eq!(harness.lookup(GROUP_MARKER), None);
    harness.click("group:Light");
    assert_eq!(harness.lookup(MARKER), None);
    harness.find(GROUP_MARKER);
    harness.capture("group-collapsed");
    harness.click("group:Light");

    harness.click("button:reset-Tone");
    let reset = recipe(&mut harness);
    assert_eq!(reset.light, original.light);
    assert_eq!(reset.presence, edited.presence, "other sections stay");
    assert_eq!(harness.lookup(MARKER), None);
    harness.keys("secondary-z");
    assert_eq!(recipe(&mut harness), edited, "a reset is one undo step");

    // By keyboard, on the Tone header below the group.
    harness.keys("secondary-d down delete");
    assert_eq!(recipe(&mut harness).light, original.light);
    harness.keys("secondary-z");

    harness.keys("secondary-shift-p");
    for letter in "reset presence".chars() {
        let key = if letter == ' ' {
            "space".to_owned()
        } else {
            letter.to_string()
        };
        harness.keys(&key);
    }
    harness.keys("enter");
    harness.draw();
    let reset = recipe(&mut harness);
    assert_eq!(reset.presence, original.presence);
    assert_eq!(reset.light, edited.light);

    // A value being typed is dropped, not applied after the reset.
    let row = harness.find(EXPOSURE);
    let value = point(row.right() - px(20.0), row.center().y);
    harness.press(value, 1);
    harness.release(value);
    harness.keys("2");
    harness.click("button:reset-Tone");
    harness.keys("escape");
    harness.draw();
    assert_eq!(recipe(&mut harness), original);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn values_are_typed_and_stepped() {
    let Some((mut harness, ..)) = opened("typing") else {
        return;
    };
    let row = harness.find(EXPOSURE);
    let value = point(row.right() - px(20.0), row.center().y);
    let click = |harness: &mut Harness, position| {
        harness.press(position, 1);
        harness.release(position);
    };
    click(&mut harness, value);
    harness.keys("1 . 5 pageup");
    harness.capture("typing");
    assert_eq!(harness.exposure(), 0.0, "nothing changes before Enter");
    harness.keys("enter");
    assert_eq!(harness.exposure(), 1.5);

    click(&mut harness, value);
    harness.keys("3 escape");
    assert_eq!(harness.exposure(), 1.5, "Escape keeps the value");
    click(&mut harness, value);
    harness.keys("x y enter");
    assert_eq!(harness.exposure(), 1.5, "nonsense keeps the value");
    click(&mut harness, value);
    harness.keys("2");
    click(&mut harness, row.center());
    assert_eq!(
        harness.exposure(),
        2.0,
        "leaving the input keeps what was typed"
    );
    harness.keys("secondary-z");
    assert_eq!(harness.exposure(), 1.5);
    harness.keys("secondary-z");
    assert_eq!(harness.exposure(), 0.0, "each typed value is one undo step");

    // A press outside the panel only takes the focus away.
    click(&mut harness, value);
    harness.keys("1");
    let viewport = harness.find("viewport").center();
    click(&mut harness, viewport);
    harness.draw();
    assert_eq!(harness.exposure(), 1.0, "losing the focus keeps it too");

    let double_click = |harness: &mut Harness| {
        click(harness, value);
        // The frame between the clicks shows the input.
        harness.draw();
        harness.press(value, 2);
        harness.release(value);
        harness.draw();
    };
    double_click(&mut harness);
    assert_eq!(
        harness.exposure(),
        0.0,
        "a double click on the value resets"
    );
    harness.keys("right");
    assert_eq!(harness.exposure(), 0.05, "and leaves no input open");

    // While typing, a double click selects the text as usual.
    click(&mut harness, value);
    harness.keys("1 . 5");
    double_click(&mut harness);
    harness.keys("2 enter");
    assert_eq!(harness.exposure(), 2.0);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_slider_is_edited_by_keyboard_alone() {
    let Some((mut harness, _, second)) = opened("keyboard") else {
        return;
    };
    harness.wait_for_library("the folder", |library| library.len() == 2);
    // The Light group, the Tone header, its two buttons, Exposure.
    harness.keys("secondary-d");
    harness.keys("tab tab tab tab");
    harness.keys("right right right left pageup");
    harness.capture("keyboard");
    assert_eq!(harness.exposure(), 0.6);
    harness.keys("enter 1 enter right");
    assert_eq!(harness.exposure(), 1.05, "the slider has the focus again");
    harness.keys("secondary-z");
    assert_eq!(harness.exposure(), 1.0);
    harness.keys("secondary-z secondary-z");
    assert_eq!(
        harness.exposure(),
        0.0,
        "a run of arrow keys is one undo step"
    );
    harness.keys("secondary-shift-z delete");
    assert_eq!(harness.exposure(), 0.0, "Delete resets");

    // Enter on the header of the section collapses it.
    harness.keys("up up up enter");
    assert_eq!(harness.lookup(EXPOSURE), None);
    harness.keys("enter");
    harness.find(EXPOSURE);
    // And on the title of the group, all of its sections.
    harness.keys("up enter");
    assert_eq!(harness.lookup("section:Tone"), None);
    harness.find("group:Color");
    harness.keys("enter");
    harness.find(EXPOSURE);

    harness.keys("escape right");
    let open = harness.with_session(|session, _| session.document().map(|d| d.path.clone()));
    assert_eq!(open, Some(second), "Escape gives the arrow keys back");
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_focused_slider_is_scrolled_to() {
    let Some((mut harness, ..)) = opened_in(size(px(1000.0), px(500.0)), "scroll") else {
        return;
    };
    let last = "section:Info";
    let visible = px(470.0);
    assert!(
        harness.find(last).bottom() > visible,
        "it starts out of view"
    );
    // Up at the first control and Down at the last one stay there.
    harness.keys("secondary-d up up");
    harness.keys(&["down"; 60].join(" "));
    harness.capture("scrolled");
    assert!(harness.find(last).bottom() < visible);
    harness.keys("enter");
    // The last one has the focus: it opens.
    harness.find("info:Camera");
    harness.keys("enter");
    harness.keys(&["up"; 60].join(" "));
    let top = harness.find("group:Light").top();
    assert!(top > px(36.0) && top < px(300.0), "{top:?}");
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn news_are_announced_and_quitting_asks_while_exporting() {
    let Some((mut harness, ..)) = opened("news") else {
        return;
    };
    harness.with_session(|session, cx| {
        let document = session.document_mut().expect("a photo is open");
        document.notice = Some("Exported a.jpg".to_owned());
        document.export_status = Some(ExportActivity {
            id: 9,
            recipe_revision: 0,
            detail: "Exporting".to_owned(),
        });
        cx.notify();
    });
    harness.find("toast");
    harness.keys("secondary-q");
    harness.capture("confirm");
    harness.find("button:accept");
    // Tab stays inside the dialog; the first stop is Cancel.
    harness.keys("tab tab tab enter");
    assert_eq!(harness.lookup("button:accept"), None, "Cancel closes it");
    harness.keys("secondary-q escape");
    assert_eq!(harness.lookup("button:accept"), None, "Escape closes it");
    harness.click("button:dismiss-toast");
    assert_eq!(harness.lookup("toast"), None);
}

/// Prints what one step of a slider drag costs. The CPU time covers the edit, submitting the
/// engine's GPU work and building GPUI's scene; completion is when the GPU finished the preview.
#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn drag_step_cost() {
    let Some((mut harness, ..)) = opened("cost") else {
        return;
    };
    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    let (mut steps, mut completions) = (Vec::new(), Vec::new());
    for step in 1..=60 {
        let begun = Instant::now();
        harness.drag_to(start + point(px(step as f32 * 0.5), px(0.0)));
        harness
            .cx
            .update_window(harness.window.into(), |_, window, cx| {
                drop(window.draw(cx));
            })
            .expect("window is open");
        steps.push(begun.elapsed());
        let shown = |session: &Session| {
            let preview = &session.document()?.preview;
            preview.diagnostics?.gpu_queue_completion
        };
        harness.wait_until("the GPU", |session| shown(session).is_some());
        completions.extend(harness.with_session(|session, _| shown(session)));
    }
    harness.release(start + point(px(30.0), px(0.0)));
    steps.sort_unstable();
    completions.sort_unstable();
    println!(
        "drag step: CPU median {:?}, GPU completion median {:?}",
        steps[30], completions[30]
    );
}

/// Also prints the cost of the steps, as reading the histogram back must not stall the drag.
#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_histogram_follows_a_drag() {
    let Some((mut harness, ..)) = opened("histogram") else {
        return;
    };
    let shown = |harness: &mut Harness| {
        harness.with_session(|session, _| session.document()?.preview.histogram)
    };
    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    let mut last = shown(&mut harness);
    let mut updates = 0;
    let mut steps = Vec::new();
    for step in 1..=100 {
        let begun = Instant::now();
        harness.drag_to(start + point(px(step as f32 * 0.3), px(0.0)));
        harness.draw();
        steps.push(begun.elapsed());
        // Without a pause a debounce would end in.
        std::thread::sleep(Duration::from_millis(8));
        let now = shown(&mut harness);
        updates += usize::from(now != last);
        last = now;
    }
    let total: Duration = steps.iter().sum();
    steps.sort_unstable();
    println!(
        "{updates} histograms; step median {:?}, 95% {:?}, max {:?}, total {total:?}",
        steps[50], steps[95], steps[99]
    );
    harness.release(start + point(px(30.0), px(0.0)));
    assert!(updates >= 5, "only {updates} histograms during the drag");

    // The last one is the one of the final frame.
    harness.wait_until("the final histogram", settled);
    let settled_histogram = shown(&mut harness);
    assert_ne!(settled_histogram, None);
    std::thread::sleep(Duration::from_millis(100));
    harness.with_session(|session, cx| session.tick(cx));
    assert_eq!(shown(&mut harness), settled_histogram);
}
