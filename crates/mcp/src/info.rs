//! What `list_photos` and `photo_info` return: host records turned into plain JSON.

use std::path::Path;

use rohditor_core::{OutputGeometry, PipelineError, RawCropPolicy, default_recipe};
use rohditor_edit::CameraProfileSelection;
use rohditor_raw::RationalValue;
use rohditor_sidecar::marks::{PhotoMarks, PickFlag};
use schemars::JsonSchema;
use serde::Serialize;

use crate::host::{PhotoListing, PhotoRecord};
use crate::photo_path::photo_path;

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct PhotoList {
    /// The folder listed.
    pub folder: String,
    /// Its subfolders, to list in turn.
    pub folders: Vec<String>,
    /// Its RAW photos in name order, each followed by its virtual copies.
    pub photos: Vec<PhotoSummary>,
    /// The photo currently open in the desktop editor, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    /// The photos currently selected in the desktop editor, if any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub selection: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct PhotoSummary {
    /// The path to pass to the other tools.
    pub path: String,
    /// For a virtual copy, the path of its original photo: the same RAW file with edits and
    /// marks of its own. Changing one leaves the other as it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<String>,
    #[serde(flatten)]
    pub marks: Marks,
    /// Whether the photo has saved Rohditor edits.
    pub edited: bool,
}

/// A photo's library marks.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct Marks {
    /// Stars, 0 (unrated) to 5.
    pub rating: u8,
    /// `red`, `yellow`, `green`, `blue` or `purple`; absent when unlabelled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_label: Option<String>,
    /// `picked`, `rejected` or `unflagged`.
    pub pick_flag: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct PhotoInfo {
    pub path: String,
    /// The RAW format, such as `ARW` or `DNG`.
    pub format: String,
    pub camera: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lens: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iso: Option<u32>,
    /// Shutter speed as photographers write it, such as `1/250 s`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shutter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exposure_time_seconds: Option<f64>,
    /// The f-number, such as 2.8.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aperture: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focal_length_mm: Option<f64>,
    /// Capture date and time as the camera recorded it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub captured_at: Option<String>,
    /// Size in pixels of the developed photo, after its orientation, crop and straightening.
    pub width: usize,
    pub height: usize,
    /// Size of the sensor data in the RAW file.
    pub sensor_width: usize,
    pub sensor_height: usize,
    /// How the camera profile turns camera colors into the working space: `Automatic` (the
    /// decoder's matrix) or the name of an installed profile.
    pub camera_profile: String,
    /// The base tone and color rendering: `Rohditor Neutral`, `Rohditor Standard` or
    /// `Rohditor Matched` (fitted to the camera's own JPEG).
    pub rendering_profile: String,
    /// Whether the photo has saved Rohditor edits. Without them the values above are the
    /// defaults a new photo starts from.
    pub edited: bool,
    #[serde(flatten)]
    pub marks: Marks,
}

impl PhotoList {
    pub fn new(listing: PhotoListing) -> Self {
        Self {
            folder: display(&listing.folder),
            folders: listing
                .folders
                .iter()
                .map(|folder| display(folder))
                .collect(),
            photos: listing
                .photos
                .iter()
                .map(|photo| PhotoSummary {
                    path: display(&photo_path(&photo.id)),
                    copy_of: photo.id.is_copy().then(|| display(photo.id.path())),
                    marks: Marks::new(photo.marks),
                    edited: photo.edited,
                })
                .collect(),
            active: (listing.active.as_ref()).map(|id| display(&photo_path(id))),
            selection: (listing.selection.iter())
                .map(|id| display(&photo_path(id)))
                .collect(),
        }
    }
}

impl Marks {
    fn new(marks: PhotoMarks) -> Self {
        Self {
            rating: marks.rating,
            color_label: marks.label.map(|label| label.label().to_lowercase()),
            pick_flag: match marks.flag {
                PickFlag::Picked => "picked",
                PickFlag::Rejected => "rejected",
                PickFlag::Unflagged => "unflagged",
            }
            .to_owned(),
        }
    }
}

