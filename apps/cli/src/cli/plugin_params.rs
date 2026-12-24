//! Values for the controls a plugin declares, as typed for `develop --plugin` and
//! `export --format-option`.

use anyhow::{Context, Result, anyhow};
use rohditor_edit::PluginParamValue;
use rohditor_plugin::{ParamKind, ParamSpec};

/// Read `text` as a value of the control `id` among the `params` of the contribution `owner`.
pub(super) fn param_value(
    owner: &str,
    params: &[ParamSpec],
    id: &str,
    text: &str,
) -> Result<PluginParamValue> {
    let spec = params.iter().find(|spec| spec.id == id).with_context(|| {
        let known = id_list(params.iter().map(|param| &param.id));
        format!("{owner} has no control {id:?}; it has {known}")
    })?;
    match &spec.kind {
        ParamKind::Slider(slider) => text
            .parse()
            .ok()
            .filter(|number| (slider.min..=slider.max).contains(number))
            .map(PluginParamValue::Number)
            .with_context(|| {
                let (min, max) = (slider.min, slider.max);
                format!("{id} must be a number from {min} to {max}, not {text:?}")
            }),
        ParamKind::Toggle(_) => text
            .parse()
            .map(PluginParamValue::Toggle)
            .map_err(|_| anyhow!("{id} must be true or false, not {text:?}")),
        ParamKind::Choice(choice) => choice
            .options
            .iter()
            .position(|option| option.eq_ignore_ascii_case(text))
            .or_else(|| text.parse().ok())
            .filter(|&index| index < choice.options.len())
            .and_then(|index| u32::try_from(index).ok())
            .map(PluginParamValue::Choice)
            .with_context(|| {
                let options = choice.options.join(", ");
                format!("{id} must be one of {options}, not {text:?}")
            }),
    }
}

pub(super) fn id_list<'a>(ids: impl Iterator<Item = &'a String>) -> String {
    ids.map(String::as_str).collect::<Vec<_>>().join(", ")
}
