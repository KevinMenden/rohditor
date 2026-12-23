//! Merging mask layers one by one, matched by [`MaskLayer::id`].

use std::collections::BTreeSet;

use super::{MergeConflict, pick};
use crate::{LocalAdjustments, MaskLayer};

/// Merge the layers and their order. The result can exceed the limits of a recipe.
pub(super) fn merge(
    base: &LocalAdjustments,
    preferred: &LocalAdjustments,
    other: &LocalAdjustments,
) -> (LocalAdjustments, Vec<MergeConflict>) {
    let other = &with_distinct_new_ids(base, preferred, other);
    let mut conflicts = Vec::new();

    // A layer that a side does not have is `None`, so deleting one is a change like any other.
    let mut kept: Vec<&MaskLayer> = Vec::new();
    for id in ids([base, preferred, other]) {
        let (base, preferred, other) = (base.layer(id), preferred.layer(id), other.layer(id));
        let (layer, conflict) = pick(&base, &preferred, &other);
        if conflict {
            conflicts.push(MergeConflict::MaskLayer(id));
        }
        kept.extend(*layer);
    }

    let (order, conflict) = merge_order(base, preferred, other);
    if conflict {
        conflicts.push(MergeConflict::MaskLayerOrder);
    }
    let layers = order
        .into_iter()
        .filter_map(|id| kept.iter().find(|layer| layer.id == id))
        .map(|&layer| layer.clone())
        .collect();
    (LocalAdjustments { layers }, conflicts)
}

/// `other` with new ids for the layers it added under an id that `preferred` also gave to a new
/// layer. Both sides count ids up from the same base, so these are two unrelated layers and both
/// stay, unless they are identical.
fn with_distinct_new_ids(
    base: &LocalAdjustments,
    preferred: &LocalAdjustments,
    other: &LocalAdjustments,
) -> LocalAdjustments {
    let mut used = ids([base, preferred, other]);
    let mut result = other.clone();
    for layer in &mut result.layers {
        let clashes = base.layer(layer.id).is_none()
            && preferred
                .layer(layer.id)
                .is_some_and(|added| added != layer);
        if clashes && let Some(free) = (0..=u32::MAX).find(|id| !used.contains(id)) {
            used.insert(free);
            layer.id = free;
        }
    }
    result
}

/// The ids of all layers of both sides in their merged order, deleted ones included, and whether
/// both sides reordered the layers differently.
fn merge_order(
    base: &LocalAdjustments,
    preferred: &LocalAdjustments,
    other: &LocalAdjustments,
) -> (Vec<u32>, bool) {
    // Only layers that all three have can show that a side reordered them.
    let shared_order = |side: &LocalAdjustments| -> Vec<u32> {
        let all = [base, preferred, other];
        side.layers
            .iter()
            .map(|layer| layer.id)
            .filter(|&id| all.iter().all(|side| side.layer(id).is_some()))
            .collect()
    };
    let orders = [base, preferred, other].map(shared_order);
    let (_, conflict) = pick(&orders[0], &orders[1], &orders[2]);
    let (lead, follower) = if orders[1] == orders[0] {
        (other, preferred)
    } else {
        (preferred, other)
    };

    // The layers only the follower has go right after the layer they follow there.
    let mut order: Vec<u32> = lead.layers.iter().map(|layer| layer.id).collect();
    let mut next = 0;
    for layer in &follower.layers {
        if let Some(position) = order.iter().position(|&id| id == layer.id) {
            next = position + 1;
        } else {
            order.insert(next, layer.id);
            next += 1;
        }
    }
    (order, conflict)
}

fn ids(sides: [&LocalAdjustments; 3]) -> BTreeSet<u32> {
    sides
        .iter()
        .flat_map(|side| side.layers.iter().map(|layer| layer.id))
        .collect()
}
