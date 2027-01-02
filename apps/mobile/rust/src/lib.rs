//! The bridge between `rohditor-phone` and the Flutter app: what Dart calls through
//! `flutter_rust_bridge`.
//!
//! [`api`] is the whole surface Dart sees. The bridge code in `frb_generated` and in
//! `apps/mobile/lib/src/rust` is generated from it (see `apps/mobile/README.md`).

mod adjustments;
pub mod api;
mod cloud_sync;
mod dart_tokens;
#[allow(unsafe_code, clippy::all, clippy::unimplemented, clippy::unwrap_used)]
mod frb_generated;
mod open_photo;
