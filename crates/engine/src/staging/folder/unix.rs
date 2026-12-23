//! Descriptor-relative folder copying on Unix.
//!
//! Every source is opened with `NOFOLLOW | NONBLOCK`, then checked with `fstat` against the
//! `statat` result from immediately before the open. Directories are traversed through their own
//! descriptors, so renaming or replacing a path cannot redirect the copy or block it on a FIFO.

use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use rustix::fd::{BorrowedFd, OwnedFd};
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, Stat, fstat, openat, statat};

use super::*;
use crate::staging::{
    add_declared, add_entry, copy_bounded, create_scratch, io_error, lexical_path,
};

pub(super) fn stage_folder(
    source: &Path,
    directory: &Path,
    layout: BundleLayout,
    limits: Limits,
) -> Result<StagedBundle, String> {
    let metadata = fs::symlink_metadata(source)
        .map_err(|error| format!("could not inspect {}: {error}", source.display()))?;
    if metadata.file_type().is_symlink() {
        return Err(format!("{} is a symbolic link", source.display()));
    }
    if !metadata.file_type().is_dir() {
        return Err(format!("{} is not a folder", source.display()));
    }
    let canonical_source = fs::canonicalize(source)
        .map_err(|error| format!("could not resolve {}: {error}", source.display()))?;
    let scratch = create_scratch(directory, "install")?;
    let canonical_scratch = fs::canonicalize(scratch.path())
        .map_err(|error| format!("could not resolve {}: {error}", scratch.path().display()))?;
    if canonical_source.starts_with(&canonical_scratch)
        || canonical_scratch.starts_with(&canonical_source)
    {
        return Err("the source folder and staging directory must not overlap".to_owned());
    }

    let dir = open_root(source, &metadata)?;
    let staged = StagedBundle::new(scratch, "bundle");
    fs::create_dir(staged.root()).map_err(io_error)?;
    let mut copy = FolderCopy {
        layout,
        limits,
        entries: 0,
        declared: 0,
        remaining: limits.bytes,
    };
    copy_directory(dir, staged.root(), "", &mut copy)?;
    Ok(staged)
}

fn open_root(source: &Path, metadata: &fs::Metadata) -> Result<Dir, String> {
    let before = statat(CWD, source, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|error| format!("could not inspect {}: {error}", source.display()))?;
    let fd = open_verified(
        CWD,
        source,
        open_flags(FileType::Directory),
        &before,
        FileType::Directory,
    )?;
    let opened = fstat(&fd).map_err(|error| format!("could not inspect opened root: {error}"))?;
    #[allow(clippy::unnecessary_cast)]
    let (opened_dev, opened_ino) = (opened.st_dev as u64, opened.st_ino as u64);
    if metadata.dev() != opened_dev || metadata.ino() != opened_ino {
        return Err("the source folder changed while it was being opened".to_owned());
    }
    Dir::new(fd).map_err(|error| format!("could not read {}: {error}", source.display()))
}

fn open_flags(file_type: FileType) -> OFlags {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    if file_type.is_dir() {
        flags | OFlags::DIRECTORY
    } else {
        flags
    }
}

/// Open exactly the object identified by `before`, rejecting links, special files, and replacement
/// between `statat` and `openat`. `NONBLOCK` ensures even a FIFO swapped in during that window
/// cannot stall the staging thread.
fn open_verified<P>(
    dirfd: BorrowedFd<'_>,
    path: P,
    flags: OFlags,
    before: &Stat,
    expected: FileType,
) -> Result<OwnedFd, String>
where
    P: rustix::path::Arg + Copy,
{
    let fd = openat(dirfd, path, flags, Mode::empty())
        .map_err(|error| format!("could not open source entry: {error}"))?;
    let after = fstat(&fd).map_err(|error| format!("could not inspect opened entry: {error}"))?;
    let before_type = FileType::from_raw_mode(before.st_mode);
    let after_type = FileType::from_raw_mode(after.st_mode);
    if before_type != expected
        || after_type != expected
        || before.st_dev != after.st_dev
        || before.st_ino != after.st_ino
    {
        return Err("the source entry changed while it was being opened".to_owned());
    }
    Ok(fd)
}

