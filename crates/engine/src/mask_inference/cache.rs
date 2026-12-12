//! Finished results, least recently used first out, within a byte budget: the masks of
//! Subject and Sky, and the encodings of object selection.

use std::path::PathBuf;
use std::sync::Arc;

use rohditor_neural::{ImageEmbedding, ModelId};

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

/// An encoding is only valid for the photo, the model and the proxy size it was made from, for
/// the same reasons as a mask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EmbeddingKey {
    pub photo: PathBuf,
    pub model: ModelId,
    pub proxy_size: (usize, usize),
}

/// Something a cache can measure.
pub(super) trait ByteSize {
    fn byte_size(&self) -> usize;
}

impl ByteSize for MaskResult {
    fn byte_size(&self) -> usize {
        self.map.byte_size()
    }
}

impl ByteSize for ImageEmbedding {
    fn byte_size(&self) -> usize {
        ImageEmbedding::byte_size(self)
    }
}

pub(super) type MaskCache = Cache<MaskKey, MaskResult>;
pub(super) type EmbeddingCache = Cache<EmbeddingKey, ImageEmbedding>;

pub(super) struct Cache<K, V> {
    budget: usize,
    /// Least recently used first.
    entries: Vec<(K, Arc<V>)>,
}

impl<K: PartialEq, V: ByteSize> Cache<K, V> {
    pub(super) const fn new(budget: usize) -> Self {
        Self {
            budget,
            entries: Vec::new(),
        }
    }

    pub(super) fn get(&mut self, key: &K) -> Option<Arc<V>> {
        let index = self.entries.iter().position(|(stored, _)| stored == key)?;
        let entry = self.entries.remove(index);
        let value = Arc::clone(&entry.1);
        self.entries.push(entry);
        Some(value)
    }

    /// A value bigger than the whole budget is not kept.
    pub(super) fn insert(&mut self, key: K, value: Arc<V>) {
        self.entries.retain(|(stored, _)| *stored != key);
        if value.byte_size() > self.budget {
            return;
        }
        self.entries.push((key, value));
        while self.resident_bytes() > self.budget {
            self.entries.remove(0);
        }
    }

    fn resident_bytes(&self) -> usize {
        self.entries
            .iter()
            .map(|(_, value)| value.byte_size())
            .sum()
    }
}
