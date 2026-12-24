//! Declared controls of a contribution (`[[adjustment.param]]`, `[[export.param]]`): sliders, toggles and choices.
//!
//! The host draws these with its own widgets; plugins never ship UI code.

use serde::Deserialize;

use super::{ManifestError, check_id, check_label, invalid};

/// One declared control, in manifest order.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamSpec {
    pub id: String,
    pub label: String,
    pub kind: ParamKind,
}

/// What kind of control a parameter is, with its bounds and default.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamKind {
    Slider(SliderSpec),
    Toggle(ToggleSpec),
    Choice(ChoiceSpec),
}

/// A continuous value in `min..=max`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SliderSpec {
    pub min: f32,
    pub max: f32,
    /// Increment of the control; positive and at most `max - min`.
    pub step: f32,
    pub default: f32,
}

/// An on/off switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToggleSpec {
    pub default: bool,
}

/// One of a fixed list of options, passed to the plugin as a zero-based index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceSpec {
    pub options: Vec<String>,
    pub default: u32,
}

/// Every key any kind of control may have; `validate` rejects the ones that do not belong to
/// the declared `kind`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawParam {
    id: String,
    label: String,
    kind: String,
    min: Option<f32>,
    max: Option<f32>,
    step: Option<f32>,
    default: Option<toml::Value>,
    options: Option<Vec<String>>,
}

impl RawParam {
    pub(super) fn validate(self, field: &str) -> Result<ParamSpec, ManifestError> {
        let at = |name: &str| format!("{field}.{name}");
        check_id(&at("id"), &self.id)?;
        check_label(&at("label"), &self.label)?;
        let kind = match self.kind.as_str() {
            "slider" => {
                self.reject_options(&at("options"))?;
                ParamKind::Slider(self.slider(field)?)
            }
            "toggle" => {
                self.reject_range(field)?;
                self.reject_options(&at("options"))?;
                let default = match self.default {
                    None => false,
                    Some(toml::Value::Boolean(value)) => value,
                    Some(_) => return Err(invalid(at("default"), "must be true or false")),
                };
                ParamKind::Toggle(ToggleSpec { default })
            }
            "choice" => {
                self.reject_range(field)?;
                ParamKind::Choice(self.choice(field)?)
            }
            other => {
                return Err(invalid(
                    at("kind"),
                    format!(
                        "unknown kind {other:?} (expected \"slider\", \"toggle\" or \"choice\")"
                    ),
                ));
            }
        };
        Ok(ParamSpec {
            id: self.id,
            label: self.label,
            kind,
        })
    }

    fn slider(&self, field: &str) -> Result<SliderSpec, ManifestError> {
        let at = |name: &str| format!("{field}.{name}");
        let finite = |name: &str, value: Option<f32>| match value {
            Some(value) if value.is_finite() => Ok(value),
            Some(_) => Err(invalid(at(name), "must be finite")),
            None => Err(invalid(at(name), "is required for a slider")),
        };
        let min = finite("min", self.min)?;
        let max = finite("max", self.max)?;
        if min >= max {
            return Err(invalid(at("max"), "must be greater than min"));
        }
        let step = finite("step", self.step)?;
        if step <= 0.0 || step > max - min {
            return Err(invalid(
                at("step"),
                "must be positive and at most max - min",
            ));
        }
        let default = match &self.default {
            Some(toml::Value::Float(value)) => *value as f32,
            Some(toml::Value::Integer(value)) => *value as f32,
            Some(_) => return Err(invalid(at("default"), "must be a number")),
            None => return Err(invalid(at("default"), "is required for a slider")),
        };
        if !default.is_finite() || default < min || default > max {
            return Err(invalid(at("default"), "must lie within min..=max"));
        }
        Ok(SliderSpec {
            min,
            max,
            step,
            default,
        })
    }

    fn choice(&self, field: &str) -> Result<ChoiceSpec, ManifestError> {
        let at = |name: &str| format!("{field}.{name}");
        let options = self.options.clone().unwrap_or_default();
        if options.is_empty() {
            return Err(invalid(at("options"), "a choice needs at least one option"));
        }
        for (index, option) in options.iter().enumerate() {
            check_label(&format!("{field}.options[{index}]"), option)?;
        }
        let default = match &self.default {
            None => 0,
            Some(toml::Value::Integer(value)) => u32::try_from(*value)
                .ok()
                .filter(|&index| (index as usize) < options.len())
                .ok_or_else(|| invalid(at("default"), "must be an index into options"))?,
            Some(_) => return Err(invalid(at("default"), "must be an index into options")),
        };
        Ok(ChoiceSpec { options, default })
    }

    fn reject_range(&self, field: &str) -> Result<(), ManifestError> {
        for (name, value) in [("min", self.min), ("max", self.max), ("step", self.step)] {
            if value.is_some() {
                return Err(invalid(
                    format!("{field}.{name}"),
                    "only sliders have min, max and step",
                ));
            }
        }
        Ok(())
    }

    fn reject_options(&self, field: &str) -> Result<(), ManifestError> {
        if self.options.is_some() {
            return Err(invalid(field, "only choices have options"));
        }
        Ok(())
    }
}
