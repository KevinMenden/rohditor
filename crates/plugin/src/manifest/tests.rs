use super::*;

const VALID: &str = r#"
id = "example.bw-mixer"
name = "B&W mixer"
version = "1.2.0"
api_version = "0.1"
capabilities = ["bundle-read"]

[[adjustment]]
id = "mixer"
label = "Channel mixer"
stage = "rendered"

[[adjustment.param]]
id = "red"
label = "Red"
kind = "slider"
min = -2
max = 2.0
step = 0.01
default = 0.3

[[adjustment.param]]
id = "invert"
label = "Invert"
kind = "toggle"

[[adjustment.param]]
id = "mode"
label = "Mode"
kind = "choice"
options = ["Luminance", "Custom"]
default = 1

[[adjustment]]
id = "sharpen"
label = "Sharpen"
stage = "rendered"
margin = 4
"#;

#[test]
fn preset_packs_are_data_only_or_mixed_contributions() {
    let header = VALID.split("[[adjustment]]").next().unwrap();
    let pack = "\n[[presets]]\nid = \"looks\"\npath = \"presets\"\n";
    let manifest = Manifest::parse(&format!("{header}{pack}")).unwrap();
    assert!(manifest.adjustments.is_empty());
    assert_eq!(manifest.presets[0].path, "presets");
    assert_eq!(
        Manifest::parse(&format!("{VALID}{pack}"))
            .unwrap()
            .presets
            .len(),
        1
    );
    // Ids are shared by every kind of contribution.
    assert!(Manifest::parse(&format!("{header}{pack}{pack}")).is_err());
    assert!(Manifest::parse(&format!("{VALID}{}", pack.replace("looks", "sharpen"))).is_err());
    let model = "\n[[models]]\nid = \"looks\"\npath = \"m.dtmodel\"\n";
    assert!(Manifest::parse(&format!("{header}{pack}{model}")).is_err());
    for path in ["", "../outside", "/absolute", "a//b", "C:/presets"] {
        let error = Manifest::parse(&format!(
            "{header}{}",
            pack.replace("path = \"presets\"", &format!("path = \"{path}\""))
        ))
        .unwrap_err();
        assert!(
            matches!(error, ManifestError::Invalid { ref field, .. } if field == "presets[0].path"),
            "{path}: {error}"
        );
    }
    assert!(Manifest::parse(&format!("{header}{pack}unknown = true")).is_err());
}

#[test]
fn model_packs_are_data_only_or_mixed_contributions() {
    let header = VALID.split("[[adjustment]]").next().unwrap();
    let pack = "\n[[models]]\nid = \"upscale\"\npath = \"models/upscale.dtmodel\"\n";
    let manifest = Manifest::parse(&format!("{header}{pack}")).unwrap();
    assert!(manifest.adjustments.is_empty());
    assert_eq!(manifest.models[0].path, "models/upscale.dtmodel");
    assert_eq!(
        Manifest::parse(&format!("{VALID}{pack}"))
            .unwrap()
            .models
            .len(),
        1
    );
    assert!(Manifest::parse(&format!("{header}{pack}{pack}")).is_err());
    assert!(Manifest::parse(&format!("{VALID}{}", pack.replace("upscale\"", "mixer\""))).is_err());
    for path in [
        "",
        "../outside",
        "/absolute",
        "a/../b",
        "a//b",
        "C:/model",
        "a\\\\b",
        "./a",
    ] {
        assert!(
            Manifest::parse(&format!(
                "{header}{}",
                pack.replace("models/upscale.dtmodel", path)
            ))
            .is_err(),
            "{path}"
        );
    }
    assert!(Manifest::parse(&format!("{header}{pack}unknown = true")).is_err());
}

fn rejected(text: &str) -> ManifestError {
    Manifest::parse(text).expect_err("manifest should be rejected")
}

/// `VALID` with `from` replaced by `to` (exactly once).
fn edited(from: &str, to: &str) -> String {
    assert_eq!(VALID.matches(from).count(), 1, "{from:?} must occur once");
    VALID.replacen(from, to, 1)
}

#[test]
fn parses_several_contributions_with_their_controls() {
    let manifest = Manifest::parse(VALID).unwrap();
    assert_eq!(manifest.id, "example.bw-mixer");
    assert_eq!(manifest.api_version, ApiVersion::V0_1);
    assert!(manifest.has_capability(Capability::BundleRead));
    assert_eq!(manifest.adjustments.len(), 2);

    let mixer = manifest.adjustment("mixer").unwrap();
    assert_eq!(mixer.margin, 0);
    assert_eq!(mixer.stage, PluginStage::Rendered);
    let ids: Vec<_> = mixer.params.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["red", "invert", "mode"]);
    assert_eq!(
        mixer.param("red").unwrap().kind,
        ParamKind::Slider(SliderSpec {
            min: -2.0,
            max: 2.0,
            step: 0.01,
            default: 0.3,
        })
    );
    assert_eq!(
        mixer.param("invert").unwrap().kind,
        ParamKind::Toggle(ToggleSpec { default: false })
    );
    let ParamKind::Choice(mode) = &mixer.param("mode").unwrap().kind else {
        panic!("mode is a choice");
    };
    assert_eq!(mode.default, 1);

    assert_eq!(manifest.adjustment("sharpen").unwrap().margin, 4);
}

