//! Conflict copies: the losing version of a **Sidecar** that two devices changed differently, kept
//! beside the winner. Rohditor's own sync names it `<name>.conflict-<device>.rohdit`; the sync apps
//! of others (OneDrive, Dropbox, Nextcloud, Syncthing) put something else before `.rohdit`.

use std::path::{Path, PathBuf};

use crate::{COPY_MARKER, SIDECAR_SUFFIX, parse_copy_sidecar_name};

/// Marker separating a sidecar's name from the device that kept the conflict copy.
const CONFLICT_MARKER: &str = ".conflict-";

/// The extensions of RAW files, lowercase: all that `rohditor-raw` knows, which this crate does
/// without. A test of `rohditor-engine` compares them.
const RAW_EXTENSIONS: &[&str] = &[
    "3fr", "arw", "cr2", "cr3", "crw", "dcr", "dng", "erf", "fff", "iiq", "kdc", "mef", "mos",
    "mrw", "nef", "nrw", "orf", "pef", "raf", "rw2", "rwl", "sr2", "srf", "srw", "x3f",
];

/// The longest device name in a file name, in characters.
const MAX_DEVICE_CHARS: usize = 40;

/// The path of the `number`th conflict copy (from 1) that `device` keeps of `sidecar`. Characters
/// of the device name that do not belong in a file name become dashes. `None` if `sidecar` does
/// not have the name of a sidecar.
#[must_use]
pub fn conflict_copy_path(sidecar: &Path, device: &str, number: u32) -> Option<PathBuf> {
    let stem = sidecar
        .file_name()?
        .to_str()?
        .strip_suffix(SIDECAR_SUFFIX)?;
    let device: String = (device.trim().chars())
        .take(MAX_DEVICE_CHARS)
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    let device = if device.is_empty() { "device" } else { &device };
    let number = match number {
        0 | 1 => String::new(),
        number => format!("-{number}"),
    };
    Some(sidecar.with_file_name(format!(
        "{stem}{CONFLICT_MARKER}{device}{number}{SIDECAR_SUFFIX}"
    )))
}

/// The name of the sidecar that a conflict copy belongs to, or `None` if `file_name` is not the
/// name of a conflict copy.
///
/// Every sync app adds something of its own to the name, so there is one rule for all: the name
/// goes on after that of a RAW file, or of its virtual copy.
#[must_use]
pub fn parse_conflict_copy_name(file_name: &str) -> Option<String> {
    if parse_copy_sidecar_name(file_name.as_ref()).is_some() {
        return None;
    }
    let stem = file_name.strip_suffix(SIDECAR_SUFFIX)?;
    let source = match raw_name_end(stem) {
        Some(end) => {
            let (raw_name, rest) = stem.split_at(end);
            &stem[..raw_name.len() + copy_marker_len(rest)]
        }
        None => own_conflict_source(stem)?,
    };
    (source.len() < stem.len()).then(|| format!("{source}{SIDECAR_SUFFIX}"))
}

/// Where the name of the RAW file at the start of `stem` ends. The last RAW extension counts,
/// because the file's own name may contain another (`a.dng-edited.ARW`).
fn raw_name_end(stem: &str) -> Option<usize> {
    stem.rmatch_indices('.').find_map(|(dot, _)| {
        let rest = &stem[dot + 1..];
        let extension = rest.split(|c: char| !c.is_ascii_alphanumeric()).next()?;
        let is_raw = RAW_EXTENSIONS
            .iter()
            .any(|raw| raw.eq_ignore_ascii_case(extension));
        // Not in a longer word, such as `.rawé`, and not without a name before it.
        let ends = !rest[extension.len()..].starts_with(char::is_alphanumeric);
        (is_raw && ends && dot > 0).then_some(dot + 1 + extension.len())
    })
}

/// The length of the virtual copy's marker and number at the start of `rest`, or 0.
fn copy_marker_len(rest: &str) -> usize {
    let Some(number) = rest.strip_prefix(COPY_MARKER) else {
        return 0;
    };
    let digits = number.bytes().take_while(u8::is_ascii_digit).count();
    let len = COPY_MARKER.len() + digits;
    let copy = format!("a{}{SIDECAR_SUFFIX}", &rest[..len]);
    if parse_copy_sidecar_name(copy.as_ref()).is_some() {
        len
    } else {
        0
    }
}

