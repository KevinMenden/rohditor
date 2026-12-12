//! Does `wasmtime::component::bindgen!` compile under the workspace's
//! `unsafe_code = "forbid"` (inherited through `[lints]`)? It does: the
//! `unsafe impl`s it derives come from an external proc macro, which the lint
//! does not report. A hand-written `unsafe {}` in this crate still fails. See #366.

wasmtime::component::bindgen!({ path: "wit", world: "adjustment" });
