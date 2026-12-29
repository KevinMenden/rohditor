//! Importing **Lightroom presets**: choosing the files and converting them in the background.

use std::path::PathBuf;

use gpui::{AppContext as _, Context, EventEmitter, PathPromptOptions};
use rohditor_engine::presets::LightroomImport;

use super::Session;

/// Files were imported: what became of each, or why none could be chosen.
pub struct PresetsImported(pub Result<LightroomImport, String>);

impl EventEmitter<PresetsImported> for Session {}

impl Session {
    /// Ask for `.xmp` and `.lrtemplate` files and import them.
    pub fn prompt_lightroom_presets(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import Lightroom presets (.xmp, .lrtemplate)".into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = chosen.await;
            // Gone only while the application quits.
            let _ = this.update(cx, |session, cx| match chosen {
                Ok(Ok(Some(paths))) => session.import_lightroom_presets(paths, cx),
                Ok(Err(error)) => {
                    let error = format!("The file dialog failed: {error:#}");
                    cx.emit(PresetsImported(Err(error)));
                }
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// Save each of `paths` as a preset, and announce what became of them with
    /// [`PresetsImported`].
    pub fn import_lightroom_presets(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        // A store of its own, because hundreds of files take a while to write. It looks
        // for a file of the same name right before it writes one, so it leaves presets alone that
        // were saved here meanwhile. Only one saved in that very moment could be replaced.
        let mut store = self.presets.saved().clone();
        let imported = cx.background_spawn(async move { store.import_lightroom(&paths) });
        cx.spawn(async move |this, cx| {
            let import = imported.await;
            // Gone only while the application quits.
            let _ = this.update(cx, |session, cx| {
                session.presets.reload();
                cx.emit(PresetsImported(Ok(import)));
                cx.notify();
            });
        })
        .detach();
    }
}
