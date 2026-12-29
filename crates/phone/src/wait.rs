//! Waiting for an answer from the app.

use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

/// Longer than the app takes to get a new access token over a bad connection.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Block this thread until the app has answered. `None` if it did not in time.
///
/// Android can take away the screen or the background work that Dart runs in and keep the process.
/// The answer then never comes, so this gives up at some point. Otherwise a sync would stay around for
/// good, and every later one would wait for it.
pub(crate) fn wait<T>(answer: impl Future<Output = T>) -> Option<T> {
    wait_for(answer, TIMEOUT)
}

fn wait_for<T>(answer: impl Future<Output = T>, timeout: Duration) -> Option<T> {
    let mut answer = pin!(answer);
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut context = Context::from_waker(&waker);
    let start = Instant::now();
    loop {
        if let Poll::Ready(answer) = answer.as_mut().poll(&mut context) {
            return Some(answer);
        }
        match timeout.checked_sub(start.elapsed()) {
            Some(left) if !left.is_zero() => thread::park_timeout(left),
            _ => return None,
        }
    }
}

/// Wakes the thread that waits.
struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[test]
    fn an_answer_from_another_thread_arrives() {
        let shared = Arc::new(Mutex::new((None, None::<Waker>)));
        let answer = shared.clone();
        let future = std::future::poll_fn(move |context| {
            let mut shared = shared.lock().expect("lock");
            shared.1 = Some(context.waker().clone());
            shared.0.take().map_or(Poll::Pending, Poll::Ready)
        });
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            let mut answer = answer.lock().expect("lock");
            answer.0 = Some(7);
            if let Some(waker) = answer.1.take() {
                waker.wake();
            }
        });
        assert_eq!(wait(future), Some(7));
    }

    #[test]
    fn an_answer_that_never_comes_is_given_up() {
        let never = std::future::pending::<()>();
        assert_eq!(wait_for(never, Duration::from_millis(20)), None);
    }
}
