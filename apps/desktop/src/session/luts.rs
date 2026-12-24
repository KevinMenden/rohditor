//! The LUT of the open photo, and importing and removing LUTs.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{AppContext as _, Context, EventEmitter, PathPromptOptions};
use rohditor_edit::LutLook;
use rohditor_engine::luts::{InstalledLut, LutLibrary, LutStore, LutWarning};

use super::{EditPhase, Session};

/// LUTs were installed or removed.
pub struct LutsChanged;

impl EventEmitter<LutsChanged> for Session {}

/// How importing or removing LUTs went, or why it did not, for the user.
pub struct LutMessage(pub Result<String, String>);

impl EventEmitter<LutMessage> for Session {}

impl Session {
    /// Find the installed LUTs, which reads every file, before the panel lists them.
    pub(super) fn open_luts(luts: LutLibrary, cx: &mut Context<Self>) {
        let opened = cx.background_spawn(async move { drop(luts.open()) });
        cx.spawn(async move |this, cx| {
            opened.await;
            // Gone only while the application quits.
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// The installed LUTs, or `None` while they are being looked for.
    pub fn luts(&self) -> Option<Arc<LutStore>> {
        self.renderer.coordinator.luts().installed()
    }

    /// Why the LUT of the open photo is not applied.
    pub fn lut_problem(&self) -> Option<LutWarning> {
        let look = self.document.as_ref()?.edits.recipe().lut.as_ref()?;
        self.renderer.coordinator.luts().problem(look)
    }

    /// Apply a LUT at full strength, or none. Choosing the one that is applied changes nothing.
    pub fn set_lut(&mut self, lut: Option<LutLook>, cx: &mut Context<Self>) {
        let hash = |lut: &Option<LutLook>| lut.as_ref().map(|lut| lut.content_hash.clone());
        self.change_recipe(
            |recipe, _| {
                let mut next = recipe.clone();
                if hash(&recipe.lut) != hash(&lut) {
                    next.lut = lut;
                }
                next
            },
            cx,
        );
    }

    /// Change how much of the LUT is mixed in, as [`Self::set_parameter`].
    pub fn set_lut_amount(&mut self, amount: f32, phase: EditPhase, cx: &mut Context<Self>) {
        if let Some(document) = self.document.as_ref() {
            let mut next = document.edits.recipe().clone();
            if let Some(lut) = next.lut.as_mut() {
                lut.amount = amount;
                self.edit(next, phase, false, cx);
            }
        }
    }

    /// Ask for `.cube` files and install them.
    pub fn prompt_luts(&mut self, cx: &mut Context<Self>) {
        let document_id = self.document.as_ref().map(|document| document.id);
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import LUTs (.cube)".into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = chosen.await;
            // Gone only while the application quits.
            let _ = this.update(cx, |session, cx| match chosen {
                Ok(Ok(Some(paths))) => session.import_luts(document_id, paths, cx),
                Ok(Err(error)) => {
                    let error = format!("The file dialog failed: {error:#}");
                    cx.emit(LutMessage(Err(error)));
                }
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// Install `paths` in the background. A single one is applied to the photo `document_id` if
    /// that is still open then.
    pub fn import_luts(
        &mut self,
        document_id: Option<u64>,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let luts = self.renderer.coordinator.luts().clone();
        let imported = cx.background_spawn(async move { luts.import(&paths) });
        cx.spawn(async move |this, cx| {
            let results = imported.await;
            // Gone only while the application quits.
            let _ = this.update(cx, |session, cx| {
                session.luts_imported(document_id, results, cx)
            });
        })
        .detach();
    }

    fn luts_imported(
        &mut self,
        document_id: Option<u64>,
        results: Vec<Result<InstalledLut, String>>,
        cx: &mut Context<Self>,
    ) {
        let (mut imported, mut refused) = (Vec::new(), Vec::new());
        for result in results {
            match result {
                Ok(lut) => imported.push(lut),
                Err(reason) => refused.push(reason),
            }
        }
        if !imported.is_empty() {
            self.luts_changed(cx);
            let document = (self.document.as_ref()).filter(|open| Some(open.id) == document_id);
            // One that is still missing is not given up for another.
            let missing = match document.and_then(|_| self.lut_problem()) {
                Some(LutWarning::Missing { name }) => Some(name),
                Some(LutWarning::Unreadable { .. }) | None => None,
            };
            let mut text = match imported.as_slice() {
                [lut] => format!("Imported {}", lut.name),
                luts => format!("Imported {} LUTs", luts.len()),
            };
            if let Some(name) = missing {
                text += &format!(", but not the \"{name}\" of this photo");
            } else if let ([lut], true) = (imported.as_slice(), document.is_some())
                && refused.is_empty()
            {
                self.set_lut(Some(lut.look()), cx);
            }
            cx.emit(LutMessage(Ok(text)));
        }
        if !refused.is_empty() {
            cx.emit(LutMessage(Err(refused.join("\n"))));
        }
    }

    /// Delete an installed LUT in the background.
    pub fn remove_lut(&mut self, lut: InstalledLut, cx: &mut Context<Self>) {
        let luts = self.renderer.coordinator.luts().clone();
        let removed = cx.background_spawn(async move {
            luts.remove(&lut.content_hash)
                .map(|()| format!("Removed {}", lut.name))
        });
        cx.spawn(async move |this, cx| {
            let result = removed.await;
            // Gone only while the application quits.
            let _ = this.update(cx, |session, cx| {
                session.luts_changed(cx);
                cx.emit(LutMessage(result));
            });
        })
        .detach();
    }

    /// Show the photo with or without its LUT, whichever is right now.
    fn luts_changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(LutsChanged);
        if let Some(document) = self.document.as_mut() {
            document.luts_changed(&self.renderer.coordinator);
            if document.edits.recipe().lut.is_some() {
                self.queue_preview();
            }
        }
        // The phone app may be waiting for a copy of it.
        self.refresh_open_smart_preview();
        self.tick(cx);
    }
}
