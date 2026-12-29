//! What the iPhone's backup leaves out.
//!
//! The synced folder is where iOS never clears it, and so a backup holds it too. That is right for
//! sidecars, whose last edits may not be in the cloud yet, but not for the smart previews: they
//! are large, and a sync brings them back.

use std::fs;
use std::io;
use std::path::Path;
use std::ptr;

use objc2_core_foundation::{CFBoolean, CFURL, kCFURLIsExcludedFromBackupKey};
use rohditor_smartpreview::SMART_PREVIEW_SUFFIX;

/// Leave all smart previews in `folder` and its subfolders out of backups. Call it after every
/// sync, because every new file needs it, and iOS may have ended the app after earlier downloads.
pub(crate) fn exclude_smart_previews(folder: &Path) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            exclude_smart_previews(&entry.path())?;
        } else if (entry.file_name().to_str())
            .is_some_and(|name| name.ends_with(SMART_PREVIEW_SUFFIX))
        {
            exclude(&entry.path());
        }
    }
    Ok(())
}

/// Leave one file out. Does nothing if that fails: the backup is only larger then.
#[allow(unsafe_code)]
pub(crate) fn exclude(file: &Path) {
    let Some(url) = CFURL::from_file_path(file) else {
        return;
    };
    let yes = CFBoolean::new(true);
    // SAFETY: the key is a constant of the system that takes a boolean, and the error may be null
    // when nobody wants to know it.
    unsafe {
        url.set_resource_property_for_key(
            kCFURLIsExcludedFromBackupKey,
            Some(yes),
            ptr::null_mut(),
        );
    }
}
