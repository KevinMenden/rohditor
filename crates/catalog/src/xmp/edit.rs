//! Byte-range edits to a text, applied in one pass.
//!
//! Merging into someone else's XMP file must leave everything it does not touch
//! byte for byte as it was, so the merge describes its changes as edits to the
//! original text instead of writing the document out again.

use std::ops::Range;

use super::XmpError;

/// Replacements, insertions and deletions of ranges of one text.
#[derive(Debug, Default)]
pub(super) struct Edits {
    edits: Vec<(Range<usize>, String)>,
}

impl Edits {
    pub fn replace(&mut self, range: Range<usize>, text: impl Into<String>) {
        self.edits.push((range, text.into()));
    }

    pub fn insert(&mut self, position: usize, text: impl Into<String>) {
        self.replace(position..position, text);
    }

    pub fn delete(&mut self, range: Range<usize>) {
        self.replace(range, String::new());
    }

    /// `source` with the edits made. Edits at one position keep the order they
    /// were added in; edits whose ranges overlap are an error.
    pub fn apply(mut self, source: &str) -> Result<String, XmpError> {
        // Stable, so insertions at one position stay in order.
        self.edits.sort_by_key(|(range, _)| range.start);
        let mut out = String::with_capacity(source.len());
        let mut cursor = 0;
        for (range, text) in self.edits {
            if range.start < cursor || range.end > source.len() || range.start > range.end {
                return Err(XmpError::Malformed("overlapping edits".to_owned()));
            }
            out.push_str(&source[cursor..range.start]);
            out.push_str(&text);
            cursor = range.end;
        }
        out.push_str(&source[cursor..]);
        Ok(out)
    }
}

/// `range` widened to take its whole line with it when nothing else is on the
/// line before it: the indentation and the line break in front are removed too.
pub(super) fn widen_to_line(source: &str, range: Range<usize>) -> Range<usize> {
    let bytes = source.as_bytes();
    let mut start = range.start;
    while start > 0 && matches!(bytes[start - 1], b' ' | b'\t') {
        start -= 1;
    }
    if start > 0 && bytes[start - 1] == b'\n' {
        start -= 1;
        if start > 0 && bytes[start - 1] == b'\r' {
            start -= 1;
        }
        return start..range.end;
    }
    // Something else is on the line: remove only the range itself.
    range
}

/// The whitespace in front of `position` on its line, if the line holds
/// nothing else before it.
pub(super) fn indentation_at(source: &str, position: usize) -> &str {
    let line_start = source[..position].rfind('\n').map_or(0, |index| index + 1);
    let prefix = &source[line_start..position];
    if prefix.chars().all(|c| c == ' ' || c == '\t') {
        prefix
    } else {
        ""
    }
}

/// `position` moved back over the whitespace before it.
pub(super) fn back_over_whitespace(source: &str, position: usize) -> usize {
    position - (source[..position].len() - source[..position].trim_end().len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_apply_in_position_order_and_keep_insertions_in_order() {
        let mut edits = Edits::default();
        edits.insert(3, "Y");
        edits.replace(5..7, "!");
        edits.insert(3, "Z");
        edits.delete(0..1);
        assert_eq!(edits.apply("abcdefgh").unwrap_or_default(), "bcYZde!h");
    }

    #[test]
    fn overlapping_edits_are_an_error() {
        let mut edits = Edits::default();
        edits.replace(0..4, "x");
        edits.replace(2..3, "y");
        assert!(edits.apply("abcdef").is_err());
    }

    #[test]
    fn a_line_is_widened_only_when_it_holds_nothing_else() {
        let text = "<a>\n  <b/>\n</a>";
        assert_eq!(widen_to_line(text, 6..10), 3..10);
        let inline = "<a><b/></a>";
        assert_eq!(widen_to_line(inline, 3..7), 3..7);
        assert_eq!(indentation_at(text, 6), "  ");
        assert_eq!(indentation_at(inline, 3), "");
        assert_eq!(back_over_whitespace("ab \n ", 5), 2);
    }
}
