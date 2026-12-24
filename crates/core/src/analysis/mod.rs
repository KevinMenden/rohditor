//! Display-referred analysis of a rendered preview: the histogram, the
//! clipping mask, and the HDR headroom map. Histogram and clipping read the
//! same final 8-bit display buffer and share one clipping rule (see
//! [`clipping`]), so counts and overlays always agree.

mod clipping;
mod headroom;
mod histogram;

pub use clipping::{ClipFlags, ClippingMask};
pub(crate) use headroom::encode_headroom_pixel;
pub use headroom::{HEADROOM_STOP_SCALE, HeadroomMap};
pub use histogram::Histogram;
pub(crate) use histogram::luminance;
