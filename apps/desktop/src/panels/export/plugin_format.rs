//! The formats that installed plugins add to the export dialog, and the controls they declare.
//! A plugin only describes its controls; the dialog draws them with its own widgets.

use std::collections::BTreeMap;

use gpui::{App, AppContext, Context, Div, Entity, div, prelude::*};
use rohditor_core::{OutputBitDepth, PluginFormat, PluginSet};
use rohditor_edit::PluginParamValue;
use rohditor_engine::export_options::{ExportKind, ExportOptions};
use rohditor_plugin::{ExportContribution, ParamKind, ParamSpec, SliderSpec};

use super::{ExportDialog, number_field, row};
use crate::ui::choice::choice;
use crate::ui::text_input::{Changed, TextInput};
use crate::ui::toggle::switch;

const DEPTHS: [(OutputBitDepth, &str); 2] = [
    (OutputBitDepth::Eight, "8-bit"),
    (OutputBitDepth::Sixteen, "16-bit"),
];

/// One export format of an enabled plugin.
pub struct OfferedFormat {
    plugin_id: String,
    export: ExportContribution,
    /// The format's label, with the plugin named when another format has the same one.
    name: String,
}

/// The formats the enabled plugins offer, and the typed numbers of the chosen one.
pub struct PluginFormats {
    offered: Vec<OfferedFormat>,
    /// A field for each slider of the chosen format, by parameter id.
    numbers: BTreeMap<String, Entity<TextInput>>,
}

impl PluginFormats {
    /// The formats of `plugins`, shown beside the formats named `built_in`.
    pub(super) fn new<const N: usize>(plugins: &PluginSet, built_in: [&str; N]) -> Self {
        let labels: Vec<&str> = (built_in.into_iter())
            .chain(plugins.export_formats().map(|(_, export)| &*export.label))
            .collect();
        let offered = plugins
            .export_formats()
            .map(|(plugin_id, export)| OfferedFormat {
                plugin_id: plugin_id.to_owned(),
                export: export.clone(),
                name: distinct_name(plugin_id, export, &labels),
            })
            .collect();
        Self {
            offered,
            numbers: BTreeMap::new(),
        }
    }

    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.offered.iter().map(|offer| offer.name.as_str())
    }

    /// Where `format` is in the list.
    pub(super) fn position(&self, format: &PluginFormat) -> Option<usize> {
        self.offered
            .iter()
            .position(|offer| format.is_for(&offer.plugin_id, &offer.export))
    }

    /// The offered format at `index` with its declared defaults.
    pub(super) fn default_format(&self, index: usize) -> Option<PluginFormat> {
        let offer = self.offered.get(index)?;
        Some(PluginFormat::new(&offer.plugin_id, &offer.export))
    }

    fn export(&self, format: &PluginFormat) -> Option<&ExportContribution> {
        self.position(format)
            .map(|index| &self.offered[index].export)
    }

    /// Fill in the numbers of a plugin format in `options`, or say what is wrong with one.
    pub(super) fn read_into(&self, options: &mut ExportOptions, cx: &App) -> Result<(), String> {
        let ExportKind::Plugin(format) = &mut options.kind else {
            return Ok(());
        };
        let Some(export) = self.export(format) else {
            return Ok(());
        };
        for spec in &export.params {
            if let (ParamKind::Slider(slider), Some(field)) =
                (&spec.kind, self.numbers.get(&spec.id))
            {
                let number = parse_number(&spec.label, field.read(cx).text(), slider)?;
                (format.params).insert(spec.id.clone(), PluginParamValue::Number(number));
            }
        }
        Ok(())
    }
}

/// The label of `export`, followed by its plugin and id if it is not the only one in `labels`.
fn distinct_name(plugin_id: &str, export: &ExportContribution, labels: &[&str]) -> String {
    let label = &export.label;
    if labels.iter().filter(|other| *other == label).count() > 1 {
        format!("{label} ({plugin_id}:{})", export.id)
    } else {
        label.clone()
    }
}

/// The number in `text`, or what is wrong with it.
fn parse_number(label: &str, text: &str, slider: &SliderSpec) -> Result<f32, String> {
    (text.trim().parse::<f32>().ok())
        .filter(|number| (slider.min..=slider.max).contains(number))
        .ok_or_else(|| {
            format!(
                "{label} must be a number from {} to {}.",
                slider.min, slider.max
            )
        })
}

