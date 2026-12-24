//! Conservative processing-allocation reservations across preview and export
//! devices. Driver pools, shader code, and UI renderer allocations are excluded;
//! this must never be reported as measured physical GPU memory.
use std::sync::atomic::{AtomicU64, Ordering};

use crate::GpuPreviewError;

/// Most bytes one [`MemoryPool`] may reserve.
pub(crate) const POOL_BYTES: u64 = 768 * 1024 * 1024;

/// Bytes reserved in each [`MemoryPool`].
static RESERVED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static PEAK: AtomicU64 = AtomicU64::new(0);

/// Initialize through the queue so device loss is reported by error scopes or
/// readback, rather than panicking while mapping an invalid allocation.
pub(crate) fn initialized_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    descriptor: &wgpu::util::BufferInitDescriptor<'_>,
) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: descriptor.label,
        size: descriptor.contents.len() as u64,
        usage: descriptor.usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buffer, 0, descriptor.contents);
    buffer
}

/// Who a reservation counts for. The open photo keeps its images on the GPU between renders, so
/// exports have a budget of their own: sharing one would keep every larger export off the GPU
/// for as long as its photo is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MemoryPool {
    Preview,
    Export,
}

impl MemoryPool {
    pub(crate) const fn budget(self) -> MemoryBudget {
        MemoryBudget {
            pool: self,
            limit: POOL_BYTES,
        }
    }

    fn reserved(self) -> &'static AtomicU64 {
        &RESERVED[self as usize]
    }
}

/// The bytes an operation may bring its [`MemoryPool`] to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MemoryBudget {
    pool: MemoryPool,
    limit: u64,
}

impl MemoryBudget {
    pub(crate) const fn pool(self) -> MemoryPool {
        self.pool
    }

    pub(crate) const fn limit(self) -> u64 {
        self.limit
    }

    /// The same pool with another limit, never above the pool's own.
    pub(crate) fn with_limit(self, bytes: u64) -> Self {
        Self {
            limit: bytes.min(POOL_BYTES),
            ..self
        }
    }

    /// The whole budget of the same pool.
    pub(crate) const fn whole_pool(self) -> Self {
        self.pool.budget()
    }

    /// Bytes that can still be reserved, or `None` when the pool is already past the limit.
    pub(crate) fn remaining(self) -> Option<u64> {
        self.limit
            .checked_sub(self.pool.reserved().load(Ordering::Acquire))
    }
}

/// Reservations of all pools together.
#[derive(Debug, Clone, Copy, Default)]
pub struct GpuMemoryReservations {
    pub current_bytes: u64,
    /// Highest combined reservation observed since process startup.
    pub peak_bytes: u64,
}

pub fn gpu_memory_reservations() -> GpuMemoryReservations {
    GpuMemoryReservations {
        current_bytes: total_reserved(),
        peak_bytes: PEAK.load(Ordering::Acquire),
    }
}

fn total_reserved() -> u64 {
    RESERVED
        .iter()
        .map(|reserved| reserved.load(Ordering::Acquire))
        .sum()
}

pub(crate) struct Reservation {
    pool: MemoryPool,
    bytes: u64,
}

