//! Hardened, transactional staging for model packages and plugin bundles.
//!
//! Every source is unpacked or copied below a hidden scratch directory beside its eventual
//! target. The caller validates the staged bundle and then uses [`replace_directory`]. Dropping
//! [`StagedBundle`] or [`Scratch`] removes anything that was not moved out. Replacement is two
//! renames with rollback, not a crash-atomic exchange; interrupted swaps are recovered on the next
//! registry scan, which is serialized with replacement.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

mod archives;
mod folder;

pub(crate) use archives::{extract_zip, preflight_zip, stage_tar_gz, stage_zip};
pub(crate) use folder::stage_folder;

/// Caps on what a source may unpack or copy to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) entries: usize,
    pub(crate) bytes: u64,
}

impl Limits {
    /// Far above the largest darktable packages (a few hundred MB, a handful of files).
    pub(crate) const DEFAULT: Self = Self {
        entries: 64,
        bytes: 4 << 30,
    };
}

/// The directory layout accepted inside an archive or below a local bundle root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BundleLayout {
    /// One top-level directory with files directly inside it, as `.dtmodel` packages require.
    FlatSingleRoot,
    /// One top-level directory with arbitrarily nested files and directories, as plugins use.
    NestedSingleRoot,
}

/// A staged bundle root and the hidden scratch directory that cleans it up on drop.
#[derive(Debug)]
pub(crate) struct StagedBundle {
    _scratch: Scratch,
    root: PathBuf,
}

impl StagedBundle {
    fn new(scratch: Scratch, root: &str) -> Self {
        let root = scratch.path().join(root);
        Self {
            _scratch: scratch,
            root,
        }
    }

    /// The staged bundle directory. It remains valid until this guard is dropped.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    File,
    Directory,
}

struct ParsedEntry {
    path: String,
    components: Vec<String>,
    kind: EntryKind,
}

struct LexicalPath {
    path: String,
    components: Vec<String>,
    directory_hint: bool,
}

fn parse_entry(name: &str, kind: EntryKind, layout: BundleLayout) -> Result<ParsedEntry, String> {
    let lexical = lexical_path(name)?;
    if lexical.directory_hint && kind == EntryKind::File {
        return Err(format!("the archive entry '{name}' has an unsafe path"));
    }
    match layout {
        BundleLayout::FlatSingleRoot => match (kind, lexical.components.len()) {
            (EntryKind::Directory, 1) | (EntryKind::File, 2) => {}
            (EntryKind::File, 1) => {
                return Err(format!(
                    "the archive entry '{name}' is not inside the package's top-level folder"
                ));
            }
            _ => {
                return Err(format!(
                    "the archive entry '{name}' is in a nested folder, which packages do not use"
                ));
            }
        },
        BundleLayout::NestedSingleRoot
            if kind == EntryKind::File && lexical.components.len() == 1 =>
        {
            return Err(format!(
                "the archive entry '{name}' is not inside the bundle's top-level folder"
            ));
        }
        BundleLayout::NestedSingleRoot => {}
    }
    Ok(ParsedEntry {
        path: lexical.path,
        components: lexical.components,
        kind,
    })
}

/// Validate the portable, relative `/` syntax shared by archives and copied folders.
fn lexical_path(name: &str) -> Result<LexicalPath, String> {
    const MAX_PATH_BYTES: usize = 1024;
    const MAX_PATH_COMPONENTS: usize = 32;

    let unsafe_name = || format!("the archive entry '{name}' has an unsafe path");
    if name.is_empty()
        || name.len() > MAX_PATH_BYTES
        || name.starts_with('/')
        || name.contains(['\\', '\0'])
    {
        return Err(unsafe_name());
    }
    let directory_hint = name.ends_with('/');
    let path = name.strip_suffix('/').unwrap_or(name);
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() > MAX_PATH_COMPONENTS || parts.iter().any(|part| !portable_component(part)) {
        return Err(unsafe_name());
    }
    Ok(LexicalPath {
        path: path.to_owned(),
        components: parts.into_iter().map(str::to_owned).collect(),
        directory_hint,
    })
}

pub(crate) fn portable_component(part: &str) -> bool {
    if part.is_empty()
        || part == "."
        || part == ".."
        || part.contains(':')
        || part.ends_with('.')
        || part.ends_with(' ')
    {
        return false;
    }
    let stem = part.split('.').next().unwrap_or(part);
    ![
        "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3", "COM4", "COM5",
        "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7",
        "LPT8", "LPT9",
    ]
    .into_iter()
    .any(|device| stem.eq_ignore_ascii_case(device))
}

