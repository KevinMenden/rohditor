//! Finished masks, least recently used first out, within a byte budget.

use std::path::PathBuf;
use std::sync::Arc;

use rohditor_neural::ModelId;

use super::{AiMaskKind, MaskResult};

/// A mask is only valid for the photo, the kind, the exact model that made
/// it and the proxy size it was stretched to: another model file has another
/// [`ModelId`], so it never hits, and a mask is never returned at the wrong size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MaskKey {
    pub photo: PathBuf,
    pub kind: AiMaskKind,
    pub model: ModelId,
    /// Width and height of the proxy, which is the size of the mask.
    pub proxy_size: (usize, usize),
}

pub(super) struct MaskCache {
    budget: usize,
    /// Least recently used first.
    entries: Vec<(MaskKey, Arc<MaskResult>)>,
}

impl MaskCache {
    pub(super) const fn new(budget: usize) -> Self {
        Self {
            budget,
            entries: Vec::new(),
        }
    }

    pub(super) fn get(&mut self, key: &MaskKey) -> Option<Arc<MaskResult>> {
        let index = self.entries.iter().position(|(stored, _)| stored == key)?;
        let entry = self.entries.remove(index);
        let result = Arc::clone(&entry.1);
        self.entries.push(entry);
        Some(result)
    }

    /// A result bigger than the whole budget is not kept.
    pub(super) fn insert(&mut self, key: MaskKey, result: Arc<MaskResult>) {
        self.entries.retain(|(stored, _)| *stored != key);
        if result.map.byte_size() > self.budget {
            return;
        }
        self.entries.push((key, result));
        while self.resident_bytes() > self.budget {
            self.entries.remove(0);
        }
    }

    fn resident_bytes(&self) -> usize {
        self.entries
            .iter()
            .map(|(_, result)| result.map.byte_size())
            .sum()
    }
}
