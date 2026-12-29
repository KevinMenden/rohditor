//! Both file formats, from the bytes to the values. The presets are made up for these tests.

use rohditor_edit::{
    EditRecipe, GradingTones, Parameter, RecipeSection, copy_parameters, copy_sections,
};

use crate::{LeftOut, LightroomPreset, LightroomPresetError, MAX_FILE_BYTES, read_preset};

/// An `.xmp` preset with these attributes and child elements.
fn xmp(attributes: &str, elements: &str) -> String {
    format!(
        r#"<?xpacket begin="" id="x"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
    crs:PresetType="Normal" crs:ProcessVersion="15.4" {attributes}>
   <crs:Name><rdf:Alt><rdf:li xml:lang="x-default">Salt &amp; Fog</rdf:li></rdf:Alt></crs:Name>
   {elements}
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#
    )
}

fn lrtemplate(settings: &str) -> String {
    format!(
        r#"s = {{
	id = "1B2C",
	internalName = "Old fog",
	title = "Old \"fog\"",
	type = "Develop",
	value = {{
		settings = {{ {settings} }},
		uuid = "3D4E",
	}},
	version = 0,
}}
"#
    )
}

fn read(text: &str) -> LightroomPreset {
    let preset = read_preset(text.as_bytes()).expect("the preset is converted");
    preset.recipe.validate().expect("a valid recipe");
    preset
}

/// `photo` with everything the preset covers.
fn applied(preset: &LightroomPreset, photo: &EditRecipe) -> EditRecipe {
    let next = copy_sections(photo, &preset.recipe, &preset.sections);
    let mut next = copy_parameters(&next, &preset.recipe, photo, &preset.parameters);
    if let Some(gray) = preset.black_and_white {
        next.color.black_and_white.enabled = gray;
    }
    next
}

fn assert_close(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 1.0e-4, "{actual} != {expected}");
}

#[test]
fn both_formats_give_the_same_values() {
    let newer = read(&xmp(
        r#"crs:Exposure2012="+0.35" crs:Highlights2012="-40" crs:Saturation="-10"
           crs:HueAdjustmentOrange="+20" crs:LuminanceAdjustmentMagenta="-30""#,
        "<crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 0</rdf:li><rdf:li>51, 102</rdf:li>\
         <rdf:li>255, 255</rdf:li></rdf:Seq></crs:ToneCurvePV2012>",
    ));
    let older = read(&lrtemplate(
        r#"Exposure2012 = 0.35, Highlights2012 = -40, Saturation = -10,
           HueAdjustmentOrange = 20, LuminanceAdjustmentMagenta = -30,
           ToneCurvePV2012 = { 0, 0, 51, 102, 255, 255, },"#,
    ));
    assert_eq!(newer.name.as_deref(), Some("Salt & Fog"));
    assert_eq!(older.name.as_deref(), Some("Old \"fog\""));
    assert_eq!(newer.recipe, older.recipe);
    assert_eq!(newer.parameters, older.parameters);
    assert_eq!(newer.left_out, []);

    let recipe = &newer.recipe;
    assert_eq!(recipe.light.exposure_ev, 0.35);
    assert_close(recipe.light.highlights, -0.2);
    assert_close(recipe.color.saturation, 0.9);
    assert_close(recipe.color.hsl.channels[1].hue, 0.14);
    assert_close(recipe.color.hsl.channels[7].luminance, -0.3);
    assert_eq!(
        recipe.light.tone_curve.points,
        [[0.0, 0.0], [0.2, 0.4], [1.0, 1.0]]
    );
}