fn check_root(root: &mut Option<String>, entry: &ParsedEntry) -> Result<(), String> {
    let entry_root = &entry.components[0];
    match root {
        None => *root = Some(entry_root.clone()),
        Some(first) if first != entry_root => {
            return Err(format!(
                "the archive has more than one top-level folder ('{first}' and '{entry_root}')"
            ));
        }
        Some(_) => {}
    }
    Ok(())
}

/// Tracks explicit and implied directories so duplicates and file/directory collisions are
/// rejected even when an archive omits directory entries or lists them after their children.
/// Memory and entry use are bounded too: deeply nested paths cannot create uncharged folders or
/// quadratic amounts of path storage.
#[derive(Default)]
struct SeenEntries {
    files: HashSet<String>,
    directories: HashSet<String>,
    implicit_directories: HashSet<String>,
    tracked_bytes: usize,
}

impl SeenEntries {
    const MAX_TRACKED_PATH_BYTES: usize = 1 << 20;

    fn charge_path(&mut self, path: &str) -> Result<(), String> {
        self.tracked_bytes = self
            .tracked_bytes
            .checked_add(path.len())
            .ok_or_else(|| "the archive path metadata is too large".to_owned())?;
        if self.tracked_bytes > Self::MAX_TRACKED_PATH_BYTES {
            return Err("the archive path metadata is too large".to_owned());
        }
        Ok(())
    }

    fn insert(
        &mut self,
        entry: &ParsedEntry,
        entries: &mut usize,
        limits: Limits,
        count_explicit: bool,
    ) -> Result<(), String> {
        let collision = || {
            format!(
                "the archive entry '{}' is a duplicate or collides with another entry",
                entry.path
            )
        };
        let mut ancestor = String::new();
        for component in &entry.components[..entry.components.len() - 1] {
            if !ancestor.is_empty() {
                ancestor.push('/');
            }
            ancestor.push_str(component);
            if self.files.contains(&ancestor) {
                return Err(collision());
            }
            if !self.directories.contains(&ancestor)
                && self.implicit_directories.insert(ancestor.clone())
            {
                self.charge_path(&ancestor)?;
                add_entry(entries, limits, "archive")?;
            }
        }
        match entry.kind {
            EntryKind::File => {
                if self.files.contains(&entry.path)
                    || self.directories.contains(&entry.path)
                    || self.implicit_directories.contains(&entry.path)
                {
                    return Err(collision());
                }
                if count_explicit {
                    add_entry(entries, limits, "archive")?;
                }
                self.charge_path(&entry.path)?;
                self.files.insert(entry.path.clone());
            }
            EntryKind::Directory => {
                if self.files.contains(&entry.path) || self.directories.contains(&entry.path) {
                    return Err(collision());
                }
                let was_implicit = self.implicit_directories.remove(&entry.path);
                if !was_implicit {
                    if count_explicit {
                        add_entry(entries, limits, "archive")?;
                    }
                    self.charge_path(&entry.path)?;
                }
                self.directories.insert(entry.path.clone());
            }
        }
        Ok(())
    }
}

fn add_entry(entries: &mut usize, limits: Limits, source: &str) -> Result<(), String> {
    *entries = entries
        .checked_add(1)
        .ok_or_else(|| entry_oversized(limits, source))?;
    if *entries > limits.entries {
        return Err(entry_oversized(limits, source));
    }
    Ok(())
}

fn entry_oversized(limits: Limits, source: &str) -> String {
    format!("the {source} has more than the {} allowed", limits.entries)
}

fn add_declared(declared: &mut u64, size: u64, limits: Limits) -> Result<(), String> {
    *declared = declared
        .checked_add(size)
        .ok_or_else(|| oversized(limits))?;
    if *declared > limits.bytes {
        return Err(oversized(limits));
    }
    Ok(())
}

/// Copy at most the remaining byte budget, reading one extra byte to detect lying metadata.
fn copy_bounded(
    input: &mut dyn Read,
    output: &mut dyn Write,
    remaining: &mut u64,
    limits: Limits,
    name: &str,
) -> Result<(), String> {
    const BUFFER: usize = 64 * 1024;
    let mut buffer = [0_u8; BUFFER];
    loop {
        let allowance = remaining.saturating_add(1).min(BUFFER as u64) as usize;
        let count = match input.read(&mut buffer[..allowance]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(format!("could not read '{name}': {error}")),
            Ok(0) => return Ok(()),
            Ok(count) => count,
        };
        if count as u64 > *remaining {
            return Err(oversized(limits));
        }
        output
            .write_all(&buffer[..count])
            .map_err(|error| format!("could not write '{name}': {error}"))?;
        *remaining -= count as u64;
    }
}

