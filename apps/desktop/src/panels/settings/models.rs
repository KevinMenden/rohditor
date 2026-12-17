//! The installed-models list inside the Settings dialog: grouped by task role, showing model
//! card metadata (description, author, license, source), status, and controls to select or remove
//! a model. Rohditor's own models (Subject and Sky mask, upscale) that are not installed get a
//! card with a Download button.

use gpui::{App, ClickEvent, Entity, IntoElement, Role, SharedString, Window, div, prelude::*, px};
use rohditor_engine::models::{
    BrokenModel, InstalledModel, ModelDownload, ModelListing, ModelRole, ModelSource,
};

use crate::session::{ModelInstall, Session};
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::test_id::TestId as _;

/// Install button for the `Neural models` row; hidden while an install is in progress.
pub(super) fn install_button(session: &Entity<Session>, is_installing: bool) -> gpui::AnyElement {
    if is_installing {
        return div().into_any_element();
    }
    let session = session.clone();
    button("install-neural-model", "Install…", move |_, _, cx| {
        session.update(cx, |session, cx| session.prompt_neural_model(cx));
    })
    .into_any_element()
}

/// Summary note under the `Neural models` description.
pub(super) fn summary_note(session: &Session) -> SharedString {
    match (session.model_install(), session.neural_model()) {
        (Some(ModelInstall::Installing), _) => "Installing…".into(),
        (Some(ModelInstall::Installed { id, name, role }), _) => {
            if *role == ModelRole::Demosaic {
                format!("Installed {name} ({id}). Restart Rohditor to use it as demosaic.").into()
            } else {
                format!("Installed {name} ({id}) for {}.", role_label(*role)).into()
            }
        }
        (None, Some(id)) => {
            let active = session.loaded_demosaic_id().unwrap_or("neural demosaic");
            format!(
                "Demosaic in use: {active} ({}).",
                short_id(&id.sha256_hex())
            )
            .into()
        }
        (None, None) => session
            .neural_unavailable()
            .map_or_else(SharedString::default, |reason| {
                format!("Demosaic not in use: {reason}.").into()
            }),
    }
}

/// Render all installed models grouped by role, the downloads of Rohditor's own models that are
/// not installed, and any unusable package directories.
pub(super) fn models_list(
    session_entity: &Entity<Session>,
    session: &Session,
) -> Option<gpui::AnyElement> {
    let listing: &ModelListing = session.models();
    let mut groups = Vec::new();
    // Model packs are usable even while the adjustment-plugin section is hidden.
    // Keep their owner switches here, including when disabled or entirely broken.
    let packs: Vec<_> = session
        .plugins()
        .plugins()
        .iter()
        .filter(|plugin| {
            plugin
                .manifest()
                .is_some_and(|manifest| !manifest.models.is_empty())
        })
        .map(|plugin| super::plugins::plugin_card(session_entity, plugin))
        .collect();
    if !packs.is_empty() {
        groups.push(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .text_size(SMALL_FONT_SIZE)
                        .text_color(theme().muted)
                        .child("Plugin model packs"),
                )
                .children(packs)
                .into_any_element(),
        );
    }
    for role in ModelRole::ALL {
        let role_models: Vec<&InstalledModel> = listing.for_role(role).collect();
        let cards: Vec<gpui::AnyElement> = if role_models.is_empty() {
            let Some(download) = ModelDownload::for_role(role) else {
                continue;
            };
            vec![download_card(session_entity, session, download)]
        } else {
            let active_id = listing
                .active(role, session.settings().active_model(role))
                .map(|model| model.id.as_str());
            role_models
                .into_iter()
                .map(|model| {
                    let is_active = active_id == Some(model.id.as_str());
                    model_card(session_entity, session, model, is_active)
                })
                .collect()
        };
        groups.push(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .text_size(SMALL_FONT_SIZE)
                        .text_color(theme().muted)
                        .child(role_label(role)),
                )
                .children(cards)
                .into_any_element(),
        );
    }

    if !listing.broken.is_empty() {
        let broken_cards: Vec<gpui::AnyElement> = listing
            .broken
            .iter()
            .map(|broken| broken_card(session_entity, broken))
            .collect();
        groups.push(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .text_size(SMALL_FONT_SIZE)
                        .text_color(theme().warning)
                        .child("Unusable packages"),
                )
                .children(broken_cards)
                .into_any_element(),
        );
    }

    if groups.is_empty() {
        return None;
    }
    Some(
        div()
            .test_id("models-list")
            .flex()
            .flex_col()
            .gap_3()
            .pt_2()
            .children(groups)
            .into_any_element(),
    )
}

