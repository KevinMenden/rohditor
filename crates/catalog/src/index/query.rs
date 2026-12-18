//! Query model and parameterized SQL builder for searching the catalog index.

use rusqlite::types::Value;
use serde::{Deserialize, Serialize};

use crate::marks::{ColorLabel, MAX_RATING, MarksFilter, PickFlag};

/// Tolerance applied to floating-point range filters (`aperture`,
/// `focal_length`) so EXIF rationals such as `28/10` always match `2.8`.
const FLOAT_RANGE_EPSILON: f64 = 1e-4;

/// Criteria for searching the catalog index and defining a **Smart collection**.
///
/// All set fields are combined with logical AND. Blank strings are treated as
/// unset.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IndexQuery {
    /// Free-text search matched case-insensitively against filename, path,
    /// camera, lens, and keywords.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Exact (case-insensitive) match on the normalized camera label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<String>,
    /// Exact (case-insensitive) match on the lens label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lens: Option<String>,
    /// Inclusive lower bound on capture date (`YYYY-MM-DD` or `YYYY-MM-DD HH:MM:SS`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_from: Option<String>,
    /// Inclusive upper bound on capture date (`YYYY-MM-DD` or `YYYY-MM-DD HH:MM:SS`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_to: Option<String>,
    /// Minimum ISO sensitivity (inclusive).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iso_min: Option<u32>,
    /// Maximum ISO sensitivity (inclusive).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iso_max: Option<u32>,
    /// Minimum f-number aperture (inclusive).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aperture_min: Option<f64>,
    /// Maximum f-number aperture (inclusive).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aperture_max: Option<f64>,
    /// Minimum focal length in mm (inclusive).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focal_length_min: Option<f64>,
    /// Maximum focal length in mm (inclusive).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focal_length_max: Option<f64>,
    /// Minimum star rating (0 to 5).
    #[serde(skip_serializing_if = "is_zero")]
    pub min_rating: u8,
    /// Required color label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<ColorLabel>,
    /// Required pick flag.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flag: Option<PickFlag>,
    /// Required keyword (case-insensitive).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyword: Option<String>,
}

const fn is_zero(value: &u8) -> bool {
    *value == 0
}

impl IndexQuery {
    /// Return a copy with trimmed strings, blank strings turned into `None`,
    /// non-finite floats cleared, and `min_rating` clamped to [`MAX_RATING`].
    #[must_use]
    pub fn normalized(&self) -> Self {
        Self {
            text: trim_non_empty(self.text.as_deref()),
            camera: trim_non_empty(self.camera.as_deref()),
            lens: trim_non_empty(self.lens.as_deref()),
            date_from: trim_non_empty(self.date_from.as_deref()).map(|date| normalize_date(&date)),
            date_to: trim_non_empty(self.date_to.as_deref()).map(|date| normalize_date(&date)),
            iso_min: self.iso_min,
            iso_max: self.iso_max,
            aperture_min: self.aperture_min.filter(|value| value.is_finite()),
            aperture_max: self.aperture_max.filter(|value| value.is_finite()),
            focal_length_min: self.focal_length_min.filter(|value| value.is_finite()),
            focal_length_max: self.focal_length_max.filter(|value| value.is_finite()),
            min_rating: self.min_rating.min(MAX_RATING),
            label: self.label,
            flag: self.flag,
            keyword: trim_non_empty(self.keyword.as_deref()),
        }
    }

