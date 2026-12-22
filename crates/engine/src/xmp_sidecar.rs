//! Writing marks and keywords to the **XMP sidecar** beside a photo, so changes made here
//! show up in Lightroom, Capture One and darktable.
//!
//! The merge itself is `rohditor_catalog::xmp::merge`, which changes only the rating, label
//! and keywords and keeps the rest of the file byte for byte (darktable's history, Lightroom's
//! develop settings). This module reads the file, merges and replaces it transactionally.
//! Whether to write at all is the user's setting (`AppSettings::write_xmp_sidecars`); Rohditor's
//! recipe never goes into an XMP file.

use std::fs;
use std::io;
use std::path::Path;

use rohditor_catalog::xmp::{self, XmpUpdate};

use crate::persistence::{PersistenceError, lock_sidecars};
use crate::storage;

/// Merge `update` into every XMP sidecar beside `source` (`photo.xmp` and `photo.ARW.xmp`),
/// or into a new `photo.xmp` if there is none and there is something to write. A file that
/// would not change is not rewritten.
///
/// XMP sidecars belong to the original photo only: **Virtual copies** neither read nor write them.
pub fn write_xmp_sidecar(source: &Path, update: &XmpUpdate<'_>) -> Result<(), PersistenceError> {
    // The same lock as the Rohditor sidecars: two writers in this process never interleave.
    let _writing = lock_sidecars();
    let mut paths = xmp::existing_paths(source);
    if paths.is_empty() {
        if update.marks.is_unmarked() && update.keywords.is_none_or(<[String]>::is_empty) {
            return Ok(());
        }
        paths.push(xmp::default_path(source));
    }
    for path in paths {
        let failed = |message: String| PersistenceError::Xmp {
            path: path.clone(),
            message,
        };
        let existing = match fs::read(&path) {
            Ok(bytes) => Some(String::from_utf8(bytes).map_err(|error| failed(error.to_string()))?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(failed(error.to_string())),
        };
        let merged =
            xmp::merge(existing.as_deref(), update).map_err(|error| failed(error.to_string()))?;
        if existing.as_deref() != Some(merged.as_str()) {
            storage::write_transactionally(&path, merged.as_bytes())
                .map_err(|error| failed(error.to_string()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rohditor_catalog::marks::{ColorLabel, PhotoMarks, PickFlag};

    use super::*;

    /// A scratch folder, removed when dropped.
    struct TestDirectory(std::path::PathBuf);

    impl TestDirectory {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("rohditor-engine-{name}-{}", std::process::id()));
            fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const DARKTABLE: &str = concat!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
        " <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n",
        "   xmlns:darktable=\"http://darktable.sf.net/\" xmp:Rating=\"1\" darktable:history_end=\"2\">\n",
        "  <darktable:history><rdf:Seq><rdf:li darktable:operation=\"exposure\"/></rdf:Seq></darktable:history>\n",
        " </rdf:Description></rdf:RDF></x:xmpmeta>\n",
    );

    fn update(marks: PhotoMarks) -> XmpUpdate<'static> {
        XmpUpdate {
            marks,
            keywords: None,
        }
    }

    #[test]
    fn marks_are_merged_into_darktables_file_and_its_history_is_kept() {
        let directory = TestDirectory::new("xmp-merge");
        let raw = directory.path().join("a.ARW");
        let xmp_path = directory.path().join("a.ARW.xmp");
        fs::write(&xmp_path, DARKTABLE).expect("write xmp");

        let marks = PhotoMarks {
            rating: 5,
            label: Some(ColorLabel::Red),
            flag: PickFlag::Picked,
        };
        write_xmp_sidecar(&raw, &update(marks)).expect("write");
        let written = fs::read_to_string(&xmp_path).expect("read");
        assert!(written.contains("xmp:Rating=\"5\""), "{written}");
        assert!(written.contains("xmp:Label=\"Red\""), "{written}");
        assert!(
            written.contains("darktable:operation=\"exposure\""),
            "{written}"
        );
        assert!(written.contains("darktable:history_end=\"2\""), "{written}");
        // No second file beside it.
        assert!(!directory.path().join("a.xmp").exists());
    }

    #[test]
    fn a_new_file_is_made_only_for_marks_worth_writing() {
        let directory = TestDirectory::new("xmp-create");
        let raw = directory.path().join("b.ARW");
        write_xmp_sidecar(&raw, &update(PhotoMarks::default())).expect("nothing to write");
        assert!(!directory.path().join("b.xmp").exists());

        let marks = PhotoMarks {
            rating: 2,
            ..PhotoMarks::default()
        };
        write_xmp_sidecar(&raw, &update(marks)).expect("write");
        let created = fs::read_to_string(directory.path().join("b.xmp")).expect("read");
        assert!(created.contains("xmp:Rating=\"2\""), "{created}");
    }

    #[test]
    fn a_file_that_is_not_xmp_is_left_alone_and_reported() {
        let directory = TestDirectory::new("xmp-broken");
        let raw = directory.path().join("c.ARW");
        let path = directory.path().join("c.xmp");
        fs::write(&path, "<a><b></a>").expect("write");
        let marks = PhotoMarks {
            rating: 2,
            ..PhotoMarks::default()
        };
        assert!(matches!(
            write_xmp_sidecar(&raw, &update(marks)),
            Err(PersistenceError::Xmp { .. })
        ));
        assert_eq!(fs::read_to_string(&path).expect("read"), "<a><b></a>");
    }
}
