use serde_json::json;

use super::*;
use crate::marks::{ColorLabel, PickFlag};

/// A sidecar with the edit `change` makes to the default recipe, last written at `modified`.
fn edited(modified: u64, change: impl FnOnce(&mut EditRecipe)) -> Value {
    let mut recipe = EditRecipe::default();
    change(&mut recipe);
    json!({"format_version": 1, "modified": modified, "recipe": recipe})
}

fn bytes(sidecar: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(sidecar).expect("JSON")
}

fn merge(base: &Value, local: &Value, remote: &Value) -> MergedSidecar {
    merge_sidecars(Some(&bytes(base)), &bytes(local), &bytes(remote))
}

fn read(merged: &MergedSidecar) -> ProjectFile {
    readable(&merged.bytes).expect("a sidecar")
}

fn snapshot(id: u64, name: &str) -> Value {
    json!({"id": id, "name": name, "saved_at": 5, "recipe": EditRecipe::default()})
}

/// The ids and names of the merged snapshots.
fn snapshots(merged: &MergedSidecar) -> Vec<(u64, String)> {
    let entry = |entry: &RawValue| {
        let value: Value = serde_json::from_str(entry.get()).expect("JSON");
        let name = value["name"].as_str().expect("a name").to_owned();
        (value["id"].as_u64().expect("an id"), name)
    };
    (read(merged).snapshots.iter())
        .map(|text| entry(text))
        .collect()
}

fn names(list: &[(u64, &str)]) -> Vec<(u64, String)> {
    list.iter().map(|&(id, name)| (id, name.into())).collect()
}

#[test]
fn edits_of_different_parts_are_all_kept() {
    let base = edited(10, |_| {});
    let mut local = edited(30, |recipe| recipe.light.exposure_ev = 0.5);
    local["marks"] = json!({"rating": 4});
    local["snapshots"] = json!([snapshot(1, "Bright")]);
    let mut remote = edited(20, |recipe| recipe.color.saturation = 1.3);
    remote["marks"] = json!({"label": "red", "flag": "picked"});
    remote["metadata"] = json!({"title": "Dawn"});

    let merged = merge(&base, &local, &remote);
    assert_eq!(merged.losing, None);
    let file = read(&merged);
    let recipe = file.recipe.as_ref().expect("a recipe");
    assert_eq!(
        (recipe.light.exposure_ev, recipe.color.saturation),
        (0.5, 1.3)
    );
    let marks = PhotoMarks {
        rating: 4,
        label: Some(ColorLabel::Red),
        flag: PickFlag::Picked,
    };
    assert_eq!((file.marks, file.modified), (marks, Some(30)));
    assert_eq!(file.metadata.title, "Dawn");
    assert_eq!(snapshots(&merged), names(&[(1, "Bright")]));
}

#[test]
fn the_later_side_wins_a_conflict_and_the_other_file_is_returned() {
    let base = edited(10, |_| {});
    let early = edited(20, |recipe| recipe.light.exposure_ev = 0.5);
    let late = edited(30, |recipe| recipe.light.exposure_ev = -1.0);
    for (local, remote) in [(&early, &late), (&late, &early)] {
        let merged = merge(&base, local, remote);
        assert_eq!(merged.losing, Some(bytes(&early)));
        let recipe = read(&merged).recipe.expect("a recipe");
        assert_eq!(recipe.light.exposure_ev, -1.0);
    }
    // Written in the same second, or by a version that did not say when: the remote side wins.
    for time in [json!(30), Value::Null] {
        let (mut local, mut remote) = (early.clone(), late.clone());
        local["modified"] = time.clone();
        remote["modified"] = time;
        assert_eq!(merge(&base, &local, &remote).losing, Some(bytes(&local)));
    }
}

#[test]
fn the_last_writer_wins_the_marks_without_a_conflict() {
    let marked = |modified: u64, marks: Value| json!({"format_version": 1, "modified": modified, "marks": marks});
    let base = marked(10, json!({"rating": 1, "label": "blue"}));
    let local = marked(20, json!({"rating": 2}));
    let remote = marked(30, json!({"rating": 5, "label": "blue"}));
    let merged = merge(&base, &local, &remote);
    assert_eq!(merged.losing, None);
    let marks = read(&merged).marks;
    assert_eq!((marks.rating, marks.label), (5, None));
}

