//! Desktop render-worker facade.

mod scheduler;
#[cfg(test)]
pub(crate) mod test_support;
mod worker;

#[cfg(test)]
pub(crate) use test_support::fake_frame;
pub use worker::*;
