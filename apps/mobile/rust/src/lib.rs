//! The Rust side of the phone app: what Dart calls through `flutter_rust_bridge`.
//!
//! [`api`] is the whole surface Dart sees. The bridge code in `frb_generated` and in
//! `apps/mobile/lib/src/rust` is generated from it (see `apps/mobile/README.md`).

pub mod api;
#[allow(unsafe_code, clippy::all, clippy::unimplemented, clippy::unwrap_used)]
mod frb_generated;
mod library;
mod open_photo;
#[cfg(test)]
mod test_support;
mod thumbnail;