fn oversized(limits: Limits) -> String {
    format!("the source unpacks to more than {} bytes", limits.bytes)
}

/// Makes the names of staging and backup directories unique within the process.
static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

/// A unique hidden path in `directory`, which registries never list.
pub(crate) fn scratch_path(directory: &Path, purpose: &str) -> PathBuf {
    let sequence = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
    directory.join(format!(".{purpose}-{}-{sequence}", std::process::id()))
}

/// A hidden staging directory, removed with whatever is left in it when dropped.
#[derive(Debug)]
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    pub(crate) fn create(directory: &Path, purpose: &str) -> Result<Self, String> {
        let path = scratch_path(directory, purpose);
        fs::create_dir(&path)
            .map_err(|error| format!("could not create {}: {error}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn create_scratch(directory: &Path, purpose: &str) -> Result<Scratch, String> {
    fs::create_dir_all(directory)
        .map_err(|error| format!("could not create {}: {error}", directory.display()))?;
    Scratch::create(directory, purpose)
}

/// Serialize replacement and registry scans of one directory. The OS rename is still two steps,
/// but another scan in this process cannot observe the interval between them.
pub(crate) fn directory_lock(directory: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut locks = locks.lock().unwrap_or_else(|error| error.into_inner());
    Arc::clone(
        locks
            .entry(directory.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

/// Move `staged` to `target`, replacing what is there. The old directory is moved aside first and
/// restoration is attempted if the second rename fails. This is not a crash-atomic exchange;
/// [`recover_replacements`] finishes or rolls back an interrupted swap on the next scan.
pub(crate) fn replace_directory(staged: &Path, target: &Path) -> Result<(), StagingError> {
    let parent = target.parent().unwrap_or(target);
    let lock = directory_lock(parent);
    let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
    replace_directory_with(
        staged,
        target,
        |from, to| fs::rename(from, to),
        |path| fs::remove_dir_all(path),
    )
}

/// A replacement/removal error and what may already have changed on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StagingError {
    pub message: String,
    /// The requested new state is active; only cleanup or recovery remains uncertain.
    pub committed: bool,
    /// A rename or cleanup may have changed the previous state, so callers should refresh it.
    pub changed: bool,
}

impl StagingError {
    fn before(message: String) -> Self {
        Self {
            message,
            committed: false,
            changed: false,
        }
    }

    fn after(message: String, committed: bool) -> Self {
        Self {
            message,
            committed,
            changed: true,
        }
    }
}

impl std::fmt::Display for StagingError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for StagingError {}

impl std::ops::Deref for StagingError {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.message
    }
}

impl From<StagingError> for String {
    fn from(error: StagingError) -> Self {
        error.message
    }
}

fn replacement_backup_path(target: &Path) -> PathBuf {
    let parent = target.parent().unwrap_or(target);
    let sequence = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
    let id = target.file_name().unwrap_or_default().to_string_lossy();
    parent.join(format!(".replaced-{}-{sequence}-{id}", std::process::id()))
}

fn completed_backup_path(backup: &Path) -> PathBuf {
    let parent = backup.parent().unwrap_or(backup);
    let name = backup
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .strip_prefix(".replaced-")
        .map(str::to_owned)
        .unwrap_or_default();
    parent.join(format!(".replaced-completed-{name}"))
}

fn replace_directory_with(
    staged: &Path,
    target: &Path,
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
    mut remove_dir_all: impl FnMut(&Path) -> io::Result<()>,
) -> Result<(), StagingError> {
    let failed = |error| format!("could not install to {}: {error}", target.display());
    match fs::symlink_metadata(target) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return rename(staged, target).map_err(|error| StagingError::before(failed(error)));
        }
        Err(error) => return Err(StagingError::before(failed(error))),
        Ok(_) => {}
    }
    let backup = replacement_backup_path(target);
    rename(target, &backup).map_err(|error| StagingError::before(failed(error)))?;
    if let Err(error) = rename(staged, target) {
        return match rename(&backup, target) {
            Ok(()) => Err(StagingError::after(failed(error), false)),
            Err(restore) => Err(StagingError::after(
                format!(
                    "{}; could not restore the previous directory: {restore}",
                    failed(error)
                ),
                false,
            )),
        };
    }
    // Once the new target exists, the old backup must never be restored—even if a later removal
    // makes the target missing. Mark it completed before attempting any destructive cleanup.
    let completed = completed_backup_path(&backup);
    if let Err(mark) = rename(&backup, &completed) {
        // No backup bytes have been deleted yet, so rolling back is still safe. If that also
        // fails, recovery retains the uncommitted name and reports the uncertainty.
        return match rename(target, staged) {
            Ok(()) => match rename(&backup, target) {
                Ok(()) => Err(StagingError::after(
                    format!(
                        "could not mark the backup of {} as completed: {mark}; the previous bundle was restored",
                        target.display()
                    ),
                    false,
                )),
                Err(restore) => Err(StagingError::after(
                    format!(
                        "could not mark the backup of {} as completed: {mark}; could not restore the previous bundle: {restore}",
                        target.display()
                    ),
                    false,
                )),
            },
            Err(rollback) => Err(StagingError::after(
                format!(
                    "could not mark the backup of {} as completed: {mark}; the new bundle remains active but could not be moved aside for rollback: {rollback}",
                    target.display()
                ),
                true,
            )),
        };
    }
    if let Err(cleanup) = remove_dir_all(&completed) {
        // Cleanup may already have deleted part of the backup. Never roll back over the new
        // target or claim the old bundle is intact; recovery only retries completed cleanup.
        return Err(StagingError::after(
            format!(
                "installed {} but could not remove backup {}: {cleanup}; the new bundle remains active",
                target.display(),
                completed.display()
            ),
            true,
        ));
    }
    Ok(())
}

/// Finish or roll back replacements interrupted between their two renames. A missing target is
/// restored only from an uncommitted backup; a present target means the new bundle won. Backups
/// marked completed are only cleaned, never restored, even after a later removal. Errors retain
/// the backup for another attempt.
pub(crate) fn recover_replacements(directory: &Path) -> Result<(), String> {
    let lock = directory_lock(directory);
    let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("could not read {}: {error}", directory.display())),
    };
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("could not read {}: {error}", directory.display()))?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let (completed, rest) = if let Some(rest) = name.strip_prefix(".replaced-completed-") {
            (true, rest)
        } else if let Some(rest) = name.strip_prefix(".replaced-") {
            (false, rest)
        } else {
            continue;
        };
        let Some(target) = (|| {
            let mut parts = rest.splitn(3, '-');
            parts.next()?;
            parts.next()?;
            let id = parts.next()?;
            portable_component(id).then(|| directory.join(id))
        })() else {
            continue;
        };
        let backup = entry.path();
        if completed {
            // A completed replacement is never rolled back, including after a later removal.
            fs::remove_dir_all(&backup).map_err(|error| {
                format!("could not remove backup {}: {error}", backup.display())
            })?;
            continue;
        }
        match fs::symlink_metadata(&target) {
            Ok(_) => fs::remove_dir_all(&backup).map_err(|error| {
                format!("could not remove backup {}: {error}", backup.display())
            })?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::rename(&backup, &target).map_err(|error| {
                    format!(
                        "could not restore {} from {}: {error}",
                        target.display(),
                        backup.display()
                    )
                })?;
            }
            Err(error) => {
                return Err(format!("could not inspect {}: {error}", target.display()));
            }
        }
    }
    Ok(())
}

