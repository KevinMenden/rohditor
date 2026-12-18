//! The installed-plugins list inside the Settings dialog: one card per folder of the plugins
//! folder with the plugin's name, version, contributions, capabilities and status, a switch to
//! turn it on or off, and why it cannot be used when it cannot.

use gpui::{Entity, Hsla, IntoElement, SharedString, div, prelude::*};
use rohditor_engine::plugins::{InstalledPlugin, PluginRegistry, PluginStatus};

use crate::session::Session;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::test_id::TestId as _;
use crate::ui::toggle::switch;

/// Note under the `Plugins` description: where plugins are installed.
pub(super) fn summary_note(plugins: &PluginRegistry) -> SharedString {
    match plugins.dir() {
        Some(dir) => format!("Plugins folder: {}", dir.display()).into(),
        None => "Plugins are unavailable: Rohditor has no data folder.".into(),
    }
}

/// A card for each installed plugin, or `None` when there are none.
pub(super) fn plugins_list(
    session_entity: &Entity<Session>,
    session: &Session,
) -> Option<gpui::AnyElement> {
    let plugins = session.plugins().plugins();
    if plugins.is_empty() {
        return None;
    }
    let cards = plugins
        .iter()
        .map(|plugin| plugin_card(session_entity, plugin));
    Some(
        div()
            .test_id("plugins-list")
            .flex()
            .flex_col()
            .gap_1p5()
            .pt_2()
            .children(cards)
            .into_any_element(),
    )
}

pub(super) fn plugin_card(
    session_entity: &Entity<Session>,
    plugin: &InstalledPlugin,
) -> gpui::AnyElement {
    let theme = theme();
    let status = plugin.status();
    let (status_text, status_color) = status_label(&status);
    let manifest = plugin.manifest();

    let mut title = div()
        .flex()
        .flex_1()
        .min_w_0()
        .flex_wrap()
        .items_baseline()
        .gap_x_2()
        .gap_y_0p5()
        .child(
            div()
                .text_color(theme.text)
                .child(manifest.map_or_else(|| plugin.id.clone(), |m| m.name.clone())),
        );
    // Without a manifest the id is already the title.
    if let Some(manifest) = manifest {
        title = title
            .child(
                div()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.muted)
                    .child(format!("v{}", manifest.version)),
            )
            .child(
                div()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.faint)
                    .child(plugin.id.clone()),
            );
    }

    let id = plugin.id.clone();
    let enabled = plugin.is_enabled();
    let session = session_entity.clone();
    let actions = div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .child(
            div()
                .test_id(format!("plugin-status:{}", plugin.id))
                .text_size(SMALL_FONT_SIZE)
                .text_color(status_color)
                .child(status_text),
        )
        .child(switch(
            format!("plugin-enabled:{}", plugin.id),
            format!("Enable {}", plugin.id),
            enabled,
            move |_, cx| {
                session.update(cx, |session, cx| {
                    session.set_plugin_enabled(&id, !enabled, cx);
                });
            },
        ));

    let mut card = div()
        .test_id(format!("plugin-card:{}", plugin.id))
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded(RADIUS)
        .border_1()
        .border_color(match status {
            PluginStatus::Enabled => theme.accent,
            PluginStatus::Disabled => theme.border,
            PluginStatus::LoadError(_) | PluginStatus::RuntimeDisabled(_) => theme.warning,
        })
        .bg(theme.editor)
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap_2()
                .child(title)
                .child(actions),
        );
    if let Some(manifest) = manifest {
        let adjustments: Vec<&str> = manifest
            .adjustments
            .iter()
            .map(|adjustment| adjustment.label.as_str())
            .collect();
        let capabilities: Vec<&str> = manifest
            .capabilities
            .iter()
            .map(|capability| capability.stable_name())
            .collect();
        let capabilities = if capabilities.is_empty() {
            "none".to_owned()
        } else {
            capabilities.join(", ")
        };
        let mut contributions = Vec::new();
        if !adjustments.is_empty() {
            contributions.push(format!("Adjustments: {}", adjustments.join(", ")));
        }
        if !manifest.models.is_empty() {
            let models: Vec<_> = manifest
                .models
                .iter()
                .map(|model| model.id.as_str())
                .collect();
            contributions.push(format!("Model packs: {}", models.join(", ")));
        }
        if !manifest.presets.is_empty() {
            let packs: Vec<_> = manifest
                .presets
                .iter()
                .map(|pack| pack.id.as_str())
                .collect();
            contributions.push(format!("Preset packs: {}", packs.join(", ")));
        }
        card = card.child(
            div()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.muted)
                .child(contributions.join(" · ")),
        );
        card = card.child(
            div()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.faint)
                .child(format!(
                    "Capabilities: {capabilities} · API {}",
                    manifest.api_version
                )),
        );
    }
    if let PluginStatus::LoadError(reason) | PluginStatus::RuntimeDisabled(reason) = &status {
        card = card.child(
            div()
                .test_id(format!("plugin-error:{}", plugin.id))
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.warning)
                .child(reason.clone()),
        );
    }
    card.into_any_element()
}

fn status_label(status: &PluginStatus) -> (&'static str, Hsla) {
    let theme = theme();
    match status {
        PluginStatus::Enabled => ("Enabled", theme.success),
        PluginStatus::Disabled => ("Disabled", theme.muted),
        PluginStatus::LoadError(_) => ("Cannot load", theme.warning),
        PluginStatus::RuntimeDisabled(_) => ("Off until restart", theme.warning),
    }
}
