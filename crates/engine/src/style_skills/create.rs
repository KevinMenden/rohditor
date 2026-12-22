//! Writing a new style skill folder.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{
    DIRECTORY, EXAMPLES_DIRECTORY, MAX_SKILLS, PRESET_FILE, SKILL_FILE, StyleSkill, StyleSkills,
    check_new, read_skill, skill_md,
};
use crate::named_files::NamedFile as _;
use crate::presets::Preset;
use rohditor_sidecar::write_transactionally;

static NEXT_STAGING: AtomicU64 = AtomicU64::new(0);

/// A style skill to write with [`create`].
#[derive(Debug, Clone, PartialEq)]
pub struct NewStyleSkill {
    pub name: String,
    /// When an agent should use this look; written as one line.
    pub description: String,
    /// The Markdown below the front matter.
    pub instructions: String,
    pub preset: Preset,
    /// The example images: file name and encoded bytes.
    pub examples: Vec<(String, Vec<u8>)>,
}

/// Write `new` to `<config_directory>/style-skills/<name>` and return it as it reads back.
///
/// An existing folder is never replaced. The folder is written under a hidden name, read back
/// with the checks every skill goes through, and only then moved into place, so a failure
/// leaves nothing behind.
pub fn create(config_directory: Option<&Path>, new: &NewStyleSkill) -> Result<StyleSkill, String> {
    check_new(&new.name, &new.description, &new.instructions)?;
    let root = config_directory
        .ok_or("the application has no configuration directory to store this in")?
        .join(DIRECTORY);
    let directory = root.join(&new.name);
    if directory.exists() {
        return Err(format!("{} already exists", directory.display()));
    }
    if StyleSkills::load(config_directory).skills.len() >= MAX_SKILLS {
        return Err(format!("at most {MAX_SKILLS} style skills can be stored"));
    }
    // A dot folder, which `StyleSkills::load` leaves out.
    let staging = root.join(format!(
        ".{}.{}.{}.tmp",
        new.name,
        std::process::id(),
        NEXT_STAGING.fetch_add(1, Ordering::Relaxed)
    ));
    let written = write_files(&staging, new)
        .and_then(|()| read_skill(&staging, &new.name))
        .and_then(|skill| {
            fs::rename(&staging, &directory)
                .map_err(|error| format!("could not write {}: {error}", directory.display()))?;
            Ok(StyleSkill { directory, ..skill })
        });
    if written.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    written
}

fn write_files(directory: &Path, new: &NewStyleSkill) -> Result<(), String> {
    let write = |relative: &Path, bytes: &[u8]| {
        write_transactionally(&directory.join(relative), bytes)
            .map_err(|error| format!("could not write {}: {error}", relative.display()))
    };
    let skill_md = skill_md::format(&new.name, &new.description, &new.instructions);
    write(Path::new(SKILL_FILE), skill_md.as_bytes())?;
    let preset = new.preset.to_json().map_err(|error| error.to_string())?;
    write(Path::new(PRESET_FILE), &preset)?;
    for (name, bytes) in &new.examples {
        write(&Path::new(EXAMPLES_DIRECTORY).join(name), bytes)?;
    }
    Ok(())
}
