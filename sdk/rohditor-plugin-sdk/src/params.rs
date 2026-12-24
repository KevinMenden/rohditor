//! Typed lookup of a contribution's parameters by id.

use crate::{Param, ParamValue};

/// The parameters the host passes with a call: every parameter the manifest declares for the
/// contribution, with the value the user chose or the declared default, already checked against the
/// declared bounds.
///
/// The lookups return an error when the id is missing or has another kind, which means the code and
/// the manifest disagree. The host treats it as a plugin fault for an adjustment, and as a
/// declined photo for an export format.
#[derive(Clone, Copy, Debug)]
pub struct Params<'a> {
    params: &'a [Param],
}

impl<'a> Params<'a> {
    pub fn new(params: &'a [Param]) -> Self {
        Self { params }
    }

    /// Every parameter, in manifest order.
    pub fn all(&self) -> &'a [Param] {
        self.params
    }

    /// The value of the parameter `id`, of any kind.
    pub fn get(&self, id: &str) -> Option<&'a ParamValue> {
        self.params
            .iter()
            .find(|param| param.id == id)
            .map(|param| &param.value)
    }

    /// The value of the slider `id`.
    pub fn number(&self, id: &str) -> Result<f32, String> {
        match self.get(id) {
            Some(ParamValue::Number(value)) => Ok(*value),
            other => Err(mismatch(id, "slider", other)),
        }
    }

    /// The state of the toggle `id`.
    pub fn toggle(&self, id: &str) -> Result<bool, String> {
        match self.get(id) {
            Some(ParamValue::Toggle(value)) => Ok(*value),
            other => Err(mismatch(id, "toggle", other)),
        }
    }

    /// The zero-based option index of the choice `id`.
    pub fn choice(&self, id: &str) -> Result<u32, String> {
        match self.get(id) {
            Some(ParamValue::Choice(value)) => Ok(*value),
            other => Err(mismatch(id, "choice", other)),
        }
    }
}

fn mismatch(id: &str, expected: &str, found: Option<&ParamValue>) -> String {
    match found {
        None => format!("parameter {id:?} is missing; is it declared in rohditor-plugin.toml?"),
        Some(_) => format!("parameter {id:?} is not a {expected}"),
    }
}
