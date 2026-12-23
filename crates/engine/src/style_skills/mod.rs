//! **Style skills**: named looks an agent can find and apply, stored as folders in the open
//! Agent Skills layout.
//!
//! A style skill is a folder `<config directory>/style-skills/<name>/` with
//!
//! - `SKILL.md`: front matter with the `name` (the folder's name) and a `description`, then the
//!   instructions: when to use the look and what to keep per photo;
//! - `preset.json`: a normal **Preset**, the same file the editor saves;
//! - `examples/`: a few before/after images (`.png`, `.jpg`, `.jpeg`, `.webp`).
//!
//! Claude, Codex and other agents read the same layout, so a style skill also works in an
//! agent's own skills folder. A skill that fails a check is skipped and reported, and never hides
//! its siblings. [`create`] writes a new folder and never replaces one.
//!
//! An enabled plugin can share style skills too: the same folders inside a **Preset pack**
//! ([`StyleSkills::with_packs`]).

mod create;
mod skill_md;
#[cfg(test)]
mod tests;

use std::fs;
use std::path::{Path, PathBuf};

use rohditor_plugin::{PluginBundle, resolve_bundle_path};

use crate::named_files::NamedFile as _;
use crate::presets::Preset;

pub use create::{NewStyleSkill, create};

/// The folder inside the configuration directory that holds the style skills.
pub const DIRECTORY: &str = "style-skills";
/// The skill's instructions, and the file that makes a folder a skill.
pub const SKILL_FILE: &str = "SKILL.md";
/// The skill's preset.
pub const PRESET_FILE: &str = "preset.json";
/// The folder of before/after images.
pub const EXAMPLES_DIRECTORY: &str = "examples";

pub(crate) const MAX_SKILLS: usize = 64;
/// The most example images a skill has.
pub const MAX_EXAMPLES: usize = 8;
const MAX_NAME_CHARS: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 1024;
const MAX_SKILL_FILE_BYTES: u64 = 64 * 1024;
const MAX_EXAMPLE_BYTES: u64 = 8 * 1024 * 1024;
const EXAMPLE_EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

/// One style skill read from its folder.
#[derive(Debug, Clone)]
pub struct StyleSkill {
    /// The folder's name: lowercase letters, digits and single hyphens.
    pub name: String,
    /// When an agent should use this look.
    pub description: String,
    /// The Markdown of `SKILL.md` below its front matter.
    pub instructions: String,
    /// The look itself, applied like any other preset.
    pub preset: Preset,
    /// The plugin whose **Preset pack** it comes from; `None` for the user's own.
    pub plugin: Option<String>,
    directory: PathBuf,
    /// Keeps a packed skill's immutable bundle alive when clones are sent to agents or MCP.
    _bundle: Option<PluginBundle>,
    /// File names inside `examples/`, sorted.
    examples: Vec<String>,
}

impl PartialEq for StyleSkill {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.description == other.description
            && self.instructions == other.instructions
            && self.preset == other.preset
            && self.plugin == other.plugin
            && self.directory == other.directory
            && self.examples == other.examples
    }
}

impl StyleSkill {
    /// The file names of the example images, sorted.
    pub fn examples(&self) -> &[String] {
        &self.examples
    }

    /// The path of one of this skill's files, by its path inside the folder: `SKILL.md`,
    /// `preset.json` or `examples/<file>` of a listed example. Any other path (including one
    /// that climbs out of the folder) is `None`.
    pub fn file(&self, relative: &str) -> Option<PathBuf> {
        let known = match relative.split_once('/') {
            None => relative == SKILL_FILE || relative == PRESET_FILE,
            Some((EXAMPLES_DIRECTORY, name)) => self.examples.iter().any(|known| known == name),
            Some(_) => false,
        };
        known.then(|| self.directory.join(relative))
    }
}

/// The style skills found in a configuration directory.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StyleSkills {
    /// In name order.
    pub skills: Vec<StyleSkill>,
    /// One line per skill folder that was skipped, and why.
    pub warnings: Vec<String>,
}

impl StyleSkills {
    /// Read `<config_directory>/style-skills`. A missing folder, or no configuration directory,
    /// is no skills and no warning.
    pub fn load(config_directory: Option<&Path>) -> Self {
        let mut listing = Self::default();
        let Some(root) = config_directory.map(|directory| directory.join(DIRECTORY)) else {
            return listing;
        };
        let Ok(entries) = fs::read_dir(&root) else {
            return listing;
        };
        let mut folders: Vec<_> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .collect();
        folders.sort_by_key(fs::DirEntry::file_name);
        for entry in folders {
            let folder = entry.file_name().to_string_lossy().into_owned();
            // Dot folders hold tooling state, not skills.
            if folder.starts_with('.') {
                continue;
            }
            if listing.skills.len() >= MAX_SKILLS {
                listing.warnings.push(format!(
                    "Skipped style skill {folder}: at most {MAX_SKILLS} are read"
                ));
                continue;
            }
            match read_skill(&entry.path(), &folder) {
                Ok(skill) => listing.skills.push(skill),
                Err(reason) => listing
                    .warnings
                    .push(format!("Skipped style skill {folder}: {reason}")),
            }
        }
        listing
    }

