//! Toolkit-neutral "something happened" signal for background workers.
use std::sync::{Arc, mpsc};

/// Called by workers after they queue an event so the frontend can schedule a
/// redraw or poll its receiver. Must be cheap and callable from any thread.
pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
pub fn noop() -> WakeFn {
    Arc::new(|| {})
}

/// How a worker delivers an event: queue it on the channel, then wake the frontend.
///
/// An event is only complete once the wake has been called, so workers send through the
/// sink instead of holding the channel and the [`WakeFn`] as a pair they must remember to
/// use together. Cloning gives every helper thread of a worker its own handle.
pub(crate) struct EventSink<E> {
    sender: mpsc::Sender<E>,
    wake: WakeFn,
}

impl<E> EventSink<E> {
    pub(crate) fn new(sender: mpsc::Sender<E>, wake: WakeFn) -> Self {
        Self { sender, wake }
    }

    /// Queue `event` and wake the frontend. A closed channel means the frontend has gone
    /// away, so there is nobody to wake.
    pub(crate) fn send(&self, event: E) {
        if self.sender.send(event).is_ok() {
            (self.wake)();
        }
    }
}

// Derived `Clone` would needlessly require `E: Clone`.
impl<E> Clone for EventSink<E> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            wake: Arc::clone(&self.wake),
        }
    }
}
