use std::fs::{self, File};
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::write::GzEncoder;
use tar::{Builder, EntryType, Header};
use tempfile::TempDir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use super::*;

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let mut zip = ZipWriter::new(File::create(path).expect("create ZIP"));
    for (name, contents) in entries {
        if let Some(directory) = name.strip_suffix('/') {
            zip.add_directory(directory, SimpleFileOptions::default())
                .expect("ZIP directory");
        } else {
            zip.start_file(*name, SimpleFileOptions::default())
                .expect("ZIP file");
            zip.write_all(contents).expect("ZIP contents");
        }
    }
    zip.finish().expect("finish ZIP");
}

/// `ZipWriter` refuses duplicates, so patch the local and central names of a valid archive.
fn write_duplicate_zip(path: &Path) {
    write_zip(path, &[("bundle/a", b"one"), ("bundle/b", b"two")]);
    let mut bytes = fs::read(path).expect("read ZIP");
    let mut replacements = 0;
    let needle: &[u8] = b"bundle/b";
    for index in 0..=bytes.len() - needle.len() {
        let end = index + needle.len();
        if &bytes[index..end] == needle {
            bytes[index..end].copy_from_slice(b"bundle/a");
            replacements += 1;
        }
    }
    assert_eq!(replacements, 2, "local and central directory names");
    fs::write(path, bytes).expect("write duplicate ZIP");
}

