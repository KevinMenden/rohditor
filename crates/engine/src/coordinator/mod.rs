//! Desktop render-worker facade.

mod scheduler;
#[cfg(test)]
mod test_support;
mod worker;

#[cfg(test)]
pub(crate) use test_support::fake_frame;
pub use worker::*;
