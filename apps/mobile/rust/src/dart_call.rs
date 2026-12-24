//! Waiting for an answer from Dart.

use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use flutter_rust_bridge::DartFnFuture;

/// Longer than Dart takes to get a new access token over a bad connection.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Wait for what a Dart callback returns.
///
/// Android can take away the screen or the background work that Dart runs in and keep the process.
/// The callback then never returns, so this gives up at some point. Otherwise a sync would stay
/// around for good, and every later one would wait for it.
pub(crate) fn wait<T>(answer: DartFnFuture<anyhow::Result<T>>) -> anyhow::Result<T> {
    wait_for(answer, TIMEOUT)
}

// Not with `pin!`: the bridge's code generator cannot read what it expands to.
fn wait_for<T>(
    mut answer: DartFnFuture<anyhow::Result<T>>,
    timeout: Duration,
) -> anyhow::Result<T> {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut context = Context::from_waker(&waker);
    let start = Instant::now();
    loop {
        if let Poll::Ready(answer) = answer.as_mut().poll(&mut context) {
            return answer;
        }
        match timeout.checked_sub(start.elapsed()) {
            Some(left) if !left.is_zero() => thread::park_timeout(left),
            _ => anyhow::bail!("the app did not answer"),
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
            answer.0 = Some(Ok(7));
            if let Some(waker) = answer.1.take() {
                waker.wake();
            }
        });
        assert_eq!(wait(Box::pin(future)).expect("an answer"), 7);
    }

    #[test]
    fn an_answer_that_never_comes_is_an_error() {
        let never = std::future::pending::<anyhow::Result<()>>();
        let error = wait_for(Box::pin(never), Duration::from_millis(20)).expect_err("no answer");
        assert_eq!(error.to_string(), "the app did not answer");
    }
}
