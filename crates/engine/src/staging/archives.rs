//! ZIP and TAR.GZ bundle staging.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use flate2::read::GzDecoder;
use tar::{Archive as TarArchive, EntryType};
use zip::ZipArchive;

use super::{
    BundleLayout, EntryKind, Limits, SeenEntries, StagedBundle, add_declared, check_root,
    copy_bounded, create_scratch, io_error, parse_entry,
};

/// Find one unambiguous end record. The ZIP parser accepts a comment ending before the file end
/// and can fall back to an earlier record, so validating only the last signature would let a decoy
/// in a comment choose different limits from the record actually parsed. Reject that ambiguity.
fn find_eocd(tail: &[u8]) -> Result<usize, String> {
    const EOCD_SIGNATURE: &[u8; 4] = b"PK\x05\x06";
    if tail.len() < 22 {
        return Err("the ZIP end record is missing or corrupt".to_owned());
    }
    let mut found = None;
    for index in (0..=tail.len() - 22).rev() {
        if &tail[index..index + 4] != EOCD_SIGNATURE {
            continue;
        }
        let comment = u16::from_le_bytes([tail[index + 20], tail[index + 21]]) as usize;
        if index
            .checked_add(22)
            .and_then(|header| header.checked_add(comment))
            .is_some_and(|end| end <= tail.len())
        {
            if found.is_some() {
                return Err("the ZIP end record is ambiguous".to_owned());
            }
            found = Some(index);
        }
    }
    found.ok_or_else(|| "the ZIP end record is missing or corrupt".to_owned())
}

/// The end-record search window used by `zip` 9.9: its public end-record struct is four `u16`
/// fields, two `u32` fields and a `Box<[u8]>`, followed by a four-byte signature and 64 KiB.
/// Including trailing garbage in that window is necessary because the parser accepts it.
pub(crate) const ZIP_EOCD_SEARCH_BYTES: usize = 4 * std::mem::size_of::<u16>()
    + 3 * std::mem::size_of::<u32>()
    + std::mem::size_of::<Box<[u8]>>()
    + (1 << 16);

/// Check the end record before `ZipArchive` allocates its central directory. The read covers the
/// parser's full search window, and ZIP64/multi-disk inputs are rejected rather than interpreted
/// with truncated limits.
pub(crate) fn preflight_zip(file: &mut File, limits: Limits) -> Result<(), String> {
    const MAX_CENTRAL_DIRECTORY_BYTES: u64 = 16 * 1024 * 1024;
    const MAX_TAIL_BYTES: u64 = ZIP_EOCD_SEARCH_BYTES as u64;

    let file_len = file
        .metadata()
        .map_err(|error| format!("could not inspect ZIP metadata: {error}"))?
        .len();
    let tail_len = file_len.min(MAX_TAIL_BYTES);
    file.seek(SeekFrom::Start(file_len - tail_len))
        .map_err(|error| format!("could not seek ZIP metadata: {error}"))?;
    let mut tail = vec![0_u8; tail_len as usize];
    file.read_exact(&mut tail)
        .map_err(|error| format!("could not read ZIP metadata: {error}"))?;
    let eocd = find_eocd(&tail)?;
    let record = &tail[eocd..];
    let zip64_locator = eocd >= 20 && &tail[eocd - 20..eocd - 16] == b"PK\x06\x07";
    let zip64_eocd = eocd >= 76 && &tail[eocd - 76..eocd - 72] == b"PK\x06\x06";
    if zip64_locator || zip64_eocd {
        return Err("ZIP64 archives are not supported".to_owned());
    }
    if u32::from_le_bytes([record[16], record[17], record[18], record[19]]) == u32::MAX {
        return Err("ZIP64 archives are not supported".to_owned());
    }
    if record[4..8].iter().any(|byte| *byte != 0) {
        return Err("multi-disk ZIP archives are not supported".to_owned());
    }
    if record[8..10] != record[10..12] {
        return Err("multi-disk ZIP archives are not supported".to_owned());
    }
    let entries = u16::from_le_bytes([record[10], record[11]]) as usize;
    if entries == u16::MAX as usize {
        return Err("ZIP64 archives are not supported".to_owned());
    }
    if entries > limits.entries {
        return Err(format!(
            "the archive has {entries} entries, more than the {} allowed",
            limits.entries
        ));
    }
    let central_bytes = u32::from_le_bytes([record[12], record[13], record[14], record[15]]) as u64;
    if central_bytes == u32::MAX as u64 {
        return Err("ZIP64 archives are not supported".to_owned());
    }
    if central_bytes > MAX_CENTRAL_DIRECTORY_BYTES {
        return Err("the ZIP central directory is too large".to_owned());
    }
    Ok(())
}

