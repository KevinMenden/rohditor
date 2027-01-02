//! Which installed model the neural demosaic uses while models come and go.

use rohditor_edit::{DemosaicMethod, NeuralModel};
use rohditor_neural::{CONTRACT_VERSION, PACKAGE_CONTRACT_VERSION};

use super::*;

/// The contract version of the current model, which tells Rohditor's own model from a package.
fn loaded(active: &DemosaicModels) -> Option<u32> {
    let model = active.current().model(None)?;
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
    let active = DemosaicModels::new(true);
    assert!(!active.choose(&registry.list(), &settings, false));
    assert_eq!(
        active.unavailable().as_deref(),
        Some("no model is installed")
    );

    // The first model. Choosing it does not load it.
    registry.install(&tiny_model_path()).expect("install");
    assert!(active.choose(&registry.list(), &settings, true));
    let own = active.current().model(None).expect("a model");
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
    // A photo may name it from now on, but the active one stays.
    assert!(active.choose(&registry.list(), &settings, false));
    assert!(!active.choose(&registry.list(), &settings, false));
    assert_eq!(active.current().model(None), Some(own.clone()));
    settings.set_active_model(ModelRole::Demosaic, "rawdenoise-nind".to_owned());
    assert!(active.choose(&registry.list(), &settings, false));
    assert_eq!(loaded(&active), Some(PACKAGE_CONTRACT_VERSION));

    // New files under the same id are loaded again; a photo in work keeps the old ones.
    let before = active.current().model(None).expect("a model");
    assert!(active.choose(&registry.list(), &settings, true));
    assert_ne!(active.current().model(None), Some(before.clone()));
    assert!(before.get().is_ok());

    // Without the selected one, the other takes over, and then none.
    registry.remove("rawdenoise-nind").expect("remove");
    assert!(active.choose(&registry.list(), &settings, false));
    assert_eq!(loaded(&active), Some(CONTRACT_VERSION));
    registry.remove("rohditor-neural-demosaic").expect("remove");
    assert!(active.choose(&registry.list(), &settings, false));
    assert_eq!(active.current().model(None), None);
}

#[test]
fn a_model_that_does_not_load_says_why_once_it_was_needed() {
    let scratch = Scratch::new("active-demosaic-broken");
    let registry = scratch.registry();
    registry.install(&tiny_model_path()).expect("install");
    let active = DemosaicModels::new(true);
    assert!(active.choose(&registry.list(), &AppSettings::default(), false));
    let path = registry.rohditor_path(ModelRole::Demosaic).expect("path");
    std::fs::write(path, b"damaged").expect("write");
    assert_eq!(active.unavailable(), None);
    let model = active.current().model(None).expect("a model");
    assert!(model.get().is_err());
    assert!(!model.is_usable());
    assert!(active.unavailable().is_some());
}

/// A package with the tiny model; `version` makes the content of each another.
fn install_package(scratch: &Scratch, id: &str, version: &str) {
    let config = rawdenoise_config(id, version);
    let package = scratch.archive(
        &format!("{id}.dtmodel"),
        &[
            (&format!("{id}/config.json"), config.as_bytes()),
            (&format!("{id}/model_bayer.onnx"), &tiny_model()),
        ],
    );
    scratch.registry().install(&package).expect("install");
}

#[test]
fn an_edit_finds_its_model_by_content_and_only_two_stay_loaded() {
    let scratch = Scratch::new("named-demosaic");
    let registry = scratch.registry();
    registry.install(&tiny_model_path()).expect("install");
    for id in ["nind-a", "nind-b"] {
        install_package(&scratch, id, "1.0");
    }
    let settings = AppSettings::default();
    let models = DemosaicModels::new(true);
    assert!(models.choose(&registry.list(), &settings, false));

    // Before the files were read, a model may be there, but is not offered.
    let missing = NeuralModel {
        name: "gone".to_owned(),
        content_hash: "0".repeat(64),
    };
    assert!(models.named().is_empty() && models.is_usable(Some(&missing)));
    models.identify();
    assert!(!models.is_usable(Some(&missing)));
    let named = models.named();
    assert_eq!(named.len(), 3);

    let current = models.current();
    assert!(current.model(Some(&missing)).is_none());
    for one in &named {
        assert!(models.is_usable(Some(one)));
        let model = current.model(Some(one)).expect("installed");
        assert!(model.loaded().is_none(), "nothing is loaded before its use");
        // The identity from the files is the one of the loaded model.
        let hash = model
            .get()
            .expect("the model loads")
            .model_id()
            .sha256_hex();
        assert_eq!(hash, one.content_hash);
    }
    let is_loaded = |one: &NeuralModel| {
        let kept = (models.installed().models.iter())
            .find(|slot| slot.named().as_ref() == Some(one))
            .expect("installed")
            .model();
        kept.loaded().is_some()
    };
    assert_eq!(
        named.iter().map(is_loaded).collect::<Vec<_>>(),
        [false, true, true]
    );

    // Naming the active one is the same as following the setting.
    let active = models.active().expect("active");
    let method = |one: &NeuralModel| DemosaicMethod::NeuralModel(one.clone());
    assert!(models.are_alike(&DemosaicMethod::Neural, &method(&active)));
    let other = named.iter().find(|one| **one != active).expect("another");
    assert!(!models.are_alike(&DemosaicMethod::Neural, &method(other)));

    // A new version of the same name is another model.
    install_package(&scratch, "nind-a", "2.0");
    assert!(models.choose(&registry.list(), &settings, true));
    models.identify();
    let kept = named.iter().filter(|one| models.is_usable(Some(one)));
    assert_eq!(kept.count(), 2);
}
