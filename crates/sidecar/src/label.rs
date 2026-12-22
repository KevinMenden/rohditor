//! Names the user gives to things.

use thiserror::Error;

const MAX_NAME_CHARS: usize = 64;

/// Why a name cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the name is not usable: {0}")]
pub struct InvalidName(pub &'static str);

/// The trimmed name, if it can be shown in a list.
///
/// # Errors
///
/// Returns [`InvalidName`] when it is empty, too long or has control characters.
pub fn checked_label(name: &str) -> Result<&str, InvalidName> {
    let name = name.trim();
    if name.is_empty() {
        return Err(InvalidName("it is empty"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(InvalidName("it is longer than 64 characters"));
    }
    if name.chars().any(char::is_control) {
        return Err(InvalidName("it contains a control character"));
    }
    Ok(name)
}
