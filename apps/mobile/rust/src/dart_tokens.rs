//! The access tokens for the cloud, which come from Dart.

use async_trait::async_trait;
use flutter_rust_bridge::DartFnFuture;
use rohditor_phone::api::{AccessTokenError, AccessTokens};

/// Asks a Dart callback, which returns null when the user has to sign in, and throws when it cannot get
/// a token for now.
pub(crate) struct DartTokens<F>(F);

impl<F> DartTokens<F>
where
    F: Fn() -> DartFnFuture<anyhow::Result<Option<String>>> + Send + Sync,
{
    pub(crate) const fn new(ask_dart: F) -> Self {
        Self(ask_dart)
    }
}

#[async_trait]
impl<F> AccessTokens for DartTokens<F>
where
    F: Fn() -> DartFnFuture<anyhow::Result<Option<String>>> + Send + Sync,
{
    async fn access_token(&self) -> Result<Option<String>, AccessTokenError> {
        (self.0)().await.map_err(|error| {
            // The bridge adds Dart's stack trace, after an empty line.
            let text = error.to_string();
            let message = text.split("\n\n").next().unwrap_or_default().to_owned();
            AccessTokenError::Unavailable { message }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::task::{Context, Poll, Waker};

    use super::*;

    #[test]
    fn a_failure_in_dart_loses_its_stack_trace() {
        let tokens = DartTokens::new(|| {
            Box::pin(async { Err(anyhow::anyhow!("no connection\n\n#0 main")) })
        });
        let mut answer = tokens.access_token();
        let mut context = Context::from_waker(Waker::noop());
        let Poll::Ready(Err(error)) = answer.as_mut().poll(&mut context) else {
            panic!("it answers at once");
        };
        assert_eq!(error.to_string(), "no connection");
    }
}