impl Reservation {
    /// Reserve bytes before creating a GPU resource.
    ///
    /// The owners of preview resources live on the UI thread and on the background
    /// preview worker. A process-wide compare-and-swap per pool is the one place
    /// that can see both the outgoing display frame and the worker's replacement
    /// allocation. This is deliberately a conservative logical
    /// budget, not a report of driver-allocated memory.
    pub fn try_new(bytes: u64, budget: MemoryBudget) -> Result<Self, GpuPreviewError> {
        let MemoryBudget { pool, limit } = budget;
        let reserved = pool.reserved();
        let mut current = reserved.load(Ordering::Acquire);
        loop {
            let requested =
                current
                    .checked_add(bytes)
                    .ok_or_else(|| GpuPreviewError::OverBudget {
                        reason: "GPU memory reservation overflowed".to_owned(),
                    })?;
            if requested > limit {
                return Err(GpuPreviewError::OverBudget {
                    reason: format!(
                        "GPU working-set budget exhausted: {current} resident bytes plus {bytes} requested bytes exceed the {limit}-byte limit"
                    ),
                });
            }
            match reserved.compare_exchange_weak(
                current,
                requested,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    PEAK.fetch_max(total_reserved(), Ordering::AcqRel);
                    return Ok(Self { pool, bytes });
                }
                Err(observed) => current = observed,
            }
        }
    }

    /// Bytes currently held by this reservation.
    pub(crate) const fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Release a completed operation's transient allocation while retaining
    /// ownership of its resident result.
    ///
    /// Callers must reserve their complete peak before creating resources, then
    /// reduce the reservation only after the transient resources have been
    /// dropped and no submitted work still references them.
    pub(crate) fn release_to(&mut self, resident_bytes: u64) {
        let released = self
            .bytes
            .checked_sub(resident_bytes)
            .expect("resident reservation cannot exceed its original peak");
        self.bytes = resident_bytes;
        self.pool.reserved().fetch_sub(released, Ordering::AcqRel);
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.pool.reserved().fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    // The production counters are process-global. These fixtures choose tiny
    // budgets relative to their current value, therefore they must not overlap
    // each other under the test runner.
    static RESERVATION_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// The preview pool with room for `bytes` more than it holds now.
    fn preview_limit(bytes: u64) -> MemoryBudget {
        let budget = MemoryPool::Preview.budget();
        let held = budget.limit - budget.remaining().expect("the pool is within its budget");
        budget.with_limit(held + bytes)
    }

    #[test]
    fn a_full_preview_pool_leaves_the_export_pool_free() {
        let _guard = RESERVATION_TEST_LOCK
            .lock()
            .expect("test lock is available");
        let _preview = Reservation::try_new(100, preview_limit(100)).expect("preview fits");
        assert!(Reservation::try_new(1, preview_limit(0)).is_err());
        let exports = MemoryPool::Export.budget();
        let free = exports.remaining().expect("the pool is within its budget");
        let export = Reservation::try_new(free, exports).expect("a whole export budget");
        assert_eq!(exports.remaining(), Some(0));
        drop(export);
        assert_eq!(exports.remaining(), Some(free));
    }

    #[test]
    fn simultaneous_workers_contribute_to_combined_peak() {
        let _guard = RESERVATION_TEST_LOCK
            .lock()
            .expect("test lock is available");
        let before = gpu_memory_reservations();
        let preview =
            Reservation::try_new(100, preview_limit(300)).expect("preview reservation should fit");
        let export = Reservation::try_new(200, MemoryPool::Export.budget())
            .expect("export reservation should fit");
        assert_eq!(
            gpu_memory_reservations().current_bytes,
            before.current_bytes + 300
        );
        assert!(gpu_memory_reservations().peak_bytes >= before.current_bytes + 300);
        drop(export);
        drop(preview);
        assert_eq!(
            gpu_memory_reservations().current_bytes,
            before.current_bytes
        );
    }

    #[test]
    fn reservation_refuses_to_displace_an_outgoing_frame() {
        let _guard = RESERVATION_TEST_LOCK
            .lock()
            .expect("test lock is available");
        let before = gpu_memory_reservations();
        let limit = preview_limit(150);
        let current_frame = Reservation::try_new(100, limit).expect("current frame should fit");
        assert!(Reservation::try_new(51, limit).is_err());
        drop(current_frame);
        assert_eq!(
            gpu_memory_reservations().current_bytes,
            before.current_bytes
        );
    }

    #[test]
    fn reservation_releases_transient_bytes_before_its_resident_result_drops() {
        let _guard = RESERVATION_TEST_LOCK
            .lock()
            .expect("test lock is available");
        let before = gpu_memory_reservations();
        let mut result =
            Reservation::try_new(300, preview_limit(300)).expect("peak reservation should fit");
        result.release_to(100);
        assert_eq!(
            gpu_memory_reservations().current_bytes,
            before.current_bytes + 100
        );
        drop(result);
        assert_eq!(
            gpu_memory_reservations().current_bytes,
            before.current_bytes
        );
    }
}
