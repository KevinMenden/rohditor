use super::*;
use crate::test_support::fully_edited;
use crate::{EDIT_RECIPE_SCHEMA_VERSION, LocalSettings, MAX_MASK_LAYERS, MaskLayer};

/// Copies one top-level field from the second recipe to the first.
type CopyField = fn(&mut EditRecipe, &EditRecipe);

macro_rules! copy_fields {
    ($($field:ident),*) => {
        [$((stringify!($field), |to, from| to.$field = from.$field.clone())),*]
    };
}

/// Every field that merges as a whole.
const FIELDS: [(&str, CopyField); 16] = copy_fields![
    raw,
    demosaic,
    optics,
    rendering,
    false_color,
    noise_reduction,
    capture_sharpening,
    defringe,
    retouch,
    light,
    color,
    lut,
    presence,
    effects,
    geometry,
    plugins
];

fn layer(id: u32, name: &str) -> MaskLayer {
    MaskLayer {
        id,
        name: name.to_owned(),
        enabled: true,
        opacity: 1.0,
        components: Vec::new(),
        refine: Default::default(),
        settings: LocalSettings::default(),
    }
}

/// A recipe with only mask layers, given as id and name.
fn masks(layers: &[(u32, &str)]) -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.local.layers = layers.iter().map(|&(id, name)| layer(id, name)).collect();
    recipe
}

fn merge(base: &EditRecipe, local: &EditRecipe, remote: &EditRecipe, prefer: MergeSide) -> Merged {
    merge_recipes(base, local, remote, prefer).expect("valid recipes")
}

/// Merges mask layers with the local side preferred, and checks the layers and conflicts.
#[track_caller]
fn check_masks(
    [base, local, remote]: [&[(u32, &str)]; 3],
    expected: &[(u32, &str)],
    conflicts: &[MergeConflict],
) {
    let [base, local, remote] = [base, local, remote].map(masks);
    let merged = merge(&base, &local, &remote, MergeSide::Local);
    assert_eq!(merged.recipe, masks(expected));
    assert_eq!(merged.conflicts, conflicts);
}

#[test]
fn field_list_covers_the_recipe() {
    let serialized = serde_json::to_value(EditRecipe::default()).expect("serialize");
    let mut names: Vec<_> = serialized.as_object().expect("object").keys().collect();
    names.retain(|name| *name != "schema_version" && *name != "local");
    let mut listed = FIELDS.map(|(name, _)| name);
    names.sort();
    listed.sort_unstable();
    assert_eq!(names, listed);
}

#[test]
fn a_field_changed_on_one_side_or_identically_on_both_is_taken() {
    let base = EditRecipe::default();
    for (name, copy) in FIELDS {
        let mut edited = base.clone();
        copy(&mut edited, &fully_edited());
        assert_ne!(edited, base, "{name}");
        for prefer in [MergeSide::Local, MergeSide::Remote] {
            for (local, remote) in [(&edited, &base), (&base, &edited), (&edited, &edited)] {
                let merged = merge(&base, local, remote, prefer);
                assert_eq!(merged.recipe, edited, "{name}");
                assert_eq!(merged.conflicts, [], "{name}");
            }
        }
    }
}

#[test]
fn a_field_changed_differently_is_a_conflict_the_preferred_side_wins() {
    // The base has every field edited, one side resets a field and the other changes it again.
    let base = fully_edited();
    let mut changed = base.clone();
    changed.raw.highlights.clip.threshold = 0.8;
    changed.demosaic = Some(crate::DemosaicMethod::Neural);
    changed.optics.distortion = true;
    changed.rendering.camera_tone = None;
    changed.false_color.steps = 1;
    changed.noise_reduction.chroma = 0.1;
    changed.capture_sharpening.amount = 0.1;
    changed.defringe.purple_amount = 0.1;
    changed.retouch.spots[0].radius = 0.1;
    changed.light.contrast = 0.6;
    changed.color.vibrance = 0.6;
    changed.lut.as_mut().expect("edited").amount = 0.6;
    changed.presence.texture = 0.6;
    changed.effects.grain.amount = 0.6;
    changed.geometry.crop = None;
    changed.plugins[0].enabled = false;
    for (name, copy) in FIELDS {
        let (mut local, mut remote) = (base.clone(), base.clone());
        copy(&mut local, &changed);
        copy(&mut remote, &EditRecipe::default());
        for (prefer, winner, loser) in [
            (MergeSide::Local, &local, &remote),
            (MergeSide::Remote, &remote, &local),
        ] {
            let merged = merge(&base, &local, &remote, prefer);
            assert_eq!(merged.recipe, *winner, "{name}");
            assert_eq!(merged.losing, *loser, "{name}");
            assert_eq!(merged.conflicts, [MergeConflict::Field(name)]);
        }
    }
}