impl ExportDialog {
    /// Show the numbers of the chosen plugin format, as after another format was chosen.
    pub(super) fn show_plugin_numbers(&mut self, cx: &mut Context<Self>) {
        self.plugin_formats.numbers.clear();
        let ExportKind::Plugin(format) = &self.options.kind else {
            return;
        };
        let Some(export) = self.plugin_formats.export(format) else {
            return;
        };
        let numbers = (export.params.iter())
            .filter_map(|spec| {
                let ParamKind::Slider(slider) = &spec.kind else {
                    return None;
                };
                let value = match format.params.get(&spec.id) {
                    Some(PluginParamValue::Number(number)) => *number,
                    _ => slider.default,
                };
                let label = spec.label.clone();
                let field =
                    cx.new(|cx| TextInput::new(label.clone(), label, value.to_string(), cx));
                cx.subscribe(&field, |this, _, _: &Changed, cx| {
                    this.error = None;
                    cx.notify();
                })
                .detach();
                Some((spec.id.clone(), field))
            })
            .collect();
        self.plugin_formats.numbers = numbers;
    }

    /// Change the chosen plugin format and redraw.
    fn change_plugin_format(
        &mut self,
        change: impl FnOnce(&mut PluginFormat),
        cx: &mut Context<Self>,
    ) {
        if let ExportKind::Plugin(format) = &mut self.options.kind {
            change(format);
        }
        self.error = None;
        cx.notify();
    }

    /// The controls of the plugin format `format`: its bit depth, when there is a choice, and
    /// those its manifest declares.
    pub(super) fn plugin_detail(&self, format: &PluginFormat, cx: &mut Context<Self>) -> Div {
        let rows = div().flex().flex_col().gap_2();
        let Some(export) = self.plugin_formats.export(format) else {
            return rows;
        };
        let depth = (export.bit_depths.len() > 1).then(|| {
            let dialog = cx.entity();
            row(
                "Bit depth",
                choice(
                    "depth",
                    "Bit depth",
                    &DEPTHS,
                    format.bit_depth,
                    move |depth, _, cx| {
                        dialog.update(cx, |dialog, cx| {
                            dialog.change_plugin_format(|format| format.bit_depth = depth, cx);
                        });
                    },
                ),
            )
        });
        rows.children(depth).children(
            export
                .params
                .iter()
                .map(|spec| self.plugin_control(format, spec, cx))
                .collect::<Vec<_>>(),
        )
    }

    fn plugin_control(
        &self,
        format: &PluginFormat,
        spec: &ParamSpec,
        cx: &mut Context<Self>,
    ) -> Div {
        let value = format.params.get(&spec.id).copied();
        let id = format!("plugin-{}", spec.id);
        let dialog = cx.entity();
        let param = spec.id.clone();
        let set = move |value: PluginParamValue, cx: &mut App| {
            dialog.update(cx, |dialog, cx| {
                dialog.change_plugin_format(
                    |format| {
                        format.params.insert(param.clone(), value);
                    },
                    cx,
                );
            });
        };
        let control = match &spec.kind {
            ParamKind::Slider(_) => {
                div().children(self.plugin_formats.numbers.get(&spec.id).map(number_field))
            }
            ParamKind::Toggle(toggle) => {
                let on = match value {
                    Some(PluginParamValue::Toggle(on)) => on,
                    _ => toggle.default,
                };
                div().child(switch(id, spec.label.clone(), on, move |_, cx| {
                    set(PluginParamValue::Toggle(!on), cx);
                }))
            }
            ParamKind::Choice(options) => {
                let current = match value {
                    Some(PluginParamValue::Choice(index)) => index,
                    _ => options.default,
                };
                let names: Vec<(u32, &String)> = (0..).zip(&options.options).collect();
                div().child(choice(
                    id,
                    spec.label.clone(),
                    &names,
                    current,
                    move |index, _, cx| set(PluginParamValue::Choice(index), cx),
                ))
            }
        };
        row(spec.label.clone(), control)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_with_the_same_label_name_their_plugin() {
        let export = ExportContribution {
            id: "webp".to_owned(),
            label: "WebP".to_owned(),
            extensions: vec!["webp".to_owned()],
            bit_depths: Vec::new(),
            params: Vec::new(),
        };
        assert_eq!(distinct_name("a.plugin", &export, &["PNG", "WebP"]), "WebP");
        assert_eq!(
            distinct_name("a.plugin", &export, &["PNG", "WebP", "WebP"]),
            "WebP (a.plugin:webp)"
        );
    }

    #[test]
    fn a_typed_number_must_be_in_the_declared_range() {
        let slider = SliderSpec {
            min: 0.5,
            max: 10.0,
            step: 0.5,
            default: 2.0,
        };
        assert_eq!(parse_number("Level", " 2.5 ", &slider), Ok(2.5));
        for text in ["", "0", "11", "NaN", "inf", "high"] {
            assert_eq!(
                parse_number("Level", text, &slider),
                Err("Level must be a number from 0.5 to 10.".to_owned())
            );
        }
    }
}