impl PhotoInfo {
    /// Fails only when the photo's size and geometry edits do not fit together.
    pub fn new(record: &PhotoRecord) -> Result<Self, PipelineError> {
        let info = &record.info;
        let capture = &info.capture;
        // An unedited photo opens with the default recipe; its white balance and noise
        // reduction do not change anything reported here.
        let recipe = record
            .recipe
            .clone()
            .unwrap_or_else(|| default_recipe(None));
        let geometry = OutputGeometry::of_photo(info, RawCropPolicy::default(), &recipe.geometry)?;
        let (width, height) = geometry.output_dimensions();
        Ok(Self {
            path: display(&photo_path(&record.id)),
            format: info.format.clone(),
            camera: join_words(&info.clean_make, &info.clean_model),
            lens: lens_name(capture.lens_make.as_deref(), capture.lens_model.as_deref()),
            iso: capture.iso,
            shutter: capture.exposure_time.and_then(shutter_speed),
            exposure_time_seconds: capture.exposure_time.and_then(RationalValue::as_f64),
            aperture: capture.aperture.and_then(|value| rounded(value, 1)),
            focal_length_mm: capture.focal_length.and_then(|value| rounded(value, 1)),
            captured_at: capture.captured_at.clone(),
            width,
            height,
            sensor_width: info.width,
            sensor_height: info.height,
            camera_profile: match &recipe.color.camera_profile {
                CameraProfileSelection::Automatic => "Automatic".to_owned(),
                CameraProfileSelection::Matrix(profile) => profile.name.clone(),
            },
            rendering_profile: recipe.rendering.profile.display_name().to_owned(),
            edited: record.recipe.is_some(),
            marks: Marks::new(record.marks),
        })
    }
}

fn display(path: &Path) -> String {
    path.display().to_string()
}

/// `make model`, without repeating a make the model already starts with.
fn join_words(make: &str, model: &str) -> String {
    if make.is_empty() || model.starts_with(make) {
        model.to_owned()
    } else {
        format!("{make} {model}")
    }
}

fn lens_name(make: Option<&str>, model: Option<&str>) -> Option<String> {
    match (make, model) {
        (_, None) => make.map(str::to_owned),
        (Some(make), Some(model)) => Some(join_words(make, model)),
        (None, Some(model)) => Some(model.to_owned()),
    }
}

/// `1/250 s` below a second (and for whole fractions), `2.5 s` from a second on.
fn shutter_speed(exposure: RationalValue) -> Option<String> {
    let seconds = exposure.as_f64().filter(|seconds| *seconds > 0.0)?;
    Some(if seconds < 1.0 {
        format!("1/{} s", (1.0 / seconds).round())
    } else {
        format!("{} s", round(seconds, 1))
    })
}

fn rounded(value: RationalValue, decimals: i32) -> Option<f64> {
    value.as_f64().map(|value| round(value, decimals))
}

fn round(value: f64, decimals: i32) -> f64 {
    let scale = 10_f64.powi(decimals);
    (value * scale).round() / scale
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rational(numerator: u32, denominator: u32) -> RationalValue {
        RationalValue {
            numerator,
            denominator,
        }
    }

    #[test]
    fn shutter_speeds_read_as_photographers_write_them() {
        assert_eq!(shutter_speed(rational(1, 250)).as_deref(), Some("1/250 s"));
        assert_eq!(
            shutter_speed(rational(10, 2500)).as_deref(),
            Some("1/250 s")
        );
        assert_eq!(shutter_speed(rational(5, 2)).as_deref(), Some("2.5 s"));
        assert_eq!(shutter_speed(rational(30, 1)).as_deref(), Some("30 s"));
        assert_eq!(shutter_speed(rational(0, 1)), None);
        assert_eq!(shutter_speed(rational(1, 0)), None);
    }

    #[test]
    fn names_do_not_repeat_the_make() {
        assert_eq!(join_words("Sony", "ILCE-7M3"), "Sony ILCE-7M3");
        assert_eq!(join_words("Canon", "Canon EOS R5"), "Canon EOS R5");
        assert_eq!(
            lens_name(None, Some("FE 24-70mm")).as_deref(),
            Some("FE 24-70mm")
        );
        assert_eq!(lens_name(None, None), None);
    }
}