fn model_card(
    session_entity: &Entity<Session>,
    session: &Session,
    model: &InstalledModel,
    is_active: bool,
) -> gpui::AnyElement {
    let theme = theme();
    let border = if is_active {
        theme.accent
    } else {
        theme.border
    };
    let bg = if is_active { theme.panel } else { theme.editor };

    let mut title_parts = div()
        .flex()
        .flex_1()
        .min_w_0()
        .flex_wrap()
        .items_baseline()
        .gap_x_2()
        .gap_y_0p5()
        .child(div().text_color(theme.text).child(model.name().to_owned()));
    if let Some(manifest) = model.manifest() {
        title_parts = title_parts.child(
            div()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.muted)
                .child(format!("v{}", manifest.version)),
        );
    }
    title_parts = title_parts.child(
        div()
            .text_size(SMALL_FONT_SIZE)
            .text_color(theme.faint)
            .child(model.id.clone()),
    );

    let mut actions = div().flex().flex_none().items_center().gap_1p5();
    if is_active {
        let (status, color) = active_status(session, model);
        actions = actions.child(
            div()
                .test_id(format!("model-status:{}", model.id))
                .text_size(SMALL_FONT_SIZE)
                .text_color(color)
                .child(status),
        );
    } else if model.role.is_selectable() {
        let role = model.role;
        let id = model.id.clone();
        let session = session_entity.clone();
        actions = actions.child(small_button(
            format!("select-model:{}", model.id),
            "Select",
            move |_, _, cx| {
                let id = id.clone();
                session.update(cx, |session, cx| session.select_model(role, id, cx));
            },
        ));
    }

    let remove_id = model.id.clone();
    let session_remove = session_entity.clone();
    if !matches!(model.source, ModelSource::Plugin(_)) {
        actions = actions.child(small_button(
            format!("remove-model:{}", model.id),
            "Remove",
            move |_, _, cx| {
                let id = remove_id.clone();
                session_remove.update(cx, |session, cx| session.remove_model(id, cx));
            },
        ));
    }

    let mut card = div()
        .test_id(format!("model-card:{}", model.id))
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded(RADIUS)
        .border_1()
        .border_color(border)
        .bg(bg)
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap_2()
                .child(title_parts)
                .child(actions),
        );

    if let Some(manifest) = model.manifest() {
        if let ModelSource::Plugin(source) = &model.source {
            card = card.child(
                div()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.accent)
                    .child(format!(
                        "Plugin: {} ({}, v{}) · read-only",
                        source.name, source.id, source.version
                    )),
            );
        }
        card = card.child(
            div()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.muted)
                .child(manifest.description.clone()),
        );
        let meta = package_metadata(manifest);
        if !meta.is_empty() {
            card = card.child(
                div()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.faint)
                    .child(meta),
            );
        }
    } else {
        card = card.child(
            div()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme.faint)
                .child("Rohditor built-in ONNX model"),
        );
    }

    card.into_any_element()
}

/// A card for Rohditor's own model that is not installed: its size and source, and a Download
/// button, or the progress and a Cancel button while it downloads.
fn download_card(
    session_entity: &Entity<Session>,
    session: &Session,
    download: &ModelDownload,
) -> gpui::AnyElement {
    let role = download.role;
    let role_name = role.stable_name();
    let size = megabytes(download.size);
    let (note, action) = if let Some(running) = session.model_download(role) {
        if running.is_cancelling() {
            return download_card_layout(download, role_name, "Cancelling…".to_owned(), None);
        }
        let progress = running.progress();
        let percent = progress.received.saturating_mul(100) / progress.total.max(1);
        let note = format!(
            "Downloading… {percent}% ({} of {} MB)",
            megabytes(progress.received),
            megabytes(progress.total)
        );
        let session = session_entity.clone();
        let cancel = small_button(
            format!("cancel-model-download:{role_name}"),
            "Cancel",
            move |_, _, cx| {
                session.update(cx, |session, cx| session.cancel_model_download(role, cx));
            },
        );
        (note, Some(cancel.into_any_element()))
    } else {
        let note = format!(
            "Not installed. Downloads {size} MB from {}.",
            download.host()
        );
        let session = session_entity.clone();
        let start = small_button(
            format!("download-model:{role_name}"),
            "Download",
            move |_, _, cx| {
                session.update(cx, |session, cx| session.download_model(role, cx));
            },
        );
        (note, Some(start.into_any_element()))
    };
    download_card_layout(download, role_name, note, action)
}

