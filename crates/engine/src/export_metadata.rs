//! The words an export writes about a photo: its own **Photo metadata**, and the user's
//! default creator and copyright where the photo has none.

use std::path::Path;

use rohditor_catalog::PhotoId;
use rohditor_catalog::photo_metadata::PhotoMetadata;
use rohditor_core::{DescriptiveMetadata, ExportSettings};
use serde::{Deserialize, Serialize};

use crate::persistence::{PersistenceError, load_photo_metadata};

/// Who made the photos and who may use them, written into the exports of photos that do not
/// say it themselves. An empty text writes nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportCredits {
    pub creator: String,
    pub copyright: String,
}

impl ExportCredits {
    /// What is written about a photo that says nothing itself.
    pub(crate) fn to_descriptive(&self) -> DescriptiveMetadata {
        with_credits(PhotoMetadata::default(), self)
    }
}

/// What an export of `photo` with `settings` writes about it, read from its sidecar; `None`
/// when the settings leave it out.
pub(crate) fn descriptive_metadata(
    photo: &Path,
    credits: &ExportCredits,
    settings: &ExportSettings,
) -> Result<Option<DescriptiveMetadata>, PersistenceError> {
    if !settings.descriptive_metadata {
        return Ok(None);
    }
    load_photo_metadata(&PhotoId::original(photo))
        .map(|metadata| Some(with_credits(metadata, credits)))
}

fn with_credits(metadata: PhotoMetadata, credits: &ExportCredits) -> DescriptiveMetadata {
    let or_default = |own: String, default: &str| {
        if own.is_empty() {
            default.trim().to_owned()
        } else {
            own
        }
    };
    DescriptiveMetadata {
        title: metadata.title,
        caption: metadata.caption,
        keywords: metadata.keywords.unwrap_or_default(),
        creator: or_default(metadata.creator, &credits.creator),
        copyright: or_default(metadata.copyright, &credits.copyright),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_photos_own_words_win_over_the_default_credits() {
        let credits = ExportCredits {
            creator: "Zoë ".to_owned(),
            copyright: "© Zoë".to_owned(),
        };
        let photo = PhotoMetadata {
            title: "Dawn".to_owned(),
            copyright: "CC BY 4.0".to_owned(),
            ..PhotoMetadata::default()
        };
        assert_eq!(
            with_credits(photo, &credits),
            DescriptiveMetadata {
                title: "Dawn".to_owned(),
                creator: "Zoë".to_owned(),
                copyright: "CC BY 4.0".to_owned(),
                ..DescriptiveMetadata::default()
            }
        );
    }
}
