//! What a paste did to each photo, shown when it ends.

use gpui::Context;
use rohditor_engine::copy_paste::{PasteOutcome, PhotoPaste};

use crate::panels::photo_results::{PhotoResultsDialog, ResultRow};

pub fn paste_summary(
    photos: &[PhotoPaste],
    cx: &mut Context<PhotoResultsDialog>,
) -> PhotoResultsDialog {
    let rows = photos.iter().map(row).collect();
    PhotoResultsDialog::new("paste-summary", "Paste result", headline(photos), rows, cx)
}

/// The result in one line: how many photos got the settings, and what became of the rest.
fn headline(photos: &[PhotoPaste]) -> String {
    let count = |wanted: fn(&PasteOutcome) -> bool| {
        photos.iter().filter(|paste| wanted(&paste.outcome)).count()
    };
    let pasted = count(|outcome| matches!(outcome, PasteOutcome::Pasted));
    let unchanged = count(|outcome| matches!(outcome, PasteOutcome::Unchanged));
    let failed = count(|outcome| matches!(outcome, PasteOutcome::Failed(_)));
    let noun = if photos.len() == 1 { "photo" } else { "photos" };
    let mut line = format!("Pasted onto {pasted} of {} {noun}", photos.len());
    if unchanged > 0 {
        line.push_str(&format!(", {unchanged} already had them"));
    }
    if failed > 0 {
        line.push_str(&format!(", {failed} failed"));
    }
    line
}

fn row(paste: &PhotoPaste) -> ResultRow {
    match &paste.outcome {
        PasteOutcome::Pasted => ResultRow::done(&paste.photo, "Pasted"),
        PasteOutcome::Unchanged => ResultRow::done(&paste.photo, "Already had these settings"),
        PasteOutcome::Failed(reason) => ResultRow::failed(&paste.photo, reason),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn paste(name: &str, outcome: PasteOutcome) -> PhotoPaste {
        PhotoPaste {
            photo: rohditor_sidecar::PhotoId::original(PathBuf::from("/photos").join(name)),
            outcome,
        }
    }

    #[test]
    fn the_headline_counts_what_became_of_the_photos() {
        let photos = [
            paste("A.ARW", PasteOutcome::Pasted),
            paste("B.ARW", PasteOutcome::Unchanged),
            paste(
                "C.ARW",
                PasteOutcome::Failed("the photo does not exist".into()),
            ),
            paste("D.ARW", PasteOutcome::Pasted),
        ];
        assert_eq!(
            headline(&photos),
            "Pasted onto 2 of 4 photos, 1 already had them, 1 failed"
        );
        assert_eq!(headline(&photos[..1]), "Pasted onto 1 of 1 photo");
    }
}