/// The download card around its `note` and `action` button.
fn download_card_layout(
    download: &ModelDownload,
    role_name: &str,
    note: String,
    action: Option<gpui::AnyElement>,
) -> gpui::AnyElement {
    let theme = theme();
    div()
        .test_id(format!("model-download:{role_name}"))
        .flex()
        .items_start()
        .justify_between()
        .gap_2()
        .p_2()
        .rounded(RADIUS)
        .border_1()
        .border_color(theme.border)
        .bg(theme.editor)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_color(theme.text).child(download.name()))
                .child(
                    div()
                        .test_id(format!("model-download-note:{role_name}"))
                        .text_size(SMALL_FONT_SIZE)
                        .text_color(theme.muted)
                        .child(note),
                ),
        )
        .children(action)
        .into_any_element()
}

/// Whole megabytes (10^6 bytes), as download sizes are usually given.
fn megabytes(bytes: u64) -> u64 {
    bytes / 1_000_000
}

fn broken_card(session_entity: &Entity<Session>, broken: &BrokenModel) -> gpui::AnyElement {
    let theme = theme();
    let id = broken.id.clone();
    let session = session_entity.clone();
    div()
        .test_id(format!("model-card:{}", broken.id))
        .flex()
        .items_start()
        .justify_between()
        .gap_2()
        .p_2()
        .rounded(RADIUS)
        .border_1()
        .border_color(theme.warning)
        .bg(theme.editor)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_color(theme.text).child(broken.id.clone()))
                .child(
                    div()
                        .text_size(SMALL_FONT_SIZE)
                        .text_color(theme.warning)
                        .child(broken.reason.clone()),
                ),
        )
        .when(!broken.is_plugin(), |card| {
            card.child(small_button(
                format!("remove-model:{}", broken.id),
                "Remove",
                move |_, _, cx| {
                    let id = id.clone();
                    session.update(cx, |session, cx| session.remove_model(id, cx));
                },
            ))
        })
        .into_any_element()
}

fn active_status(session: &Session, model: &InstalledModel) -> (&'static str, gpui::Hsla) {
    let theme = theme();
    match model.role {
        ModelRole::Demosaic => {
            if session.loaded_demosaic_id() == Some(model.id.as_str()) {
                ("In use", theme.success)
            } else {
                ("Active (restart to use)", theme.accent)
            }
        }
        ModelRole::Upscale | ModelRole::InteractiveMask => ("Active", theme.accent),
        ModelRole::SubjectMask | ModelRole::SkyMask => ("Installed", theme.muted),
    }
}

fn package_metadata(manifest: &rohditor_neural::ModelManifest) -> String {
    let mut parts = vec![format!("Arch: {}", manifest.arch)];
    let card = &manifest.card;
    if let Some(author) = non_empty(card.author.as_deref()) {
        parts.push(format!("Author: {author}"));
    }
    if let Some(license) = non_empty(card.license.as_deref()) {
        parts.push(format!("License: {license}"));
    }
    if let Some(training_data) = non_empty(card.training_data.as_deref()) {
        parts.push(format!("Training data: {training_data}"));
    }
    if let Some(source) = non_empty(card.source.as_deref()) {
        parts.push(format!("Source: {source}"));
    }
    parts.join(" · ")
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn role_label(role: ModelRole) -> &'static str {
    match role {
        ModelRole::Demosaic => "Demosaic & raw denoise",
        ModelRole::Upscale => "Upscale",
        ModelRole::InteractiveMask => "Interactive mask",
        ModelRole::SubjectMask => "Subject mask",
        ModelRole::SkyMask => "Sky mask",
    }
}

fn short_id(sha256: &str) -> String {
    format!("sha256 {}…", &sha256[..12])
}

fn small_button(
    id: impl Into<SharedString>,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let id: SharedString = id.into();
    let theme = theme();
    div()
        .id(id.clone())
        .role(Role::Button)
        .aria_label(label)
        .test_id(format!("button:{id}"))
        .tab_index(0)
        .px_2()
        .py(px(2.0))
        .rounded(RADIUS)
        .border_1()
        .border_color(theme.border)
        .bg(theme.element)
        .text_size(SMALL_FONT_SIZE)
        .focus_visible(move |style| style.border_color(theme.accent))
        .cursor_pointer()
        .hover(move |style| style.bg(theme.hover))
        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
            window.prevent_default();
        })
        .child(label)
        .on_click(on_click)
}
