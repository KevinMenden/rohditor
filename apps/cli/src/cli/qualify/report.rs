//! The qualification report: one row of checks per file, written as Markdown
//! for people and JSON for tools.

use std::fmt::Write as _;

use serde::Serialize;

/// Outcome of one checklist item for one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Pass,
    /// Works, but needs a look: missing optional data or a value near a limit.
    Warn,
    /// The format is not supported until this is fixed.
    Fail,
}

impl Status {
    const fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
        }
    }
}

/// One checklist item. `item` names the section in `crates/raw/QUALIFICATION.md`.
#[derive(Debug, Clone, Serialize)]
pub(super) struct Check {
    pub(super) item: &'static str,
    pub(super) status: Status,
    pub(super) detail: String,
}

impl Check {
    pub(super) fn pass(item: &'static str, detail: impl Into<String>) -> Self {
        Self {
            item,
            status: Status::Pass,
            detail: detail.into(),
        }
    }

    pub(super) fn warn(item: &'static str, detail: impl Into<String>) -> Self {
        Self {
            item,
            status: Status::Warn,
            detail: detail.into(),
        }
    }

    pub(super) fn fail(item: &'static str, detail: impl Into<String>) -> Self {
        Self {
            item,
            status: Status::Fail,
            detail: detail.into(),
        }
    }
}

/// Every check for one file, plus the images written for visual review.
#[derive(Debug, Serialize)]
pub(super) struct FileReport {
    pub(super) file: String,
    pub(super) camera: Option<String>,
    pub(super) format: Option<String>,
    pub(super) compression: Option<String>,
    pub(super) checks: Vec<Check>,
    pub(super) images: Vec<String>,
}

impl FileReport {
    pub(super) fn worst(&self) -> Status {
        self.checks
            .iter()
            .map(|check| check.status)
            .max()
            .unwrap_or(Status::Pass)
    }
}

#[derive(Debug, Serialize)]
pub(super) struct QualificationReport {
    pub(super) schema_version: u32,
    pub(super) pipeline_version: &'static str,
    pub(super) files: Vec<FileReport>,
}

impl QualificationReport {
    pub(super) fn count(&self, status: Status) -> usize {
        self.files
            .iter()
            .filter(|file| file.worst() == status)
            .count()
    }

    /// The pass/fail table, one row per file and one column per item, followed
    /// by the details of every check that did not pass.
    pub(super) fn markdown(&self) -> String {
        let mut text = String::from("# RAW format qualification\n\n");
        let _ = writeln!(
            text,
            "Rohditor {}. Checklist: `crates/raw/QUALIFICATION.md`.\n",
            self.pipeline_version
        );
        let items = self.items();
        text.push_str(&table_row(
            ["File", "Camera"]
                .into_iter()
                .map(str::to_owned)
                .chain(items.iter().map(|item| (*item).to_owned())),
        ));
        text.push_str(&table_row(std::iter::repeat_n(
            "---".to_owned(),
            items.len() + 2,
        )));
        for file in &self.files {
            let cells = items.iter().map(|item| {
                file.checks
                    .iter()
                    .find(|check| check.item == *item)
                    .map_or("–", |check| check.status.label())
                    .to_owned()
            });
            text.push_str(&table_row(
                [file.file.clone(), file.camera.clone().unwrap_or_default()]
                    .into_iter()
                    .chain(cells),
            ));
        }

        text.push_str("\n## Details\n");
        for file in &self.files {
            let _ = writeln!(text, "\n### {}\n", file.file);
            if let Some(format) = &file.format {
                let _ = writeln!(
                    text,
                    "Format {format}, compression {}.\n",
                    file.compression.as_deref().unwrap_or("unknown")
                );
            }
            for check in &file.checks {
                let _ = writeln!(
                    text,
                    "- **{}** {}: {}",
                    check.status.label(),
                    check.item,
                    check.detail
                );
            }
            if !file.images.is_empty() {
                let _ = writeln!(text, "\nImages: {}", file.images.join(", "));
            }
        }
        text
    }

    /// Item names in checklist order, as they first appear in the files.
    fn items(&self) -> Vec<&'static str> {
        let mut items: Vec<&'static str> = Vec::new();
        for check in self.files.iter().flat_map(|file| &file.checks) {
            if !items.contains(&check.item) {
                items.push(check.item);
            }
        }
        items
    }
}

fn table_row(cells: impl Iterator<Item = String>) -> String {
    let cells: Vec<String> = cells.map(|cell| cell.replace('|', "\\|")).collect();
    format!("| {} |\n", cells.join(" | "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, checks: Vec<Check>) -> FileReport {
        FileReport {
            file: name.to_owned(),
            camera: Some("Maker Body".to_owned()),
            format: Some("ARW".to_owned()),
            compression: None,
            checks,
            images: Vec::new(),
        }
    }

    #[test]
    fn worst_status_decides_the_file_outcome() {
        let report = QualificationReport {
            schema_version: 1,
            pipeline_version: "test",
            files: vec![
                file(
                    "a.raw",
                    vec![Check::pass("decode", ""), Check::warn("optics", "")],
                ),
                file("b.raw", vec![Check::fail("decode", "broken")]),
                file("c.raw", vec![Check::pass("decode", "")]),
            ],
        };

        assert_eq!(report.count(Status::Pass), 1);
        assert_eq!(report.count(Status::Warn), 1);
        assert_eq!(report.count(Status::Fail), 1);
    }

    #[test]
    fn markdown_table_has_one_column_per_item_and_marks_missing_checks() {
        let report = QualificationReport {
            schema_version: 1,
            pipeline_version: "test",
            files: vec![
                file(
                    "a.raw",
                    vec![Check::pass("decode", ""), Check::warn("optics", "no lens")],
                ),
                file("b.raw", vec![Check::fail("decode", "a|b")]),
            ],
        };

        let text = report.markdown();
        assert!(text.contains("| File | Camera | decode | optics |"));
        assert!(text.contains("| a.raw | Maker Body | PASS | WARN |"));
        assert!(text.contains("| b.raw | Maker Body | FAIL | – |"));
        assert!(text.contains("- **WARN** optics: no lens"));
    }
}
