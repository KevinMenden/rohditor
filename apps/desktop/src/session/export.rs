//! Full-resolution export of the open photo, with the options the export dialog chose.

use std::path::PathBuf;

use gpui::Context;
use rohditor_core::{CollisionPolicy, paths_refer_to_same_file};
use rohditor_engine::export_choices::{self, ExportChoices};
use rohditor_engine::export_options::ExportOptions;
use rohditor_engine::open_document::{ExportActivity, OpenDocument};

use super::Session;

impl Session {
    pub fn export_ready(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(|open| open.frame.is_some() && open.export_status.is_none())
    }

    /// The options of the last export, which the dialog starts from.
    pub fn export_options(&self) -> &ExportOptions {
        &self.export_options
    }

    /// Keep the export choices for the next run, so the dialogs start from them again.
    pub(super) fn remember_export_choices(&self) {
        let choices = ExportChoices {
            options: self.export_options.clone(),
            naming: self.batch_naming.clone(),
        };
        if let Err(error) = export_choices::save_last(self.config_directory(), &choices) {
            log::warn!("the export settings could not be saved: {error}");
        }
    }

    /// Export with `options`, which the next export dialog then starts from. They are kept for
    /// the next run once a destination is chosen, not when the dialog closes, so a cancelled
    /// file chooser leaves the saved choices as they were.
    pub fn export_with(&mut self, options: ExportOptions, cx: &mut Context<Self>) {
        self.export_options = options;
        self.refresh_headroom_overlay();
        self.prompt_export(cx);
    }

    /// Ask where to export to, then export in the background.
    fn prompt_export(&mut self, cx: &mut Context<Self>) {
        if !self.export_ready() {
            return;
        }
        self.apply_tool(cx);
        let Some(document) = self.document.as_ref() else {
            return;
        };
        if let Err(reason) = document.check_whole_edit() {
            return self.fail_export(reason);
        }
        let id = document.id;
        let directory = document
            .path
            .parent()
            .map(PathBuf::from)
            .unwrap_or_default();
        let name = self.export_options.suggested_file_name(&document.path);
        let chosen = cx.prompt_for_new_path(&directory, Some(&name));
        cx.spawn(async move |this, cx| {
            let chosen = chosen.await;
            // Gone only while the application quits.
            let _ = this.update(cx, |session, cx| {
                match chosen {
                    Ok(Ok(Some(path))) => {
                        session.export_to(id, path);
                        session.remember_export_choices();
                    }
                    Ok(Err(error)) => session.fail_export(format!("{error:#}")),
                    Ok(Ok(None)) | Err(_) => {}
                }
                session.tick(cx);
            });
        })
        .detach();
    }

    fn fail_export(&mut self, message: String) {
        if let Some(document) = self.document.as_mut() {
            document.error = Some(message);
        }
    }

    /// Export to `destination`, a path the user picked in the system's file chooser.
    pub fn export_to(&mut self, document_id: u64, mut destination: PathBuf) {
        // The photo may have changed while the dialog was open.
        if !self.export_ready() || self.document.as_ref().is_none_or(|d| d.id != document_id) {
            return;
        }
        let whole = (self.document.as_ref()).map_or(Ok(()), OpenDocument::check_whole_edit);
        if let Err(reason) = whole {
            return self.fail_export(reason);
        }
        let mut settings = self.export_options.core();
        if destination.extension().is_none() {
            // The file chooser has not seen this name, so it could not ask about an existing file.
            destination.set_extension(self.export_options.extension());
        } else {
            // The system's file chooser asks before it returns the name of an existing file.
            settings.collision = CollisionPolicy::Overwrite;
        }
        if let Err(error) = settings.validate_destination(&destination) {
            return self.fail_export(error.to_string());
        }
        let upscaler = match settings.upscale {
            None => None,
            Some(factor) => {
                let Some(model) = self.active_upscale_model() else {
                    return self.fail_export("No upscale model is installed.".to_owned());
                };
                if !model.upscale_factors().contains(&factor) {
                    return self.fail_export(format!(
                        "{} does not support {} upscaling.",
                        model.name(),
                        factor.label()
                    ));
                }
                let backend = if self.settings().cpu_only() {
                    rohditor_neural::Backend::Cpu
                } else {
                    rohditor_neural::Backend::Gpu
                };
                Some(rohditor_engine::coordinator::UpscalerSource::Package {
                    model: model.clone(),
                    factor,
                    backend,
                })
            }
        };
        let Some(document) = self.document.as_mut() else {
            return;
        };
        match paths_refer_to_same_file(&document.path, &destination) {
            Ok(false) => {}
            Ok(true) => return self.fail_export("Refusing to replace the source RAW.".to_owned()),
            Err(error) => return self.fail_export(format!("Could not check destination: {error}")),
        }
        let Some(frame) = document.frame.clone() else {
            return;
        };
        let export_id = self.next_export_id;
        self.next_export_id += 1;
        let recipe_revision = document.edits.revision();
        document.export_status = Some(ExportActivity {
            id: export_id,
            recipe_revision,
            detail: "Exporting".to_owned(),
        });
        document.error = None;
        document.notice = None;
        if let Err(error) = self.renderer.coordinator.export(
            document_id,
            export_id,
            recipe_revision,
            destination,
            frame,
            document.edits.recipe().clone(),
            settings,
            self.renderer.settings.render_options(),
            self.renderer.gpu_allowed(),
            upscaler,
            document.photo_id(),
            self.renderer.settings.export_credits().clone(),
            self.renderer.plugins().clone(),
        ) {
            document.export_status = None;
            document.error = Some(error);
        }
    }
}
