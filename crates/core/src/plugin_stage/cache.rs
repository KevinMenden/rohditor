//! What an interactive preview keeps of the plugin stage between renders.
//!
//! Two frames at most, however long the chain is: the stage's input, and a checkpoint inside the
//! chain at the first edit that changed between the last two renders. While one plugin's slider
//! moves, that is the frame its plugin gets, so the plugins before it do not run again. While a
//! later setting moves (**Presence**, **Effects**, geometry), it is the chain's result.

use rohditor_edit::{EditRecipe, PluginEdit};
use rohditor_image::LinearRgbImage;

use super::reduced::{enlarge_into, reduce};
use super::{PluginSet, copy_into, run_edit};
use crate::cpu::PresenceOffsets;
use crate::{CancellationToken, PipelineError};

/// The frames a preview keeps of its **Plugin stage**, for
/// [`CpuPipeline::render_preview_with_plugin_cache`](crate::CpuPipeline::render_preview_with_plugin_cache).
///
/// It follows changes to the plugin edits, the loaded plugins and everything after them by
/// itself. The caller starts a new one when anything before the plugins changes: the base or a
/// per-pixel global or local adjustment.
#[derive(Debug, Default)]
pub struct PluginStageCache {
    input: Option<StageInput>,
    /// The provenance of each edit the last render ran, in order.
    chain: Vec<String>,
    /// Belongs to the first [`Checkpoint::edits`] entries of `chain`.
    checkpoint: Option<Checkpoint>,
}

/// The frame as the per-pixel adjustments leave it.
#[derive(Debug)]
struct StageInput {
    image: LinearRgbImage<f32>,
    /// For the Presence stage after the plugins; measured before the per-pixel adjustments.
    local_presence: Option<PresenceOffsets>,
}

/// The frame after the first `edits` edits.
#[derive(Debug)]
struct Checkpoint {
    edits: usize,
    /// Whether the chain ran at the reduced size, which `image` then has.
    reduced: bool,
    image: LinearRgbImage<f32>,
}

impl PluginStageCache {
    /// Whether the frame before the plugins is kept, so that a render can start from it.
    #[must_use]
    pub fn has_input(&self) -> bool {
        self.input.is_some()
    }

    /// Bytes of the kept frames.
    #[must_use]
    pub fn buffer_bytes(&self) -> usize {
        let input = self.input.as_ref().map_or(0, |input| {
            let presence = input.local_presence.as_ref();
            size_of_val(input.image.data())
                .saturating_add(presence.map_or(0, PresenceOffsets::bytes))
        });
        let checkpoint = self.checkpoint.as_ref();
        input.saturating_add(checkpoint.map_or(0, |kept| size_of_val(kept.image.data())))
    }

    pub(crate) fn set_input(
        &mut self,
        image: LinearRgbImage<f32>,
        local_presence: Option<PresenceOffsets>,
    ) {
        *self = Self {
            input: Some(StageInput {
                image,
                local_presence,
            }),
            ..Self::default()
        };
    }

    pub(crate) fn local_presence(&self) -> Option<&PresenceOffsets> {
        self.input.as_ref()?.local_presence.as_ref()
    }

    /// Like [`super::apply_plugin_edits`] on the kept input: write the result into `image`, which
    /// has the input's size. Its pixels are not read. A cancelled or failed run keeps what is
    /// still right for the next one.
    pub(crate) fn apply_plugin_edits(
        &mut self,
        image: &mut LinearRgbImage<f32>,
        recipe: &EditRecipe,
        plugins: &PluginSet,
        cancellation: &CancellationToken,
    ) -> Result<(), PipelineError> {
        let edits: Vec<_> = plugins.runnable_edits(recipe).collect();
        let reduced = plugins.reduces(recipe);
        let save_at = self.follow(&edits, plugins, reduced);
        let Some(input) = &self.input else {
            unreachable!("the caller set the input");
        };
        let mut chain = ChainRun {
            edits: &edits,
            save_at,
            reduced,
            checkpoint: &mut self.checkpoint,
        };
        if reduced {
            let mut small = match &*chain.checkpoint {
                Some(kept) => kept.image.clone(),
                None => reduce(&input.image, cancellation)?,
            };
            chain.finish(&mut small, plugins, cancellation)?;
            enlarge_into(image, &small, cancellation)
        } else {
            let start = chain.checkpoint.as_ref().map(|kept| &kept.image);
            copy_into(image, start.unwrap_or(&input.image));
            chain.finish(image, plugins, cancellation)
        }
    }

    /// Remember the chain about to run and drop a checkpoint that is not part of it. Returns the
    /// number of edits after which this run saves a new one.
    fn follow(
        &mut self,
        edits: &[&PluginEdit],
        plugins: &PluginSet,
        reduced: bool,
    ) -> Option<usize> {
        let chain = edits
            .iter()
            .map(|edit| {
                let mut provenance = String::new();
                plugins.push_edit(&mut provenance, edit);
                provenance
            })
            .collect();
        let previous = std::mem::replace(&mut self.chain, chain);
        let unchanged = previous
            .iter()
            .zip(&self.chain)
            .take_while(|(before, now)| before == now)
            .count();
        self.checkpoint
            .take_if(|kept| kept.reduced != reduced || kept.edits > unchanged);
        // The first render has nothing to compare with. Before the first edit, the input itself
        // is the checkpoint, unless it has to be reduced.
        (!previous.is_empty() && (unchanged > 0 || reduced)).then_some(unchanged)
    }
}

/// One run of the chain, from the checkpoint or the start.
struct ChainRun<'a> {
    edits: &'a [&'a PluginEdit],
    save_at: Option<usize>,
    reduced: bool,
    checkpoint: &'a mut Option<Checkpoint>,
}

impl ChainRun<'_> {
    /// Run the edits after the checkpoint on `image`, which holds its frame, saving a new
    /// checkpoint on the way.
    fn finish(
        &mut self,
        image: &mut LinearRgbImage<f32>,
        plugins: &PluginSet,
        cancellation: &CancellationToken,
    ) -> Result<(), PipelineError> {
        let start = self.checkpoint.as_ref().map(|kept| kept.edits);
        for done in start.unwrap_or(0)..=self.edits.len() {
            if self.save_at == Some(done) && start != Some(done) {
                // Free the old one first: never more than two frames.
                *self.checkpoint = None;
                *self.checkpoint = Some(Checkpoint {
                    edits: done,
                    reduced: self.reduced,
                    image: image.clone(),
                });
            }
            if let Some(edit) = self.edits.get(done) {
                run_edit(image, edit, plugins, cancellation)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "cache_tests.rs"]
mod tests;
