//! Listing folders for a folder picker.

use super::*;

fn on(server: &MockServer) -> OneDriveFolders {
    let mut folders = OneDriveFolders::new(Box::new(|| Ok("secret".to_owned())));
    server.url.clone_into(&mut folders.graph);
    folders
}

fn folder_json(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "folder": { "childCount": 2 } })
}

fn folder(id_: &str, name: &str) -> RemoteFolder {
    RemoteFolder {
        id: id(id_),
        name: name.to_owned(),
    }
}

#[test]
fn folders_are_found_from_the_root_down() {
    let mut shared = folder_json("F!4", "From a friend");
    shared["remoteItem"] = json!({ "id": "G!1", "folder": {} });
    let server = MockServer::start(vec![
        Answer::json(200, json!({ "id": "F!0" })),
        Answer::json(
            200,
            json!({ "value": [
                folder_json("F!2", "Work"),
                { "id": "F!3", "name": "notes.txt" },
                shared,
                folder_json("F!1", "photos"),
            ] }),
        ),
        Answer::json(200, json!({ "value": [folder_json("F!5", "2026")] })),
        Answer::json(200, json!({ "value": [] })),
    ]);
    let folders = on(&server);

    let root = folders.root().unwrap();
    assert_eq!(root, id("F!0"));
    let top = folders.subfolders(&root).unwrap();
    assert_eq!(top, [folder("F!1", "photos"), folder("F!2", "Work")]);
    let nested = folders.subfolders(&top[0].id).unwrap();
    assert_eq!(nested, [folder("F!5", "2026")]);
    assert_eq!(folders.subfolders(&nested[0].id).unwrap(), []);

    let query = "$select=id,name,folder,remoteItem&$top=1000";
    assert_eq!(
        server.request_lines(),
        [
            "GET /me/drive/root?$select=id".to_owned(),
            format!("GET /me/drive/items/F!0/children?{query}"),
            format!("GET /me/drive/items/F!1/children?{query}"),
            format!("GET /me/drive/items/F!5/children?{query}"),
        ]
    );
}

#[test]
fn a_long_list_of_folders_is_read_to_its_end() {
    let server = MockServer::start(vec![
        Answer::json(
            200,
            json!({
                "value": [folder_json("F!3", "c"), folder_json("F!1", "a")],
                "@odata.nextLink": "{server}/page-2",
            }),
        ),
        // A page with nothing but files is not the end.
        Answer::json(
            200,
            json!({
                "value": [{ "id": "F!9", "name": "a.ARW" }],
                "@odata.nextLink": "{server}/page-3",
            }),
        ),
        Answer::json(200, json!({ "value": [folder_json("F!2", "B")] })),
    ]);
    let list = on(&server).subfolders(&id("F!0")).unwrap();
    assert_eq!(
        list,
        [folder("F!1", "a"), folder("F!2", "B"), folder("F!3", "c")]
    );
    assert_eq!(
        server.request_lines()[1..],
        ["GET /page-2".to_owned(), "GET /page-3".to_owned()]
    );
    let requests = server.requests();
    assert!((requests.iter()).all(|request| request.header("authorization") == Some(TOKEN)));
}

#[test]
fn a_missing_folder_is_not_an_empty_one() {
    let server = MockServer::start(vec![Answer::error(404, "itemNotFound")]);
    let error = on(&server).subfolders(&id("F!1")).unwrap_err();
    assert!(matches!(error, StorageError::NotFound), "{error:?}");
}