    /// These skills and those of the enabled preset packs, in name order. A name is how an
    /// agent asks for a skill, so a pack's skill whose name is taken is left out and reported.
    #[must_use]
    pub fn with_packs(mut self, packed: &[StyleSkill]) -> Self {
        for skill in packed {
            if self.find(&skill.name).is_some() {
                self.warnings.push(format!(
                    "Skipped style skill {} of the plugin {}: the name is already taken",
                    skill.name,
                    skill.plugin.as_deref().unwrap_or_default()
                ));
            } else {
                self.skills.push(skill.clone());
            }
        }
        self.skills.sort_by(|a, b| a.name.cmp(&b.name));
        self
    }

    /// The skill called `name`.
    pub fn find(&self, name: &str) -> Option<&StyleSkill> {
        self.skills.iter().find(|skill| skill.name == name)
    }
}

/// Read and check the skill in `directory`, whose folder name is `folder`.
fn read_skill(directory: &Path, folder: &str) -> Result<StyleSkill, String> {
    check_name(folder)?;
    let text = read_limited(&directory.join(SKILL_FILE), MAX_SKILL_FILE_BYTES)?;
    let text = String::from_utf8(text).map_err(|_| format!("{SKILL_FILE} is not UTF-8"))?;
    let skill_md = skill_md::parse(&text)?;
    if skill_md.name != folder {
        return Err(format!(
            "the name in {SKILL_FILE} is \"{}\", but the folder is called \"{folder}\"",
            skill_md.name
        ));
    }
    check_description(&skill_md.description)?;
    let preset =
        read_limited(&directory.join(PRESET_FILE), Preset::MAX_FILE_BYTES).and_then(|json| {
            Preset::from_json(&json).map_err(|error| format!("{PRESET_FILE}: {error}"))
        })?;
    Ok(StyleSkill {
        name: skill_md.name,
        description: skill_md.description,
        instructions: skill_md.instructions,
        preset,
        plugin: None,
        directory: directory.to_path_buf(),
        _bundle: None,
        examples: example_names(&directory.join(EXAMPLES_DIRECTORY)),
    })
}

/// Read the skill in the folder `path` of the plugin `bundle`. Like every file of a plugin, its
/// files must not go through symlinks. The returned skill retains `bundle` for later file reads.
pub(crate) fn read_packed(
    bundle: PluginBundle,
    path: &str,
    plugin: &str,
) -> Result<StyleSkill, String> {
    let directory = resolve_bundle_path(bundle.path(), path)?;
    for file in [SKILL_FILE, PRESET_FILE] {
        resolve_bundle_path(bundle.path(), &format!("{path}/{file}"))?;
    }
    let folder = path.rsplit('/').next().unwrap_or(path);
    let mut skill = read_skill(&directory, folder)?;
    skill.examples.retain(|example| {
        resolve_bundle_path(
            bundle.path(),
            &format!("{path}/{EXAMPLES_DIRECTORY}/{example}"),
        )
        .is_ok()
    });
    skill.plugin = Some(plugin.to_owned());
    skill._bundle = Some(bundle);
    Ok(skill)
}

/// Lowercase letters, digits and single hyphens inside, as the Agent Skills layout asks.
pub fn check_name(name: &str) -> Result<(), String> {
    let valid_chars = name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || !valid_chars
        || name.starts_with('-')
        || name.ends_with('-')
        || name.contains("--")
    {
        return Err(format!(
            "\"{name}\" is not a skill name: use at most {MAX_NAME_CHARS} lowercase letters, \
             digits and single hyphens"
        ));
    }
    Ok(())
}

/// Check the text of a new skill before rendering its examples or writing its folder.
///
/// The description limit counts characters, while the [`SKILL_FILE`] limit applies to the bytes
/// of the formatted file.
pub fn check_new(name: &str, description: &str, instructions: &str) -> Result<(), String> {
    check_name(name)?;
    check_description(description)?;
    let skill_bytes = skill_md::format(name, description, instructions).len() as u64;
    if skill_bytes > MAX_SKILL_FILE_BYTES {
        return Err(format!(
            "{SKILL_FILE} would be {skill_bytes} bytes; the limit is {MAX_SKILL_FILE_BYTES} bytes"
        ));
    }
    Ok(())
}

fn check_description(description: &str) -> Result<(), String> {
    let characters = description.chars().count();
    if characters > MAX_DESCRIPTION_CHARS {
        return Err(format!(
            "the description is {characters} characters; the limit is {MAX_DESCRIPTION_CHARS} characters"
        ));
    }
    Ok(())
}

/// The example images of a skill: files of a known image type that are not too large, at most
/// [`MAX_EXAMPLES`], by name. Anything else in the folder is left out.
fn example_names(directory: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let path = entry.path();
            let image = path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    EXAMPLE_EXTENSIONS
                        .iter()
                        .any(|known| known.eq_ignore_ascii_case(extension))
                });
            image
                && entry
                    .metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_EXAMPLE_BYTES)
        })
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    names.truncate(MAX_EXAMPLES);
    names
}

/// The bytes of `path`, refusing a file larger than `limit`.
fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let name = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let meta = fs::metadata(path).map_err(|error| format!("{name}: {error}"))?;
    if meta.len() > limit {
        return Err(format!("{name} is larger than {limit} bytes"));
    }
    fs::read(path).map_err(|error| format!("{name}: {error}"))
}
