//! Which installed model the neural demosaic uses while models come and go.

use rohditor_neural::{CONTRACT_VERSION, PACKAGE_CONTRACT_VERSION};

use super::*;

/// The contract version of the current model, which tells Rohditor's own model from a package.
fn loaded(active: &ActiveDemosaicModel) -> Option<u32> {
    let model = active.current()?;
    Some(
        model
            .get()
            .expect("the model loads")
            .model_id()
            .contract_version,
    )
}

#[test]
fn installing_selecting_replacing_and_removing_a_model_changes_the_active_one() {
    let scratch = Scratch::new("active-demosaic");
    let registry = scratch.registry();
    let mut settings = AppSettings::default();
    let active = ActiveDemosaicModel::new(true);
    assert!(!active.choose(&registry.list(), &settings, false));
    assert_eq!(
        active.unavailable().as_deref(),
        Some("no model is installed")
    );

    // The first model. Choosing it does not load it.
    registry.install(&tiny_model_path()).expect("install");
    assert!(active.choose(&registry.list(), &settings, true));
    let own = active.current().expect("a model");
    assert!(own.loaded().is_none());
    assert_eq!(active.unavailable(), None);
    assert_eq!(loaded(&active), Some(CONTRACT_VERSION));

    // Another one is installed, and used once it is selected.
    let config = rawdenoise_config("rawdenoise-nind", "1.0");
    let package = scratch.archive(
        "nind.dtmodel",
        &[
            ("rawdenoise-nind/config.json", config.as_bytes()),
            ("rawdenoise-nind/model_bayer.onnx", &tiny_model()),
        ],
    );
    registry.install(&package).expect("install");
    assert!(!active.choose(&registry.list(), &settings, false));
    assert_eq!(active.current(), Some(own.clone()));
    settings.set_active_model(ModelRole::Demosaic, "rawdenoise-nind".to_owned());
    assert!(active.choose(&registry.list(), &settings, false));
    assert_eq!(loaded(&active), Some(PACKAGE_CONTRACT_VERSION));

    // New files under the same id are loaded again; a photo in work keeps the old ones.
    let before = active.current().expect("a model");
    assert!(active.choose(&registry.list(), &settings, true));
    assert_ne!(active.current(), Some(before.clone()));
    assert!(before.get().is_ok());

    // Without the selected one, the other takes over, and then none.
    registry.remove("rawdenoise-nind").expect("remove");
    assert!(active.choose(&registry.list(), &settings, false));
    assert_eq!(loaded(&active), Some(CONTRACT_VERSION));
    registry.remove("rohditor-neural-demosaic").expect("remove");
    assert!(active.choose(&registry.list(), &settings, false));
    assert_eq!(active.current(), None);
}

#[test]
fn a_model_that_does_not_load_says_why_once_it_was_needed() {
    let scratch = Scratch::new("active-demosaic-broken");
    let registry = scratch.registry();
    registry.install(&tiny_model_path()).expect("install");
    let active = ActiveDemosaicModel::new(true);
    assert!(active.choose(&registry.list(), &AppSettings::default(), false));
    let path = registry.rohditor_path(ModelRole::Demosaic).expect("path");
    std::fs::write(path, b"damaged").expect("write");
    assert_eq!(active.unavailable(), None);
    let model = active.current().expect("a model");
    assert!(model.get().is_err());
    assert!(!model.is_usable());
    assert!(active.unavailable().is_some());
}
