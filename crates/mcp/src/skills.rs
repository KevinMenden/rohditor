//! Agent Skills over MCP: the skill `edit-photos`, which teaches an agent how to edit photos with
//! these tools, and the user's **Style skills**, both offered through MCP's Skills extension
//! (`io.modelcontextprotocol/skills`, SEP-2640).
//!
//! A client lists the skills with `skills/list`, looks one up with `skills/get` and reads the
//! files with `resources/read`. For agents whose client does not know the extension, the tool
//! `get_editing_guide` returns the same `SKILL.md`.

use rmcp::model::{
    ReadResourceResult, Resource, ResourceContents, Skill, SkillFrontmatter, SkillResource,
    SkillResources,
};
use rmcp::{tool, tool_router};
use rohditor_engine::style_skills::{StyleSkill, StyleSkills};

use crate::server::PhotoServer;
use crate::style_skills;

/// The general photo-editing skill, built into the server.
const EDIT_PHOTOS: &str = include_str!("../skills/edit-photos/SKILL.md");
/// The URI of its `SKILL.md`, its only file.
const EDIT_PHOTOS_URI: &str = "rohditor://skills/edit-photos/SKILL.md";

/// The most a skill's files may hold together: clients need not load a larger skill.
const MAX_SKILL_BYTES: u64 = 16 * 1024 * 1024;

#[tool_router(router = guide_tools, vis = "pub(crate)")]
impl PhotoServer {
    /// Read how to edit photos with these tools: what to look at first, the order to work in,
    /// how to read `photo_stats`, which tool fits which job, and how to edit a series. Read it
    /// once before your first edit, unless you have loaded the skill `edit-photos`, which is
    /// the same text.
    #[tool(annotations(read_only_hint = true))]
    async fn get_editing_guide(&self) -> String {
        EDIT_PHOTOS.to_owned()
    }
}

/// Every skill the server offers: `edit-photos`, then the style skills. A style skill that the
/// extension cannot carry is left out on its own, since one bad entry fails a whole listing; the
/// style skill tools still serve it.
pub(crate) fn list(styles: &StyleSkills) -> Result<Vec<Skill>, String> {
    let mut skills = vec![edit_photos()?];
    for style in &styles.skills {
        match style_entry(style) {
            Ok(skill) => skills.push(skill),
            Err(reason) => tracing::warn!(
                style = style.name,
                reason,
                "style skill left out of the MCP skills"
            ),
        }
    }
    Ok(skills)
}

/// The skill whose `SKILL.md` is at `uri`; the error says why there is none.
pub(crate) fn get(styles: &StyleSkills, uri: &str) -> Result<Skill, String> {
    if uri == EDIT_PHOTOS_URI {
        return edit_photos();
    }
    let style = (styles.skills.iter())
        .find(|style| style_skills::skill_uri(style) == uri)
        .ok_or_else(|| format!("no skill {uri}"))?;
    style_entry(style)
}

/// `edit-photos` as an MCP resource.
pub(crate) fn resource() -> Result<Resource, String> {
    let skill = edit_photos()?;
    Ok(Resource::new(EDIT_PHOTOS_URI, skill.name())
        .with_title("How to edit photos in Rohditor")
        .with_description(skill.frontmatter.description)
        .with_mime_type("text/markdown"))
}

/// Read the resource at `uri` if it is a file of `edit-photos`.
pub(crate) fn read_resource(uri: &str) -> Option<ReadResourceResult> {
    (uri == EDIT_PHOTOS_URI).then(|| {
        let contents = ResourceContents::text(EDIT_PHOTOS, uri).with_mime_type("text/markdown");
        ReadResourceResult::new(vec![contents])
    })
}

fn edit_photos() -> Result<Skill, String> {
    entry(
        EDIT_PHOTOS_URI,
        EDIT_PHOTOS.as_bytes(),
        vec![SkillResource::from_bytes(
            EDIT_PHOTOS_URI,
            EDIT_PHOTOS.as_bytes(),
        )],
    )
}

/// A style skill with all its files. Their total size is checked before any is read.
fn style_entry(style: &StyleSkill) -> Result<Skill, String> {
    let files = style_skills::files(style);
    let mut total = 0;
    for (uri, path) in &files {
        let meta = std::fs::metadata(path).map_err(|error| format!("{uri}: {error}"))?;
        total += meta.len();
    }
    if total > MAX_SKILL_BYTES {
        return Err(format!(
            "its files are larger than {MAX_SKILL_BYTES} bytes together"
        ));
    }
    let skill_uri = style_skills::skill_uri(style);
    let mut skill_md = Vec::new();
    let mut manifest = Vec::new();
    for (uri, path) in files {
        let bytes = std::fs::read(path).map_err(|error| format!("{uri}: {error}"))?;
        manifest.push(SkillResource::from_bytes(uri.as_str(), &bytes));
        if uri == skill_uri {
            skill_md = bytes;
        }
    }
    entry(&skill_uri, &skill_md, manifest)
}

/// The entry of the skill at `uri`, checked against the extension's rules.
fn entry(uri: &str, skill_md: &[u8], manifest: Vec<SkillResource>) -> Result<Skill, String> {
    let front = front_matter(skill_md)?;
    let skill = Skill::new(uri, front, SkillResources::Files(manifest));
    skill.validate().map_err(|error| error.to_string())?;
    Ok(skill)
}

/// The front matter of a `SKILL.md` with every field its author wrote, which clients compare
/// with the file. (The engine reads only the name and description, and accepts some front
/// matter that is not valid YAML.)
fn front_matter(skill_md: &[u8]) -> Result<SkillFrontmatter, String> {
    let text = std::str::from_utf8(skill_md).map_err(|_| "SKILL.md is not UTF-8")?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines().map(str::trim_end);
    if lines.next() != Some("---") {
        return Err("SKILL.md does not start with front matter".to_owned());
    }
    let yaml: Vec<_> = lines.take_while(|line| *line != "---").collect();
    yaml_serde::from_str(&yaml.join("\n"))
        .map_err(|error| format!("the front matter is not valid YAML: {error}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn front_matter_keeps_every_field() {
        let text = "---\r\nname: a\ndescription: >-\n  Two\n  lines\nlicense: MIT\nmetadata:\n  tags: [warm, film]\n  version: 2\n---\nBody\n---\n";
        assert_eq!(
            serde_json::to_value(front_matter(text.as_bytes()).unwrap()).unwrap(),
            json!({
                "name": "a",
                "description": "Two lines",
                "license": "MIT",
                "metadata": {"tags": ["warm", "film"], "version": 2},
            })
        );
    }

    #[test]
    fn front_matter_that_is_not_yaml_is_an_error() {
        for text in [
            "no front matter",
            "---\nname: a\ndescription: Warm: film\n---\n",
            "---\nname: a\n---\n",
        ] {
            assert!(front_matter(text.as_bytes()).is_err(), "{text}");
        }
    }
}
