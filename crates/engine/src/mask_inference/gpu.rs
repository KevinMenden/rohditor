//! The frontend's wgpu device as mask inference borrows it, and the accounting that keeps
//! [`MaskService::release_gpu`](super::MaskService::release_gpu) waiting while anything holds it.
//!
//! The rule that keeps shutdown safe: a [`GpuLeaseToken`] counts one use in
//! `State::gpu_in_flight`, and whatever holds device or queue clones must drop them before its
//! token. Holders therefore declare the token after the clones or the runner.

use std::sync::Arc;

use rohditor_neural::Segmenter;

use super::Shared;

/// The frontend's wgpu device and queue, for optional WGSL mask inference.
#[derive(Clone, Debug)]
pub struct MaskGpuDevice {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

/// What `State` holds of the frontend's device.
pub(super) enum GpuSlot {
    Device(MaskGpuDevice),
    /// Stands in for a device in tests, so their leases are counted like real ones.
    #[cfg(test)]
    Fake,
}

/// Keeps `State::gpu_in_flight` incremented until dropped, so `release_gpu()` cannot return
/// while a runner built from a GPU lease is still alive.
pub(super) struct GpuLeaseToken {
    shared: Option<Arc<Shared>>,
}

impl GpuLeaseToken {
    pub(super) const fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared: Some(shared),
        }
    }

    pub(super) const fn empty() -> Self {
        Self { shared: None }
    }
}

impl Drop for GpuLeaseToken {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.take() {
            let mut state = shared.lock();
            state.gpu_in_flight = state.gpu_in_flight.saturating_sub(1);
            let done = state.gpu_in_flight == 0;
            drop(state);
            if done {
                shared.released.notify_all();
            }
        }
    }
}

impl std::fmt::Debug for GpuLeaseToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuLeaseToken")
            .field("active", &self.shared.is_some())
            .finish()
    }
}

/// A loaded segmentation model, with its hold on the frontend's wgpu device if it has one.
#[derive(Debug)]
pub struct LoadedSegmenter {
    segmenter: Segmenter,
    // Declared after `segmenter` so the runner drops before `gpu_in_flight` decrements.
    gpu_token: Option<GpuLeaseToken>,
}

impl LoadedSegmenter {
    #[must_use]
    pub const fn cpu(segmenter: Segmenter) -> Self {
        Self {
            segmenter,
            gpu_token: None,
        }
    }

    /// A model that runs on the device of `lease`, which stays counted until the model drops.
    #[must_use]
    pub fn gpu(segmenter: Segmenter, lease: MaskGpuLease<'_>) -> Self {
        Self {
            segmenter,
            gpu_token: Some(lease.into_token()),
        }
    }

    /// Whether the model holds resources on the frontend's wgpu device.
    #[must_use]
    pub const fn uses_frontend_gpu(&self) -> bool {
        self.gpu_token.is_some()
    }

    /// The model and its token. Whoever takes them must drop the model before the token.
    pub(super) fn into_parts(self) -> (Segmenter, Option<GpuLeaseToken>) {
        (self.segmenter, self.gpu_token)
    }
}

enum GpuAccessInner<'a> {
    None,
    Direct(&'a MaskGpuDevice),
    Shared(&'a Arc<Shared>),
}

/// Lazy access to the frontend's wgpu device during model loading.
///
/// Providers call [`Self::borrow`] only when they are actually about to load a GPU graph, so
/// [`MaskService::release_gpu`] never waits on CPU-only ONNX loads.
pub struct MaskGpuAccess<'a>(GpuAccessInner<'a>);

impl<'a> MaskGpuAccess<'a> {
    #[must_use]
    pub const fn none() -> Self {
        Self(GpuAccessInner::None)
    }

    #[must_use]
    pub const fn from_device(device: &'a MaskGpuDevice) -> Self {
        Self(GpuAccessInner::Direct(device))
    }

    pub(super) const fn from_shared(shared: &'a Arc<Shared>) -> Self {
        Self(GpuAccessInner::Shared(shared))
    }

    /// Borrow the frontend's wgpu device if one is attached. While the returned lease (or any
    /// [`LoadedSegmenter::gpu`] created from it) is alive, [`MaskService::release_gpu`] waits.
    #[must_use]
    pub fn borrow(&self) -> Option<MaskGpuLease<'a>> {
        match self.0 {
            GpuAccessInner::None => None,
            GpuAccessInner::Direct(device) => Some(MaskGpuLease {
                device: Some(device.clone()),
                token: Some(GpuLeaseToken::empty()),
                _marker: std::marker::PhantomData,
            }),
            GpuAccessInner::Shared(shared) => {
                let mut state = shared.lock();
                let device = match state.gpu.as_ref()? {
                    GpuSlot::Device(device) => Some(device.clone()),
                    #[cfg(test)]
                    GpuSlot::Fake => None,
                };
                state.gpu_in_flight += 1;
                Some(MaskGpuLease {
                    device,
                    token: Some(GpuLeaseToken::new(Arc::clone(shared))),
                    _marker: std::marker::PhantomData,
                })
            }
        }
    }
}

/// Scoped handle to the frontend's wgpu device obtained from [`MaskGpuAccess::borrow`].
pub struct MaskGpuLease<'a> {
    // Declared before `token` so device/queue clones drop before `gpu_in_flight` decrements.
    device: Option<MaskGpuDevice>,
    token: Option<GpuLeaseToken>,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl MaskGpuLease<'_> {
    #[must_use]
    pub fn device(&self) -> &wgpu::Device {
        // Only cleared in `Drop` or `into_token`; the fake device of tests has none.
        &self.device.as_ref().expect("lease is alive").device
    }

    #[must_use]
    pub fn queue(&self) -> &wgpu::Queue {
        // Only cleared in `Drop` or `into_token`; the fake device of tests has none.
        &self.device.as_ref().expect("lease is alive").queue
    }

    /// Release the temporary device/queue clones while keeping `gpu_in_flight` held until the
    /// returned token is dropped.
    pub(super) fn into_token(mut self) -> GpuLeaseToken {
        self.device = None;
        self.token.take().unwrap_or_else(GpuLeaseToken::empty)
    }
}

impl Drop for MaskGpuLease<'_> {
    fn drop(&mut self) {
        self.device = None;
        self.token = None;
    }
}
