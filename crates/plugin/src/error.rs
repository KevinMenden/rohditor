//! Errors of loading and running plugins.
//!
//! A [`LoadError`] means the plugin never became usable. A [`RunError`] separates the user's
//! cancellation and the caller's mistakes (which leave the plugin enabled) from a
//! [`PluginFault`] (which disables the plugin for the session).

use std::time::Duration;

use thiserror::Error;

use crate::manifest::ManifestError;
use crate::param::ParamError;

/// Why the plugin host could not start.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("the plugin host cannot start: {0}")]
pub struct HostError(pub(crate) String);

/// Why a plugin could not be loaded. Non-fatal: the app shows it and carries on.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum LoadError {
    #[error("{file} cannot be read: {message}")]
    Io { file: String, message: String },
    #[error("invalid plugin manifest: {0}")]
    Manifest(#[from] ManifestError),
    #[error("the plugin component cannot be compiled: {0}")]
    Compile(String),
    #[error("the plugin imports {0:?}, which this version of Rohditor does not provide")]
    UnsupportedImport(String),
    #[error("the plugin component does not match its declared API version: {0}")]
    Incompatible(String),
}

/// Something a plugin did wrong. The plugin is disabled for the rest of the session.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum PluginFault {
    #[error("the plugin crashed: {0}")]
    Trap(String),
    #[error("the plugin took longer than {0:?} for one call")]
    TimedOut(Duration),
    #[error("the plugin needed more than {0} bytes of memory")]
    OutOfMemory(usize),
    #[error("the plugin reported an error: {0}")]
    Reported(String),
    #[error("the plugin returned {actual} samples for a tile that needs {expected}")]
    WrongLength { expected: usize, actual: usize },
    #[error("the plugin returned a NaN or infinite sample")]
    NonFinite,
}

/// Why a run produced no frame.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum RunError {
    /// The user cancelled. The plugin stays enabled.
    #[error("the run was cancelled")]
    Cancelled,
    /// The plugin faulted during this run and is now disabled for the session.
    #[error("{0}")]
    Fault(PluginFault),
    /// The plugin faulted in an earlier run and is disabled for the session.
    #[error("the plugin is disabled for this session: {0}")]
    Disabled(PluginFault),
    #[error("the plugin has no contribution {0:?}")]
    UnknownContribution(String),
    #[error(transparent)]
    Params(#[from] ParamError),
    /// An export format or a command declined this photo. The plugin stays enabled.
    #[error("the plugin declined this photo: {0}")]
    Refused(String),
    /// The frame cannot be processed (wrong color space, sample depth or layout, or too large).
    #[error("invalid frame: {0}")]
    Frame(String),
}