#[test]
fn capabilities_default_to_none() {
    let manifest = Manifest::parse(&edited("capabilities = [\"bundle-read\"]\n", "")).unwrap();
    assert!(manifest.capabilities.is_empty());
}

#[test]
fn rejects_reserved_and_unknown_stages() {
    for stage in ["scene-linear", "display", "linear", ""] {
        let text = edited(
            "label = \"Sharpen\"\nstage = \"rendered\"",
            &format!("label = \"Sharpen\"\nstage = \"{stage}\""),
        );
        let ManifestError::Invalid { field, .. } = rejected(&text) else {
            panic!("stage {stage:?} must be invalid");
        };
        assert_eq!(field, "adjustment[1].stage");
    }
}

#[test]
fn rejects_unknown_and_duplicate_capabilities() {
    for capabilities in [r#"["network"]"#, r#"["bundle-read", "bundle-read"]"#] {
        let text = edited(r#"["bundle-read"]"#, capabilities);
        assert!(matches!(
            rejected(&text),
            ManifestError::Invalid { field, .. } if field == "capabilities"
        ));
    }
}

#[test]
fn rejects_unsupported_api_versions_with_the_supported_range() {
    for version in ["0.2", "1.0", "0", "0.01", "+0.1", "zero"] {
        let text = edited(
            "api_version = \"0.1\"",
            &format!("api_version = \"{version}\""),
        );
        assert_eq!(
            rejected(&text),
            ManifestError::UnsupportedApiVersion {
                declared: version.to_owned(),
                supported: "0.1".to_owned(),
            }
        );
    }
}

#[test]
fn rejects_duplicate_contribution_and_parameter_ids() {
    let text = edited("id = \"sharpen\"", "id = \"mixer\"");
    assert!(matches!(
        rejected(&text),
        ManifestError::Invalid { field, .. } if field == "adjustment[1].id"
    ));
    let text = edited("id = \"invert\"", "id = \"red\"");
    assert!(matches!(
        rejected(&text),
        ManifestError::Invalid { field, .. } if field == "adjustment[0].param[1].id"
    ));
}

#[test]
fn rejects_a_manifest_without_contributions_or_with_unknown_tables() {
    let header = VALID.split("[[adjustment]]").next().unwrap();
    assert!(matches!(
        rejected(header),
        ManifestError::Invalid { field, .. } if field == "adjustment"
    ));
    let text = format!("{VALID}\n[[command]]\nid = \"x\"\n");
    assert!(matches!(rejected(&text), ManifestError::Syntax(_)));
}

#[test]
fn rejects_bad_ids_and_labels() {
    for (from, to) in [
        ("id = \"example.bw-mixer\"", "id = \"Example\""),
        ("id = \"example.bw-mixer\"", "id = \"-x\""),
        ("id = \"mixer\"", "id = \"\""),
        ("name = \"B&W mixer\"", "name = \"  \""),
        ("label = \"Red\"", "label = \"\""),
        ("version = \"1.2.0\"", "version = \"1 2\""),
    ] {
        assert!(
            matches!(rejected(&edited(from, to)), ManifestError::Invalid { .. }),
            "{to} must be rejected"
        );
    }
}

#[test]
fn rejects_margins_above_the_host_limit() {
    assert!(Manifest::parse(&edited("margin = 4", "margin = 64")).is_ok());
    assert!(matches!(
        rejected(&edited("margin = 4", "margin = 65")),
        ManifestError::Invalid { field, .. } if field == "adjustment[1].margin"
    ));
}

#[test]
fn rejects_invalid_slider_bounds_steps_and_defaults() {
    for (from, to) in [
        ("max = 2.0", "max = -2.0"),
        ("max = 2.0", "max = inf"),
        ("min = -2", "min = nan"),
        ("step = 0.01", "step = 0.0"),
        ("step = 0.01", "step = 5.0"),
        ("default = 0.3", "default = 3.0"),
        ("default = 0.3", "default = true"),
        ("default = 0.3", ""),
        ("step = 0.01", ""),
    ] {
        let ManifestError::Invalid { field, .. } = rejected(&edited(from, to)) else {
            panic!("{from} -> {to} must be invalid");
        };
        assert!(field.starts_with("adjustment[0].param[0]."), "{field}");
    }
}

#[test]
fn rejects_invalid_toggles_and_choices() {
    for (from, to) in [
        ("kind = \"toggle\"", "kind = \"toggle\"\ndefault = 1"),
        ("kind = \"toggle\"", "kind = \"toggle\"\nmin = 0.0"),
        ("default = 1\n", "default = 2\n"),
        ("default = 1\n", "default = -1\n"),
        (r#"options = ["Luminance", "Custom"]"#, "options = []"),
        (
            r#"options = ["Luminance", "Custom"]"#,
            r#"options = ["A", ""]"#,
        ),
        ("kind = \"choice\"", "kind = \"dropdown\""),
    ] {
        assert!(
            matches!(rejected(&edited(from, to)), ManifestError::Invalid { .. }),
            "{from} -> {to} must be invalid"
        );
    }
    // Options belong to choices only.
    let text = edited("kind = \"toggle\"", "kind = \"toggle\"\noptions = [\"a\"]");
    assert!(matches!(rejected(&text), ManifestError::Invalid { .. }));
}

#[test]
fn manifest_reads_are_bounded() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join(MANIFEST_FILE),
        vec![b' '; MAX_MANIFEST_BYTES as usize + 1],
    )
    .unwrap();
    let error = Manifest::read(directory.path()).unwrap_err();
    assert!(error.to_string().contains("exceeds"), "{error}");
}

