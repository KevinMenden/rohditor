//! Reading and writing a `SKILL.md`: the open Agent Skills layout's one required file, YAML front matter
//! (`name`, `description`) followed by Markdown instructions.
//!
//! Only what Rohditor needs is read: the two fields as plain or quoted scalars, with a
//! description that continues over indented lines or a `>` / `|` block. Other keys (such as
//! `license` or a nested `metadata`) are skipped, so a skill written for other agents loads too.

/// The front matter fields of a `SKILL.md`, and the instructions below them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SkillMd {
    pub name: String,
    pub description: String,
    /// The Markdown after the front matter, trimmed.
    pub instructions: String,
}

/// The text of a `SKILL.md` that [`parse`] reads back. The description becomes one line in a
/// YAML block scalar, where no character needs escaping.
pub(super) fn format(name: &str, description: &str, instructions: &str) -> String {
    let description = description
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let instructions = instructions.trim();
    format!("---\nname: {name}\ndescription: >-\n  {description}\n---\n\n{instructions}\n")
}

/// Parse the text of a `SKILL.md`.
pub(super) fn parse(text: &str) -> Result<SkillMd, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Err("SKILL.md must start with a `---` front matter block".to_owned());
    }
    let mut front = Vec::new();
    let mut closed = false;
    for line in lines.by_ref() {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        front.push(line);
    }
    if !closed {
        return Err("the front matter of SKILL.md is not closed by `---`".to_owned());
    }
    let instructions = lines.collect::<Vec<_>>().join("\n").trim().to_owned();
    let field = |key: &str| {
        scalar(&front, key).ok_or_else(|| format!("SKILL.md has no `{key}` in its front matter"))
    };
    Ok(SkillMd {
        name: field("name")?,
        description: field("description")?,
        instructions,
    })
}

/// The value of top-level `key`, if it has a non-empty one.
fn scalar(front: &[&str], key: &str) -> Option<String> {
    let (start, rest) = front.iter().enumerate().find_map(|(index, line)| {
        let rest = line.strip_prefix(key)?.strip_prefix(':')?;
        Some((index, rest.trim()))
    })?;
    // `>`, `|` and their `-` / `+` variants (or nothing) mean the value is on the next lines.
    let on_next_lines = rest.is_empty() || rest.starts_with(['>', '|']);
    let value = if on_next_lines {
        front[start + 1..]
            .iter()
            .take_while(|line| line.starts_with([' ', '\t']) || line.trim().is_empty())
            .map(|line| line.trim())
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        unquote(rest).to_owned()
    };
    (!value.is_empty()).then_some(value)
}

/// `value` without one pair of matching quotes around it.
fn unquote(value: &str) -> &str {
    ['"', '\'']
        .iter()
        .find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote))
        .unwrap_or(value)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn reads_plain_and_quoted_fields_and_the_instructions() {
        let text = "---\nname: warm-film\ndescription: \"Warm, grainy film look\"\nlicense: MIT\n---\n\n# Warm film\n\nKeep each photo's white balance.\n";
        let skill = parse(text).unwrap();
        assert_eq!(skill.name, "warm-film");
        assert_eq!(skill.description, "Warm, grainy film look");
        assert_eq!(
            skill.instructions,
            "# Warm film\n\nKeep each photo's white balance."
        );
    }

    #[test]
    fn a_description_may_continue_on_indented_lines() {
        let folded = "---\nname: a\ndescription: >\n  First line\n  second line\nmetadata:\n  author: me\n---\nBody";
        assert_eq!(parse(folded).unwrap().description, "First line second line");
        let plain = "---\ndescription:\n  Only here\nname: a\n---\n";
        assert_eq!(parse(plain).unwrap().description, "Only here");
    }

    #[test]
    fn a_written_file_reads_back() {
        let text = format(
            "warm-film",
            " \"Warm\": film # look\n--- 'golden hour' ",
            "\n# Use\n\n---\nKeep white balance.\n",
        );
        let skill = parse(&text).unwrap();
        assert_eq!(skill.name, "warm-film");
        assert_eq!(skill.description, "\"Warm\": film # look --- 'golden hour'");
        assert_eq!(skill.instructions, "# Use\n\n---\nKeep white balance.");
    }

    #[test]
    fn a_nested_key_of_the_same_name_is_not_a_field() {
        let text = "---\nmetadata:\n  name: other\nname: real\ndescription: d\n---\n";
        assert_eq!(parse(text).unwrap().name, "real");
    }

    #[test]
    fn missing_pieces_are_named() {
        assert!(parse("name: a\n").unwrap_err().contains("front matter"));
        assert!(
            parse("---\nname: a\ndescription: d\n")
                .unwrap_err()
                .contains("not closed")
        );
        assert!(
            parse("---\nname: a\n---\n")
                .unwrap_err()
                .contains("`description`")
        );
        assert!(
            parse("---\nname:\ndescription: d\n---\n")
                .unwrap_err()
                .contains("`name`")
        );
    }
}
