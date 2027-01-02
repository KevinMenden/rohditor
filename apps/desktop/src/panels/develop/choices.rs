//! Choices from a list: rows with a dropdown.

use gpui::{Context, Div, IntoElement, SharedString, Stateful, div, prelude::*, px, relative};
use rohditor_edit::{
    CameraProfileSelection, EditRecipe, RecipeSection, RenderingProfileSelection,
    WhiteBalancePreset,
};

use super::DevelopPanel;
use super::control::Control;
use crate::actions::ImportCameraProfile;
use crate::panels::adjustments::{HIGHLIGHT_METHODS, RENDERINGS, method_label, rendering_label};
use crate::panels::controls::{FocusControls as _, Gestures as _};
use crate::session::Session;
use crate::theme::theme;
use crate::ui::dropdown::dropdown;
use crate::ui::menu::MenuEntry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Choice {
    WhiteBalance,
    HighlightMethod,
    Demosaic,
    Rendering,
    CameraProfile,
    LensProfile,
    Lut,
}

impl Choice {
    pub const ALL: [Self; 7] = [
        Self::WhiteBalance,
        Self::HighlightMethod,
        Self::Demosaic,
        Self::Rendering,
        Self::CameraProfile,
        Self::LensProfile,
        Self::Lut,
    ];

    pub const fn section(self) -> RecipeSection {
        match self {
            Self::WhiteBalance => RecipeSection::WhiteBalance,
            Self::HighlightMethod => RecipeSection::HighlightReconstruction,
            Self::Demosaic => RecipeSection::Demosaic,
            Self::Rendering | Self::CameraProfile => RecipeSection::ColorProfile,
            Self::LensProfile => RecipeSection::Optics,
            Self::Lut => RecipeSection::Lut,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::WhiteBalance => "Preset",
            Self::HighlightMethod | Self::Demosaic => "Method",
            Self::Rendering => "Rendering",
            Self::CameraProfile => "Camera profile",
            Self::LensProfile => "Profile",
            Self::Lut => "Look",
        }
    }

    const fn id(self) -> &'static str {
        match self {
            Self::WhiteBalance => "white-balance",
            Self::HighlightMethod => "highlight-method",
            Self::Demosaic => "photo-demosaic",
            Self::Rendering => "rendering",
            Self::CameraProfile => "camera-profile",
            Self::LensProfile => "lens-profile",
            Self::Lut => "lut",
        }
    }

    pub fn is_changed(self, recipe: &EditRecipe, defaults: &EditRecipe) -> bool {
        match self {
            Self::WhiteBalance | Self::Demosaic | Self::Lut => {
                self.section().is_changed(recipe, defaults)
            }
            Self::HighlightMethod => recipe.raw.highlights.method != defaults.raw.highlights.method,
            Self::Rendering => recipe.rendering.profile != defaults.rendering.profile,
            Self::CameraProfile => recipe.color.camera_profile != defaults.color.camera_profile,
            Self::LensProfile => recipe.optics.profile != defaults.optics.profile,
        }
    }
}

fn profile_label(selection: &CameraProfileSelection) -> SharedString {
    match selection {
        CameraProfileSelection::Automatic => "Automatic".into(),
        CameraProfileSelection::Matrix(profile) => profile.name.clone().into(),
    }
}

/// What the rendering does to the photo.
const fn rendering_hint(rendering: RenderingProfileSelection) -> &'static str {
    match rendering {
        RenderingProfileSelection::RohditorMatched { .. } => "Fitted to this photo's camera JPEG",
        RenderingProfileSelection::RohditorStandard { .. } => "Balanced tone and highlight rolloff",
        RenderingProfileSelection::RohditorNeutral => "No base tone or color",
    }
}

impl DevelopPanel {
    /// Apply a choice made elsewhere, such as in the command palette.
    pub fn choose(
        &mut self,
        change: impl FnOnce(&mut Session, &mut Context<Session>),
        cx: &mut Context<Self>,
    ) {
        self.finish_nudge(cx);
        self.session.update(cx, change);
    }

    fn choice_value(
        &self,
        choice: Choice,
        recipe: &EditRecipe,
        defaults: &EditRecipe,
    ) -> SharedString {
        match choice {
            Choice::WhiteBalance => WhiteBalancePreset::of(recipe, defaults)
                .map_or("Custom", WhiteBalancePreset::label)
                .into(),
            Choice::HighlightMethod => method_label(recipe.raw.highlights.method).into(),
            Choice::Demosaic => (recipe.demosaic.as_ref()).map_or_else(
                || self.default_demosaic_label(),
                |method| method.label().to_owned().into(),
            ),
            Choice::Rendering => rendering_label(recipe.rendering.profile).into(),
            Choice::LensProfile => self.lens_profile_label(recipe),
            Choice::Lut => self.lut_label(recipe),
            Choice::CameraProfile => profile_label(&recipe.color.camera_profile),
        }
    }