/// Remove a directory by renaming it to a hidden sibling first, then deleting the hidden trash.
pub(crate) fn remove_directory(path: &Path) -> Result<PathBuf, StagingError> {
    remove_directory_with(
        path,
        |from, to| fs::rename(from, to),
        |path| fs::remove_dir_all(path),
    )
}

fn remove_directory_with(
    path: &Path,
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
    mut remove_dir_all: impl FnMut(&Path) -> io::Result<()>,
) -> Result<PathBuf, StagingError> {
    let parent = path.parent().unwrap_or(path);
    let lock = directory_lock(parent);
    let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
    let trash = scratch_path(parent, "removed");
    rename(path, &trash).map_err(|error| {
        StagingError::before(format!("could not remove {}: {error}", path.display()))
    })?;
    if let Err(cleanup) = remove_dir_all(&trash) {
        // As with replacement cleanup, deletion may be partial. The requested removal already
        // happened, so leave the hidden trash for a later cleanup rather than restoring damage.
        return Err(StagingError::after(
            format!(
                "removed {} but could not clean {}: {cleanup}; the removal remains in effect",
                path.display(),
                trash.display()
            ),
            true,
        ));
    }
    Ok(path.to_owned())
}

fn io_error(error: io::Error) -> String {
    format!("could not unpack the archive: {error}")
}

#[cfg(test)]
mod tests;
