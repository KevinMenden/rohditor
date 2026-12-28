//! Tests against a local server that plays Graph, and one against the real OneDrive.

mod folders;
mod live;
mod mock_server;
mod subfolders;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::upload::FRAGMENT;
use super::*;
use crate::storage::Change;
use mock_server::{Answer, MockServer};

const TOKEN: &str = "Bearer secret";
const ITEM: &str = "/me/drive/items/F!7";

impl OneDrive {
    /// The folder `F!1` on a mock server. Waits are only noted in the returned list.
    fn on(server: &MockServer) -> (Self, Arc<Mutex<Vec<u64>>>) {
        let token = Box::new(|| Ok("secret".to_owned()));
        let mut drive = Self::new(id("F!1"), token);
        server.url.clone_into(&mut drive.graph);
        let waits = Arc::new(Mutex::new(Vec::new()));
        let noted = Arc::clone(&waits);
        drive.http.wait =
            Box::new(move |wait: Duration| noted.lock().unwrap().push(wait.as_secs()));
        (drive, waits)
    }
}

fn id(id: &str) -> ItemId {
    ItemId(id.to_owned())
}

fn version(version: &str) -> VersionTag {
    VersionTag(version.to_owned())
}

/// A file as Graph describes it.
fn file(id: &str, name: &str, e_tag: &str, parent: &str) -> Value {
    json!({
        "id": id, "name": name, "eTag": e_tag, "size": 3, "file": {},
        "parentReference": { "id": parent },
    })
}

fn item(id_: &str, name: &str, e_tag: &str) -> RemoteItem {
    RemoteItem {
        id: id(id_),
        parent: None,
        name: name.to_owned(),
        version: version(e_tag),
        size: 3,
    }
}

#[test]
fn changes_follow_the_pages_and_name_the_folders_of_files() {
    let server = MockServer::start(vec![
        Answer::json(
            200,
            json!({
                "value": [
                    { "id": "F!1", "name": "photos", "folder": {}, "parentReference": {"id": "R"} },
                    file("F!7", "a.ARW.rohdit", "v1", "f!1"),
                    file("F!8", "b.ARW.rohdit", "v1", "F!2"),
                ],
                "@odata.nextLink": "{server}/next-page",
            }),
        ),
        Answer::json(
            200,
            json!({
                "value": [{ "id": "F!9", "deleted": { "state": "deleted" } }],
                "@odata.deltaLink": "{server}/changes-since",
            }),
        ),
        Answer::json(
            200,
            json!({ "value": [], "@odata.deltaLink": "{server}/later" }),
        ),
    ]);
    let (drive, _) = OneDrive::on(&server);

    let list = drive.changes(None).unwrap();
    assert_eq!(
        list.changes,
        [
            Change::File(item("F!7", "a.ARW.rohdit", "v1")),
            // In a subfolder, which the sync knows or asks about.
            Change::File(RemoteItem {
                parent: Some(id("F!2")),
                ..item("F!8", "b.ARW.rohdit", "v1")
            }),
            Change::Deleted(id("F!9")),
        ]
    );
    assert_eq!(list.cursor.0, format!("{}/changes-since", server.url));
    let later = drive.changes(Some(&list.cursor)).unwrap();
    assert_eq!(later.changes, []);

    assert_eq!(
        server.request_lines(),
        [
            "GET /me/drive/items/F!1/delta",
            "GET /next-page",
            "GET /changes-since"
        ]
    );
    let requests = server.requests();
    assert!(
        (requests.iter()).all(|request| request.header("authorization") == Some(TOKEN)),
        "{requests:?}"
    );
}

#[test]
fn an_old_cursor_is_rejected() {
    let server = MockServer::start(vec![Answer::error(410, "resyncChangesApplyDifferences")]);
    let (drive, _) = OneDrive::on(&server);
    let cursor = Cursor(format!("{}/changes-since", server.url));
    let error = drive.changes(Some(&cursor)).unwrap_err();
    assert!(matches!(error, StorageError::CursorRejected), "{error:?}");
}

