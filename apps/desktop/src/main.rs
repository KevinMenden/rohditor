//! Rohditor on GPUI: `rohditor-desktop [FILE|FOLDER]`; `--help` lists the options.
//! `rohditor-desktop mcp` serves the MCP tools of the running app on stdio, without a window.

// Release builds on Windows are GUI-subsystem programs, so double-clicking the .exe opens no
// console window. The price: a terminal shows none of the program's output, neither `--help` nor
// error messages. Debug builds keep the console, and `RUST_LOG` output needs one.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod actions;
mod agent;
mod app_icon;
mod app_menu;
mod assets;
mod atlas_image;
mod cli;
mod device;
mod library;
mod mcp_mode;
mod panels;
mod screenshot;
mod session;
mod theme;
mod ui;
mod viewport;
mod wake;
mod workspace;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use clap::Parser as _;
use gpui::{
    App, AppContext, Bounds, Pixels, Size, TitlebarOptions, WindowBounds, WindowDecorations,
    WindowOptions, px, size,
};

use rohditor_engine::camera_profiles::CameraProfileRegistry;
use rohditor_engine::luts::LutLibrary;
use rohditor_engine::presets::PresetStore;

use rohditor_app_dirs::AppDirs;

use crate::library::{Library, LibraryWorker};
use crate::session::{Session, SessionWorkers, StartupSettings};
use crate::workspace::Workspace;

/// The desktop application id (Wayland `app_id` and X11 `WM_CLASS`). It must match the
/// installed desktop file (`assets/io.github.kevin.rohditor.desktop`) and icon name, or the
/// desktop environment shows neither for the window.
const APPLICATION_ID: &str = "io.github.kevin.rohditor";
/// The window's size once it is no longer maximized, if the display is that large.
const RESTORED_SIZE: Size<Pixels> = size(px(2560.0), px(1440.0));

fn main() -> Result<ExitCode> {
    env_logger::init();
    let arguments = cli::Arguments::parse();
    if let Some(cli::Mode::Mcp) = arguments.mode {
        return Ok(mcp_mode::run());
    }
    // Before the workers: the render worker takes the neural model.
    let directories = AppDirs::locate();
    if directories.cache.is_none() {
        log::warn!("no cache directory is available; catalog thumbnails will not be cached");
    }
    let (settings, neural) = StartupSettings::load(&directories, arguments.startup_choices());
    let mask_models = rohditor_engine::mask_inference::installed_mask_models_with_plugins(
        settings.data.as_deref(),
        settings.settings.cpu_only(),
        settings.plugins.models(),
    );
    let luts = LutLibrary::new(directories.config.as_deref());
    let workers = Workers {
        session: SessionWorkers::start_with_plugins(
            neural,
            mask_models,
            directories.noise_cache(),
            directories.camera_look_cache(),
            &settings.plugins,
            luts.clone(),
        )?,
        library: LibraryWorker::start(
            directories.thumbnail_cache(),
            directories.catalog_index(),
            luts,
        )?,
    };
    let startup = Startup {
        // Relative paths would not match the folder tree's.
        open: (arguments.open.as_ref())
            .map(|path| std::path::absolute(path).unwrap_or_else(|_| path.clone())),
        diagnostics: arguments.diagnostics,
        screenshot: arguments.screenshot(),
    };
    let screenshot_failed = Arc::new(AtomicBool::new(false));
    run(startup, settings, workers, screenshot_failed.clone());
    Ok(if screenshot_failed.load(Ordering::Relaxed) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// What the command line asks the window to do.
struct Startup {
    open: Option<PathBuf>,
    diagnostics: bool,
    screenshot: Option<cli::Screenshot>,
}

struct Workers {
    session: SessionWorkers,
    library: LibraryWorker,
}

/// Centered on the main display and no larger than it.
fn restored_bounds(cx: &App) -> Bounds<Pixels> {
    let display = cx.primary_display().map(|display| display.bounds().size);
    let restored = display.map_or(RESTORED_SIZE, |display| {
        size(
            RESTORED_SIZE.width.min(display.width),
            RESTORED_SIZE.height.min(display.height),
        )
    });
    Bounds::centered(None, restored, cx)
}

fn run(
    startup: Startup,
    settings: StartupSettings,
    workers: Workers,
    screenshot_failed: Arc<AtomicBool>,
) {
    gpui_platform::application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            actions::bind_keys(cx);
            app_menu::set(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Maximized(restored_bounds(cx))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Rohditor".into()),
                    appears_transparent: true,
                    // Only macOS draws them; the title bar leaves room for them there.
                    traffic_light_position: cfg!(target_os = "macos")
                        .then_some(theme::TRAFFIC_LIGHT_POSITION),
                }),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some(APPLICATION_ID.to_owned()),
                ..WindowOptions::default()
            };
            let opened = cx.open_window(options, move |window, cx| {
                // The window's renderer exists by now, and with it GPUI's device.
                let config = settings.config.clone();
                let session = cx.new(|cx| {
                    let profiles = CameraProfileRegistry::load(config.as_deref());
                    Session::new(
                        workers.session,
                        settings,
                        profiles,
                        PresetStore::load(config.as_deref()),
                        device::engine_context(),
                        cx,
                    )
                });
                let library = cx.new(|cx| Library::new(workers.library, config, &session, cx));
                match startup.open {
                    Some(path) if path.is_dir() => {
                        library.update(cx, |library, cx| library.open_folder(path, cx));
                    }
                    Some(path) => session.update(cx, |session, cx| session.open_file(path, cx)),
                    None => library.update(cx, Library::restore),
                }
                let closing = session.clone();
                cx.on_app_quit(move |cx| {
                    closing.update(cx, |session, cx| session.shut_down(cx));
                    async {}
                })
                .detach();
                if let Some(screenshot) = startup.screenshot {
                    let handle = window.window_handle();
                    screenshot::arm(screenshot, handle, session.clone(), screenshot_failed, cx);
                }
                cx.new(|cx| {
                    let mut workspace = Workspace::new(session, library, window, cx);
                    if startup.diagnostics {
                        workspace.show_diagnostics(cx);
                    }
                    workspace
                })
            });
            cx.spawn(async move |cx| {
                if let Err(error) = opened.await {
                    eprintln!("could not open the window: {error:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
}

#[cfg(test)]
mod ui_tests;

#[cfg(test)]
mod tests {
    use super::APPLICATION_ID;

    #[test]
    fn application_id_matches_the_desktop_file() {
        let desktop_entry = include_str!("../../../assets/io.github.kevin.rohditor.desktop");
        assert!(desktop_entry.contains(&format!("Icon={APPLICATION_ID}\n")));
        assert!(desktop_entry.contains(&format!("StartupWMClass={APPLICATION_ID}\n")));
    }
}