#[test]
fn a_preset_with_only_contrast_keeps_the_rest_of_the_tone_section() {
    let preset = read(&xmp(r#"crs:Contrast2012="+30""#, ""));
    assert_eq!(preset.parameters, [Parameter::Contrast]);
    assert_eq!(preset.sections, []);

    let mut photo = EditRecipe::default();
    photo.light.exposure_ev = 1.5;
    photo.light.contrast = -0.5;
    let applied = applied(&preset, &photo);
    assert_eq!(applied.light.exposure_ev, 1.5);
    assert_close(applied.light.contrast, 0.15);
}

#[test]
fn a_value_of_zero_is_set_too() {
    let preset = read(&lrtemplate("Contrast2012 = 0, Vibrance = 25"));
    let mut photo = EditRecipe::default();
    photo.light.contrast = 0.6;
    assert_eq!(applied(&preset, &photo).light.contrast, 0.0);
}

#[test]
fn values_beyond_our_range_are_held_within_it() {
    let preset = read(&lrtemplate("Exposure2012 = -9, GrainSize = 400"));
    assert_eq!(preset.recipe.light.exposure_ev, -5.0);
    assert_eq!(preset.recipe.effects.grain.size, 1.0);
}

#[test]
fn a_faded_curve_keeps_its_lifted_black_and_lowered_white() {
    let preset = read(&lrtemplate(
        "ToneCurvePV2012 = { 0, 51, 128, 128, 255, 204 },
         ToneCurvePV2012Blue = { 0, 25.5, 255, 255 }",
    ));
    let light = &preset.recipe.light;
    assert_eq!(light.tone_curve.points[0], [0.0, 0.2]);
    assert_eq!(light.tone_curve.points[2], [1.0, 0.8]);
    assert_eq!(light.channel_curves.blue.points[0], [0.0, 0.1]);
    assert!(light.channel_curves.red.is_identity());
    assert_eq!(preset.sections, [RecipeSection::ToneCurve]);
}

#[test]
fn curves_with_too_many_or_too_close_points_become_valid() {
    let many: Vec<String> = (0..=50)
        .map(|index| format!("{}, {}", index * 5, (index * index) / 10))
        .collect();
    let many = read(&lrtemplate(&format!(
        "ToneCurvePV2012 = {{ {} }}",
        many.join(", ")
    )));
    // 125 is point 25: 62.5 of 255.
    assert!((many.recipe.light.tone_curve.evaluate(125.0 / 255.0) - 0.245).abs() < 0.005);

    let close = read(&lrtemplate(
        "ToneCurvePV2012 = { 0, 10, 1, 20, 254, 200, 255, 230 }",
    ));
    let points = &close.recipe.light.tone_curve.points;
    assert_eq!(points.len(), 2);
    assert_close(points[1][1], 230.0 / 255.0);
}

#[test]
fn small_dips_are_flattened_and_a_negative_is_left_out() {
    let dip = read(&lrtemplate("ToneCurvePV2012 = { 0, 20, 64, 15, 255, 255 }"));
    let points = &dip.recipe.light.tone_curve.points;
    assert_eq!(points[0][1], points[1][1]);
    assert_eq!(dip.left_out, [LeftOut::FallingCurve]);

    let negative = read_preset(lrtemplate("ToneCurvePV2012 = { 0, 255, 255, 0 }").as_bytes());
    assert_eq!(
        negative,
        Err(LightroomPresetError::NothingToImport(vec![
            LeftOut::FallingCurve
        ]))
    );
}

#[test]
fn a_curve_that_is_left_out_keeps_the_photos_curves() {
    for key in ["ToneCurvePV2012", "ToneCurvePV2012Red"] {
        // Lightroom writes all curves, also the straight ones.
        for straight in ["", "ToneCurvePV2012Green = { 0, 0, 128, 128, 255, 255 },"] {
            let settings = format!("{key} = {{ 0, 255, 255, 0 }}, {straight} Vibrance = 10");
            let preset = read(&lrtemplate(&settings));
            assert_eq!(preset.sections, [], "{settings}");
            assert_eq!(preset.left_out, [LeftOut::FallingCurve]);
        }
    }
    // Without a left out one, straight curves are what the preset sets.
    let straight = read(&lrtemplate("ToneCurvePV2012 = { 0, 0, 255, 255 }"));
    assert_eq!(straight.sections, [RecipeSection::ToneCurve]);
}

#[test]
fn the_four_curve_sliders_bend_their_own_part_of_the_curve() {
    let curve = |sliders: &str| read(&lrtemplate(sliders)).recipe.light.tone_curve;
    let shadows = curve("ParametricShadows = 60");
    assert!(shadows.evaluate(0.12) > 0.14);
    assert_close(shadows.evaluate(0.8), 0.8);
    let highlights = curve("ParametricHighlights = -60");
    assert_close(highlights.evaluate(0.2), 0.2);
    assert!(highlights.evaluate(0.88) < 0.86);
    // A split moves where the shadows end.
    let wide = curve("ParametricShadows = 60, ParametricShadowSplit = 45");
    assert!(wide.evaluate(0.4) > shadows.evaluate(0.4) + 0.01);
    // The point curve runs on the result of the sliders.
    let both = curve("ParametricShadows = 60, ToneCurvePV2012 = { 0, 0, 255, 128 }");
    assert!((both.evaluate(0.2) - shadows.evaluate(0.2) * 0.502).abs() < 0.002);

    // Sliders at 0 are in most files and must not reset the photo's curve.
    let unset = read(&lrtemplate("ParametricShadows = 0, Vibrance = 10"));
    assert_eq!(unset.sections, []);
}

#[test]
fn black_and_white_brings_its_mixer() {
    let expected = |preset: &LightroomPreset| {
        assert!(preset.recipe.color.black_and_white.enabled);
        assert_close(preset.recipe.color.black_and_white.mixer[5], -0.42);
        assert_eq!(preset.black_and_white, Some(true));
    };
    expected(&read(&lrtemplate(
        "ConvertToGrayscale = true, GrayMixerBlue = -60",
    )));
    expected(&read(&xmp(
        r#"crs:Treatment="Black &amp; White" crs:GrayMixerBlue="-60""#,
        "",
    )));

    let color = read(&lrtemplate("ConvertToGrayscale = false, Vibrance = 5"));
    let mut photo = EditRecipe::default();
    photo.color.black_and_white.enabled = true;
    photo.color.black_and_white.mixer[2] = 0.3;
    let switched_off = applied(&color, &photo).color.black_and_white;
    assert!(!switched_off.enabled);
    assert_eq!(switched_off.mixer[2], 0.3);

    let profile = read(&xmp(
        r#"crs:Vibrance="5""#,
        r#"<crs:Look><rdf:Description crs:Name="Adobe Monochrome"><crs:Parameters>
             <rdf:Description crs:ConvertToGrayscale="True" crs:LookTable="CD34"/>
           </crs:Parameters></rdf:Description></crs:Look>"#,
    ));
    assert_eq!(profile.black_and_white, Some(true));
    assert_eq!(profile.left_out, []);
}

#[test]
fn grading_keeps_the_hue_and_split_toning_leaves_the_midtones() {
    let split = read(&lrtemplate(
        "SplitToningShadowHue = 240, SplitToningShadowSaturation = 20,
         SplitToningHighlightHue = 40, SplitToningHighlightSaturation = 10",
    ));
    let grading = &split.recipe.color.grading;
    let [red, green, blue] = grading.shadows;
    assert!(blue > 0.0 && red < 0.0 && (red - green).abs() < 1.0e-4);
    assert_close(GradingTones::Shadows.get(grading).strength(), 0.3);
    assert!(!(split.parameters).contains(&Parameter::GradingMidtones(0)));

    let everywhere = read(&xmp(
        r#"crs:ColorGradeGlobalHue="120" crs:ColorGradeGlobalSat="20""#,
        "",
    ));
    let grading = everywhere.recipe.color.grading;
    assert!(grading.midtones[1] > 0.0);
    assert_eq!(grading.shadows, grading.highlights);
}

#[test]
fn effects_have_their_own_factors() {
    let preset = read(&lrtemplate(
        "GrainAmount = 50, GrainFrequency = 80, PostCropVignetteAmount = -20,
         PostCropVignetteFeather = 70",
    ));
    let effects = preset.recipe.effects;
    assert_close(effects.grain.amount, 0.2);
    assert_close(effects.grain.roughness, 0.8);
    // 0.8 ^ 2.5 of the light is left in the corners: 0.8 stops less.
    assert_close(effects.vignette.amount, -0.8048 / 3.0);
    assert_close(effects.vignette.feather, 0.7);
    let black = read(&lrtemplate("PostCropVignetteAmount = -100"));
    assert_eq!(black.recipe.effects.vignette.amount, -1.0);
}

#[test]
fn a_group_that_is_switched_off_is_not_set() {
    let preset = read(&lrtemplate(
        "Vibrance = 10, EnableEffects = false, GrainAmount = 50,
         EnableCalibration = false, RedHue = 20",
    ));
    assert_eq!(preset.parameters, [Parameter::Vibrance]);
    assert_eq!(preset.left_out, []);
}

#[test]
fn the_old_process_versions_keep_what_means_the_same() {
    let preset = read(&lrtemplate(
        "Exposure = -0.5, Contrast = 25, Clarity = 40, Brightness = 80, Shadows = 5,
         ToneCurve = { 0, 0, 255, 204 }",
    ));
    let light = &preset.recipe.light;
    assert_eq!((light.exposure_ev, light.contrast), (-0.5, 0.0));
    assert_close(preset.recipe.presence.clarity, 0.2);
    assert_close(light.tone_curve.evaluate(1.0), 0.8);
    assert_eq!(preset.left_out, [LeftOut::OldToneSliders]);
}

#[test]
fn what_has_no_counterpart_is_reported() {
    let preset = read(&xmp(
        r#"crs:Vibrance="10" crs:RedHue="+12" crs:Temperature="5200" crs:Sharpness="70"
           crs:LuminanceSmoothing="20" crs:ColorGradeBalance="+30" crs:ColorGradeMidtoneSat="9"
           crs:ColorGradeShadowLum="-10" crs:LensProfileEnable="1" crs:HasCrop="True"
           crs:AutoTone="True""#,
        r#"<crs:Look><rdf:Description crs:Name="Film 7"><crs:Parameters>
             <rdf:Description crs:RGBTable="AB12"/></crs:Parameters></rdf:Description></crs:Look>
           <crs:MaskGroupBasedCorrections><rdf:Seq><rdf:li crs:What="Correction"/></rdf:Seq>
           </crs:MaskGroupBasedCorrections>"#,
    ));
    assert!(preset.auto_tone);
    assert_eq!(
        preset.left_out,
        [
            LeftOut::GradingBrightness,
            LeftOut::GradingBalance,
            LeftOut::CameraCalibration,
            LeftOut::CameraProfile,
            LeftOut::StoredLook,
            LeftOut::Masks,
            LeftOut::WhiteBalance,
            LeftOut::Sharpening,
            LeftOut::NoiseReduction,
            LeftOut::LensCorrections,
            LeftOut::CropAndPerspective,
        ]
    );
    // The profile's own name is not the preset's.
    assert_eq!(preset.name.as_deref(), Some("Salt & Fog"));
}

#[test]
fn starting_values_of_lightroom_are_not_reported() {
    let preset = read(&xmp(
        r#"crs:Vibrance="10" crs:Sharpness="40" crs:ColorNoiseReduction="25" crs:RedHue="0"
           crs:ColorGradeBlending="75" crs:WhiteBalance="As Shot" crs:PerspectiveScale="100"
           crs:CameraProfile="Adobe Standard""#,
        r#"<crs:Look><rdf:Description crs:Name="Adobe Color"><crs:Parameters>
             <rdf:Description crs:ConvertToGrayscale="False" crs:LookTable="AB12"/>
           </crs:Parameters></rdf:Description></crs:Look>
           <crs:GradientBasedCorrections><rdf:Seq/></crs:GradientBasedCorrections>"#,
    ));
    assert_eq!(preset.left_out, []);
}

#[test]
fn a_preset_with_only_masks_is_not_imported() {
    let only_masks = lrtemplate(
        "Saturation = 0, GradientBasedCorrections = { { CorrectionAmount = 1,
           CorrectionMasks = { { MaskValue = 1, ZeroX = 0.2 } } } }",
    );
    assert_eq!(
        read_preset(only_masks.as_bytes()),
        Err(LightroomPresetError::NothingToImport(vec![LeftOut::Masks]))
    );
    // One that only puts sliders back to 0 is.
    assert_eq!(
        read(&lrtemplate("Saturation = 0")).parameters,
        [Parameter::Saturation]
    );
}