fn copy_directory(
    mut dir: Dir,
    destination: &Path,
    relative: &str,
    copy: &mut FolderCopy,
) -> Result<(), String> {
    let mut entries = Vec::new();
    while let Some(entry) = dir.read() {
        let entry = entry.map_err(|error| format!("could not read source directory: {error}"))?;
        if entry.file_name().to_bytes() == b"." || entry.file_name().to_bytes() == b".." {
            continue;
        }
        // Charge entries before buffering them for deterministic sorting, so a huge directory
        // cannot bypass the memory bound represented by the plugin's entry limit.
        add_entry(&mut copy.entries, copy.limits, "folder")?;
        entries.push(entry);
    }
    entries.sort_by(|left, right| left.file_name().cmp(right.file_name()));

    for entry in entries {
        let name = entry.file_name();
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        let name = name.to_str().map_err(|_| {
            format!(
                "the folder entry in {} has a non-UTF-8 name",
                destination.display()
            )
        })?;
        let child_relative = if relative.is_empty() {
            name.to_owned()
        } else {
            format!("{relative}/{name}")
        };
        let lexical = lexical_path(&child_relative)?;
        let dirfd = dir
            .fd()
            .map_err(|error| format!("could not access source directory: {error}"))?;
        let before = statat(dirfd, name, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|error| format!("could not inspect '{child_relative}': {error}"))?;
        let file_type = FileType::from_raw_mode(before.st_mode);
        if file_type.is_symlink() {
            return Err(format!("'{child_relative}' is a symbolic link"));
        }
        if copy.layout == BundleLayout::FlatSingleRoot
            && (file_type.is_dir() || lexical.components.len() != 1)
        {
            return Err(format!(
                "the folder entry '{child_relative}' is in a nested folder, which packages do not use"
            ));
        }
        let destination_path = destination.join(name);
        if file_type.is_dir() {
            let fd = open_verified(
                dirfd,
                name,
                open_flags(file_type),
                &before,
                FileType::Directory,
            )?;
            let child = Dir::new(fd)
                .map_err(|error| format!("could not read '{child_relative}': {error}"))?;
            fs::create_dir(&destination_path).map_err(io_error)?;
            copy_directory(child, &destination_path, &child_relative, copy)?;
        } else if file_type.is_file() {
            let size = u64::try_from(before.st_size)
                .map_err(|_| format!("'{child_relative}' has a negative size"))?;
            add_declared(&mut copy.declared, size, copy.limits)?;
            let fd = open_verified(
                dirfd,
                name,
                open_flags(file_type),
                &before,
                FileType::RegularFile,
            )?;
            let mut input = File::from(fd);
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&destination_path)
                .map_err(|error| {
                    format!("could not write {}: {error}", destination_path.display())
                })?;
            copy_bounded(
                &mut input,
                &mut output,
                &mut copy.remaining,
                copy.limits,
                &child_relative,
            )?;
            output.sync_all().map_err(io_error)?;
        } else {
            return Err(format!(
                "'{child_relative}' is not a regular file or directory"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_real_directory_root_swap_is_rejected() {
        let temp = tempfile::tempdir().expect("temp");
        let root = temp.path().join("root");
        let replacement = temp.path().join("replacement");
        fs::create_dir(&root).expect("root");
        fs::create_dir(&replacement).expect("replacement");
        let metadata = fs::symlink_metadata(&root).expect("original metadata");
        fs::rename(&root, temp.path().join("original")).expect("move original");
        fs::rename(&replacement, &root).expect("swap in another real directory");
        let error = match open_root(&root, &metadata) {
            Ok(_) => panic!("a different root inode was accepted"),
            Err(error) => error,
        };
        assert!(error.contains("changed"), "{error}");
    }

    #[test]
    fn check_open_swaps_are_rejected() {
        let temp = tempfile::tempdir().expect("temp");
        let path = temp.path().join("entry");
        let outside = temp.path().join("outside");
        fs::write(&path, b"safe").expect("source");
        fs::write(&outside, b"secret").expect("outside");
        let before = statat(CWD, &path, AtFlags::SYMLINK_NOFOLLOW).expect("stat source");
        fs::rename(&path, temp.path().join("original")).expect("move source");
        std::os::unix::fs::symlink(&outside, &path).expect("swap in symlink");
        let error = open_verified(
            CWD,
            &path,
            open_flags(FileType::RegularFile),
            &before,
            FileType::RegularFile,
        )
        .expect_err("symlink swap must fail");
        assert!(
            error.contains("changed") || error.contains("open"),
            "{error}"
        );
    }

    #[test]
    fn directory_and_fifo_swaps_are_rejected_without_blocking() {
        let temp = tempfile::tempdir().expect("temp");
        let directory = temp.path().join("directory");
        let outside = temp.path().join("outside");
        fs::create_dir(&directory).expect("source directory");
        fs::create_dir(&outside).expect("outside directory");
        let before = statat(CWD, &directory, AtFlags::SYMLINK_NOFOLLOW).expect("stat directory");
        fs::rename(&directory, temp.path().join("original-directory")).expect("move directory");
        std::os::unix::fs::symlink(&outside, &directory).expect("swap directory symlink");
        open_verified(
            CWD,
            &directory,
            open_flags(FileType::Directory),
            &before,
            FileType::Directory,
        )
        .expect_err("directory symlink swap must fail");

        let fifo = temp.path().join("fifo");
        fs::write(&fifo, b"regular").expect("regular file");
        let before = statat(CWD, &fifo, AtFlags::SYMLINK_NOFOLLOW).expect("stat regular file");
        fs::remove_file(&fifo).expect("remove regular file");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("run mkfifo");
        assert!(status.success());
        open_verified(
            CWD,
            &fifo,
            open_flags(FileType::RegularFile),
            &before,
            FileType::RegularFile,
        )
        .expect_err("FIFO swap must fail without blocking");
    }
}
