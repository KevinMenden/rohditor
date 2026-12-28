//! The Rust side of the phone app: what Dart calls through `flutter_rust_bridge`.
//!
//! [`api`] is the whole surface Dart sees. The bridge code in `frb_generated` and in
//! `apps/mobile/lib/src/rust` is generated from it (see `apps/mobile/README.md`).

mod adjustments;
pub mod api;
#[cfg(target_os = "ios")]
mod backup;
mod cloud_folders;
mod cloud_sync;
mod dart_call;
mod edit_history;
mod folder;
#[allow(unsafe_code, clippy::all, clippy::unimplemented, clippy::unwrap_used)]
mod frb_generated;
mod jpeg;
mod library;
mod lut;
mod open_photo;
mod share;
#[cfg(test)]
mod test_support;
mod thumbnail;