#[test]
fn other_and_damaged_files_are_refused() {
    let error = |text: &str| read_preset(text.as_bytes()).expect_err("not a preset");
    let damaged = |text: &str| matches!(error(text), LightroomPresetError::Damaged(_));

    let whole = lrtemplate("Vibrance = 10");
    assert!(damaged(&whole[..whole.len() - 20]));
    assert!(damaged(&lrtemplate("Vibrance = os.exit()")));
    assert!(damaged(&lrtemplate("Vibrance = \"10")));
    assert!(damaged(&format!("s = {}", "{".repeat(100_000))));
    let whole = xmp(r#"crs:Vibrance="10""#, "");
    assert!(damaged(&whole[..whole.len() - 20]));
    assert!(damaged(&"<a>".repeat(100_000)));
    assert!(damaged(""));
    assert!(matches!(
        read_preset(&[0xff, 0xfe, 0x00]),
        Err(LightroomPresetError::Damaged(_))
    ));

    let print = whole_template_of_type("Print");
    assert_eq!(error(&print), LightroomPresetError::NotAPreset);
    let profile = whole.replace("\"Normal\"", "\"Look\"");
    assert_eq!(error(&profile), LightroomPresetError::NotAPreset);
    assert_eq!(
        error("<svg><path d=\"\"/></svg>"),
        LightroomPresetError::NotAPreset
    );
    assert_eq!(
        read_preset(&vec![b' '; MAX_FILE_BYTES + 1]),
        Err(LightroomPresetError::TooLarge)
    );
}

fn whole_template_of_type(kind: &str) -> String {
    lrtemplate("Vibrance = 10").replace("Develop", kind)
}

#[test]
fn lua_in_other_spellings_is_read() {
    let text = "-- a comment\ns = { [\"type\"] = 'Develop'; title = LOC \"$$$/A/B=Zeroed\",\n\
        value = { settings = { Vibrance = 1e1, Tint = nil } } }";
    let preset = read(text);
    assert_eq!(preset.name.as_deref(), Some("Zeroed"));
    assert_close(preset.recipe.color.vibrance, 0.1);
}