    /// Whether no search text or filter is active.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        let normalized = self.normalized();
        normalized.text.is_none()
            && normalized.camera.is_none()
            && normalized.lens.is_none()
            && normalized.date_from.is_none()
            && normalized.date_to.is_none()
            && normalized.iso_min.is_none()
            && normalized.iso_max.is_none()
            && normalized.aperture_min.is_none()
            && normalized.aperture_max.is_none()
            && normalized.focal_length_min.is_none()
            && normalized.focal_length_max.is_none()
            && normalized.min_rating == 0
            && normalized.label.is_none()
            && normalized.flag.is_none()
            && normalized.keyword.is_none()
    }

    /// Number of structured filter groups active (excluding free-text `text`).
    #[must_use]
    pub fn active_filter_count(&self) -> usize {
        let q = self.normalized();
        let mut count = 0;
        if q.camera.is_some() {
            count += 1;
        }
        if q.lens.is_some() {
            count += 1;
        }
        if q.date_from.is_some() || q.date_to.is_some() {
            count += 1;
        }
        if q.iso_min.is_some() || q.iso_max.is_some() {
            count += 1;
        }
        if q.aperture_min.is_some() || q.aperture_max.is_some() {
            count += 1;
        }
        if q.focal_length_min.is_some() || q.focal_length_max.is_some() {
            count += 1;
        }
        if q.min_rating > 0 {
            count += 1;
        }
        if q.label.is_some() {
            count += 1;
        }
        if q.flag.is_some() {
            count += 1;
        }
        if q.keyword.is_some() {
            count += 1;
        }
        count
    }

    /// The marks portion of this query as a [`MarksFilter`].
    #[must_use]
    pub const fn marks_filter(&self) -> MarksFilter {
        MarksFilter {
            min_rating: self.min_rating,
            label: self.label,
            flag: self.flag,
        }
    }

    /// Short human-readable summary of the active criteria.
    #[must_use]
    pub fn summary(&self) -> String {
        let q = self.normalized();
        let mut parts = Vec::new();
        if let Some(text) = q.text {
            parts.push(format!("\"{text}\""));
        }
        if let Some(camera) = q.camera {
            parts.push(camera);
        }
        if let Some(lens) = q.lens {
            parts.push(lens);
        }
        match (q.date_from, q.date_to) {
            (Some(from), Some(to)) => parts.push(format!("{from}..{to}")),
            (Some(from), None) => parts.push(format!("from {from}")),
            (None, Some(to)) => parts.push(format!("until {to}")),
            (None, None) => {}
        }
        match (q.iso_min, q.iso_max) {
            (Some(min), Some(max)) => parts.push(format!("ISO {min}–{max}")),
            (Some(min), None) => parts.push(format!("ISO {min}+")),
            (None, Some(max)) => parts.push(format!("ISO ≤{max}")),
            (None, None) => {}
        }
        match (q.aperture_min, q.aperture_max) {
            (Some(min), Some(max)) => parts.push(format!("f/{min:.1}–f/{max:.1}")),
            (Some(min), None) => parts.push(format!("f/{min:.1}+")),
            (None, Some(max)) => parts.push(format!("≤f/{max:.1}")),
            (None, None) => {}
        }
        match (q.focal_length_min, q.focal_length_max) {
            (Some(min), Some(max)) => parts.push(format!("{min:.0}–{max:.0} mm")),
            (Some(min), None) => parts.push(format!("{min:.0}+ mm")),
            (None, Some(max)) => parts.push(format!("≤{max:.0} mm")),
            (None, None) => {}
        }
        if q.min_rating > 0 {
            parts.push(format!("{}+★", q.min_rating));
        }
        if let Some(label) = q.label {
            parts.push(label.label().to_owned());
        }
        if let Some(flag) = q.flag {
            parts.push(flag.label().to_owned());
        }
        if let Some(keyword) = q.keyword {
            parts.push(format!("#{keyword}"));
        }
        if parts.is_empty() {
            "All indexed photos".to_owned()
        } else {
            parts.join(" · ")
        }
    }
}

