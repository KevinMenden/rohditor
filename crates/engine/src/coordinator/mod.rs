//! Desktop render-worker facade.

mod scheduler;
mod worker;

pub use worker::*;

/// A tiny decoded frame for tests elsewhere in the crate.
#[cfg(test)]
pub(crate) mod tests_support {
    pub(crate) use super::worker::tests::fake_frame;
}
