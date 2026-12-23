use thiserror::Error;

#[cfg(feature = "raw")]
use rohditor_demosaic::DemosaicError;
use rohditor_edit::EditError;
#[cfg(feature = "raw")]
use rohditor_highlight::HighlightError;
use rohditor_image::{ImageError, InvalidGains};
use rohditor_neural::NeuralError;

/// Errors from validation or execution of Rohditor's CPU image pipeline.
#[derive(Debug, Error)]
pub enum PipelineError {
    #[error("image processing was cancelled because a newer preview superseded it")]
    Cancelled,

    #[error("invalid image dimensions {width}x{height} with row stride {row_stride}: {reason}")]
    InvalidDimensions {
        width: usize,
        height: usize,
        row_stride: usize,
        reason: String,
    },

    #[error("could not allocate {elements} image elements")]
    Allocation { elements: usize },

    #[error(
        "refusing an estimated {estimated_bytes}-byte CPU image working set; configured maximum is {max_bytes} bytes"
    )]
    WorkingSetLimit {
        estimated_bytes: usize,
        max_bytes: usize,
    },

    #[error("unsupported CFA pattern {name} ({width}x{height})")]
    UnsupportedCfa {
        name: String,
        width: usize,
        height: usize,
    },

    #[error("invalid or missing RAW metadata field {field}: {reason}")]
    InvalidMetadata { field: &'static str, reason: String },

    #[error("invalid edit recipe field {field}: {reason}")]
    InvalidRecipe { field: &'static str, reason: String },

    #[error("lens-profile correction failed: {reason}")]
    Optics { reason: String },

    #[error("{stage} received a non-finite sample at ({x}, {y})")]
    NonFiniteImageData {
        stage: &'static str,
        x: usize,
        y: usize,
    },

    #[error("image stage requires {expected}, but received {actual}")]
    WrongImageState {
        expected: &'static str,
        actual: &'static str,
    },

    #[error("output headroom {headroom} must be finite and at least 1.0 (diffuse white)")]
    InvalidHeadroom { headroom: f32 },

    #[error("the neural demosaic is unavailable: {reason}")]
    NeuralUnavailable { reason: String },

    #[error("neural processing failed: {reason}")]
    Neural { reason: String },

    #[error("could not build the smart preview: {reason}")]
    SmartPreview { reason: String },

    #[error("plugin '{plugin_id}' failed: {message}; retry to render without the faulted edit")]
    PluginFault { plugin_id: String, message: String },

    #[error("gain-map computation failed: {reason}")]
    GainMap { reason: String },
}

#[cfg(feature = "raw")]
impl From<rohditor_gainmap::GainMapError> for PipelineError {
    fn from(error: rohditor_gainmap::GainMapError) -> Self {
        match error {
            rohditor_gainmap::GainMapError::Cancelled => Self::Cancelled,
            error => Self::GainMap {
                reason: error.to_string(),
            },
        }
    }
}

impl From<rohditor_smartpreview::SmartPreviewError> for PipelineError {
    fn from(error: rohditor_smartpreview::SmartPreviewError) -> Self {
        Self::SmartPreview {
            reason: error.to_string(),
        }
    }
}

impl From<InvalidGains> for PipelineError {
    fn from(error: InvalidGains) -> Self {
        Self::InvalidMetadata {
            field: "as_shot_white_balance",
            reason: error.to_string(),
        }
    }
}

impl From<ImageError> for PipelineError {
    fn from(error: ImageError) -> Self {
        match error {
            ImageError::InvalidDimensions {
                width,
                height,
                row_stride,
                reason,
            } => Self::InvalidDimensions {
                width,
                height,
                row_stride,
                reason,
            },
            ImageError::Allocation { elements } => Self::Allocation { elements },
            ImageError::UnsupportedCfa {
                name,
                width,
                height,
            } => Self::UnsupportedCfa {
                name,
                width,
                height,
            },
        }
    }
}

impl From<EditError> for PipelineError {
    fn from(error: EditError) -> Self {
        Self::InvalidRecipe {
            field: error.field,
            reason: error.reason,
        }
    }
}

impl From<rohditor_color::ColorMathError> for PipelineError {
    fn from(error: rohditor_color::ColorMathError) -> Self {
        Self::InvalidMetadata {
            field: "color_matrices",
            reason: error.to_string(),
        }
    }
}

#[cfg(feature = "raw")]
impl From<DemosaicError> for PipelineError {
    fn from(error: DemosaicError) -> Self {
        match error {
            DemosaicError::Cancelled => Self::Cancelled,
            DemosaicError::InvalidGains(error) => error.into(),
            DemosaicError::InvalidDimensions {
                width,
                height,
                row_stride,
                reason,
            } => Self::InvalidDimensions {
                width,
                height,
                row_stride,
                reason,
            },
            DemosaicError::NonFiniteImageData { stage, x, y } => {
                Self::NonFiniteImageData { stage, x, y }
            }
            DemosaicError::RequiresExecutor { algorithm } => Self::NeuralUnavailable {
                reason: format!("{algorithm} needs the pipeline's model executor"),
            },
            DemosaicError::Image(error) => error.into(),
        }
    }
}

impl From<NeuralError> for PipelineError {
    fn from(error: NeuralError) -> Self {
        match error {
            NeuralError::Cancelled => Self::Cancelled,
            NeuralError::Image(error) => error.into(),
            error @ (NeuralError::ModelMissing { .. } | NeuralError::ModelUnreadable { .. }) => {
                Self::NeuralUnavailable {
                    reason: error.to_string(),
                }
            }
            error => Self::Neural {
                reason: error.to_string(),
            },
        }
    }
}

#[cfg(feature = "raw")]
impl From<HighlightError> for PipelineError {
    fn from(error: HighlightError) -> Self {
        match error {
            HighlightError::Cancelled => Self::Cancelled,
            HighlightError::InvalidLevel { channel, value } => Self::InvalidMetadata {
                field: "raw.highlights",
                reason: format!("invalid {channel} highlight level {value}"),
            },
            HighlightError::NonFiniteSample { x, y } => Self::NonFiniteImageData {
                stage: "highlight processing",
                x,
                y,
            },
            HighlightError::Image(error) => error.into(),
        }
    }
}
