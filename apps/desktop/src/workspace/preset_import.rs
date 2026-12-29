//! What became of imported Lightroom presets, and what each one lost.

use std::cmp::Reverse;

use gpui::{AppContext as _, Context, Window};
use rohditor_engine::presets::{ImportedPreset, LightroomImport};

use super::Workspace;
use crate::panels::results::{ResultRow, ResultsDialog};
use crate::ui::overlays::ToastKind;

fn plural(number: usize, one: &str, many: &str) -> String {
    format!("{number} {}", if number == 1 { one } else { many })
}

/// What the preset lost, such as `camera calibration, masks`. Empty if nothing.
fn lost(preset: &ImportedPreset) -> String {
    let labels: Vec<_> = preset.left_out.iter().map(|kind| kind.label()).collect();
    labels.join(", ")
}

/// The kinds of settings that were left out, with the number of presets each was in, the most
/// frequent one first.
fn lost_by_kind(imported: &[ImportedPreset]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for label in (imported.iter())
        .flat_map(|preset| &preset.left_out)
        .map(|kind| kind.label())
    {
        match counts.iter_mut().find(|(counted, _)| *counted == label) {
            Some((_, count)) => *count += 1,
            None => counts.push((label, 1)),
        }
    }
    counts.sort_by_key(|(_, count)| Reverse(*count));
    let counts: Vec<_> = (counts.iter())
        .map(|(label, count)| format!("{label} ({count})"))
        .collect();
    counts.join(", ")
}

/// The result in a few sentences.
fn headline(import: &LightroomImport) -> String {
    let LightroomImport { imported, refused } = import;
    let mut text = format!("Imported {}.", plural(imported.len(), "preset", "presets"));
    let incomplete = (imported.iter())
        .filter(|preset| !preset.left_out.is_empty())
        .count();
    if incomplete > 0 {
        let presets = plural(incomplete, "is", "are");
        let kinds = lost_by_kind(imported);
        text += &format!(" {presets} missing something: {kinds}.");
    }
    if !refused.is_empty() {
        let files = plural(refused.len(), "file", "files");
        text += &format!(" {files} could not be imported.");
    }
    text
}

/// The files that could not be imported and the presets that lost something. The others need no
/// row.
fn rows(import: &LightroomImport) -> Vec<ResultRow> {
    let refused = (import.refused.iter())
        .map(|file| ResultRow::new(&file.file_name, format!("Failed: {}", file.reason), true));
    let incomplete = (import.imported.iter())
        .filter(|preset| !preset.left_out.is_empty())
        .map(|preset| ResultRow::new(&preset.name, format!("Without {}", lost(preset)), false));
    refused.chain(incomplete).collect()
}

impl Workspace {
    /// Tell what an import did: a toast for one file or when nothing was lost, else a list.
    pub(super) fn presets_imported(
        &mut self,
        result: &Result<LightroomImport, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let import = match result {
            Ok(import) => import,
            Err(problem) => return self.toast_error(problem, cx),
        };
        let toast = match (import.imported.as_slice(), import.refused.as_slice()) {
            ([], [file]) => {
                let text = format!("Could not import {}: {}", file.file_name, file.reason);
                return self.toast_error(&text, cx);
            }
            ([preset], []) if preset.left_out.is_empty() => {
                Some(format!("Imported \"{}\"", preset.name))
            }
            ([preset], []) => Some(format!(
                "Imported \"{}\" without {}",
                preset.name,
                lost(preset)
            )),
            _ => None,
        };
        let rows = rows(import);
        self.overlays.update(cx, |overlays, cx| {
            if let Some(text) = toast {
                overlays.toast(ToastKind::Success, text, cx);
            } else if rows.is_empty() {
                overlays.toast(ToastKind::Success, headline(import), cx);
            } else {
                let headline = headline(import);
                let dialog = cx.new(|cx| {
                    ResultsDialog::new("import-summary", "Import result", headline, rows, cx)
                });
                overlays.show_dialog(dialog, window, cx);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use rohditor_engine::presets::RefusedFile;

    use super::*;

    /// Presets as the engine imports them, so that this needs no type of the converter.
    fn import() -> LightroomImport {
        let folder = tempfile::tempdir().expect("a folder");
        let files = [
            ("a", "Vibrance = 5"),
            ("b", "Vibrance = 5, RedHue = 9, Tint = 4"),
            ("c", "Vibrance = 5, Tint = 4"),
        ];
        let paths = files.map(|(name, settings)| {
            let path = folder.path().join(format!("{name}.lrtemplate"));
            let text =
                format!("s = {{ type = \"Develop\", value = {{ settings = {{ {settings} }} }} }}");
            std::fs::write(&path, text).expect("the preset is written");
            path
        });
        let mut store = rohditor_engine::presets::PresetStore::load(Some(folder.path()));
        store.import_lightroom(&paths)
    }

    #[test]
    fn the_headline_counts_what_was_lost() {
        let mut import = import();
        assert_eq!(
            headline(&import),
            "Imported 3 presets. 2 are missing something: white balance (2), \
             camera calibration (1)."
        );
        import.refused.push(RefusedFile {
            file_name: "d.xmp".to_owned(),
            reason: "it changes nothing".to_owned(),
        });
        import.imported.truncate(1);
        assert_eq!(
            headline(&import),
            "Imported 1 preset. 1 file could not be imported."
        );
    }

    #[test]
    fn only_what_went_wrong_gets_a_row() {
        let mut import = import();
        import.refused.push(RefusedFile {
            file_name: "d.xmp".to_owned(),
            reason: "it changes nothing".to_owned(),
        });
        assert_eq!(
            rows(&import),
            [
                ResultRow::new("d.xmp", "Failed: it changes nothing", true),
                ResultRow::new("b", "Without camera calibration, white balance", false),
                ResultRow::new("c", "Without white balance", false),
            ]
        );
    }
}