/// Stage a ZIP archive below `directory`, which must be on the target's filesystem.
pub(crate) fn stage_zip(
    source: &Path,
    directory: &Path,
    layout: BundleLayout,
    limits: Limits,
) -> Result<StagedBundle, String> {
    require_regular_file(source)?;
    let mut file = File::open(source)
        .map_err(|error| format!("could not open {}: {error}", source.display()))?;
    preflight_zip(&mut file, limits)?;
    let mut zip = ZipArchive::new(BufReader::new(file))
        .map_err(|error| format!("{} is not a ZIP archive: {error}", source.display()))?;
    let scratch = create_scratch(directory, "install")?;
    let root = extract_zip(&mut zip, scratch.path(), layout, limits)?;
    Ok(StagedBundle::new(scratch, &root))
}

/// Extract an already-opened ZIP into an existing, empty scratch directory.
///
/// This lets the `.dtmodel` wrapper retain its format-specific open error while sharing all
/// validation and copying with plugin ZIP staging.
pub(crate) fn extract_zip<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    destination: &Path,
    layout: BundleLayout,
    limits: Limits,
) -> Result<String, String> {
    let root = check_zip_entries(zip, layout, limits)?;
    fs::create_dir(destination.join(&root)).map_err(io_error)?;
    let mut remaining = limits.bytes;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(zip_error)?;
        let name = entry.name().map_err(zip_error)?.into_owned();
        let kind = zip_entry_kind(&name, entry.is_dir(), entry.is_symlink(), entry.unix_mode())?;
        if kind == EntryKind::Directory && entry.size() != 0 {
            return Err(format!("the archive directory '{name}' has a payload"));
        }
        let parsed = parse_entry(&name, kind, layout)?;
        let path = destination.join(&parsed.path);
        match kind {
            EntryKind::Directory => {
                fs::create_dir_all(&path).map_err(io_error)?;
            }
            EntryKind::File => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).map_err(io_error)?;
                }
                // `create_new`: a name that appears twice is refused rather than overwritten.
                let mut output = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .map_err(|error| format!("could not unpack '{name}': {error}"))?;
                copy_bounded(&mut entry, &mut output, &mut remaining, limits, &name)?;
                output.sync_all().map_err(io_error)?;
            }
        }
    }
    Ok(root)
}

/// Stage a TAR.GZ archive below `directory`, which must be on the target's filesystem.
pub(crate) fn stage_tar_gz(
    source: &Path,
    directory: &Path,
    layout: BundleLayout,
    limits: Limits,
) -> Result<StagedBundle, String> {
    let scratch = create_scratch(directory, "install")?;
    let reader = open_tar(source)?;
    let (root, mut reader) = {
        let mut archive = TarArchive::new(GzDecoder::new(reader));
        let root = check_tar_entries(&mut archive, layout, limits)?;
        let reader = archive.into_inner().into_inner();
        (root, reader)
    };
    // Rewind the same open file, rather than reopening a path that could have been replaced.
    reader.seek(SeekFrom::Start(0)).map_err(tar_error)?;
    let mut archive = TarArchive::new(GzDecoder::new(reader));
    extract_tar(&mut archive, scratch.path(), &root, layout, limits)?;
    Ok(StagedBundle::new(scratch, &root))
}

fn require_regular_file(source: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(source)
        .map_err(|error| format!("could not inspect {}: {error}", source.display()))?;
    if metadata.file_type().is_file() && !metadata.file_type().is_symlink() {
        Ok(())
    } else {
        Err(format!(
            "{} is not a regular file; links and special files are not allowed",
            source.display()
        ))
    }
}

fn open_tar(source: &Path) -> Result<BufReader<File>, String> {
    require_regular_file(source)?;
    let file = File::open(source)
        .map_err(|error| format!("could not open {}: {error}", source.display()))?;
    Ok(BufReader::new(file))
}

fn check_zip_entries<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    layout: BundleLayout,
    limits: Limits,
) -> Result<String, String> {
    // ZipArchive's name map collapses duplicate central-directory names, so its ordinary entry
    // iteration alone cannot protect against duplicates.
    if zip.has_duplicate_names() {
        return Err("the archive has duplicate entry names".to_owned());
    }
    if zip.len() > limits.entries {
        return Err(format!(
            "the archive has {} entries, more than the {} allowed",
            zip.len(),
            limits.entries
        ));
    }
    let mut root = None;
    let mut seen = SeenEntries::default();
    let mut entries = zip.len();
    let mut declared = 0_u64;
    let mut has_file = false;
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index).map_err(zip_error)?;
        let name = entry.name().map_err(zip_error)?.into_owned();
        let kind = zip_entry_kind(&name, entry.is_dir(), entry.is_symlink(), entry.unix_mode())?;
        if kind == EntryKind::Directory && entry.size() != 0 {
            return Err(format!("the archive directory '{name}' has a payload"));
        }
        let parsed = parse_entry(&name, kind, layout)?;
        check_root(&mut root, &parsed)?;
        seen.insert(&parsed, &mut entries, limits, false)?;
        has_file |= kind == EntryKind::File;
        if kind == EntryKind::File {
            add_declared(&mut declared, entry.size(), limits)?;
        }
    }
    match (root, has_file) {
        (Some(root), true) => Ok(root),
        _ => Err("the archive is empty".to_owned()),
    }
}

