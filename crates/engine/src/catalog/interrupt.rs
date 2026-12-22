//! Stops the thumbnail render that is running when the worker has something better to do.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rohditor_core::CancellationToken;

/// Shared by the coordinator and the worker. The worker arms it *before* it looks for requests,
/// and the coordinator triggers it *after* sending one, so a request is either seen before the
/// render starts or cancels it.
#[derive(Debug, Clone, Default)]
pub(super) struct Interrupt(Arc<Mutex<CancellationToken>>);

impl Interrupt {
    /// A token for the next render.
    pub fn arm(&self) -> CancellationToken {
        let token = CancellationToken::new();
        *self.current() = token.clone();
        token
    }

    pub fn trigger(&self) {
        self.current().cancel();
    }

    fn current(&self) -> MutexGuard<'_, CancellationToken> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
