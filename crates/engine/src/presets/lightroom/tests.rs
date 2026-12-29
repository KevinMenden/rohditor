//! Importing files; the conversion itself is tested in `rohditor-lightroom-preset`. The presets
//! are made up for these tests.

// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#![allow(clippy::unwrap_used)]

use std::fs;

use rohditor_edit::{EditRecipe, RecipeSection};

use super::*;
use crate::presets::ApplyOptions;
use crate::presets::tests::TestDirectory;

fn xmp(name: &str, settings: &str) -> String {
    format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
    crs:PresetType="Normal" crs:Name="{name}" {settings}/>
 </rdf:RDF>
</x:xmpmeta>"#
    )
}

fn lrtemplate(title: &str, settings: &str) -> String {
    format!(
        "s = {{ title = \"{title}\", type = \"Develop\", \
         value = {{ settings = {{ {settings} }} }} }}"
    )
}

/// Write files with these contents and import them into a new store.
struct Imported {
    directory: TestDirectory,
    store: PresetStore,
}

impl Imported {
    fn new() -> Self {
        let directory = TestDirectory::new();
        let store = PresetStore::load(Some(directory.path()));
        Self { directory, store }
    }

    fn import(&mut self, files: &[(&str, &str)]) -> LightroomImport {
        let paths: Vec<_> = (files.iter())
            .map(|(name, contents)| {
                let path = self.directory.path().join(name);
                fs::write(&path, contents).unwrap();
                path
            })
            .collect();
        self.store.import_lightroom(&paths)
    }

    fn apply(&self, name: &str, photo: &EditRecipe) -> EditRecipe {
        let preset = self.store.get(name).unwrap();
        preset.apply(photo, &ApplyOptions::default())
    }
}

fn names(import: &LightroomImport) -> Vec<&str> {
    (import.imported.iter())
        .map(|preset| preset.name.as_str())
        .collect()
}

