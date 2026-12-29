//! Right dock: histogram and adjustments.
//!
//! Each adjustment is one row that is its own slider: dragging anywhere on it changes the value
//! relative to where it was, Shift drags finer, and a double click resets it. A click on the value
//! types it. With the focus, the arrow keys change it.

mod black_and_white;
mod choices;
mod control;
mod demosaic;
mod filter;
mod group;
mod info;
mod luts;
mod metadata;
mod mixer;
mod optics;
mod plugins;
mod preset_form;
mod presets;
mod section;
mod snapshots;
mod tone_curve;
mod wheels;

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    App, Context, Div, Entity, FocusHandle, IntoElement, Render, RenderImage, SharedString, Window,
    div, prelude::*,
};
use rohditor_core::{DemosaicWarning, Histogram, resolve_demosaic};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{CurveChannel, EditRecipe, RecipeSection};
use rohditor_engine::luts::{LutStore, LutWarning};
use rohditor_engine::open_document::{LensProfiles, NoiseSuggestion};
use rohditor_engine::plugins::PluginAdjustment;
use rohditor_engine::tools::Picker;
use rohditor_raw::PhotometricInterpretation;

use control::Control;
use info::PhotoInfo;
use plugins::PluginKeys;
pub use presets::preset_list;

use super::adjustments::{GROUPS, GroupId};
use super::controls::{Controls, FocusControls as _, drag_tracker};
use super::metadata::MetadataPanel;
use crate::actions::{ApplyPreset, ResetAdjustments};
use crate::library::Library;
use crate::session::{
    LutMessage, MixerColorPicked, PresetEntry, Session, SnapshotChangeFailed, SnapshotEntry,
    UsedPlugin,
};
use crate::theme::{DEVELOP_WIDTH, RADIUS, TAB_HEIGHT, theme};
use crate::ui::button::link;
use crate::ui::histogram::histogram;
use crate::ui::overlays::{Overlays, ToastKind};
use crate::ui::text_input::{Changed, TextInput};

/// What the panel shows. Compared on every session change, so that the panel only redraws for
/// its own content.
#[derive(Clone, Default, PartialEq)]
struct Model {
    photo_open: bool,
    /// The recipe of the open photo and its defaults, once it can be edited.
    recipes: Option<(EditRecipe, EditRecipe)>,
    histogram: Option<Histogram>,
    picker: Option<Picker>,
    noise: Option<NoiseSuggestion>,
    lens_profiles: Arc<LensProfiles>,
    /// The lens the photo names.
    lens: Option<String>,
    /// The vignetting correction lacks the focus distance.
    infinity_vignetting: bool,
    info: Option<Arc<PhotoInfo>>,
    presets: Arc<[PresetEntry]>,
    /// The name and amount of the preset that was applied last.
    applied_preset: Option<(SharedString, f32)>,
    snapshots: Vec<SnapshotEntry>,
    /// The installed LUTs, once they are found.
    luts: Option<Arc<LutStore>>,
    /// Why the photo's LUT is not applied.
    lut_problem: Option<LutWarning>,
    /// The plugin edits, in the order they run.
    plugins: Vec<UsedPlugin>,
    /// The plugin adjustments that can be added.
    plugin_adjustments: Vec<PluginAdjustment>,
    /// A change to them is being written.
    changing_snapshots: bool,
    /// The app's demosaic, which develops the photo unless its edit names a method.
    default_demosaic: DemosaicAlgorithm,
    /// Why the photo is not developed with the demosaic it asks for.
    demosaic_warning: Option<DemosaicWarning>,
    /// The neural demosaic develops this photo, so its denoise strength does something.
    neural: bool,
    /// The photo is linear (already demosaiced) data, so highlight
    /// reconstruction does not run.
    linear: bool,
}

impl Model {
    fn of(session: &Session) -> Self {
        let Some(document) = session
            .document()
            .filter(|document| document.frame.is_some())
        else {
            return Self {
                photo_open: session.document().is_some(),
                ..Self::default()
            };
        };
        let linear = document.info.as_ref().is_some_and(|info| {
            info.photometric_interpretation == PhotometricInterpretation::LinearRaw
        });
        let default_demosaic = session.settings().demosaic();
        let demosaic = resolve_demosaic(
            document.edits.recipe(),
            default_demosaic,
            session.neural_unavailable().is_none(),
        );
        Self {
            photo_open: true,
            recipes: Some((document.edits.recipe().clone(), document.default_recipe())),
            histogram: document.preview.histogram,
            picker: session.picker(),
            noise: Some(document.noise_suggestion()),
            lens_profiles: Arc::clone(&document.lens_profiles),
            lens: document
                .info
                .as_ref()
                .and_then(|info| info.capture.lens_label()),
            infinity_vignetting: document
                .preview
                .diagnostics
                .is_some_and(|shown| shown.worker.optics_used_infinity_distance_fallback),
            info: document
                .info
                .as_ref()
                .map(|info| Arc::new(PhotoInfo::of(info))),
            presets: session.presets(),
            applied_preset: document
                .applied_preset()
                .map(|(name, amount)| (name.to_owned().into(), amount)),
            snapshots: session.snapshots(),
            luts: session.luts(),
            lut_problem: session.lut_problem(),
            plugins: session.used_plugins(),
            plugin_adjustments: session.plugins().adjustments(),
            changing_snapshots: session.changing_snapshots(),
            default_demosaic,
            demosaic_warning: demosaic.warning.filter(|_| !linear),
            neural: demosaic.algorithm == DemosaicAlgorithm::Neural && !linear,
            linear,
        }
    }
}

pub fn bind_keys(cx: &mut App) {
    presets::bind_keys(cx);
    snapshots::bind_keys(cx);
}