fn check_tar_entries<R: Read>(
    archive: &mut TarArchive<R>,
    layout: BundleLayout,
    limits: Limits,
) -> Result<String, String> {
    let mut root = None;
    let mut seen = SeenEntries::default();
    let mut entries = 0_usize;
    let mut declared = 0_u64;
    let mut has_file = false;
    for entry in archive.entries().map_err(tar_error)?.raw(true) {
        let entry = entry.map_err(tar_error)?;
        let name = tar_entry_name(&entry)?;
        let kind = tar_entry_kind(entry.header().entry_type(), &name)?;
        if kind == EntryKind::Directory && entry.size() != 0 {
            return Err(format!("the archive directory '{name}' has a payload"));
        }
        let parsed = parse_entry(&name, kind, layout)?;
        check_root(&mut root, &parsed)?;
        seen.insert(&parsed, &mut entries, limits, true)?;
        has_file |= kind == EntryKind::File;
        if kind == EntryKind::File {
            add_declared(&mut declared, entry.size(), limits)?;
        }
    }
    match (root, has_file) {
        (Some(root), true) => Ok(root),
        _ => Err("the archive is empty".to_owned()),
    }
}

fn extract_tar<R: Read>(
    archive: &mut TarArchive<R>,
    destination: &Path,
    root: &str,
    layout: BundleLayout,
    limits: Limits,
) -> Result<(), String> {
    fs::create_dir(destination.join(root)).map_err(io_error)?;
    let mut remaining = limits.bytes;
    // Repeat all metadata checks on this pass too, so changes to the opened file cannot bypass
    // the first pass. Actual bytes are independently capped by `remaining` below.
    let mut expected_root = Some(root.to_owned());
    let mut seen = SeenEntries::default();
    let mut entries = 0_usize;
    let mut declared = 0_u64;
    let mut has_file = false;
    for entry in archive.entries().map_err(tar_error)?.raw(true) {
        let mut entry = entry.map_err(tar_error)?;
        let name = tar_entry_name(&entry)?;
        let kind = tar_entry_kind(entry.header().entry_type(), &name)?;
        if kind == EntryKind::Directory && entry.size() != 0 {
            return Err(format!("the archive directory '{name}' has a payload"));
        }
        let parsed = parse_entry(&name, kind, layout)?;
        check_root(&mut expected_root, &parsed)?;
        seen.insert(&parsed, &mut entries, limits, true)?;
        has_file |= kind == EntryKind::File;
        if kind == EntryKind::File {
            add_declared(&mut declared, entry.size(), limits)?;
        }
        let path = destination.join(&parsed.path);
        match kind {
            EntryKind::Directory => {
                fs::create_dir_all(&path).map_err(io_error)?;
            }
            EntryKind::File => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).map_err(io_error)?;
                }
                let mut output = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .map_err(|error| format!("could not unpack '{name}': {error}"))?;
                copy_bounded(&mut entry, &mut output, &mut remaining, limits, &name)?;
                output.sync_all().map_err(io_error)?;
            }
        }
    }
    if has_file {
        Ok(())
    } else {
        Err("the archive is empty".to_owned())
    }
}

fn tar_entry_name<R: Read>(entry: &tar::Entry<'_, R>) -> Result<String, String> {
    let path = entry.path_bytes();
    std::str::from_utf8(&path).map(str::to_owned).map_err(|_| {
        format!(
            "the archive entry '{}' has an unsafe path",
            String::from_utf8_lossy(&path)
        )
    })
}

fn tar_entry_kind(kind: EntryType, name: &str) -> Result<EntryKind, String> {
    match kind {
        EntryType::Regular => Ok(EntryKind::File),
        EntryType::Directory => Ok(EntryKind::Directory),
        EntryType::Symlink => Err(format!("the archive entry '{name}' is a symbolic link")),
        EntryType::Link => Err(format!("the archive entry '{name}' is a hard link")),
        EntryType::Fifo => Err(format!("the archive entry '{name}' is a FIFO")),
        EntryType::Char | EntryType::Block => {
            Err(format!("the archive entry '{name}' is a device"))
        }
        _ => Err(format!(
            "the archive entry '{name}' is not a regular file or directory"
        )),
    }
}

fn zip_entry_kind(
    name: &str,
    is_dir: bool,
    is_symlink: bool,
    unix_mode: Option<u32>,
) -> Result<EntryKind, String> {
    if is_symlink {
        return Err(format!("the archive entry '{name}' is a symbolic link"));
    }
    if let Some(mode) = unix_mode {
        let file_type = mode & 0o170000;
        if file_type != 0 && file_type != 0o100000 && file_type != 0o040000 {
            return Err(format!(
                "the archive entry '{name}' is not a regular file or directory"
            ));
        }
    }
    Ok(if is_dir {
        EntryKind::Directory
    } else {
        EntryKind::File
    })
}

fn zip_error(error: zip::result::ZipError) -> String {
    format!("the archive is corrupt: {error}")
}

fn tar_error(error: io::Error) -> String {
    format!("the TAR.GZ archive is corrupt: {error}")
}
