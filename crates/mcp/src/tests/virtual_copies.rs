//! A **Virtual copy** is a photo of its own to the tools: it has its own path, and changing it
//! or its original never changes the other, on disk or open in the app.

use rohditor_sidecar::{PhotoId, create_copy, delete_copy, load_recipe};

use rohditor_core::RenderOptions;

use super::live::live_host_showing;
use super::*;
use crate::disk::DiskStore;

/// Virtual copy 2 of `a.ARW`, which starts with the photo's edits (+1 EV) and marks, and is
/// then rated one star.
fn copy_of_a(shoot: &Shoot) -> PhotoId {
    let copy = create_copy(&PhotoId::original(shoot.root.join("a.ARW"))).unwrap();
    update_marks(&copy, |marks| PhotoMarks { rating: 1, ..marks }).unwrap();
    copy
}

fn saved_exposure(id: &PhotoId) -> f32 {
    load_recipe(id).unwrap().unwrap().light.exposure_ev
}

async fn set_exposure(client: &RunningService<RoleClient, ()>, path: &str, value: f32) -> Value {
    let arguments = json!({"paths": [path], "parameters": {"light.exposure": value}});
    let result = structured(call(client, "set_parameters", arguments).await);
    result["photos"][0].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_is_listed_after_its_photo_with_its_own_path_and_marks() {
    let shoot = Shoot::new();
    copy_of_a(&shoot);
    let client = shoot.client().await;

    let listed = structured(call(&client, "list_photos", json!({})).await);
    let photos = listed["photos"].as_array().unwrap();
    let paths: Vec<_> = photos.iter().map(|photo| &photo["path"]).collect();
    assert_eq!(
        paths,
        [
            &shoot.path("a.ARW"),
            &shoot.path("a.ARW.copy-2"),
            &shoot.path("b.ARW")
        ]
    );
    assert_eq!(photos[0]["rating"], 3);
    assert_eq!(photos[0].get("copy_of"), None);
    assert_eq!(photos[1]["rating"], 1);
    assert_eq!(photos[1]["copy_of"], json!(shoot.path("a.ARW")));

    let path = shoot.path("a.ARW.copy-2");
    let info = structured(call(&client, "photo_info", json!({"path": path})).await);
    assert_eq!(info["path"], json!(path));
    assert_eq!(info["rating"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_and_its_photo_are_edited_apart_on_disk() {
    let shoot = Shoot::new();
    let copy = copy_of_a(&shoot);
    let photo = PhotoId::original(&copy.path);
    let client = shoot.client().await;

    let changed = set_exposure(&client, &shoot.path("a.ARW.copy-2"), 2.0).await;
    assert_eq!(changed["path"], json!(shoot.path("a.ARW.copy-2")));
    assert_eq!((saved_exposure(&photo), saved_exposure(&copy)), (1.0, 2.0));

    set_exposure(&client, &shoot.path("a.ARW"), -1.0).await;
    assert_eq!((saved_exposure(&photo), saved_exposure(&copy)), (-1.0, 2.0));

    // Each renders with its own edits.
    let mut means = Vec::new();
    for name in ["a.ARW", "a.ARW.copy-2"] {
        let arguments = json!({"path": shoot.path(name)});
        let stats = structured(call(&client, "photo_stats", arguments).await);
        means.push(stats["mean"]["green"].as_f64().unwrap());
    }
    assert!(means[0] < means[1], "{means:?}");

    // A photo can be made to look like its copy.
    let arguments = json!({"from": shoot.path("a.ARW.copy-2"), "to": [shoot.path("a.ARW")]});
    structured(call(&client, "copy_settings", arguments).await);
    assert_eq!(saved_exposure(&photo), 2.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_that_does_not_exist_is_refused_and_not_created() {
    let shoot = Shoot::new();
    let copy = copy_of_a(&shoot);
    let client = shoot.client().await;
    delete_copy(&copy).unwrap();

    for name in ["a.ARW.copy-2", "missing.ARW.copy-2"] {
        let failed = set_exposure(&client, &shoot.path(name), 2.0).await;
        let error = failed["error"].as_str().unwrap();
        assert!(error.contains(name), "{error}");
        assert!(error.contains("does not exist"), "{error}");
    }
    assert!(!copy.sidecar_path().unwrap().exists());

    let outside = set_exposure(&client, "../outside.ARW.copy-2", 2.0).await;
    let error = outside["error"].as_str().unwrap();
    assert!(error.contains("outside the folders"), "{error}");
}

#[test]
fn a_copy_deleted_during_an_edit_stays_deleted() {
    let shoot = Shoot::new();
    let copy = copy_of_a(&shoot);
    let disk = DiskStore::new(
        Arc::new(FixtureDecoder),
        CpuPipeline::without_optics(),
        RenderOptions::default(),
    );
    // Deleted after the tool call found it, which is before this step.
    delete_copy(&copy).unwrap();
    let result = disk.change_recipe_on_disk(
        &copy,
        &mut |edits| {
            let mut next = edits.recipe().clone();
            next.light.exposure_ev = 2.0;
            next
        },
        &CancellationToken::new(),
    );
    assert!(matches!(result, Err(HostError::NotFound { .. })));
    assert!(!copy.sidecar_path().unwrap().exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_photo_and_its_copy_are_exported_to_files_of_their_own() {
    let shoot = Shoot::new();
    copy_of_a(&shoot);
    let server = PhotoServer::new(Arc::new(shoot.host())).allow_export(true);
    let (server_side, client_side) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move { server.serve(server_side).await.unwrap().waiting().await });
    let client = ().serve(client_side).await.unwrap();

    let paths = [shoot.path("a.ARW"), shoot.path("a.ARW.copy-2")];
    let results = structured(call(&client, "export", json!({"paths": paths})).await);
    assert_eq!(results["exported"], 2);
    let photos = results["photos"].as_array().unwrap();
    for (photo, path) in photos.iter().zip(&paths) {
        assert_eq!(photo["path"], json!(path));
    }
    assert_ne!(photos[0]["file"], photos[1]["file"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_edits_the_photo_it_names_while_the_copy_is_open() {
    let shoot = Shoot::new();
    let copy = copy_of_a(&shoot);
    let photo = PhotoId::original(&copy.path);
    let (app, host) = live_host_showing(&shoot, copy.clone());
    let client = connect(host).await;

    let listed = structured(call(&client, "list_photos", json!({})).await);
    assert_eq!(listed["active"], json!(shoot.path("a.ARW.copy-2")));
    assert_eq!(listed["selection"][0], json!(shoot.path("a.ARW.copy-2")));

    // The original is not open: its sidecar changes, and the open copy stays as it is.
    set_exposure(&client, &shoot.path("a.ARW"), -1.0).await;
    assert_eq!(saved_exposure(&photo), -1.0);
    assert_eq!(app.open_exposure(), 1.0);
    assert_eq!(app.notified(), std::slice::from_ref(&photo));
    let refused = call(&client, "undo", json!({"path": shoot.path("a.ARW")})).await;
    assert!(error_text(refused).contains("active photo"));

    // The copy is open: it changes in the app, as an undo step.
    let path = shoot.path("a.ARW.copy-2");
    let changed = set_exposure(&client, &path, 2.0).await;
    assert_eq!(changed["path"], json!(path));
    assert_eq!(app.open_exposure(), 2.0);
    assert_eq!((saved_exposure(&photo), saved_exposure(&copy)), (-1.0, 1.0));
    let info = structured(call(&client, "photo_info", json!({"path": path})).await);
    assert_eq!(info["rating"], 1);
    let undone = structured(call(&client, "undo", json!({"path": path})).await);
    assert_eq!(undone["path"], json!(path));
    assert_eq!(undone["changed"], true);
    assert_eq!(app.open_exposure(), 1.0);
}