#[test]
fn a_list_that_would_wrongly_delete_files_here_is_an_error() {
    let no_parent = json!({ "id": "F!7", "name": "a", "eTag": "v1", "size": 3, "file": {} });
    let server = MockServer::start(vec![
        Answer::json(
            200,
            json!({
                "value": [{ "id": "F!7", "deleted": {} }, { "id": "F!1", "deleted": {} }],
                "@odata.deltaLink": "{server}/later",
            }),
        ),
        Answer::json(
            200,
            json!({ "value": [no_parent], "@odata.deltaLink": "{server}/later" }),
        ),
        Answer::json(200, json!({ "value": [] })),
    ]);
    let (drive, _) = OneDrive::on(&server);
    // The whole folder is gone.
    let error = drive.changes(None).unwrap_err();
    assert!(matches!(error, StorageError::NotFound), "{error:?}");
    for _ in ["no parent", "no link to the rest"] {
        let error = drive.changes(None).unwrap_err();
        assert!(matches!(error, StorageError::Unavailable(_)), "{error:?}");
    }
}

#[test]
fn a_download_gets_the_version_first_and_does_not_leak_the_token() {
    let server = MockServer::start(vec![
        Answer::json(200, file("F!7", "a.ARW.rohdit", "v1", "F!1")),
        Answer::new(302, "").header("Location", "{server}/download?key=1"),
        Answer::new(200, "contents"),
        // Graph may also send the contents itself.
        Answer::json(200, file("F!7", "a.ARW.rohdit", "v2", "F!1")),
        Answer::new(200, "new contents"),
    ]);
    let (drive, _) = OneDrive::on(&server);
    let first = drive.read(&id("F!7")).unwrap();
    assert_eq!(first.contents, b"contents");
    assert_eq!(first.version, version("v1"));
    let second = drive.read(&id("F!7")).unwrap();
    assert_eq!(second.contents, b"new contents");

    let requests = server.requests();
    assert_eq!(
        server.request_lines()[..3],
        [
            format!("GET {ITEM}"),
            format!("GET {ITEM}/content"),
            "GET /download?key=1".to_owned(),
        ]
    );
    assert_eq!(requests[1].header("authorization"), Some(TOKEN));
    assert_eq!(requests[2].header("authorization"), None);
}

#[test]
fn an_expired_download_is_not_a_deleted_file() {
    let server = MockServer::start(vec![
        Answer::json(200, file("F!7", "a.ARW.rohdit", "v1", "F!1")),
        Answer::new(302, "").header("Location", "{server}/download"),
        Answer::new(404, ""),
        Answer::error(404, "itemNotFound"),
    ]);
    let (drive, _) = OneDrive::on(&server);
    let error = drive.read(&id("F!7")).unwrap_err();
    assert!(matches!(error, StorageError::Unavailable(_)), "{error:?}");
    let error = drive.read(&id("F!7")).unwrap_err();
    assert!(matches!(error, StorageError::NotFound), "{error:?}");
}

#[test]
fn writes_check_the_version() {
    let server = MockServer::start(vec![
        Answer::json(200, file("F!7", "a.ARW.rohdit", "v2", "F!1")),
        Answer::error(412, "resourceModified"),
        Answer::new(204, ""),
        Answer::error(412, "resourceModified"),
    ]);
    let (drive, _) = OneDrive::on(&server);
    let (file, v1, v2) = (id("F!7"), version("v1"), version("v2"));
    assert_eq!(drive.replace(&file, &v1, b"new").unwrap(), v2);
    let error = drive.replace(&file, &v1, b"late").unwrap_err();
    assert!(
        matches!(error, StorageError::PreconditionFailed),
        "{error:?}"
    );
    drive.delete(&file, &v2).unwrap();
    let error = drive.delete(&file, &v1).unwrap_err();
    assert!(
        matches!(error, StorageError::PreconditionFailed),
        "{error:?}"
    );

    let requests = server.requests();
    assert_eq!(requests[0].line, format!("PUT {ITEM}/content"));
    assert_eq!(requests[0].body, b"new");
    assert_eq!(requests[2].line, format!("DELETE {ITEM}"));
    let versions: Vec<_> = requests.iter().map(|r| r.header("if-match")).collect();
    assert_eq!(versions, [Some("v1"), Some("v1"), Some("v2"), Some("v1")]);
}

