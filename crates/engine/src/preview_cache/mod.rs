//! Desktop preview-cache facade.

mod keys;
mod storage;
#[cfg(test)]
pub(crate) mod test_support;

pub use keys::PreviewCacheKeys;
pub use storage::*;
