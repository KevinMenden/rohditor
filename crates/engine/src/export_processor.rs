//! Which processor rendered an export, shared by single-photo and batch export.
//!
//! Export retries the whole CPU pipeline when the GPU path fails, so the
//! granularity is one export: either the GPU rendered it, or the CPU did
//! (and, when the GPU was asked for, why it was not used). Preview is
//! finer-grained and reported separately in the diagnostics.

use std::fmt;

use rohditor_gpu::{ExportRender, GainMapRender};

/// What rendered the photo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Processor {
    Gpu,
    Cpu {
        /// Why the GPU was not used, when it was asked for.
        gpu_error: Option<String>,
    },
}

impl From<&ExportRender> for Processor {
    fn from(rendered: &ExportRender) -> Self {
        match rendered {
            ExportRender::Gpu { .. } => Self::Gpu,
            ExportRender::Cpu { gpu_error, .. } => Self::Cpu {
                gpu_error: gpu_error.clone(),
            },
        }
    }
}

impl From<&GainMapRender> for Processor {
    fn from(rendered: &GainMapRender) -> Self {
        match rendered {
            GainMapRender::Gpu { .. } => Self::Gpu,
            GainMapRender::Cpu { gpu_error, .. } => Self::Cpu {
                gpu_error: gpu_error.clone(),
            },
        }
    }
}

impl fmt::Display for Processor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gpu => f.write_str("GPU"),
            Self::Cpu { gpu_error: None } => f.write_str("CPU"),
            Self::Cpu {
                gpu_error: Some(error),
            } => write!(f, "CPU, GPU unavailable: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cpu_fallback_names_the_reason() {
        assert_eq!(Processor::Gpu.to_string(), "GPU");
        assert_eq!(Processor::Cpu { gpu_error: None }.to_string(), "CPU");
        let fallback = Processor::Cpu {
            gpu_error: Some("device lost".to_owned()),
        };
        assert_eq!(fallback.to_string(), "CPU, GPU unavailable: device lost");
    }
}