pub struct DevelopPanel {
    session: Entity<Session>,
    overlays: Entity<Overlays>,
    model: Model,
    #[cfg(test)]
    pub renders: usize,
    controls: Controls<Control>,
    plugin_keys: PluginKeys,
    search: Entity<TextInput>,
    metadata: Entity<MetadataPanel>,
    /// Hide what is at its default.
    edited_only: bool,
    /// The color whose mixer sliders are listed.
    mixer_channel: usize,
    /// The channel whose curve the tone curve editor shows; `None` is the luminance curve (RGB).
    curve_channel: Option<CurveChannel>,
    /// The selected point of that curve, by index.
    curve_point: Option<usize>,
    wheel_picture: Arc<RenderImage>,
    /// The focus of each listed preset.
    preset_focus: HashMap<SharedString, FocusHandle>,
    /// The focus of each listed snapshot, by its id.
    snapshot_focus: HashMap<u64, FocusHandle>,
}

impl DevelopPanel {
    pub fn new(
        session: Entity<Session>,
        library: Entity<Library>,
        overlays: Entity<Overlays>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&session, |panel, session, cx| {
            let model = Model::of(session.read(cx));
            if panel.model != model {
                panel.model = model;
                panel.list_preset_focus(cx);
                panel.list_snapshot_focus(cx);
                panel.list_plugin_controls(cx);
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(
            &session,
            window,
            |panel, _, picked: &MixerColorPicked, window, cx| {
                panel.show_mixer_channel(picked.0, window, cx);
            },
        )
        .detach();
        cx.subscribe(&session, |panel, _, failed: &SnapshotChangeFailed, cx| {
            let text = failed.0.clone();
            panel.overlays.update(cx, |overlays, cx| {
                overlays.toast(ToastKind::Error, text, cx);
            });
        })
        .detach();
        cx.subscribe(&session, |panel, _, LutMessage(result), cx| {
            let (kind, text) = match result {
                Ok(text) => (ToastKind::Success, text.clone()),
                Err(text) => (ToastKind::Error, text.clone()),
            };
            panel.overlays.update(cx, |overlays, cx| {
                overlays.toast(kind, text, cx);
            });
        })
        .detach();
        let search =
            cx.new(|cx| TextInput::new("Search adjustments", "Search…", String::new(), cx));
        cx.subscribe(&search, |_, _, _: &Changed, cx| cx.notify())
            .detach();
        let mut controls = Controls::new(Control::focusable(), cx);
        // Used less often than what follows them.
        controls.collapsed.extend([
            Control::Section(RecipeSection::ToneCurve),
            Control::Section(RecipeSection::HighlightReconstruction),
            Control::Section(RecipeSection::ColorMixer),
            Control::Section(RecipeSection::ColorGrading),
            Control::Section(RecipeSection::ColorProfile),
            Control::Section(RecipeSection::FalseColor),
            Control::Section(RecipeSection::Defringe),
            Control::Group(GroupId::Effects),
            Control::Presets,
            Control::Snapshots,
            Control::Metadata,
            Control::Info,
        ]);
        let metadata =
            cx.new(|cx| MetadataPanel::new(session.clone(), library, overlays.clone(), window, cx));
        Self {
            session,
            overlays,
            model: Model::default(),
            #[cfg(test)]
            renders: 0,
            controls,
            plugin_keys: PluginKeys::default(),
            search,
            metadata,
            edited_only: false,
            mixer_channel: 0,
            curve_channel: None,
            curve_point: None,
            wheel_picture: wheels::wheel_picture(),
            preset_focus: HashMap::new(),
            snapshot_focus: HashMap::new(),
        }
    }

    fn header(&self, enabled: bool) -> impl IntoElement + use<> {
        let theme = theme();
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(TAB_HEIGHT)
            .px_3()
            .border_b_1()
            .border_color(theme.border)
            .child("Develop")
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(link("presets", "Presets", ApplyPreset, enabled))
                    .child(link("reset", "Reset", ResetAdjustments, enabled)),
            )
    }
}

fn hint(text: &'static str) -> Div {
    div().p_3().text_color(theme().faint).child(text)
}

impl Render for DevelopPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        self.controls.focus.forget_lost(window);
        let theme = theme();
        let Model {
            recipes,
            histogram: bins,
            ..
        } = self.model.clone();
        let graph = histogram(bins.as_ref());
        let body = match &recipes {
            Some((recipe, defaults)) => {
                let groups: Vec<_> = GROUPS
                    .iter()
                    .filter_map(|group| self.group(group, recipe, defaults, cx))
                    .collect();
                let plugins = self.plugin_group(cx);
                let photo = self.photo_group(true, cx);
                let empty = groups.is_empty() && plugins.is_none() && photo.is_none();
                let nothing = if self.searching(cx) {
                    "Nothing found."
                } else {
                    "Nothing is edited yet."
                };
                div()
                    .pt_1()
                    .pb_2()
                    .children(groups)
                    .children(plugins)
                    .children(photo)
                    .when(empty, |body| body.child(hint(nothing)))
            }
            None => div()
                .child(hint("Open a photo to adjust it."))
                .children(self.photo_group(false, cx)),
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(DEVELOP_WIDTH)
            .h_full()
            .bg(theme.panel)
            .border_l_1()
            .border_color(theme.border)
            .child(drag_tracker(cx.entity()))
            .child(self.header(recipes.is_some()))
            .child(
                div()
                    .flex_none()
                    .m_2()
                    .p_1()
                    .rounded(RADIUS)
                    .bg(theme.editor)
                    .child(graph)
                    .children(self.exposure_summary()),
            )
            .when(recipes.is_some(), |panel| panel.child(self.filter(cx)))
            .child(
                self.control_list("adjustments", "Adjustments", cx)
                    .child(body),
            )
    }
}
