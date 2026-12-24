//! Parameter values passed to a contribution, checked against its declared controls.

use std::collections::BTreeMap;

use thiserror::Error;

use crate::manifest::{ParamKind, ParamSpec};

/// A value for one declared control.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParamValue {
    /// A slider value.
    Number(f32),
    /// A toggle state.
    Toggle(bool),
    /// A zero-based index into a choice's options.
    Choice(u32),
}

/// Why a parameter value was refused. This is the caller's mistake, never the plugin's, so it
/// does not disable the plugin.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum ParamError {
    #[error("{contribution:?} has no parameter {id:?}")]
    Unknown { contribution: String, id: String },
    #[error("parameter {id:?} has the wrong kind of value")]
    WrongKind { id: String },
    #[error("parameter {id:?} is outside its declared range")]
    OutOfRange { id: String },
}

/// Every parameter in `specs`, the controls `contribution` declares, in manifest order, with the value from `values`
/// or the declared default. Unknown ids, wrong kinds, non-finite numbers and values outside
/// the declared bounds are refused.
pub fn resolve_params(
    contribution: &str,
    specs: &[ParamSpec],
    values: &BTreeMap<String, ParamValue>,
) -> Result<Vec<(String, ParamValue)>, ParamError> {
    if let Some(id) = values
        .keys()
        .find(|id| !specs.iter().any(|spec| spec.id == **id))
    {
        return Err(ParamError::Unknown {
            contribution: contribution.to_owned(),
            id: id.clone(),
        });
    }
    specs
        .iter()
        .map(|spec| {
            let id = || spec.id.clone();
            let value = values.get(&spec.id).copied();
            let value = match (&spec.kind, value) {
                (ParamKind::Slider(slider), None) => ParamValue::Number(slider.default),
                (ParamKind::Slider(slider), Some(ParamValue::Number(number))) => {
                    if !number.is_finite() || number < slider.min || number > slider.max {
                        return Err(ParamError::OutOfRange { id: id() });
                    }
                    ParamValue::Number(number)
                }
                (ParamKind::Toggle(toggle), None) => ParamValue::Toggle(toggle.default),
                (ParamKind::Toggle(_), Some(value @ ParamValue::Toggle(_))) => value,
                (ParamKind::Choice(choice), None) => ParamValue::Choice(choice.default),
                (ParamKind::Choice(choice), Some(ParamValue::Choice(index))) => {
                    if index as usize >= choice.options.len() {
                        return Err(ParamError::OutOfRange { id: id() });
                    }
                    ParamValue::Choice(index)
                }
                _ => return Err(ParamError::WrongKind { id: id() }),
            };
            Ok((spec.id.clone(), value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{AdjustmentContribution, Manifest};

    fn adjustment() -> AdjustmentContribution {
        let manifest = Manifest::parse(
            r#"
id = "p"
name = "P"
version = "1"
api_version = "0.1"

[[adjustment]]
id = "a"
label = "A"
stage = "rendered"

[[adjustment.param]]
id = "gain"
label = "Gain"
kind = "slider"
min = 0.0
max = 4.0
step = 0.1
default = 1.0

[[adjustment.param]]
id = "on"
label = "On"
kind = "toggle"
default = true

[[adjustment.param]]
id = "mode"
label = "Mode"
kind = "choice"
options = ["x", "y", "z"]
"#,
        )
        .unwrap();
        manifest.adjustments[0].clone()
    }

    fn values(entries: &[(&str, ParamValue)]) -> BTreeMap<String, ParamValue> {
        entries
            .iter()
            .map(|(id, value)| ((*id).to_owned(), *value))
            .collect()
    }

    fn resolve(
        adjustment: &AdjustmentContribution,
        values: &BTreeMap<String, ParamValue>,
    ) -> Result<Vec<(String, ParamValue)>, ParamError> {
        resolve_params(&adjustment.id, &adjustment.params, values)
    }

    #[test]
    fn fills_defaults_in_manifest_order() {
        let resolved = resolve(&adjustment(), &values(&[("mode", ParamValue::Choice(2))])).unwrap();
        assert_eq!(
            resolved,
            [
                ("gain".to_owned(), ParamValue::Number(1.0)),
                ("on".to_owned(), ParamValue::Toggle(true)),
                ("mode".to_owned(), ParamValue::Choice(2)),
            ]
        );
    }

    #[test]
    fn refuses_unknown_mismatched_and_out_of_range_values() {
        let adjustment = adjustment();
        let refused =
            |entries: &[(&str, ParamValue)]| resolve(&adjustment, &values(entries)).unwrap_err();
        assert!(matches!(
            refused(&[("other", ParamValue::Toggle(true))]),
            ParamError::Unknown { .. }
        ));
        assert!(matches!(
            refused(&[("gain", ParamValue::Toggle(true))]),
            ParamError::WrongKind { .. }
        ));
        for gain in [-0.1, 4.1, f32::NAN, f32::INFINITY] {
            assert!(matches!(
                refused(&[("gain", ParamValue::Number(gain))]),
                ParamError::OutOfRange { .. }
            ));
        }
        assert!(matches!(
            refused(&[("mode", ParamValue::Choice(3))]),
            ParamError::OutOfRange { .. }
        ));
    }
}