#[test]
fn a_new_file_never_replaces_one_with_its_name() {
    let name = "Grüße #1.ARW.rohdit";
    let server = MockServer::start(vec![
        Answer::json(201, file("F!7", name, "v1", "F!1")),
        Answer::error(409, "nameAlreadyExists"),
        Answer::json(200, file("F!7", name, "v1", "F!1")),
        // The name is only reserved by an upload that has not finished.
        Answer::error(409, "nameAlreadyExists"),
        Answer::error(404, "itemNotFound"),
    ]);
    let (drive, _) = OneDrive::on(&server);
    assert_eq!(drive.create(name, b"new").unwrap(), item("F!7", name, "v1"));
    let error = drive.create(name, b"new").unwrap_err();
    assert!(
        matches!(&error, StorageError::NameTaken { id } if id.0 == "F!7"),
        "{error:?}"
    );
    let error = drive.create(name, b"new").unwrap_err();
    assert!(matches!(error, StorageError::Unavailable(_)), "{error:?}");

    let path = "/me/drive/items/F!1:/Gr%C3%BC%C3%9Fe%20%231.ARW.rohdit:";
    assert_eq!(
        server.request_lines()[..3],
        [
            format!("PUT {path}/content?@microsoft.graph.conflictBehavior=fail"),
            format!("PUT {path}/content?@microsoft.graph.conflictBehavior=fail"),
            format!("GET {path}"),
        ]
    );
}

#[test]
fn a_busy_service_is_asked_again_after_the_time_it_names() {
    let deleted = || Answer::new(204, "");
    let server = MockServer::start(vec![
        Answer::error(429, "activityLimitReached").header("Retry-After", "7"),
        Answer::error(503, "serviceNotAvailable"),
        deleted(),
        // Longer than a sync should wait.
        Answer::error(429, "activityLimitReached").header("Retry-After", "3600"),
        Answer::error(503, "serviceNotAvailable"),
        Answer::error(503, "serviceNotAvailable"),
        Answer::error(503, "serviceNotAvailable"),
        Answer::error(503, "serviceNotAvailable"),
    ]);
    let (drive, waits) = OneDrive::on(&server);
    drive.delete(&id("F!7"), &version("v1")).unwrap();
    assert_eq!(*waits.lock().unwrap(), [7, 2]);

    waits.lock().unwrap().clear();
    for waited in [&[][..], &[1, 2, 4]] {
        let error = drive.delete(&id("F!7"), &version("v1")).unwrap_err();
        assert!(matches!(error, StorageError::Unavailable(_)), "{error:?}");
        assert_eq!(*waits.lock().unwrap(), waited);
    }
}

#[test]
fn a_refused_token_asks_for_a_new_sign_in() {
    let server = MockServer::start(vec![Answer::error(401, "InvalidAuthenticationToken")]);
    let (mut drive, _) = OneDrive::on(&server);
    let error = drive.changes(None).unwrap_err();
    assert!(matches!(error, StorageError::SignInRequired), "{error:?}");

    // The provider's own error arrives unchanged, and nothing is sent without a token.
    drive.http = Http::new(Box::new(|| Err(StorageError::SignInRequired)));
    let error = drive.changes(None).unwrap_err();
    assert!(matches!(error, StorageError::SignInRequired), "{error:?}");
    assert_eq!(server.requests().len(), 1);
}

