//! Requests to Graph: the token, waiting when OneDrive is busy, and what a failure means.

use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use ureq::http::{Method, Request, Response, StatusCode, header};
use ureq::{Agent, Body};

use super::TokenProvider;
use crate::storage::{StorageError, VersionTag};
use crate::sync::PARALLEL_READS;

/// How often a request is sent while OneDrive is busy.
const ATTEMPTS: u32 = 4;

/// If OneDrive asks for a longer wait than this, the request fails, and the next sync tries again.
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// Far above any smart preview.
const LARGEST_FILE: u64 = 1 << 30;

pub(super) struct Http {
    agent: Agent,
    token: TokenProvider,
    /// Sleeps; tests only note for how long.
    pub(super) wait: Box<dyn Fn(Duration) + Send + Sync>,
}

/// One request.
pub(super) struct Call<'a> {
    method: Method,
    url: &'a str,
    /// Whether to send the access token.
    signed: bool,
    headers: Vec<(header::HeaderName, String)>,
    body: Option<&'a [u8]>,
}

impl<'a> Call<'a> {
    pub(super) fn new(method: Method, url: &'a str) -> Self {
        Self {
            method,
            url,
            signed: true,
            headers: Vec::new(),
            body: None,
        }
    }

    /// For the URLs that Graph hands out for a download or an upload. They grant access by
    /// themselves, and refuse a request with a token.
    pub(super) fn without_token(mut self) -> Self {
        self.signed = false;
        self
    }

    pub(super) fn if_match(self, version: &VersionTag) -> Self {
        self.header(header::IF_MATCH, version.0.clone())
    }

    pub(super) fn header(mut self, name: header::HeaderName, value: String) -> Self {
        self.headers.push((name, value));
        self
    }

    pub(super) fn body(mut self, content_type: &str, body: &'a [u8]) -> Self {
        self.body = Some(body);
        self.header(header::CONTENT_TYPE, content_type.to_owned())
    }
}

impl Http {
    pub(super) fn new(token: TokenProvider) -> Self {
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            // A redirect to a download must not get the token, so the caller follows it.
            .max_redirects(0)
            // So that files that are read at once do not each need a new connection.
            .max_idle_connections_per_host(PARALLEL_READS)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            // A stalled connection fails, instead of blocking the sync forever.
            .timeout_per_read(Some(Duration::from_secs(30)))
            .timeout_per_write(Some(Duration::from_secs(30)))
            .build()
            .into();
        Self {
            agent,
            token,
            wait: Box::new(thread::sleep),
        }
    }

    /// Send a request, again if OneDrive is busy. The reply may still be a failure.
    pub(super) fn send(&self, call: &Call) -> Result<Reply, StorageError> {
        let mut attempt = 1;
        loop {
            let reply = self.send_once(call)?;
            let is_busy = matches!(
                reply.status(),
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
            );
            if !is_busy {
                return Ok(reply);
            }
            let wait = (reply.retry_after()).unwrap_or(Duration::from_secs(1 << (attempt - 1)));
            if attempt == ATTEMPTS || wait > LONGEST_WAIT {
                return Err(reply.error());
            }
            (self.wait)(wait);
            attempt += 1;
        }
    }

    fn send_once(&self, call: &Call) -> Result<Reply, StorageError> {
        let mut request = Request::builder().method(&call.method).uri(call.url);
        for (name, value) in &call.headers {
            request = request.header(name, value);
        }
        if call.signed {
            request = request.header(header::AUTHORIZATION, format!("Bearer {}", (self.token)()?));
        }
        let response = match call.body {
            Some(body) => (request.body(body).map_err(ureq::Error::from))
                .and_then(|request| self.agent.run(request)),
            None => (request.body(()).map_err(ureq::Error::from))
                .and_then(|request| self.agent.run(request)),
        };
        Ok(Reply {
            response: response.map_err(unavailable)?,
            signed: call.signed,
        })
    }
}

pub(super) struct Reply {
    response: Response<Body>,
    signed: bool,
}

impl Reply {
    pub(super) fn status(&self) -> StatusCode {
        self.response.status()
    }

    /// Where a redirect leads.
    pub(super) fn redirect(&self) -> Option<String> {
        let location = (self.status().is_redirection()).then(|| self.header(header::LOCATION))?;
        location.map(str::to_owned)
    }

    /// The reply, if the request succeeded.
    pub(super) fn success(self) -> Result<Self, StorageError> {
        if self.status().is_success() {
            Ok(self)
        } else {
            Err(self.error())
        }
    }

    pub(super) fn json<T: DeserializeOwned>(self) -> Result<T, StorageError> {
        serde_json::from_slice(&self.contents()?).map_err(|error| {
            StorageError::Unavailable(format!("OneDrive sent an unexpected answer: {error}"))
        })
    }

    pub(super) fn contents(self) -> Result<Vec<u8>, StorageError> {
        let body = self.success()?.response.into_body();
        (body.into_with_config().limit(LARGEST_FILE))
            .read_to_vec()
            .map_err(unavailable)
    }

    /// What a failed request means.
    pub(super) fn error(mut self) -> StorageError {
        match self.status() {
            StatusCode::PRECONDITION_FAILED => return StorageError::PreconditionFailed,
            // Without a token these only say that the URL expired, not that the file is gone.
            StatusCode::NOT_FOUND if self.signed => return StorageError::NotFound,
            StatusCode::UNAUTHORIZED if self.signed => return StorageError::SignInRequired,
            _ => {}
        }
        let mut message = format!("OneDrive answered {}", self.status());
        let body = self.response.body_mut().read_to_vec().unwrap_or_default();
        if let Ok(ErrorBody { error }) = serde_json::from_slice(&body) {
            message = format!("{message} ({}: {})", error.code, error.message);
        }
        StorageError::Unavailable(message)
    }

    /// How long OneDrive asks to wait.
    fn retry_after(&self) -> Option<Duration> {
        let seconds = self.header(header::RETRY_AFTER)?.parse().ok()?;
        Some(Duration::from_secs(seconds))
    }

    fn header(&self, name: header::HeaderName) -> Option<&str> {
        self.response.headers().get(name)?.to_str().ok()
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    error: GraphError,
}

#[derive(Deserialize)]
struct GraphError {
    code: String,
    message: String,
}

fn unavailable(error: ureq::Error) -> StorageError {
    StorageError::Unavailable(error.to_string())
}