/// Build the parameterized `SELECT` statement and bound values for `query`.
pub(crate) fn build_query_sql(query: &IndexQuery) -> (String, Vec<Value>) {
    let q = query.normalized();
    let mut clauses: Vec<&'static str> = Vec::new();
    let mut params: Vec<Value> = Vec::new();

    if let Some(text) = q.text {
        // SQLite's `LIKE` folds ASCII case only, so the columns are matched with the text as
        // typed (non-ASCII letters match in their own case). `keyword_lower` is lowercased by
        // Rust, Unicode-aware, when written, so its pattern is lowercased the same way.
        let pattern = format!("%{}%", escape_like(&text));
        let keyword_pattern = format!("%{}%", escape_like(&text.to_lowercase()));
        clauses.push(
            "(p.file_name LIKE ? ESCAPE '\\' \
             OR p.path LIKE ? ESCAPE '\\' \
             OR COALESCE(p.camera_label, '') LIKE ? ESCAPE '\\' \
             OR COALESCE(p.lens_label, '') LIKE ? ESCAPE '\\' \
             OR EXISTS (SELECT 1 FROM photo_keywords pk \
                        WHERE pk.photo_path = p.path \
                        AND pk.keyword_lower LIKE ? ESCAPE '\\'))",
        );
        for _ in 0..4 {
            params.push(Value::Text(pattern.clone()));
        }
        params.push(Value::Text(keyword_pattern));
    }
    if let Some(camera) = q.camera {
        clauses.push("p.camera_label = ? COLLATE NOCASE");
        params.push(Value::Text(camera));
    }
    if let Some(lens) = q.lens {
        clauses.push("p.lens_label = ? COLLATE NOCASE");
        params.push(Value::Text(lens));
    }
    if let Some(date_from) = q.date_from {
        clauses.push("p.captured_at >= ?");
        params.push(Value::Text(date_from));
    }
    if let Some(date_to) = q.date_to {
        let upper = if date_to.len() == 10 {
            format!("{date_to} 23:59:59")
        } else {
            date_to
        };
        clauses.push("p.captured_at <= ?");
        params.push(Value::Text(upper));
    }
    if let Some(iso_min) = q.iso_min {
        clauses.push("p.iso >= ?");
        params.push(Value::Integer(i64::from(iso_min)));
    }
    if let Some(iso_max) = q.iso_max {
        clauses.push("p.iso <= ?");
        params.push(Value::Integer(i64::from(iso_max)));
    }
    if let Some(aperture_min) = q.aperture_min {
        clauses.push("p.aperture >= ?");
        params.push(Value::Real(aperture_min - FLOAT_RANGE_EPSILON));
    }
    if let Some(aperture_max) = q.aperture_max {
        clauses.push("p.aperture <= ?");
        params.push(Value::Real(aperture_max + FLOAT_RANGE_EPSILON));
    }
    if let Some(focal_min) = q.focal_length_min {
        clauses.push("p.focal_length >= ?");
        params.push(Value::Real(focal_min - FLOAT_RANGE_EPSILON));
    }
    if let Some(focal_max) = q.focal_length_max {
        clauses.push("p.focal_length <= ?");
        params.push(Value::Real(focal_max + FLOAT_RANGE_EPSILON));
    }
    if q.min_rating > 0 {
        clauses.push("p.rating >= ?");
        params.push(Value::Integer(i64::from(q.min_rating)));
    }
    if let Some(label) = q.label {
        clauses.push("p.color_label = ?");
        params.push(Value::Text(label.stable_name().to_owned()));
    }
    if let Some(flag) = q.flag {
        clauses.push("p.pick_flag = ?");
        params.push(Value::Text(flag.stable_name().to_owned()));
    }
    if let Some(keyword) = q.keyword {
        clauses.push(
            "EXISTS (SELECT 1 FROM photo_keywords pk \
             WHERE pk.photo_path = p.path AND pk.keyword_lower = ?)",
        );
        params.push(Value::Text(keyword.to_lowercase()));
    }

    let mut sql = String::from(
        "SELECT p.path, p.file_name, p.size_bytes, p.modified_unix_nanos, \
         p.camera_make, p.camera_model, p.camera_label, \
         p.lens_make, p.lens_model, p.lens_label, \
         p.captured_at, p.iso, p.aperture, p.focal_length, p.exposure_time, \
         p.rating, p.color_label, p.pick_flag \
         FROM photos p",
    );
    if !clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&clauses.join(" AND "));
    }
    sql.push_str(" ORDER BY p.captured_at DESC NULLS LAST, p.file_name ASC, p.path ASC");
    (sql, params)
}

fn trim_non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// Convert EXIF `YYYY:MM:DD` date prefixes into ISO `YYYY-MM-DD` for consistent
/// lexicographic comparison in SQLite.
pub(crate) fn normalize_date(raw: &str) -> String {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let is_exif_date = bytes.len() >= 10
        && bytes[4] == b':'
        && bytes[7] == b':'
        && bytes[..10]
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit());
    if is_exif_date {
        format!(
            "{}-{}-{}{}",
            &trimmed[..4],
            &trimmed[5..7],
            &trimmed[8..10],
            &trimmed[10..]
        )
    } else {
        trimmed.to_owned()
    }
}

fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' | '%' | '_' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            _ => escaped.push(ch),
        }
    }
    escaped
}