#[derive(Clone, Copy)]
enum TarEntry<'a> {
    File(&'a str, &'a [u8]),
    Directory(&'a str),
    Special(&'a str, EntryType),
    TypedFile(&'a str, EntryType, &'a [u8]),
    RawFile(&'a [u8], &'a [u8]),
}

fn write_tar(path: &Path, entries: &[TarEntry<'_>]) {
    let encoder = GzEncoder::new(
        File::create(path).expect("create TAR.GZ"),
        Compression::default(),
    );
    let mut tar = Builder::new(encoder);
    for entry in entries {
        match *entry {
            TarEntry::File(name, contents) => {
                let mut header = Header::new_gnu();
                header.set_entry_type(EntryType::Regular);
                header.set_size(contents.len() as u64);
                header.set_mode(0o644);
                tar.append_data(&mut header, name, contents)
                    .expect("TAR file");
            }
            TarEntry::Directory(name) => {
                let mut header = Header::new_gnu();
                header.set_entry_type(EntryType::Directory);
                header.set_size(0);
                header.set_mode(0o755);
                tar.append_data(&mut header, name, io::empty())
                    .expect("TAR directory");
            }
            TarEntry::Special(name, kind) => {
                let mut header = Header::new_gnu();
                header.set_entry_type(kind);
                header.set_size(0);
                header.set_mode(0o644);
                if matches!(kind, EntryType::Symlink | EntryType::Link) {
                    header.set_link_name("target").expect("link target");
                }
                tar.append_data(&mut header, name, io::empty())
                    .expect("special TAR entry");
            }
            TarEntry::TypedFile(name, kind, contents) => {
                let mut header = Header::new_gnu();
                header.set_entry_type(kind);
                header.set_size(contents.len() as u64);
                header.set_mode(0o644);
                tar.append_data(&mut header, name, contents)
                    .expect("typed TAR file");
            }
            TarEntry::RawFile(name, contents) => {
                let mut header = Header::new_gnu();
                header.set_entry_type(EntryType::Regular);
                header.set_size(contents.len() as u64);
                header.set_mode(0o644);
                let header_name = &mut header.as_old_mut().name;
                assert!(name.len() <= header_name.len());
                header_name.fill(0);
                header_name[..name.len()].copy_from_slice(name);
                header.set_cksum();
                tar.append(&header, contents).expect("raw TAR file");
            }
        }
    }
    let encoder = tar.into_inner().expect("finish TAR");
    encoder.finish().expect("finish gzip");
}

fn target_directory(temp: &TempDir) -> PathBuf {
    temp.path().join("target")
}

fn assert_empty(directory: &Path) {
    match fs::read_dir(directory) {
        Ok(entries) => assert_eq!(
            entries.count(),
            0,
            "leftover entries in {}",
            directory.display()
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => panic!("could not read {}: {error}", directory.display()),
    }
}

fn scratch_of(staged: &StagedBundle) -> PathBuf {
    staged
        .root()
        .parent()
        .expect("staged root has a scratch parent")
        .to_owned()
}

#[test]
fn nested_zip_stages_and_drop_cleans_scratch() {
    let temp = TempDir::new().expect("temp");
    let archive = temp.path().join("bundle.zip");
    write_zip(
        &archive,
        &[
            ("bundle/", b""),
            ("bundle/rohditor-plugin.toml", b"manifest"),
            ("bundle/assets/", b""),
            ("bundle/assets/nested/data.txt", b"payload"),
        ],
    );
    let target = target_directory(&temp);
    let staged = stage_zip(
        &archive,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect("stage nested ZIP");
    assert_eq!(
        staged.root().file_name().and_then(|name| name.to_str()),
        Some("bundle")
    );
    assert_eq!(
        fs::read(staged.root().join("assets/nested/data.txt")).expect("staged data"),
        b"payload"
    );
    let scratch = scratch_of(&staged);
    assert!(
        scratch
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with('.'))
    );
    drop(staged);
    assert!(!scratch.exists());
    assert_empty(&target);
}

#[test]
fn nested_tar_gz_stages_and_drop_cleans_scratch() {
    let temp = TempDir::new().expect("temp");
    let archive = temp.path().join("bundle.tar.gz");
    write_tar(
        &archive,
        &[
            TarEntry::Directory("bundle"),
            TarEntry::File("bundle/rohditor-plugin.toml", b"manifest"),
            TarEntry::Directory("bundle/assets"),
            TarEntry::File("bundle/assets/nested/data.txt", b"payload"),
        ],
    );
    let target = target_directory(&temp);
    let staged = stage_tar_gz(
        &archive,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect("stage nested TAR.GZ");
    assert_eq!(
        staged.root().file_name().and_then(|name| name.to_str()),
        Some("bundle")
    );
    assert_eq!(
        fs::read(staged.root().join("assets/nested/data.txt")).expect("staged data"),
        b"payload"
    );
    let scratch = scratch_of(&staged);
    drop(staged);
    assert!(!scratch.exists());
    assert_empty(&target);
}

#[test]
fn folder_is_copied_never_renamed_and_drop_cleans_scratch() {
    let temp = TempDir::new().expect("temp");
    let source = temp.path().join("source");
    fs::create_dir_all(source.join("nested")).expect("source folder");
    fs::write(source.join("rohditor-plugin.toml"), b"original").expect("manifest");
    fs::write(source.join("nested/data.txt"), b"payload").expect("data");
    let target = target_directory(&temp);
    let staged = stage_folder(
        &source,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect("copy folder");
    assert_eq!(
        staged.root().file_name().and_then(|name| name.to_str()),
        Some("bundle")
    );
    assert_eq!(
        fs::read(staged.root().join("nested/data.txt")).expect("copied data"),
        b"payload"
    );
    fs::write(staged.root().join("rohditor-plugin.toml"), b"changed").expect("change copy");
    assert_eq!(
        fs::read(source.join("rohditor-plugin.toml")).expect("source"),
        b"original"
    );
    assert!(
        source.join("nested/data.txt").is_file(),
        "source was not renamed"
    );
    let scratch = scratch_of(&staged);
    drop(staged);
    assert!(!scratch.exists());
    assert_empty(&target);
}

#[test]
fn zip_rejects_traversal_absolute_drive_and_backslash_paths() {
    let temp = TempDir::new().expect("temp");
    let target = target_directory(&temp);
    for (index, name) in [
        "../escape",
        "bundle/../../escape",
        "/etc/escape",
        "C:/escape",
        "bundle\\..\\escape",
        "bundle/./escape",
    ]
    .into_iter()
    .enumerate()
    {
        let archive = temp.path().join(format!("unsafe-{index}.zip"));
        write_zip(&archive, &[("bundle/manifest", b"ok"), (name, b"bad")]);
        let error = stage_zip(
            &archive,
            &target,
            BundleLayout::NestedSingleRoot,
            Limits::DEFAULT,
        )
        .expect_err(name);
        assert!(error.contains("unsafe path"), "{name}: {error}");
        assert_empty(&target);
    }
    assert!(!temp.path().join("escape").exists());
}

#[test]
fn tar_rejects_traversal_absolute_drive_and_backslash_paths() {
    let temp = TempDir::new().expect("temp");
    let target = target_directory(&temp);
    for (index, name) in [
        &b"../escape"[..],
        &b"bundle/../../escape"[..],
        &b"/etc/escape"[..],
        &b"C:/escape"[..],
        &b"bundle\\..\\escape"[..],
        &b"bundle/./escape"[..],
    ]
    .into_iter()
    .enumerate()
    {
        let archive = temp.path().join(format!("unsafe-{index}.tar.gz"));
        write_tar(
            &archive,
            &[
                TarEntry::File("bundle/manifest", b"ok"),
                TarEntry::RawFile(name, b"bad"),
            ],
        );
        let error = stage_tar_gz(
            &archive,
            &target,
            BundleLayout::NestedSingleRoot,
            Limits::DEFAULT,
        )
        .expect_err("unsafe TAR path");
        assert!(
            error.contains("unsafe path"),
            "{}: {error}",
            String::from_utf8_lossy(name)
        );
        assert_empty(&target);
    }
    assert!(!temp.path().join("escape").exists());
}

#[test]
fn tar_rejects_links_devices_and_fifos() {
    let temp = TempDir::new().expect("temp");
    let target = target_directory(&temp);
    for (index, (kind, expected)) in [
        (EntryType::Symlink, "symbolic link"),
        (EntryType::Link, "hard link"),
        (EntryType::Fifo, "FIFO"),
        (EntryType::Char, "device"),
        (EntryType::Block, "device"),
    ]
    .into_iter()
    .enumerate()
    {
        let archive = temp.path().join(format!("special-{index}.tar.gz"));
        write_tar(&archive, &[TarEntry::Special("bundle/special", kind)]);
        let error = stage_tar_gz(
            &archive,
            &target,
            BundleLayout::NestedSingleRoot,
            Limits::DEFAULT,
        )
        .expect_err("special TAR entry");
        assert!(error.contains(expected), "{kind:?}: {error}");
        assert_empty(&target);
    }
}

#[test]
fn archives_reject_duplicates_collisions_and_multiple_roots() {
    let temp = TempDir::new().expect("temp");
    let target = target_directory(&temp);

    let duplicate_zip = temp.path().join("duplicate.zip");
    write_duplicate_zip(&duplicate_zip);
    let reader = zip::ZipArchive::new(File::open(&duplicate_zip).expect("open duplicate ZIP"))
        .expect("read duplicate ZIP");
    assert!(
        reader.has_duplicate_names(),
        "fixture must contain duplicate names"
    );
    let error = stage_zip(
        &duplicate_zip,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("duplicate ZIP entry");
    assert!(error.contains("duplicate"), "{error}");
    assert_empty(&target);

    let collision_zip = temp.path().join("collision.zip");
    write_zip(
        &collision_zip,
        &[("bundle/node", b"file"), ("bundle/node/child", b"child")],
    );
    let error = stage_zip(
        &collision_zip,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("colliding ZIP entries");
    assert!(error.contains("duplicate or collides"), "{error}");
    assert_empty(&target);

    let duplicate_tar = temp.path().join("duplicate.tar.gz");
    write_tar(
        &duplicate_tar,
        &[
            TarEntry::File("bundle/a", b"one"),
            TarEntry::File("bundle/a", b"two"),
        ],
    );
    let error = stage_tar_gz(
        &duplicate_tar,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("duplicate TAR entry");
    assert!(error.contains("duplicate or collides"), "{error}");
    assert_empty(&target);

    let collision_tar = temp.path().join("collision.tar.gz");
    write_tar(
        &collision_tar,
        &[
            TarEntry::File("bundle/node", b"file"),
            TarEntry::File("bundle/node/child", b"child"),
        ],
    );
    let error = stage_tar_gz(
        &collision_tar,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("colliding TAR entries");
    assert!(error.contains("duplicate or collides"), "{error}");
    assert_empty(&target);

    let roots_zip = temp.path().join("roots.zip");
    write_zip(&roots_zip, &[("one/a", b"a"), ("two/b", b"b")]);
    let error = stage_zip(
        &roots_zip,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("multiple ZIP roots");
    assert!(error.contains("more than one top-level folder"), "{error}");

    let roots_tar = temp.path().join("roots.tar.gz");
    write_tar(
        &roots_tar,
        &[TarEntry::File("one/a", b"a"), TarEntry::File("two/b", b"b")],
    );
    let error = stage_tar_gz(
        &roots_tar,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("multiple TAR roots");
    assert!(error.contains("more than one top-level folder"), "{error}");
    assert_empty(&target);
}

#[test]
fn entry_and_declared_byte_limits_apply_to_every_source() {
    let temp = TempDir::new().expect("temp");
    let target = target_directory(&temp);
    let few = Limits {
        entries: 1,
        bytes: 1024,
    };
    let small = Limits {
        entries: 64,
        bytes: 7,
    };

    let zip = temp.path().join("limits.zip");
    write_zip(&zip, &[("bundle/a", b"aaaa"), ("bundle/b", b"bbbb")]);
    for limits in [few, small] {
        let error = stage_zip(&zip, &target, BundleLayout::NestedSingleRoot, limits)
            .expect_err("ZIP limit");
        assert!(error.contains("more than"), "{error}");
        assert_empty(&target);
    }

    let tar = temp.path().join("limits.tar.gz");
    write_tar(
        &tar,
        &[
            TarEntry::File("bundle/a", b"aaaa"),
            TarEntry::File("bundle/b", b"bbbb"),
        ],
    );
    for limits in [few, small] {
        let error = stage_tar_gz(&tar, &target, BundleLayout::NestedSingleRoot, limits)
            .expect_err("TAR limit");
        assert!(error.contains("more than"), "{error}");
        assert_empty(&target);
    }

    let source = temp.path().join("source");
    fs::create_dir(&source).expect("source");
    fs::write(source.join("a"), b"aaaa").expect("a");
    fs::write(source.join("b"), b"bbbb").expect("b");
    for limits in [few, small] {
        let error = stage_folder(&source, &target, BundleLayout::NestedSingleRoot, limits)
            .expect_err("folder limit");
        assert!(error.contains("more than"), "{error}");
        assert_empty(&target);
    }
}

#[test]
fn actual_copy_limit_is_enforced_even_when_declared_size_lies() {
    let limits = Limits {
        entries: 1,
        bytes: 3,
    };
    let mut declared = 0;
    add_declared(&mut declared, 3, limits).expect("lying declared size");
    let mut remaining = limits.bytes;
    let mut output = Vec::new();
    let error = copy_bounded(
        &mut Cursor::new(b"abcdef"),
        &mut output,
        &mut remaining,
        limits,
        "lying-entry",
    )
    .expect_err("actual bytes exceed the limit");
    assert!(error.contains("more than 3 bytes"), "{error}");
    assert!(output.len() <= 3);

    let mut remaining = limits.bytes;
    let mut output = Vec::new();
    copy_bounded(
        &mut Cursor::new(b"abc"),
        &mut output,
        &mut remaining,
        limits,
        "exact-fit",
    )
    .expect("exact budget fits");
    assert_eq!(output, b"abc");
    assert_eq!(remaining, 0);
}

#[cfg(unix)]
#[test]
fn folder_rejects_symlinks_and_special_files() {
    let temp = TempDir::new().expect("temp");
    let source = temp.path().join("source");
    fs::create_dir(&source).expect("source");
    let outside = temp.path().join("outside");
    fs::write(&outside, b"secret").expect("outside");
    std::os::unix::fs::symlink(&outside, source.join("link")).expect("symlink");
    let target = target_directory(&temp);
    let error = stage_folder(
        &source,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("folder symlink");
    assert!(error.contains("symbolic link"), "{error}");
    assert_empty(&target);

    fs::remove_file(source.join("link")).expect("remove symlink");
    let status = std::process::Command::new("mkfifo")
        .arg(source.join("pipe"))
        .status()
        .expect("run mkfifo");
    assert!(status.success(), "mkfifo failed");
    let error = stage_folder(
        &source,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("folder FIFO");
    assert!(error.contains("not a regular file or directory"), "{error}");
    assert_empty(&target);
}

#[test]
fn folder_rejects_recursive_source_and_staging_overlap() {
    let temp = TempDir::new().expect("temp");
    let source = temp.path().join("source");
    fs::create_dir(&source).expect("source");
    fs::write(source.join("manifest"), b"manifest").expect("manifest");
    let target = source.join("staging");
    let error = stage_folder(
        &source,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("recursive copy");
    assert!(error.contains("must not overlap"), "{error}");
    assert_empty(&target);
    assert_eq!(
        fs::read(source.join("manifest")).expect("source"),
        b"manifest"
    );
}

#[test]
fn flat_layout_rejects_nested_archive_and_folder_entries() {
    let temp = TempDir::new().expect("temp");
    let target = target_directory(&temp);
    let archive = temp.path().join("flat.zip");
    write_zip(&archive, &[("bundle/nested/file", b"no")]);
    let error = stage_zip(
        &archive,
        &target,
        BundleLayout::FlatSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("nested flat ZIP");
    assert!(error.contains("nested folder"), "{error}");

    let source = temp.path().join("source");
    fs::create_dir_all(source.join("nested")).expect("source");
    fs::write(source.join("nested/file"), b"no").expect("file");
    let error = stage_folder(
        &source,
        &target,
        BundleLayout::FlatSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("nested flat folder");
    assert!(error.contains("nested folder"), "{error}");
    assert_empty(&target);
}

#[test]
fn replace_directory_restores_the_old_target_after_an_injected_rename_failure() {
    let temp = TempDir::new().expect("temp");
    let target = temp.path().join("target");
    let staged = temp.path().join("staged");
    fs::create_dir(&target).expect("target");
    fs::create_dir(&staged).expect("staged");
    fs::write(target.join("version"), b"old").expect("old");
    fs::write(staged.join("version"), b"new").expect("new");
    let mut injected = false;
    let error = replace_directory_with(
        &staged,
        &target,
        |from, to| {
            if !injected && from == staged.as_path() && to == target.as_path() {
                injected = true;
                Err(io::Error::other("injected rename failure"))
            } else {
                fs::rename(from, to)
            }
        },
        |path| fs::remove_dir_all(path),
    )
    .expect_err("injected failure");
    assert!(injected);
    assert!(!error.committed && error.changed);
    assert!(error.contains("injected rename failure"), "{error}");
    assert_eq!(fs::read(target.join("version")).expect("restored"), b"old");
    assert_eq!(
        fs::read(staged.join("version")).expect("staged remains"),
        b"new"
    );
    assert!(
        fs::read_dir(temp.path())
            .expect("temp entries")
            .filter_map(Result::ok)
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".replaced-")),
        "restoration left no backup behind"
    );
}

#[test]
fn a_failed_rollback_after_a_committed_replace_reports_the_new_target() {
    let temp = TempDir::new().expect("temp");
    let target = temp.path().join("target");
    let staged = temp.path().join("staged");
    fs::create_dir(&target).expect("target");
    fs::create_dir(&staged).expect("staged");
    fs::write(target.join("version"), b"old").expect("old");
    fs::write(staged.join("version"), b"new").expect("new");
    let error = replace_directory_with(
        &staged,
        &target,
        |from, to| {
            if to
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(".replaced-completed-"))
            {
                return Err(io::Error::other("injected mark failure"));
            }
            if from == target && to == staged {
                return Err(io::Error::other("injected rollback failure"));
            }
            fs::rename(from, to)
        },
        |path| fs::remove_dir_all(path),
    )
    .expect_err("mark and rollback failures");
    assert!(error.committed && error.changed);
    assert!(error.contains("new bundle remains active"), "{error}");
    assert_eq!(
        fs::read(target.join("version")).expect("new target"),
        b"new"
    );
    recover_replacements(temp.path()).expect("present target wins recovery");
    assert_eq!(
        fs::read(target.join("version")).expect("new target"),
        b"new"
    );
}

#[test]
fn raw_metadata_and_directory_payloads_are_rejected() {
    let temp = TempDir::new().expect("temp");
    let target = target_directory(&temp);
    let archive = temp.path().join("metadata.tar.gz");
    write_tar(
        &archive,
        &[TarEntry::TypedFile(
            "bundle/pax",
            EntryType::XHeader,
            b"path=../../outside",
        )],
    );
    let error = stage_tar_gz(
        &archive,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("raw PAX metadata");
    assert!(error.contains("not a regular file or directory"), "{error}");

    let archive = temp.path().join("directory-payload.tar.gz");
    write_tar(
        &archive,
        &[TarEntry::TypedFile(
            "bundle/dir",
            EntryType::Directory,
            b"payload",
        )],
    );
    let error = stage_tar_gz(
        &archive,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("directory payload");
    assert!(error.contains("has a payload"), "{error}");
    assert_empty(&target);
}

#[test]
fn implicit_directories_count_toward_the_entry_limit() {
    let temp = TempDir::new().expect("temp");
    let target = target_directory(&temp);
    let archive = temp.path().join("deep.zip");
    write_zip(&archive, &[("a/b/c/file", b"x")]);
    let error = stage_zip(
        &archive,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits {
            entries: 2,
            bytes: 1024,
        },
    )
    .expect_err("implicit directories must be charged");
    assert!(error.contains("more than the 2"), "{error}");

    let staged = stage_zip(
        &archive,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits {
            entries: 4,
            bytes: 1024,
        },
    )
    .expect("three implicit directories and one file fit");
    drop(staged);
    assert_empty(&target);
}

#[test]
fn path_depth_and_windows_aliases_are_rejected() {
    let temp = TempDir::new().expect("temp");
    let target = target_directory(&temp);
    let deep = format!("bundle/{}file", "d/".repeat(33));
    let archive = temp.path().join("deep.zip");
    write_zip(&archive, &[(deep.as_str(), b"x")]);
    let error = stage_zip(
        &archive,
        &target,
        BundleLayout::NestedSingleRoot,
        Limits::DEFAULT,
    )
    .expect_err("excessive depth");
    assert!(error.contains("unsafe path"), "{error}");

    for (index, name) in ["bundle/masks./file", "bundle/CON/file"]
        .into_iter()
        .enumerate()
    {
        let archive = temp.path().join(format!("alias-{index}.zip"));
        write_zip(&archive, &[(name, b"x")]);
        let error = stage_zip(
            &archive,
            &target,
            BundleLayout::NestedSingleRoot,
            Limits::DEFAULT,
        )
        .expect_err("Windows path alias");
        assert!(error.contains("unsafe path"), "{name}: {error}");
    }
    assert_empty(&target);
}

#[test]
fn cleanup_failures_do_not_roll_back_partially_deleted_bundles() {
    let temp = TempDir::new().expect("temp");
    let target = temp.path().join("target");
    let staged = temp.path().join("staged");
    fs::create_dir(&target).expect("target");
    fs::create_dir(&staged).expect("staged");
    fs::write(target.join("version"), b"old").expect("old");
    fs::write(staged.join("version"), b"new").expect("new");
    let error = replace_directory_with(
        &staged,
        &target,
        |from, to| fs::rename(from, to),
        |backup| {
            // A real recursive deletion can fail after removing some entries. Rolling the backup
            // back now would restore a damaged old bundle and displace the valid new one.
            fs::remove_file(backup.join("version")).expect("partial backup cleanup");
            Err(io::Error::other("injected backup cleanup failure"))
        },
    )
    .expect_err("backup cleanup failure");
    assert!(error.committed && error.changed);
    assert!(error.contains("new bundle remains active"), "{error}");
    assert_eq!(
        fs::read(target.join("version")).expect("installed target"),
        b"new"
    );
    assert!(!staged.exists());

    let error = remove_directory_with(
        &target,
        |from, to| fs::rename(from, to),
        |trash| {
            fs::remove_file(trash.join("version")).expect("partial trash cleanup");
            Err(io::Error::other("injected trash cleanup failure"))
        },
    )
    .expect_err("trash cleanup failure");
    assert!(error.committed && error.changed);
    assert!(error.contains("removal remains in effect"), "{error}");
    assert!(!target.exists());
    assert!(
        fs::read_dir(temp.path())
            .expect("temp entries")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().starts_with(".removed-")),
        "failed cleanup leaves hidden trash for a later attempt"
    );
    recover_replacements(temp.path()).expect("retry completed backup cleanup");
    assert!(
        !target.exists(),
        "a completed backup must not reappear after a later removal"
    );
}

#[test]
fn recovery_restores_missing_targets_and_cleans_completed_backups() {
    let temp = TempDir::new().expect("temp");
    let target = temp.path().join("bundle");
    fs::create_dir(&target).expect("old target");
    fs::write(target.join("version"), b"old").expect("old version");
    let backup = replacement_backup_path(&target);
    fs::rename(&target, &backup).expect("simulate crash before staged rename");

    recover_replacements(temp.path()).expect("restore missing target");
    assert_eq!(fs::read(target.join("version")).expect("restored"), b"old");
    assert!(!backup.exists());

    let backup = replacement_backup_path(&target);
    fs::create_dir(&backup).expect("completed backup");
    fs::write(backup.join("version"), b"old").expect("backup version");
    fs::write(target.join("version"), b"new").expect("new version");
    recover_replacements(temp.path()).expect("clean completed backup");
    assert_eq!(
        fs::read(target.join("version")).expect("new target"),
        b"new"
    );
    assert!(!backup.exists());
}

#[test]
fn zip_preflight_rejects_excess_metadata_before_parsing() {
    let temp = TempDir::new().expect("temp");
    let write_record = |name: &str, entries: u16, central_bytes: u32| {
        let path = temp.path().join(name);
        let mut record = vec![0_u8; 22];
        record[0..4].copy_from_slice(b"PK\x05\x06");
        record[8..10].copy_from_slice(&entries.to_le_bytes());
        record[10..12].copy_from_slice(&entries.to_le_bytes());
        record[12..16].copy_from_slice(&central_bytes.to_le_bytes());
        fs::write(&path, record).expect("write EOCD");
        path
    };

    let path = write_record("entries.zip", 1, 0);
    let mut file = File::open(path).expect("open EOCD");
    let error = preflight_zip(
        &mut file,
        Limits {
            entries: 0,
            bytes: 1024,
        },
    )
    .expect_err("entry limit");
    assert!(error.contains("more than the 0"), "{error}");

    let path = write_record("central.zip", 1, 16 * 1024 * 1024 + 1);
    let mut file = File::open(path).expect("open EOCD");
    let error = preflight_zip(&mut file, Limits::DEFAULT).expect_err("central directory limit");
    assert!(error.contains("central directory is too large"), "{error}");
}

#[test]
fn zip_preflight_handles_truncation_comments_and_zip64_sentinels() {
    let temp = TempDir::new().expect("temp");
    let truncated = temp.path().join("truncated.zip");
    fs::write(&truncated, b"PK\x05\x06").expect("write truncated EOCD");
    let mut file = File::open(&truncated).expect("open truncated EOCD");
    preflight_zip(&mut file, Limits::DEFAULT).expect_err("truncated EOCD is an error, not a panic");

    let write = |name: &str, offset: u32, comment: &[u8], locator: bool| {
        let path = temp.path().join(name);
        let mut bytes = Vec::new();
        if locator {
            bytes.extend_from_slice(b"PK\x06\x07");
            bytes.extend_from_slice(&[0; 16]);
        }
        let mut record = vec![0_u8; 22];
        record[0..4].copy_from_slice(b"PK\x05\x06");
        record[8..10].copy_from_slice(&1_u16.to_le_bytes());
        record[10..12].copy_from_slice(&1_u16.to_le_bytes());
        record[16..20].copy_from_slice(&offset.to_le_bytes());
        record[20..22].copy_from_slice(&(comment.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&record);
        bytes.extend_from_slice(comment);
        fs::write(&path, bytes).expect("write EOCD");
        path
    };

    let path = write("comment.zip", 0, b"PK\x05\x06", false);
    let mut file = File::open(path).expect("open comment EOCD");
    preflight_zip(&mut file, Limits::DEFAULT)
        .expect("signature in the comment is not a second EOCD");

    let mut decoy = vec![0_u8; 22];
    decoy[0..4].copy_from_slice(b"PK\x05\x06");
    let path = write("decoy.zip", 0, &decoy, false);
    let mut file = File::open(path).expect("open decoy EOCD");
    let error = preflight_zip(&mut file, Limits::DEFAULT).expect_err("ambiguous EOCD");
    assert!(error.contains("ambiguous"), "{error}");

    let path = write("offset.zip", u32::MAX, b"", false);
    let mut file = File::open(path).expect("open offset EOCD");
    let error = preflight_zip(&mut file, Limits::DEFAULT).expect_err("ZIP64 offset sentinel");
    assert!(error.contains("ZIP64"), "{error}");

    let path = write("locator.zip", 0, b"", true);
    let mut file = File::open(path).expect("open locator EOCD");
    let error = preflight_zip(&mut file, Limits::DEFAULT).expect_err("ZIP64 locator");
    assert!(error.contains("ZIP64"), "{error}");
}

#[test]
fn zip_preflight_covers_the_parser_search_window() {
    let temp = TempDir::new().expect("temp");
    let path = temp.path().join("window.zip");
    let mut bytes = vec![0_u8; super::archives::ZIP_EOCD_SEARCH_BYTES];
    // The real record is at the start of the parser's window, but outside the old 65,557-byte
    // tail. A decoy at the end must not hide it from preflight.
    bytes[0..4].copy_from_slice(b"PK\x05\x06");
    let decoy = bytes.len() - 22;
    bytes[decoy..decoy + 4].copy_from_slice(b"PK\x05\x06");
    fs::write(&path, bytes).expect("write boundary ZIP");
    let mut file = File::open(path).expect("open boundary ZIP");
    let error = preflight_zip(&mut file, Limits::DEFAULT).expect_err("ambiguous boundary EOCD");
    assert!(error.contains("ambiguous"), "{error}");
}