#[test]
fn changes_to_different_fields_are_combined() {
    let base = EditRecipe::default();
    let (mut local, mut remote) = (base.clone(), base.clone());
    local.light.exposure_ev = 1.0;
    remote.geometry = fully_edited().geometry;
    let merged = merge(&base, &local, &remote, MergeSide::Remote);
    assert_eq!(merged.recipe.light, local.light);
    assert_eq!(merged.recipe.geometry, remote.geometry);
    assert_eq!(merged.conflicts, []);
}

#[test]
fn layers_changed_added_and_deleted_on_one_side_are_combined() {
    check_masks(
        [
            &[(0, "a"), (1, "b"), (2, "c")],
            // Changed 0 and added 3.
            &[(0, "a local"), (1, "b"), (2, "c"), (3, "new")],
            // Deleted 1 and changed 2.
            &[(0, "a"), (2, "c remote")],
        ],
        &[(0, "a local"), (2, "c remote"), (3, "new")],
        &[],
    );
}

#[test]
fn a_layer_changed_differently_is_a_conflict_for_that_layer_only() {
    let base = masks(&[(0, "a"), (1, "b")]);
    let local = masks(&[(0, "a local"), (1, "b")]);
    let remote = masks(&[(0, "a remote"), (1, "b remote")]);
    for (prefer, name) in [
        (MergeSide::Local, "a local"),
        (MergeSide::Remote, "a remote"),
    ] {
        let merged = merge(&base, &local, &remote, prefer);
        assert_eq!(merged.recipe, masks(&[(0, name), (1, "b remote")]));
        assert_eq!(merged.conflicts, [MergeConflict::MaskLayer(0)]);
    }
}

#[test]
fn a_layer_deleted_on_one_side_and_changed_on_the_other_is_a_conflict() {
    let base = masks(&[(0, "a"), (1, "b")]);
    let deleted = masks(&[(1, "b")]);
    let changed = masks(&[(0, "a changed"), (1, "b")]);
    for (prefer, expected) in [(MergeSide::Local, &deleted), (MergeSide::Remote, &changed)] {
        let merged = merge(&base, &deleted, &changed, prefer);
        assert_eq!(merged.recipe, *expected);
        assert_eq!(merged.conflicts, [MergeConflict::MaskLayer(0)]);
    }
}

#[test]
fn layers_both_sides_added_under_one_id_are_both_kept() {
    // The other side's layer gets an id that nothing uses, also not a deleted base layer.
    check_masks(
        [
            &[(0, "a"), (1, "b")],
            &[(1, "b"), (2, "local")],
            &[(0, "a"), (1, "b"), (2, "remote")],
        ],
        &[(1, "b"), (2, "local"), (3, "remote")],
        &[],
    );
    // An identical one is the same layer.
    check_masks([&[], &[(0, "new")], &[(0, "new")]], &[(0, "new")], &[]);
}

#[test]
fn the_order_comes_from_the_side_that_changed_it() {
    let base: &[(u32, &str)] = &[(0, "a"), (1, "b"), (2, "c")];
    let reordered: &[(u32, &str)] = &[(2, "c"), (0, "a"), (1, "b")];
    // The other side's new layer stays behind the layer it followed.
    let added: &[(u32, &str)] = &[(0, "a"), (3, "new"), (1, "b"), (2, "c")];
    let expected = [(2, "c"), (0, "a"), (3, "new"), (1, "b")];
    check_masks([base, reordered, added], &expected, &[]);
    check_masks([base, added, reordered], &expected, &[]);

    let other_order: &[(u32, &str)] = &[(1, "b"), (0, "a"), (2, "c")];
    check_masks(
        [base, reordered, other_order],
        reordered,
        &[MergeConflict::MaskLayerOrder],
    );
}

