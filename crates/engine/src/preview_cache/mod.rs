//! Desktop preview-cache facade.

mod keys;
mod storage;
#[cfg(test)]
mod test_support;

pub use keys::PreviewCacheKeys;
pub use storage::*;
