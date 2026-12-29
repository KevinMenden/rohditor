//! The handles of Dart have files of their own, because the generated Dart files are named after them.

/// A single sync, which can be cancelled from the moment it exists. Dart holds it as an opaque
/// handle and makes a new one for the next sync.
#[flutter_rust_bridge::frb(opaque)]
pub struct CloudSync(pub(crate) rohditor_phone::api::CloudSync);
