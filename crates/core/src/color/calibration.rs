//! RAW/profile metadata adaptation and camera-profile cache identity.

pub use super::metadata::{
    CameraColorTransform, CameraProfileKey, CameraProfileProvenance, ProfileLook,
    ResolvedCameraColor, camera_profile_key, resolve_camera_color,
};
#[cfg(feature = "raw")]
pub use super::metadata::{camera_color_transform, resolve_as_shot_camera_color};