/// Two whole fragments and three bytes.
fn large_contents() -> Vec<u8> {
    (0..2 * FRAGMENT + 3).map(|i| (i % 251) as u8).collect()
}

fn session() -> Answer {
    Answer::json(200, json!({ "uploadUrl": "{server}/session" }))
}

#[test]
fn a_large_file_is_uploaded_in_fragments() {
    let server = MockServer::start(vec![
        session(),
        Answer::json(202, json!({ "nextExpectedRanges": ["10485760-"] })),
        Answer::error(503, "serviceNotAvailable"),
        Answer::json(202, json!({ "nextExpectedRanges": ["20971520-"] })),
        Answer::json(200, file("F!7", "a.rohsmart", "v2", "F!1")),
    ]);
    let (drive, _) = OneDrive::on(&server);
    let contents = large_contents();
    let new = drive.replace(&id("F!7"), &version("v1"), &contents);
    assert_eq!(new.unwrap(), version("v2"));

    let requests = server.requests();
    assert_eq!(requests[0].line, format!("POST {ITEM}/createUploadSession"));
    assert_eq!(requests[0].header("if-match"), Some("v1"));
    let options: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let behavior = &options["item"]["@microsoft.graph.conflictBehavior"];
    assert_eq!(behavior, "replace");

    let ranges: Vec<_> = (requests[1..].iter())
        .map(|request| request.header("content-range").unwrap())
        .collect();
    assert_eq!(
        ranges,
        [
            "bytes 0-10485759/20971523",
            "bytes 10485760-20971519/20971523",
            "bytes 10485760-20971519/20971523",
            "bytes 20971520-20971522/20971523",
        ]
    );
    let sent = [1, 3, 4].map(|i| requests[i].body.as_slice()).concat();
    assert!(sent == contents);
    let is_unsigned = |request: &mock_server::Received| request.header("authorization").is_none();
    assert!(requests[1..].iter().all(is_unsigned));
}

#[test]
fn a_failed_large_upload_is_cancelled() {
    let contents = large_contents();
    let server = MockServer::start(vec![
        // The version is checked before anything is sent.
        Answer::error(412, "resourceModified"),
        // Another device creates the file during the upload.
        session(),
        Answer::error(409, "nameAlreadyExists"),
        Answer::new(204, ""),
        Answer::json(200, file("F!7", "a.rohsmart", "v1", "F!1")),
        // The session expired, which does not mean that the file is gone.
        session(),
        Answer::new(404, ""),
        Answer::new(404, ""),
    ]);
    let (drive, _) = OneDrive::on(&server);
    let error = (drive.replace(&id("F!7"), &version("v0"), &contents)).unwrap_err();
    assert!(
        matches!(error, StorageError::PreconditionFailed),
        "{error:?}"
    );
    let error = drive.create("a.rohsmart", &contents).unwrap_err();
    assert!(
        matches!(&error, StorageError::NameTaken { id } if id.0 == "F!7"),
        "{error:?}"
    );
    let error = (drive.replace(&id("F!7"), &version("v1"), &contents)).unwrap_err();
    assert!(matches!(error, StorageError::Unavailable(_)), "{error:?}");

    let lines = server.request_lines();
    assert_eq!(lines[3], "DELETE /session");
    assert_eq!(lines[7], "DELETE /session");
    let options: Value = serde_json::from_slice(&server.requests()[1].body).unwrap();
    let behavior = &options["item"]["@microsoft.graph.conflictBehavior"];
    assert_eq!(behavior, "fail");
}

#[test]
fn an_unreachable_service_is_unavailable() {
    let server = MockServer::start(Vec::new());
    let (mut drive, _) = OneDrive::on(&server);
    // Nothing listens on the discard port.
    drive.graph = "http://127.0.0.1:9".to_owned();
    let error = drive.changes(None).unwrap_err();
    assert!(matches!(error, StorageError::Unavailable(_)), "{error:?}");
}