    pub(super) fn choice(
        &self,
        choice: Choice,
        recipe: &EditRecipe,
        defaults: &EditRecipe,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = theme();
        let panel = cx.entity();
        let changed = choice.is_changed(recipe, defaults);
        let list = dropdown(
            choice.id(),
            choice.label(),
            self.choice_value(choice, recipe, defaults),
            self.overlays.clone(),
            // Profiles are only looked up once the list opens.
            move |_, cx| panel.update(cx, |panel, cx| panel.entries(choice, cx)),
        );
        let hint = (choice == Choice::Rendering).then(|| {
            div()
                .pl_2()
                .text_size(crate::theme::SMALL_FONT_SIZE)
                .text_color(theme.faint)
                .child(rendering_hint(recipe.rendering.profile))
        });
        div()
            .flex()
            .flex_col()
            .child(self.dropdown_row(Control::Choice(choice), choice.label(), changed, list, cx))
            .children(hint)
    }

    /// A choice's label and the dropdown that is the control.
    pub(super) fn dropdown_row(
        &self,
        control: Control,
        label: impl IntoElement,
        changed: bool,
        list: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = theme();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .h(px(24.0))
            .pl_2()
            .text_color(if changed { theme.text } else { theme.muted })
            // A plugin's label can be long: it leaves room for the dropdown.
            .child(
                div()
                    .flex_none()
                    .max_w(relative(0.6))
                    .truncate()
                    .child(label),
            )
            .child(
                list.min_w_0()
                    .track_focus(self.controls.focus.control(control))
                    .child(self.revealer(control, cx)),
            )
    }

    fn entries(&mut self, choice: Choice, cx: &mut Context<Self>) -> Vec<MenuEntry> {
        let Some((recipe, defaults)) = self.model.recipes.clone() else {
            return Vec::new();
        };
        match choice {
            Choice::WhiteBalance => {
                let current = WhiteBalancePreset::of(&recipe, &defaults);
                let presets = WhiteBalancePreset::ALL.into_iter().map(|preset| {
                    self.entry(preset.label(), current == Some(preset), cx, move |s, cx| {
                        s.set_white_balance(preset, cx);
                    })
                });
                presets.collect()
            }
            Choice::HighlightMethod => {
                let methods = HIGHLIGHT_METHODS.into_iter().map(|method| {
                    let current = recipe.raw.highlights.method == method;
                    self.entry(method_label(method), current, cx, move |s, cx| {
                        s.set_highlight_method(method, cx);
                    })
                });
                methods.collect()
            }
            Choice::Demosaic => self.demosaic_entries(&recipe, cx),
            Choice::Rendering => {
                let renderings = RENDERINGS.into_iter().map(|rendering| {
                    let current = recipe.rendering.profile == rendering;
                    self.entry(rendering_label(rendering), current, cx, move |s, cx| {
                        s.set_rendering(rendering, cx);
                    })
                });
                renderings.collect()
            }
            Choice::LensProfile => self.lens_entries(&recipe, cx),
            Choice::Lut => self.lut_entries(&recipe, cx),
            Choice::CameraProfile => {
                let selected = &recipe.color.camera_profile;
                let profiles = self.session.read(cx).camera_profiles();
                let profiles = profiles.into_iter().map(CameraProfileSelection::Matrix);
                let mut entries: Vec<_> = std::iter::once(CameraProfileSelection::Automatic)
                    .chain(profiles)
                    .map(|profile| {
                        let current = profile == *selected;
                        self.entry(profile_label(&profile), current, cx, move |s, cx| {
                            s.set_camera_profile(profile.clone(), cx);
                        })
                    })
                    .collect();
                entries.push(MenuEntry::new("Import DCP…", |window, cx| {
                    window.dispatch_action(Box::new(ImportCameraProfile), cx);
                }));
                entries
            }
        }
    }

    pub(super) fn entry(
        &self,
        label: impl Into<SharedString>,
        current: bool,
        cx: &Context<Self>,
        change: impl Fn(&mut Session, &mut Context<Session>) + 'static,
    ) -> MenuEntry {
        let panel = cx.entity();
        MenuEntry::new(label, move |_, cx| {
            panel.update(cx, |panel, cx| panel.choose(&change, cx));
        })
        .checked(current)
    }
}
