//! Plugin management inside Settings: local install/update/remove, capability consent, status,
//! and enable/disable controls. Confirmation stays inline so it never replaces the Settings dialog.

use gpui::{Entity, Hsla, IntoElement, SharedString, div, prelude::*};
use rohditor_engine::plugins::{InstalledPlugin, PluginStatus, StagedPlugin};

use crate::session::Session;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::{button, small_button};
use crate::ui::test_id::TestId as _;
use crate::ui::toggle::switch;

/// Install button for the Plugins row; hidden while another operation or review is active.
pub(super) fn install_button(session: &Entity<Session>, active: bool) -> gpui::AnyElement {
    if active {
        return div().into_any_element();
    }
    let session = session.clone();
    button("install-plugin", "Install…", move |_, _, cx| {
        session.update(cx, |session, cx| session.prompt_plugin(None, cx));
    })
    .into_any_element()
}

/// Progress or the install location under the Plugins description.
pub(super) fn summary_note(session: &Session) -> SharedString {
    if let Some(label) = session.plugin_operation_label() {
        return match session.plugin_operation_id() {
            Some(id) => format!("{label} {id}"),
            None => label.to_owned(),
        }
        .into();
    }
    if session.plugin_review().is_some() {
        return "Review the candidate below.".into();
    }
    match session.plugins().dir() {
        Some(dir) => format!("Plugins folder: {}", dir.display()).into(),
        None => "Plugins are unavailable: Rohditor has no data folder.".into(),
    }
}

/// The candidate review, when present, and one card per installed plugin.
pub(super) fn plugins_list(
    session_entity: &Entity<Session>,
    session: &Session,
) -> Option<gpui::AnyElement> {
    let mut cards: Vec<gpui::AnyElement> = Vec::new();
    if let Some(staged) = session.plugin_review() {
        cards.push(review_card(session_entity, staged));
    }
    cards.extend(
        session
            .plugins()
            .plugins()
            .iter()
            .map(|plugin| plugin_card(session_entity, session, plugin, true)),
    );
    (!cards.is_empty()).then(|| {
        div()
            .test_id("plugins-list")
            .flex()
            .flex_col()
            .gap_1p5()
            .pt_2()
            .children(cards)
            .into_any_element()
    })
}

fn review_card(session_entity: &Entity<Session>, staged: &StagedPlugin) -> gpui::AnyElement {
    let theme = theme();
    let manifest = staged.manifest();
    let updating = staged.is_update();
    let added = staged.added_capabilities();
    let version = match staged.previous_version() {
        Some(previous) => format!("{previous} → {}", manifest.version),
        None => manifest.version.clone(),
    };
    let capability_rows: Vec<gpui::AnyElement> = manifest
        .capabilities
        .iter()
        .map(|capability| {
            let new = if added.contains(capability) {
                " (new)"
            } else {
                ""
            };
            div()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.text)
                .child(format!("{}{new}", capability.description()))
                .into_any_element()
        })
        .collect();
    let accept_label = if updating {
        "Accept Update"
    } else {
        "Accept & Install"
    };
    let accept_session = session_entity.clone();
    let cancel_session = session_entity.clone();

    div()
        .test_id("plugin-review")
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(RADIUS)
        .border_1()
        .border_color(theme.accent)
        .bg(theme.editor)
        .child(div().text_color(theme.text).child(if updating {
            "Update plugin"
        } else {
            "Install plugin"
        }))
        .child(
            div()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.muted)
                .child(format!(
                    "{} · {} · v{}",
                    manifest.name, manifest.id, version
                )),
        )
        .child(
            div()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.muted)
                .child("Review the declared capabilities before continuing."),
        )
        .children(capability_rows)
        .when(manifest.capabilities.is_empty(), |card| {
            card.child(
                div()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.muted)
                    .child("No additional capabilities."),
            )
        })
        .when(staged.warning().is_some(), |card| {
            card.child(
                div()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.warning)
                    .child(staged.warning().unwrap_or_default().to_owned()),
            )
        })
        .child(
            div()
                .flex()
                .gap_2()
                .child(button("plugin-accept", accept_label, move |_, _, cx| {
                    accept_session.update(cx, |session, cx| session.accept_staged_plugin(cx));
                }))
                .child(button("plugin-cancel", "Cancel", move |_, _, cx| {
                    cancel_session.update(cx, |session, cx| {
                        session.cancel_plugin_operation(cx);
                    });
                })),
        )
        .into_any_element()
}

