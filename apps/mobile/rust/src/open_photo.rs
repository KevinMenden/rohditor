use std::sync::Arc;

/// A decoded smart preview with the edit to show. Dart holds it as an opaque handle.
#[flutter_rust_bridge::frb(opaque)]
pub struct OpenPhoto(pub(crate) Arc<rohditor_phone::api::OpenPhoto>);