#[test]
fn layers_that_exceed_the_limits_together_stay_the_preferred_sides() {
    let side = |first: u32| {
        let mut recipe = EditRecipe::default();
        recipe.local.layers = (first..first + MAX_MASK_LAYERS as u32 - 1)
            .map(|id| layer(id, "mask"))
            .collect();
        recipe
    };
    let (local, remote) = (side(0), side(100));
    let merged = merge(&EditRecipe::default(), &local, &remote, MergeSide::Remote);
    assert_eq!(merged.recipe, remote);
    assert_eq!(merged.losing, local);
    assert_eq!(merged.conflicts, [MergeConflict::Field("local")]);
}

#[test]
fn another_schema_version_is_an_error_on_any_side() {
    let current = EditRecipe::default();
    let mut old = current.clone();
    old.schema_version = EDIT_RECIPE_SCHEMA_VERSION - 1;
    for [base, local, remote] in [
        [&old, &current, &current],
        [&current, &old, &current],
        [&current, &current, &old],
    ] {
        let error = merge_recipes(base, local, remote, MergeSide::Local).expect_err("old schema");
        assert_eq!(error.field, "schema_version");
    }
}

/// A small deterministic generator (SplitMix64) of edits.
struct Edits(u64);

impl Edits {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % limit as u64) as usize
    }

    /// `recipe` after a few edits, in fields and in mask layers.
    fn edit(&mut self, recipe: &EditRecipe) -> EditRecipe {
        let mut recipe = recipe.clone();
        for _ in 0..self.below(8) {
            let layers = recipe.local.layers.len();
            match self.below(7) {
                0 => FIELDS[self.below(FIELDS.len())].1(&mut recipe, &fully_edited()),
                1 => FIELDS[self.below(FIELDS.len())].1(&mut recipe, &EditRecipe::default()),
                2 => recipe.light.exposure_ev = self.below(5) as f32,
                3 => {
                    let new = layer(recipe.local.next_layer_id(), ["x", "y"][self.below(2)]);
                    recipe.local.layers.insert(self.below(layers + 1), new);
                }
                4 if layers > 0 => {
                    recipe.local.layers.remove(self.below(layers));
                }
                5 if layers > 0 => {
                    let opacity = self.below(5) as f32 / 4.0;
                    recipe.local.layers[self.below(layers)].opacity = opacity;
                }
                6 if layers > 0 => {
                    let id = recipe.local.layers[self.below(layers)].id;
                    recipe.local.move_layer(id, self.below(layers));
                }
                _ => {}
            }
        }
        recipe
    }
}

#[test]
fn generated_edits_keep_the_merge_laws() {
    use MergeSide::{Local, Remote};
    let mut edits = Edits(591);
    let mut conflicting = 0;
    for case in 0..2_000 {
        let start = edits.edit(&EditRecipe::default());
        let base = edits.edit(&start);
        let (x, y) = (edits.edit(&base), edits.edit(&base));
        for prefer in [Local, Remote] {
            for (local, remote) in [(&x, &x), (&base, &x), (&x, &base)] {
                let merged = merge(&base, local, remote, prefer);
                assert_eq!(merged.recipe, x, "case {case}");
                assert_eq!(merged.conflicts, [], "case {case}");
            }
        }
        for (prefer, swapped) in [(Local, Remote), (Remote, Local)] {
            let merged = merge(&base, &x, &y, prefer);
            assert_eq!(merged, merge(&base, &y, &x, swapped), "case {case}");
            merged.recipe.validate().expect("valid");
            conflicting += usize::from(!merged.conflicts.is_empty());
        }
    }
    // The generator reaches both outcomes.
    assert!((500..3_500).contains(&conflicting), "{conflicting}");
}
