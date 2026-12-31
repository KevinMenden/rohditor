//! What the phone apps do with photos: the library, rendering, light edits, sharing and sync.
//!
//! [`api`] is all that the apps see. The Flutter app calls it through the bridge in `apps/mobile/rust`,
//! and the Swift app through UniFFI, which generates Swift code from the annotations that the
//! feature `uniffi` turns on (`apps/ios/README.md`).

mod adjustments;
pub mod api;
#[cfg(target_os = "ios")]
mod backup;
mod cloud_folders;
mod cloud_sync;
mod copied_edit;
mod crop;
mod edit_history;
mod folder;
mod jpeg;
mod library;
mod lut;
mod open_photo;
mod share;
#[cfg(test)]
mod test_support;
mod thumbnail;
mod wait;

#[cfg(feature = "uniffi")]
uniffi::setup_scaffolding!();
