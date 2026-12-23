//! Previews of a photo whose recipe has a LUT, installed or not.

use std::sync::Arc;

use rohditor_edit::EditRecipe;
use rohditor_engine::luts::LutStore;
use rohditor_sidecar::{PhotoId, save_recipe};
use serde_json::json;

use super::masks::preview;
use super::{Shoot, connect};

#[tokio::test(flavor = "multi_thread")]
async fn a_preview_applies_the_lut_while_it_is_installed() {
    let shoot = Shoot::new();
    let red = shoot.root.join("Red.cube");
    std::fs::write(&red, format!("LUT_3D_SIZE 2\n{}", "1 0 0\n".repeat(8))).unwrap();
    let mut store = LutStore::open(Some(&shoot.config()));
    let installed = store.import(&red).unwrap();
    let recipe = EditRecipe {
        lut: Some(installed.look()),
        ..EditRecipe::default()
    };
    save_recipe(&PhotoId::original(shoot.root.join("b.ARW")), &recipe).unwrap();

    let client = connect(Arc::new(shoot.host_with_presets())).await;
    let photo = json!({"path": shoot.path("b.ARW")});
    let is_red = |[red, green, blue]: [f64; 3]| red > 240.0 && green < 15.0 && blue < 15.0;
    assert!(
        preview(&client, photo.clone())
            .await
            .into_iter()
            .all(is_red)
    );

    // Removed by the editor while the server runs.
    store.remove(&installed.content_hash).unwrap();
    assert!(!preview(&client, photo).await.into_iter().any(is_red));
}
