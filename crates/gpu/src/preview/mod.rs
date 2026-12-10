//! Interactive GPU preview: uploads of camera-native sources (`upload`), the
//! processor that develops them on the frontend's device (`processor`), the
//! frames it renders into (`frame`), its shader parameters (`parameters`), and
//! explicit readback (`readback`).

mod frame;
pub(crate) mod parameters;
pub(crate) mod processor;
pub(crate) mod readback;
#[cfg(test)]
pub(crate) mod test_support;
pub(crate) mod upload;

pub use frame::GpuPreviewFrame;
pub use processor::GpuPreviewProcessor;
pub use readback::{GpuDisplayReadback, GpuDisplayReadbackPending};
pub use upload::{GpuPreviewSource, GpuPreviewUpload};
