use rohditor_image::ImageError;
use thiserror::Error;

/// Failures of neural reconstruction and model loading.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum NeuralError {
    #[error("neural inference was cancelled")]
    Cancelled,

    #[error("the neural model {path} is not installed")]
    ModelMissing { path: String },

    #[error("could not read the neural model {path}: {reason}")]
    ModelUnreadable { path: String, reason: String },

    #[error("invalid model manifest {path}: {reason}")]
    InvalidManifest { path: String, reason: String },

    #[error("unsupported model {id}: {reason}")]
    UnsupportedModel { id: String, reason: String },

    #[error("invalid neural input: {reason}")]
    InvalidInput { reason: String },

    #[error("the neural model returned {actual:?}, expected {expected:?}")]
    UnexpectedOutputShape {
        expected: [usize; 3],
        actual: Vec<usize>,
    },

    #[error("neural inference failed: {reason}")]
    Runtime { reason: String },

    #[error(transparent)]
    Image(#[from] ImageError),
}

impl NeuralError {
    pub(crate) fn invalid_input(reason: impl Into<String>) -> Self {
        Self::InvalidInput {
            reason: reason.into(),
        }
    }

    pub(crate) fn invalid_manifest(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::InvalidManifest {
            path: path.into(),
            reason: reason.into(),
        }
    }

    pub(crate) fn unsupported_model(id: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::UnsupportedModel {
            id: id.into(),
            reason: reason.into(),
        }
    }
}