#[test]
fn both_file_types_are_saved_and_set_only_what_they_name() {
    let mut presets = Imported::new();
    let import = presets.import(&[
        ("a.xmp", &xmp("Punch", r#"crs:Contrast2012="+30""#)),
        (
            "b.lrtemplate",
            &lrtemplate("Gray fog", "ConvertToGrayscale = true, Vibrance = 20"),
        ),
    ]);
    assert_eq!(names(&import), ["Punch", "Gray fog"]);
    assert_eq!(import.refused, []);

    let mut photo = EditRecipe::default();
    photo.light.exposure_ev = 1.25;
    photo.color.black_and_white.mixer[3] = 0.4;
    let punch = presets.apply("Punch", &photo);
    assert!((punch.light.contrast - 0.15).abs() < 1.0e-6);
    let mut expected = photo.clone();
    expected.light.contrast = punch.light.contrast;
    assert_eq!(punch, expected);
    let gray = presets.apply("Gray fog", &photo).color.black_and_white;
    assert!(gray.enabled);
    assert_eq!(gray.mixer[3], 0.4, "the photo's mixer stays");

    // They are ordinary preset files.
    let reloaded = PresetStore::load(Some(presets.directory.path()));
    assert_eq!(reloaded.warnings(), [String::new(); 0]);
    assert_eq!(reloaded.presets(), presets.store.presets());
}

#[test]
fn a_faded_curve_is_applied_with_the_rest_of_the_curves_section() {
    let mut presets = Imported::new();
    let curve = "ToneCurvePV2012 = { 0, 51, 128, 128, 255, 204 }";
    presets.import(&[("fade.lrtemplate", &lrtemplate("Fade", curve))]);
    let preset = presets.store.get("Fade").unwrap();
    assert_eq!(preset.sections(), [RecipeSection::ToneCurve]);
    let applied = presets.apply("Fade", &EditRecipe::default());
    assert_eq!(applied.light.tone_curve.points[0], [0.0, 0.2]);
}

#[test]
fn a_name_that_is_taken_gets_a_number() {
    let mut presets = Imported::new();
    let file = |stops| xmp("Fog", &format!(r#"crs:Exposure2012="{stops}""#));
    // A preset file that cannot be read keeps its name as well.
    let folder = presets.directory.preset_directory();
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("fog-2.json"), b"{ half a file").unwrap();

    let import = presets.import(&[("a.xmp", &file(1)), ("b.xmp", &file(2))]);
    assert_eq!(names(&import), ["Fog", "Fog 3"]);
    let import = presets.import(&[("c.xmp", &file(3))]);
    assert_eq!(names(&import), ["Fog 4"]);

    let start = EditRecipe::default();
    assert_eq!(presets.apply("Fog", &start).light.exposure_ev, 1.0);
    assert_eq!(presets.apply("Fog 3", &start).light.exposure_ev, 2.0);
    assert_eq!(
        fs::read(folder.join("fog-2.json")).unwrap(),
        b"{ half a file"
    );
}

#[test]
fn files_without_a_usable_name_get_one() {
    let mut presets = Imported::new();
    let long = "Long name ".repeat(9);
    let contrast = "Contrast2012 = 10";
    let import = presets.import(&[
        ("Film 01.lrtemplate", &lrtemplate("***", contrast)),
        ("---.lrtemplate", &lrtemplate("", contrast)),
        ("c.lrtemplate", &lrtemplate(&long, contrast)),
        ("d.lrtemplate", &lrtemplate(&long, contrast)),
    ]);
    let cut = &long[..64];
    let numbered = format!("{} 2", long[..62].trim_end());
    assert_eq!(names(&import), ["Film 01", UNNAMED, cut, &numbered]);
}

#[test]
fn what_is_lost_is_told_and_a_bad_file_does_not_stop_the_others() {
    let mut presets = Imported::new();
    let masks = "PaintBasedCorrections = { { What = \"Correction\" } }";
    let import = presets.import(&[
        ("damaged.xmp", "<x:xmpmeta"),
        ("masks.lrtemplate", &lrtemplate("Masks", masks)),
        (
            "look.xmp",
            &xmp("Look", r#"crs:Contrast2012="+30" crs:RedHue="+5""#),
        ),
        (
            "nothing.lrtemplate",
            &lrtemplate("Nothing", "ProcessVersion = \"6.7\""),
        ),
    ]);
    let look = ImportedPreset {
        name: "Look".to_owned(),
        left_out: vec![LeftOut::CameraCalibration],
    };
    assert_eq!(import.imported, [look]);
    let refused: Vec<_> = (import.refused.iter())
        .map(|file| (file.file_name.as_str(), file.reason.as_str()))
        .collect();
    assert!(refused[0].1.starts_with("the file is damaged"));
    assert_eq!(
        refused[1..],
        [
            (
                "masks.lrtemplate",
                "it only has what cannot be imported: masks"
            ),
            ("nothing.lrtemplate", "it changes nothing"),
        ]
    );
    assert_eq!(presets.store.presets().len(), 1);
}

#[test]
fn auto_tone_is_taken_over_also_as_the_only_thing() {
    let mut presets = Imported::new();
    let import = presets.import(&[
        ("a.lrtemplate", &lrtemplate("Auto", "AutoTone = true")),
        (
            "b.lrtemplate",
            &lrtemplate("Auto look", "AutoTone = true, Vibrance = 20"),
        ),
    ]);
    assert_eq!(names(&import), ["Auto", "Auto look"]);
    let sections = |name| {
        let preset = presets.store.get(name).unwrap();
        assert!(preset.auto_tone());
        preset.sections()
    };
    assert_eq!(sections("Auto"), [RecipeSection::Tone]);
    assert_eq!(sections("Auto look"), [RecipeSection::Saturation]);

    let mut toned = EditRecipe::default();
    toned.light.exposure_ev = 0.6;
    assert_eq!(presets.apply("Auto", &toned), toned);
}