/// The source of one of our own conflict copies, for a photo whose extension is not known here.
fn own_conflict_source(stem: &str) -> Option<&str> {
    let (source, device) = stem.rsplit_once(CONFLICT_MARKER)?;
    let is_device = !device.is_empty() && device.chars().all(|c| c.is_alphanumeric() || c == '-');
    (is_device && !source.is_empty()).then_some(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_copies_are_named_after_their_sidecar_and_device() {
        for (sidecar, device, number, expected) in [
            ("a.ARW.rohdit", "phone", 1, "a.ARW.conflict-phone.rohdit"),
            (
                "a.ARW.copy-2.rohdit",
                "Zoë's Pixel/9",
                3,
                "a.ARW.copy-2.conflict-Zoë-s-Pixel-9-3.rohdit",
            ),
            ("a.ARW.rohdit", " ", 1, "a.ARW.conflict-device.rohdit"),
        ] {
            let path = conflict_copy_path(&Path::new("/photos").join(sidecar), device, number)
                .expect("a sidecar");
            assert_eq!(path, Path::new("/photos").join(expected));
            assert_eq!(parse_conflict_copy_name(expected).as_deref(), Some(sidecar));
        }
        assert_eq!(conflict_copy_path(Path::new("a.ARW"), "phone", 1), None);
    }

    #[test]
    fn the_conflict_files_of_sync_apps_are_conflict_copies() {
        for (name, sidecar) in [
            // The OneDrive client for Linux (abraunegg), also before 2.5.3.
            ("a.ARW-laptop-safeBackup-0001.rohdit", "a.ARW.rohdit"),
            ("a.ARW-my-laptop-2.rohdit", "a.ARW.rohdit"),
            // OneDrive on Windows and Mac.
            ("a.ARW-DESKTOP-1AB2C3D.rohdit", "a.ARW.rohdit"),
            // Nextcloud.
            (
                "a.ARW (conflicted copy 2026-12-28 093612).rohdit",
                "a.ARW.rohdit",
            ),
            // Dropbox.
            (
                "a.ARW (Zoë's conflicted copy 2026-12-28).rohdit",
                "a.ARW.rohdit",
            ),
            // Syncthing.
            (
                "a.ARW.sync-conflict-20261228-093612-ABCDEF7.rohdit",
                "a.ARW.rohdit",
            ),
            // Of a virtual copy, and of one of our own conflict copies.
            (
                "a.ARW.copy-2-laptop-safeBackup-0001.rohdit",
                "a.ARW.copy-2.rohdit",
            ),
            (
                "a.ARW.copy-12 (conflicted copy 2026-12-28 093612).rohdit",
                "a.ARW.copy-12.rohdit",
            ),
            (
                "a.ARW.conflict-phone (conflicted copy 2026-12-28 093612).rohdit",
                "a.ARW.rohdit",
            ),
            // The RAW file's own name looks like one.
            ("a-1.nef-laptop-1.rohdit", "a-1.nef.rohdit"),
            ("a (2).ARW-laptop-1.rohdit", "a (2).ARW.rohdit"),
            ("a.dng-b.ARW-laptop-1.rohdit", "a.dng-b.ARW.rohdit"),
        ] {
            assert_eq!(
                parse_conflict_copy_name(name).as_deref(),
                Some(sidecar),
                "{name}"
            );
        }
    }

    #[test]
    fn other_files_are_not_conflict_copies() {
        for name in [
            "a.ARW.rohdit",
            "a.ARW.copy-2.rohdit",
            "a.conflict-b.ARW.rohdit",
            "a.conflict-.rohdit",
            ".conflict-phone.rohdit",
            ".ARW-laptop.rohdit",
            "a-1.ARW.rohdit",
            "a (2).ARW.rohdit",
            "a (2).ARW.copy-3.rohdit",
            "a.dng-edited.ARW.rohdit",
            "a.ARWs-1.rohdit",
            "a.jpg-1.rohdit",
            "a.ARW.conflict-phone",
        ] {
            assert_eq!(parse_conflict_copy_name(name), None, "{name}");
        }
    }
}
