//! Camera profile recipe selection.
//!
//! Automatic is intentionally the default and retains the decoder's existing
//! matrix behavior.

use rohditor_camera_profile::MatrixCameraProfile;
use serde::de::Error as _;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Clone, Default, PartialEq)]
pub enum CameraProfileSelection {
    #[default]
    Automatic,
    Matrix(MatrixCameraProfile),
}

impl Serialize for CameraProfileSelection {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut fields = serializer.serialize_struct("CameraProfileSelection", 2)?;
        match self {
            Self::Automatic => {
                fields.serialize_field("mode", "automatic")?;
                fields.serialize_field("profile", &Option::<&MatrixCameraProfile>::None)?;
            }
            Self::Matrix(profile) => {
                fields.serialize_field("mode", "matrix")?;
                fields.serialize_field("profile", profile)?;
            }
        }
        fields.end()
    }
}

impl<'de> Deserialize<'de> for CameraProfileSelection {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Fields {
            mode: String,
            #[serde(default)]
            profile: Option<MatrixCameraProfile>,
        }

        let fields = Fields::deserialize(deserializer)?;
        match fields.mode.as_str() {
            "automatic" if fields.profile.is_none() => Ok(Self::Automatic),
            "matrix" => fields.profile.map(Self::Matrix).ok_or_else(|| {
                D::Error::custom("matrix camera profile selection is missing profile")
            }),
            "automatic" => Err(D::Error::custom(
                "automatic camera profile selection must not include a profile",
            )),
            other => Err(D::Error::custom(format!(
                "unknown camera profile selection mode {other}"
            ))),
        }
    }
}