pub(super) fn plugin_card(
    session_entity: &Entity<Session>,
    session: &Session,
    plugin: &InstalledPlugin,
    manage: bool,
) -> gpui::AnyElement {
    let theme = theme();
    let status = plugin.status();
    let (status_text, status_color) = status_label(&status);
    let manifest = plugin.manifest();
    let busy = session.plugin_operation_active();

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

    let mut actions = div().flex().flex_none().items_center().gap_2().child(
        div()
            .test_id(format!("plugin-status:{}", plugin.id))
            .text_size(SMALL_FONT_SIZE)
            .text_color(status_color)
            .child(status_text),
    );
    if !busy {
        let id = plugin.id.clone();
        let enabled = plugin.is_enabled();
        let switch_session = session_entity.clone();
        actions = actions.child(switch(
            format!("plugin-enabled:{}", plugin.id),
            format!("Enable {}", plugin.id),
            enabled,
            move |_, cx| {
                switch_session.update(cx, |session, cx| {
                    session.set_plugin_enabled(&id, !enabled, cx);
                });
            },
        ));
    }
    if manage && !busy {
        let id = plugin.id.clone();
        let update_session = session_entity.clone();
        actions = actions.child(small_button(
            format!("update-plugin:{id}"),
            "Update…",
            move |_, _, cx| {
                update_session.update(cx, |session, cx| {
                    session.prompt_plugin(Some(id.clone()), cx);
                });
            },
        ));

        let id = plugin.id.clone();
        let confirming = session.plugin_remove_confirmation() == Some(id.as_str());
        let remove_session = session_entity.clone();
        actions = actions.child(small_button(
            format!("remove-plugin:{id}"),
            if confirming { "Remove?" } else { "Remove" },
            move |_, _, cx| {
                remove_session.update(cx, |session, cx| {
                    if confirming {
                        session.remove_plugin(id.clone(), cx);
                    } else {
                        session.confirm_plugin_remove(&id, cx);
                    }
                });
            },
        ));
    }

    let mut card = div()
        .test_id(format!("plugin-card:{}", plugin.id))
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded(RADIUS)
        .border_1()
        .border_color(match &status {
            PluginStatus::Enabled => theme.accent,
            PluginStatus::Disabled => theme.border,
            PluginStatus::ConsentRequired(_)
            | PluginStatus::LoadError(_)
            | PluginStatus::RuntimeDisabled(_) => theme.warning,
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
        if !manifest.exports.is_empty() {
            let formats: Vec<_> = (manifest.exports.iter())
                .map(|export| export.label.as_str())
                .collect();
            contributions.push(format!("Export formats: {}", formats.join(", ")));
        }
        if !manifest.commands.is_empty() {
            let commands: Vec<_> = (manifest.commands.iter())
                .map(|command| command.label.as_str())
                .collect();
            contributions.push(format!("Commands: {}", commands.join(", ")));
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
    if let PluginStatus::ConsentRequired(reason)
    | PluginStatus::LoadError(reason)
    | PluginStatus::RuntimeDisabled(reason) = &status
    {
        card = card.child(
            div()
                .test_id(format!("plugin-error:{}", plugin.id))
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.warning)
                .child(reason.clone()),
        );
    }
    if manage && matches!(status, PluginStatus::ConsentRequired(_)) && !busy {
        let id = plugin.id.clone();
        let confirming = session.plugin_capability_confirmation() == Some(id.as_str());
        let accept_session = session_entity.clone();
        card = card.child(small_button(
            format!("accept-capabilities:{id}"),
            if confirming {
                "Accept?"
            } else {
                "Accept capabilities"
            },
            move |_, _, cx| {
                accept_session.update(cx, |session, cx| {
                    if confirming {
                        session.accept_plugin_capabilities(&id, cx);
                    } else {
                        session.confirm_plugin_capabilities(&id, cx);
                    }
                });
            },
        ));
    }
    if manage
        && session.plugin_operation_id() == Some(plugin.id.as_str())
        && let Some(label) = session.plugin_operation_label()
    {
        card = card.child(
            div()
                .test_id(format!("plugin-progress:{}", plugin.id))
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.muted)
                .child(label),
        );
    }
    card.into_any_element()
}

fn status_label(status: &PluginStatus) -> (&'static str, Hsla) {
    let theme = theme();
    match status {
        PluginStatus::Enabled => ("Enabled", theme.success),
        PluginStatus::Disabled => ("Disabled", theme.muted),
        PluginStatus::ConsentRequired(_) => ("Approval required", theme.warning),
        PluginStatus::LoadError(_) => ("Cannot load", theme.warning),
        PluginStatus::RuntimeDisabled(_) => ("Off until restart", theme.warning),
    }
}
