//! The assumptions about Graph that its documentation leaves open, against a real account.

use std::env;
use std::process;
use std::thread;
use std::time::Duration;

use super::*;

/// Needs an access token with only `Files.ReadWrite`, and a test folder, by its path in OneDrive:
///
/// ```sh
/// ROHDITOR_ONEDRIVE_TOKEN=... ROHDITOR_ONEDRIVE_FOLDER="Rohditor test" \
///     cargo test -p rohditor-cloud -- --ignored --nocapture live
/// ```
///
/// It creates two files of its own, deletes them again (they stay in the recycle bin), and does not
/// change any other.
#[test]
#[ignore = "needs a OneDrive account"]
fn live_onedrive_does_what_sync_needs() {
    let (Ok(token), Ok(folder)) = (
        env::var("ROHDITOR_ONEDRIVE_TOKEN"),
        env::var("ROHDITOR_ONEDRIVE_FOLDER"),
    ) else {
        eprintln!("skipped: ROHDITOR_ONEDRIVE_TOKEN and ROHDITOR_ONEDRIVE_FOLDER are not set");
        return;
    };
    let provider = |token: String| -> TokenProvider { Box::new(move || Ok(token.clone())) };
    let folder = folder_id(&OneDriveFolders::new(provider(token.clone())), &folder);
    let drive = OneDrive::new(folder, provider(token));

    let cursor = drive.changes(None).unwrap().cursor;
    let name = format!("rohditor live test #{} ü.rohdit", process::id());
    let first = drive.create(&name, b"first").unwrap();
    println!("the eTag looks like {:?}", first.version.0);
    // Clean up even if an assertion fails.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        check_writes(&drive, &first, &cursor);
    }));
    let left = drive.read(&first.id);
    if let Ok(left) = left {
        drive.delete(&first.id, &left.version).unwrap();
    }
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }

    let error = drive.read(&first.id).unwrap_err();
    assert!(matches!(error, StorageError::NotFound), "{error:?}");
    wait_for_change(&drive, &cursor, &Change::Deleted(first.id));
    check_large_upload(&drive);
}

/// Goes down from the root, as a folder picker does.
fn folder_id(folders: &OneDriveFolders, path: &str) -> ItemId {
    (path.split('/')).fold(folders.root().unwrap(), |parent, name| {
        let subfolders = folders.subfolders(&parent).unwrap();
        let folder = subfolders.iter().find(|folder| folder.name == name);
        let folder = folder.unwrap_or_else(|| panic!("no {name:?} in {subfolders:?}"));
        folder.id.clone()
    })
}

fn check_writes(drive: &OneDrive, first: &RemoteItem, cursor: &Cursor) {
    let error = drive.create(&first.name, b"other").unwrap_err();
    assert!(
        matches!(&error, StorageError::NameTaken { id } if *id == first.id),
        "{error:?}"
    );
    let file = drive.read(&first.id).unwrap();
    assert_eq!(file.contents, b"first");
    assert_eq!(file.version, first.version, "the eTag of an upload stays");

    let second = drive.replace(&first.id, &first.version, b"second").unwrap();
    assert_ne!(second, first.version);
    let error = (drive.replace(&first.id, &first.version, b"late")).unwrap_err();
    assert!(
        matches!(error, StorageError::PreconditionFailed),
        "{error:?}"
    );
    let error = drive.delete(&first.id, &first.version).unwrap_err();
    assert!(
        matches!(error, StorageError::PreconditionFailed),
        "{error:?}"
    );
    assert_eq!(drive.read(&first.id).unwrap().contents, b"second");

    let changed = RemoteItem {
        version: second,
        size: 6,
        ..first.clone()
    };
    wait_for_change(drive, cursor, &Change::Present(changed));
}

/// The list of changes can lag behind.
fn wait_for_change(drive: &OneDrive, cursor: &Cursor, expected: &Change) {
    let mut changes = Vec::new();
    for _ in 0..10 {
        changes = drive.changes(Some(cursor)).unwrap().changes;
        if (changes.iter().rev()).find(|change| change.id() == expected.id()) == Some(expected) {
            return;
        }
        thread::sleep(Duration::from_secs(2));
    }
    panic!("no {expected:?} in {changes:?}");
}

fn check_large_upload(drive: &OneDrive) {
    let contents = large_contents();
    let name = format!("rohditor live test {}.bin", process::id());
    let item = drive.create(&name, &contents).unwrap();
    let file = drive.read(&item.id);
    let taken = drive.create(&name, &contents);
    let version = drive.replace(&item.id, &item.version, &contents);
    let last = version.as_ref().unwrap_or(&item.version);
    drive.delete(&item.id, last).unwrap();
    assert!(file.unwrap().contents == contents);
    assert!(
        matches!(taken, Err(StorageError::NameTaken { .. })),
        "{taken:?}"
    );
    version.unwrap();
}
