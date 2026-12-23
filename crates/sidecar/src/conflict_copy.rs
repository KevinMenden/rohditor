//! Conflict copies: the losing version of a **Sidecar** that two devices changed differently, kept
//! beside the winner as `<name>.conflict-<device>.rohdit`.

use std::path::{Path, PathBuf};

use crate::SIDECAR_SUFFIX;

/// Marker separating a sidecar's name from the device that kept the conflict copy.
const CONFLICT_MARKER: &str = ".conflict-";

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
#[must_use]
pub fn parse_conflict_copy_name(file_name: &str) -> Option<String> {
    let stem = file_name.strip_suffix(SIDECAR_SUFFIX)?;
    let (source, device) = stem.rsplit_once(CONFLICT_MARKER)?;
    // A dot means that the marker is part of the RAW file's own name.
    let is_device = !device.is_empty() && device.chars().all(|c| c.is_alphanumeric() || c == '-');
    (is_device && !source.is_empty()).then(|| format!("{source}{SIDECAR_SUFFIX}"))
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
    fn other_files_are_not_conflict_copies() {
        for name in [
            "a.ARW.rohdit",
            "a.ARW.copy-2.rohdit",
            "a.conflict-b.ARW.rohdit",
            "a.ARW.conflict-.rohdit",
            ".conflict-phone.rohdit",
            "a.ARW.conflict-phone",
        ] {
            assert_eq!(parse_conflict_copy_name(name), None, "{name}");
        }
    }
}
