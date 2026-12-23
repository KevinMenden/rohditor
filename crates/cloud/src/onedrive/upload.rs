//! Uploads: in one request, or a large file in fragments through an upload session.

use serde::Deserialize;
use serde_json::json;
use ureq::http::{Method, StatusCode, header};

use super::OneDrive;
use super::http::{Call, Reply};
use crate::storage::{ItemId, StorageError, VersionTag};

/// Up to this size a file is uploaded in one request, and larger ones in fragments of this size.
/// Microsoft recommends both, and wants fragments in multiples of 320 KiB.
pub(super) const FRAGMENT: usize = 32 * 320 * 1024;

const BINARY: &str = "application/octet-stream";

/// Where the fragments go. The URL needs no token.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadSession {
    upload_url: String,
}

impl OneDrive {
    /// Upload a new file. The reply is a conflict if there is one with this name.
    pub(super) fn upload_new(&self, name: &str, contents: &[u8]) -> Result<Reply, StorageError> {
        let file = self.url_by_name(name);
        if contents.len() > FRAGMENT {
            let url = format!("{file}/createUploadSession");
            return self.upload_large(Call::new(Method::POST, &url), "fail", contents);
        }
        // Without this, a file with the same name is replaced.
        let url = format!("{file}/content?@microsoft.graph.conflictBehavior=fail");
        (self.http).send(&Call::new(Method::PUT, &url).body(BINARY, contents))
    }

    /// Upload a file over the one that has the version `expected`.
    ///
    /// For a large file Graph only promises to check the version when the upload starts. Sync does
    /// not depend on it: it only uploads sidecars, which are far smaller.
    pub(super) fn upload_over(
        &self,
        id: &ItemId,
        expected: &VersionTag,
        contents: &[u8],
    ) -> Result<Reply, StorageError> {
        let file = self.item_url(id);
        if contents.len() > FRAGMENT {
            let url = format!("{file}/createUploadSession");
            let start = Call::new(Method::POST, &url).if_match(expected);
            return self.upload_large(start, "replace", contents);
        }
        let url = format!("{file}/content");
        let call = Call::new(Method::PUT, &url).if_match(expected);
        self.http.send(&call.body(BINARY, contents))
    }

    /// Open an upload session with `start` and upload `contents` through it. Returns the first
    /// reply that settles the upload: a failure, or the one to the last fragment.
    fn upload_large(
        &self,
        start: Call,
        if_exists: &str,
        contents: &[u8],
    ) -> Result<Reply, StorageError> {
        let options = json!({ "item": { "@microsoft.graph.conflictBehavior": if_exists } });
        let options = options.to_string();
        let reply = self
            .http
            .send(&start.body("application/json", options.as_bytes()))?;
        if !reply.status().is_success() {
            return Ok(reply);
        }
        let session: UploadSession = reply.json()?;
        let result = self.upload_fragments(&session.upload_url, contents);
        if !matches!(&result, Ok(reply) if reply.status().is_success()) {
            // An open session can keep the name reserved. It expires if this fails too.
            let cancel = Call::new(Method::DELETE, &session.upload_url).without_token();
            drop(self.http.send(&cancel));
        }
        result
    }

    fn upload_fragments(&self, url: &str, contents: &[u8]) -> Result<Reply, StorageError> {
        let mut start = 0;
        for fragment in contents.chunks(FRAGMENT) {
            let end = start + fragment.len();
            let range = format!("bytes {start}-{}/{}", end - 1, contents.len());
            let call = Call::new(Method::PUT, url)
                .without_token()
                .header(header::CONTENT_RANGE, range)
                .body(BINARY, fragment);
            let reply = self.http.send(&call)?;
            // OneDrive accepts a fragment while others are missing.
            if reply.status() != StatusCode::ACCEPTED {
                return Ok(reply);
            }
            start = end;
        }
        let message = "OneDrive did not finish a large upload";
        Err(StorageError::Unavailable(message.to_owned()))
    }
}
