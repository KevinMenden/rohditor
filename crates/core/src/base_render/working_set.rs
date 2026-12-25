//! The limit on image buffers one render may hold, checked before allocating them.

use crate::PipelineError;

/// Maximum estimated live CPU image buffers for one render operation.
pub const CPU_WORKING_SET_LIMIT_BYTES: usize = 2 * 1_024 * 1_024 * 1_024;

pub(crate) fn validate_working_set(estimated_bytes: usize) -> Result<(), PipelineError> {
    if estimated_bytes <= CPU_WORKING_SET_LIMIT_BYTES {
        Ok(())
    } else {
        Err(PipelineError::WorkingSetLimit {
            estimated_bytes,
            max_bytes: CPU_WORKING_SET_LIMIT_BYTES,
        })
    }
}

/// Bytes left for the scratch of a step that runs next to `held_bytes` of live buffers.
#[cfg(feature = "raw")]
pub(crate) const fn working_set_left(held_bytes: usize) -> usize {
    CPU_WORKING_SET_LIMIT_BYTES.saturating_sub(held_bytes)
}

pub(crate) fn dimension_overflow(width: usize, height: usize) -> PipelineError {
    PipelineError::InvalidDimensions {
        width,
        height,
        row_stride: width,
        reason: "memory-size calculation overflowed".to_owned(),
    }
}