#[test]
fn texts_changed_on_both_sides_are_a_conflict() {
    let titled = |modified: u64, title: &str| json!({"format_version": 1, "modified": modified, "metadata": {"title": title, "creator": "Zoë"}});
    let (local, remote) = (titled(20, "Heron"), titled(30, "Egret"));
    let merged = merge(&titled(10, "Bird"), &local, &remote);
    assert_eq!(merged.losing, Some(bytes(&local)));
    assert_eq!(read(&merged).metadata.title, "Egret");
}

#[test]
fn an_addition_that_is_already_there_leaves_the_remote_file_as_it_is() {
    let base = edited(10, |_| {});
    let same_edit = |modified| edited(modified, |recipe| recipe.light.exposure_ev = 0.5);
    let (local, remote) = (same_edit(30), same_edit(20));
    let merged = merge(&base, &local, &remote);
    assert_eq!(
        (merged.bytes, merged.losing),
        (bytes(&remote), None),
        "only the time differs"
    );
}

#[test]
fn two_first_edits_are_a_conflict_unless_they_are_the_same() {
    // The remote side's saturation is the default recipe's. That does not mean it was not chosen.
    let local = edited(30, |recipe| recipe.color.saturation = 1.3);
    let remote = edited(20, |recipe| recipe.light.exposure_ev = 0.5);
    let merged = merge_sidecars(None, &bytes(&local), &bytes(&remote));
    assert_eq!(merged.losing, Some(bytes(&remote)));
    let recipe = read(&merged).recipe.expect("a recipe");
    assert_eq!(
        (recipe.color.saturation, recipe.light.exposure_ev),
        (1.3, 0.0)
    );
    let merged = merge_sidecars(None, &bytes(&local), &bytes(&local));
    assert_eq!(merged.losing, None);
}

#[test]
fn snapshots_merge_one_by_one() {
    let with = |modified: u64, entries: Value| json!({"format_version": 1, "modified": modified, "snapshots": entries});
    let base = with(
        10,
        json!([snapshot(1, "One"), snapshot(2, "Two"), snapshot(3, "Three")]),
    );
    // Deletes the first, renames the second and adds one.
    let local = with(
        20,
        json!([
            snapshot(2, "Second"),
            snapshot(3, "Three"),
            snapshot(4, "Phone")
        ]),
    );
    // Deletes the second and the third, and adds one under the same id as the other side.
    let remote = with(30, json!([snapshot(1, "One"), snapshot(4, "Desktop")]));
    let merged = merge(&base, &local, &remote);
    assert_eq!(merged.losing, None);
    let expected = names(&[(4, "Desktop"), (2, "Second"), (5, "Phone")]);
    assert_eq!(snapshots(&merged), expected);

    // A sync that was interrupted merges its own result with the same file again.
    let result: Value = serde_json::from_slice(&merged.bytes).expect("JSON");
    let again = merge(&base, &result, &remote);
    assert_eq!(snapshots(&again).len(), 3);

    let renamed = |modified, name| with(modified, json!([snapshot(1, name)]));
    let local = renamed(20, "Uno");
    let merged = merge(&renamed(10, "One"), &local, &renamed(30, "Eins"));
    assert_eq!(snapshots(&merged), names(&[(1, "Eins")]));
    assert_eq!(merged.losing, Some(bytes(&local)));
}

#[test]
fn a_newer_versions_file_wins_whole_and_a_damaged_one_loses() {
    let base = bytes(&edited(10, |_| {}));
    let ours = bytes(&edited(30, |recipe| recipe.light.exposure_ev = 0.5));
    let mut newer = edited(20, |_| {});
    newer["format_version"] = 999.into();
    newer["location"] = "Lisbon".into();
    let newer = bytes(&newer);
    let damaged = ours[..40].to_vec();
    for (winner, loser) in [(&newer, &ours), (&ours, &damaged), (&newer, &damaged)] {
        let expected = MergedSidecar {
            bytes: winner.clone(),
            losing: Some(loser.clone()),
        };
        assert_eq!(merge_sidecars(Some(&base), winner, loser), expected);
        assert_eq!(merge_sidecars(Some(&base), loser, winner), expected);
    }
}
