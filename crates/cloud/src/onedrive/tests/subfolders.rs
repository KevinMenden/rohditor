//! What Graph says about subfolders, and what is sent to reach into them.

use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use rohditor_edit::EditRecipe;
use rohditor_sidecar::{PhotoId, save_recipe};

use super::*;
use crate::storage::FolderItem;
use crate::{SyncFolder, SyncReport, SyncState};

fn folder_json(id: &str, name: &str, parent: &str) -> Value {
    json!({
        "id": id, "name": name, "folder": { "childCount": 1 },
        "parentReference": { "id": parent },
    })
}

fn folder(id_: &str, name: &str, parent: Option<&str>) -> Change {
    Change::Folder(FolderItem {
        id: id(id_),
        parent: parent.map(id),
        name: name.to_owned(),
    })
}

fn page(value: Value) -> Answer {
    Answer::json(
        200,
        json!({ "value": value, "@odata.deltaLink": "{server}/later" }),
    )
}

#[test]
fn changes_name_the_folders_that_were_added_renamed_moved_and_deleted() {
    let mut shared = folder_json("F!9", "From a friend", "F!1");
    shared["remoteItem"] = json!({ "id": "G!1", "folder": {} });
    let server = MockServer::start(vec![
        // A new folder with a file in it.
        page(json!([
            folder_json("F!2", "2026", "f!1"),
            folder_json("F!3", "wedding", "F!2"),
            file("F!7", "a.ARW.rohdit", "v1", "F!3"),
            shared,
        ])),
        // One is renamed, one moved out of the synced folder, and one deleted.
        page(json!([
            folder_json("F!3", "party", "F!2"),
            folder_json("F!4", "private", "R"),
            { "id": "F!2", "folder": {}, "deleted": {} },
        ])),
    ]);
    let (drive, _) = OneDrive::on(&server);

    let list = drive.changes(None).unwrap();
    assert_eq!(
        list.changes,
        [
            folder("F!2", "2026", None),
            folder("F!3", "wedding", Some("F!2")),
            Change::File(RemoteItem {
                parent: Some(id("F!3")),
                ..item("F!7", "a.ARW.rohdit", "v1")
            }),
        ]
    );
    let later = drive.changes(Some(&list.cursor)).unwrap();
    assert_eq!(
        later.changes,
        [
            folder("F!3", "party", Some("F!2")),
            folder("F!4", "private", Some("R")),
            Change::Deleted(id("F!2")),
        ]
    );
}

#[test]
fn a_new_file_in_a_subfolder_is_uploaded_by_its_path() {
    let server = MockServer::start(vec![
        Answer::json(201, file("F!7", "Grüße.ARW.rohdit", "v1", "F!3")),
        Answer::error(409, "nameAlreadyExists"),
        Answer::json(200, file("F!7", "Grüße.ARW.rohdit", "v1", "F!3")),
    ]);
    let (drive, _) = OneDrive::on(&server);
    let path = "2026/my wedding/Grüße.ARW.rohdit";

    let created = drive.create(path, b"new").unwrap();
    assert_eq!(created.parent, Some(id("F!3")));
    let error = drive.create(path, b"new").unwrap_err();
    assert!(
        matches!(&error, StorageError::NameTaken { id } if id.0 == "F!7"),
        "{error:?}"
    );

    let url = "/me/drive/items/F!1:/2026/my%20wedding/Gr%C3%BC%C3%9Fe.ARW.rohdit:";
    assert_eq!(
        server.request_lines(),
        [
            format!("PUT {url}/content?@microsoft.graph.conflictBehavior=fail"),
            format!("PUT {url}/content?@microsoft.graph.conflictBehavior=fail"),
            format!("GET {url}"),
        ]
    );
}

/// The first sync of a big folder, with the time a request takes over a phone's connection. Run it
/// with `cargo test --release -p rohditor-cloud -- --ignored --nocapture slow_`.
#[test]
#[ignore = "takes a minute"]
fn slow_first_sync_of_a_thousand_sidecars() {
    const COUNT: usize = 1000;
    const DELAY: Duration = Duration::from_millis(150);

    // A sidecar with a full edit, as the desktop writes it.
    let scratch = tempfile::tempdir().unwrap();
    let photo = PhotoId::original(scratch.path().join("a.ARW"));
    save_recipe(&photo, &EditRecipe::default()).unwrap();
    let sidecar = std::fs::read_to_string(photo.sidecar_path().unwrap()).unwrap();
    let size = sidecar.len();

    let listed = |number: usize| {
        let name = format!("{number:04}.ARW.rohdit");
        file(&format!("S{number}"), &name, "v1", "F!1")
    };
    let server = MockServer::routed(DELAY, move |line| {
        let url = line.split_once(' ').unwrap().1;
        if url.ends_with("/delta") {
            page((0..COUNT).map(listed).collect())
        } else if url.starts_with("/download") {
            Answer::new(200, &sidecar)
        } else if url.ends_with("/content") {
            Answer::new(302, "").header("Location", "{server}/download")
        } else {
            let id: usize = url.rsplit_once("/S").unwrap().1.parse().unwrap();
            Answer::json(200, listed(id))
        }
    });
    let (drive, _) = OneDrive::on(&server);

    let folder = tempfile::tempdir().unwrap();
    let target = SyncFolder {
        storage: &drive,
        folder: folder.path(),
        device: "phone",
        preview_cache_bytes: 0,
        open_folder: &Mutex::default(),
    };
    let (mut state, mut report) = (SyncState::default(), SyncReport::default());
    let state_file = folder.path().join(".state.json");
    let start = Instant::now();
    target
        .sync(
            &mut state,
            &mut report,
            &|state| state.save(&state_file).unwrap(),
            &AtomicBool::new(false),
        )
        .unwrap();
    let elapsed = start.elapsed();
    state.save(&state_file).unwrap();

    assert_eq!(report.pulled.len(), COUNT);
    println!(
        "{COUNT} sidecars of {size} bytes, {DELAY:?} per request: {elapsed:.1?}, state {} bytes",
        std::fs::metadata(&state_file).unwrap().len()
    );
}