const EXPORT: &str = r#"
id = "example.webp"
name = "WebP"
version = "1"
api_version = "0.1"

[[export]]
id = "webp"
label = "WebP"
extensions = ["webp", "wp2"]
bit_depths = [16, 8]

[[export.param]]
id = "quality"
label = "Quality"
kind = "slider"
min = 0.0
max = 100.0
step = 1.0
default = 80.0
"#;

#[test]
fn export_formats_declare_extensions_depths_and_options() {
    let manifest = Manifest::parse(EXPORT).unwrap();
    assert!(manifest.has_code());
    let export = manifest.export("webp").unwrap();
    assert_eq!(export.extensions, ["webp", "wp2"]);
    assert_eq!(
        export.bit_depths,
        [SampleDepth::Sixteen, SampleDepth::Eight]
    );
    assert_eq!(export.params[0].id, "quality");
    assert_eq!(manifest.export("other"), None);
}

#[test]
fn unusable_export_formats_are_rejected_with_the_field() {
    let rejected = |from: &str, to: &str| {
        let text = EXPORT.replace(from, to);
        assert_ne!(text, EXPORT, "{from} is in the manifest");
        Manifest::parse(&text).unwrap_err().to_string()
    };
    let extensions = r#"["webp", "wp2"]"#;
    for bad in [
        "[]",
        r#"[""]"#,
        r#"[".webp"]"#,
        r#"["WEBP"]"#,
        r#"["a/b"]"#,
        r#"["abcdefghijklmnopq"]"#,
    ] {
        let error = rejected(extensions, bad);
        assert!(error.starts_with("export[0].extensions"), "{error}");
    }
    for bad in ["[]", "[12]", "[8, 8]"] {
        let error = rejected("[16, 8]", bad);
        assert!(error.starts_with("export[0].bit_depths"), "{error}");
    }
    let error = rejected("step = 1.0", "step = 0.0");
    assert!(error.starts_with("export[0].param[0].step"), "{error}");

    let twice = format!("{EXPORT}\n[[presets]]\nid = \"webp\"\npath = \"p\"\n");
    let error = Manifest::parse(&twice).unwrap_err().to_string();
    assert!(error.contains("used twice"), "{error}");
}

#[test]
fn commands_declare_a_label_and_need_code() {
    let manifest = |tables: &str| {
        Manifest::parse(&format!(
            "id = \"p\"\nname = \"P\"\nversion = \"1\"\napi_version = \"0.1\"\n{tables}"
        ))
    };
    let command = "[[command]]\nid = \"expose\"\nlabel = \"Expose\"\n";
    let parsed = manifest(command).unwrap();
    assert_eq!(parsed.command("expose").unwrap().label, "Expose");
    assert_eq!(parsed.command("other"), None);
    assert!(parsed.has_code());

    for (tables, field) in [
        (format!("{command}{command}"), "command[1].id"),
        (command.replace("Expose", " "), "command[0].label"),
        (command.replace("\"expose\"", "\"Bad Id\""), "command[0].id"),
    ] {
        let error = manifest(&tables).unwrap_err().to_string();
        assert!(error.starts_with(field), "{error}");
    }
    // Commands take no controls.
    assert!(manifest(&format!("{command}[[command.param]]\nid = \"a\"\n")).is_err());
}
