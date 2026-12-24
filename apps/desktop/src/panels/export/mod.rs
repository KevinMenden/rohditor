//! The export dialog: format, size, sharpening and metadata, then where to save. For several
//! photos it also asks for the folder, the file names and what to do about existing files.

mod batch;
mod fields;
mod plugin_format;
mod presets;
mod summary;

use gpui::{
    App, Context, DismissEvent, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    Render, Role, SharedString, Window, div, prelude::*, px,
};
use rohditor_core::{
    ExportColorSpace, OutputMedium, OutputSharpening, OutputSharpeningStrength, TiffCompression,
};
use rohditor_engine::export_options::{BitDepth, ExportKind, ExportOptions, SizeMode};
use rohditor_engine::models::InstalledModel;
use rohditor_neural::UpscaleFactor;

use crate::session::Session;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::button;
use crate::ui::choice::{choice, choice_except};
use crate::ui::keys::{Cancel, Confirm};
use crate::ui::test_id::TestId as _;
use crate::ui::text_input::TextInput;
use crate::ui::toggle::toggle;
use batch::BatchPane;
use fields::Fields;
use plugin_format::PluginFormats;
use presets::PresetPane;
pub use summary::BatchSummaryDialog;

const KINDS: [(ExportKind, &str); 4] = [
    (ExportKind::Jpeg, "JPEG"),
    (ExportKind::Png, "PNG"),
    (ExportKind::Tiff, "TIFF"),
    (ExportKind::GainMapJpeg, "HDR (gain map)"),
];
const HEADROOMS: [(u8, &str); 4] = [
    (1, "1 stop"),
    (2, "2 stops"),
    (3, "3 stops"),
    (4, "4 stops"),
];
const DEPTHS: [(BitDepth, &str); 2] = [(BitDepth::Eight, "8-bit"), (BitDepth::Sixteen, "16-bit")];
const COMPRESSIONS: [(TiffCompression, &str); 3] = [
    (TiffCompression::None, "None"),
    (TiffCompression::Lzw, "LZW"),
    (TiffCompression::Deflate, "Deflate"),
];
const COLOR_SPACES: [(ExportColorSpace, &str); 2] = [
    (ExportColorSpace::Srgb, "sRGB"),
    (ExportColorSpace::DisplayP3, "Display P3"),
];
const SIZES: [(SizeMode, &str); 3] = [
    (SizeMode::Original, "Original"),
    (SizeMode::LongEdge, "Long edge"),
    (SizeMode::Fit, "Fit in box"),
];
const UPSCALES: [(Option<UpscaleFactor>, &str); 3] = [
    (None, "Off"),
    (Some(UpscaleFactor::X2), "2×"),
    (Some(UpscaleFactor::X4), "4×"),
];
const MEDIA: [(Option<OutputMedium>, &str); 4] = [
    (None, "Off"),
    (Some(OutputMedium::Screen), "Screen"),
    (Some(OutputMedium::Matte), "Matte"),
    (Some(OutputMedium::Glossy), "Glossy"),
];
const STRENGTHS: [(OutputSharpeningStrength, &str); 3] = [
    (OutputSharpeningStrength::Low, "Low"),
    (OutputSharpeningStrength::Standard, "Standard"),
    (OutputSharpeningStrength::High, "High"),
];

pub struct ExportDialog {
    session: Entity<Session>,
    focus: FocusHandle,
    options: ExportOptions,
    fields: Fields,
    plugin_formats: PluginFormats,
    /// Set when the dialog exports several photos.
    batch: Option<BatchPane>,
    presets: PresetPane,
    error: Option<String>,
}

impl EventEmitter<DismissEvent> for ExportDialog {}

impl Focusable for ExportDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ExportDialog {
    /// Starts with the options of the last export.
    pub fn new(
        session: Entity<Session>,
        mut options: ExportOptions,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::without_unsupported_upscale(&session, &mut options, cx);
        let plugins = session.read(cx).plugin_set();
        if let Err(error) = options.replace_unavailable_format(&plugins) {
            log::info!("the export starts with a JPEG: {error}");
        }
        let fields = Fields::new(
            &options,
            |this: &mut Self, cx| {
                this.error = None;
                cx.notify();
            },
            cx,
        );
        let mut dialog = Self {
            session,
            focus: cx.focus_handle(),
            options,
            fields,
            plugin_formats: PluginFormats::new(&plugins),
            batch: None,
            presets: PresetPane::new(
                |this: &mut Self, cx| {
                    this.presets.name_edited();
                    this.error = None;
                    cx.notify();
                },
                cx,
            ),
            error: None,
        };
        dialog.show_plugin_numbers(cx);
        dialog
    }

    /// Copy the typed numbers that matter for the chosen format and size into `options`.
    fn read_numbers(&self, options: &mut ExportOptions, cx: &App) -> Result<(), String> {
        self.fields.read_into(options, cx)?;
        self.plugin_formats.read_into(options, cx)
    }

    /// No upscaling that the active upscale model cannot do.
    fn without_unsupported_upscale(
        session: &Entity<Session>,
        options: &mut ExportOptions,
        cx: &App,
    ) {
        let supported = session
            .read(cx)
            .active_upscale_model()
            .map(InstalledModel::upscale_factors)
            .unwrap_or_default();
        if options
            .upscale
            .is_some_and(|factor| !supported.contains(&factor))
        {
            options.upscale = None;
        }
    }

    /// Stays open if a number is wrong, so that it can be put right.
    fn accept(&mut self, cx: &mut Context<Self>) {
        let mut options = self.options.clone();
        if let Err(error) = self.read_numbers(&mut options, cx) {
            self.error = Some(error);
            cx.notify();
            return;
        }
        if self.batch.is_some() {
            return self.start_batch(options, cx);
        }
        cx.emit(DismissEvent);
        self.session
            .update(cx, |session, cx| session.export_with(options, cx));
    }

    /// What a choice does: change one option and redraw.
    fn set<T: Copy + 'static>(
        &self,
        cx: &mut Context<Self>,
        change: fn(&mut ExportOptions, T),
    ) -> impl Fn(T, &mut Window, &mut App) + 'static {
        let dialog = cx.entity();
        move |value, _, cx| {
            dialog.update(cx, |dialog, cx| {
                change(&mut dialog.options, value);
                dialog.error = None;
                cx.notify();
            });
        }
    }

    fn flag(
        &self,
        cx: &mut Context<Self>,
        id: &'static str,
        label: &'static str,
        on: bool,
        flip: fn(&mut ExportOptions),
    ) -> impl IntoElement + use<> {
        let dialog = cx.entity();
        toggle(id, label, on, move |_, cx| {
            dialog.update(cx, |dialog, cx| {
                flip(&mut dialog.options);
                dialog.error = None;
                cx.notify();
            });
        })
    }

    fn format(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let kind = &self.options.kind;
        // The built-in formats, then those of the plugins.
        let names: Vec<(usize, &str)> = (KINDS.iter().map(|(_, name)| *name))
            .chain(self.plugin_formats.labels())
            .enumerate()
            .collect();
        let current = match kind {
            ExportKind::Plugin(format) => {
                (self.plugin_formats.position(format)).map(|index| KINDS.len() + index)
            }
            kind => KINDS.iter().position(|(built_in, _)| built_in == kind),
        };
        let dialog = cx.entity();
        let format = choice(
            "format",
            "Format",
            &names,
            // Always one of the names: an unavailable plugin format was replaced.
            current.unwrap_or_default(),
            move |index, _, cx| dialog.update(cx, |dialog, cx| dialog.choose_format(index, cx)),
        );
        let detail = match kind {
            ExportKind::Plugin(format) => self.plugin_detail(format, cx),
            ExportKind::Jpeg => {
                div().child(row("JPEG quality", number_field(&self.fields.quality)))
            }
            ExportKind::GainMapJpeg => self.hdr_detail(cx),
            ExportKind::Png => div().child(self.depth_row(cx)),
            ExportKind::Tiff => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.depth_row(cx))
                .child(row(
                    "Compression",
                    choice(
                        "compression",
                        "Compression",
                        &COMPRESSIONS,
                        self.options.tiff_compression,
                        self.set(cx, |options, compression| {
                            options.tiff_compression = compression;
                        }),
                    ),
                )),
        };
        let color_space = choice(
            "color-space",
            "Color space",
            &COLOR_SPACES,
            self.options.color_space,
            self.set(cx, |options, color_space| options.color_space = color_space),
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row("Format", format))
            .child(detail)
            .child(row("Color space", color_space))
    }

    /// Choose the format at `index` of the built-in formats followed by those of the plugins. A
    /// plugin's format starts with its defaults.
    fn choose_format(&mut self, index: usize, cx: &mut Context<Self>) {
        let kind = match KINDS.get(index) {
            Some((kind, _)) => Some(kind.clone()),
            None => (self.plugin_formats)
                .default_format(index - KINDS.len())
                .map(ExportKind::Plugin),
        };
        if let Some(kind) = kind.filter(|kind| !self.is_chosen(kind)) {
            self.options.kind = kind;
            self.show_plugin_numbers(cx);
        }
        self.error = None;
        cx.notify();
    }

    /// Whether `kind` is the chosen format, whatever the settings of a plugin's.
    fn is_chosen(&self, kind: &ExportKind) -> bool {
        match (&self.options.kind, kind) {
            (ExportKind::Plugin(chosen), ExportKind::Plugin(format)) => {
                self.plugin_formats.position(chosen) == self.plugin_formats.position(format)
            }
            (chosen, kind) => chosen == kind,
        }
    }

    /// The gain-map JPEG's quality and how far its highlights may rise above diffuse white.
    fn hdr_detail(&self, cx: &mut Context<Self>) -> Div {
        let headroom = choice(
            "hdr-headroom",
            "HDR headroom",
            &HEADROOMS,
            self.options.hdr_headroom_stops,
            self.set(cx, |options, stops| options.hdr_headroom_stops = stops),
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row("JPEG quality", number_field(&self.fields.quality)))
            .child(row("HDR headroom", headroom))
            .child(row(
                "",
                div()
                    .test_id("export-hdr-note")
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme().faint)
                    .child(
                        "A normal JPEG that HDR displays brighten in the highlights. \
                         Other viewers show the normal JPEG. Display P3 suits HDR best.",
                    ),
            ))
    }

    /// Integer sample depth, shared by PNG and TIFF.
    fn depth_row(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        row(
            "Bit depth",
            choice(
                "depth",
                "Bit depth",
                &DEPTHS,
                self.options.bit_depth,
                self.set(cx, |options, depth| options.bit_depth = depth),
            ),
        )
    }

    /// Output size: original, long edge, or bounding box. Never upscales.
    fn size(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mode = self.options.size_mode;
        let modes = choice(
            "size",
            "Size",
            &SIZES,
            mode,
            self.set(cx, |options, mode| options.size_mode = mode),
        );
        let unit = || div().text_color(theme().muted).child("px");
        let limits = match mode {
            SizeMode::Original => None,
            SizeMode::LongEdge => Some(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(number_field(&self.fields.long_edge))
                    .child(unit()),
            ),
            SizeMode::Fit => Some(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(number_field(&self.fields.fit_width))
                    .child(div().text_color(theme().muted).child("×"))
                    .child(number_field(&self.fields.fit_height))
                    .child(unit()),
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row("Size", modes))
            .children(limits.map(|limits| row("", limits)))
    }

    /// Post-render AI upscaling using the active upscale `.dtmodel` package.
    fn upscale(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (active_name, supported) = {
            let session = self.session.read(cx);
            let active = session.active_upscale_model();
            (
                active.map(|model| model.name().to_owned()),
                active
                    .map(InstalledModel::upscale_factors)
                    .unwrap_or_default(),
            )
        };
        let unavailable: Vec<Option<UpscaleFactor>> = [UpscaleFactor::X2, UpscaleFactor::X4]
            .into_iter()
            .filter(|factor| !supported.contains(factor))
            .map(Some)
            .collect();
        let current = self
            .options
            .upscale
            .filter(|factor| supported.contains(factor));
        let scale = choice_except(
            "upscale",
            "AI upscale",
            &UPSCALES,
            &unavailable,
            current,
            self.set(cx, |options, factor| options.upscale = factor),
        );
        let note = match (active_name.as_deref(), current) {
            (None, _) => "No upscale model is installed. Download one in Settings → Neural models."
                .to_owned(),
            (Some(name), None) => format!("Model: {name}."),
            (Some(name), Some(_)) => {
                format!("Using {name}. Applied on export only; not shown in the preview.")
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(row("AI upscale", scale))
            .child(row(
                "",
                div()
                    .test_id("export-upscale-note")
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme().faint)
                    .child(note),
            ))
    }

    /// Applied on export only, so the preview does not show it.
    fn sharpening(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let current = self.options.sharpening;
        let medium = choice(
            "sharpening",
            "Output sharpening",
            &MEDIA,
            current.map(|sharpening| sharpening.medium),
            self.set(cx, |options, medium: Option<OutputMedium>| {
                let strength = options
                    .sharpening
                    .map_or_else(Default::default, |s| s.strength);
                options.sharpening = medium.map(|medium| OutputSharpening { medium, strength });
            }),
        );
        let strength = current.map(|sharpening| {
            choice(
                "sharpening-strength",
                "Sharpening strength",
                &STRENGTHS,
                sharpening.strength,
                self.set(cx, |options, strength| {
                    if let Some(sharpening) = options.sharpening.as_mut() {
                        sharpening.strength = strength;
                    }
                }),
            )
        });
        let note = current.map(|_| {
            div()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme().faint)
                .child("Applied on export only; not shown in the preview.")
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row("Sharpening", medium))
            .children(strength.map(|strength| row("Strength", strength)))
            .children(note)
    }

    fn switches(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let options = &self.options;
        // A batch chooses what to do about existing files with its own control.
        let overwrite = self.batch.is_none().then(|| {
            self.flag(
                cx,
                "overwrite",
                "Allow replacing an existing file",
                options.overwrite,
                |options| options.overwrite ^= true,
            )
        });
        div()
            .flex()
            .flex_col()
            .child(self.flag(
                cx,
                "dither",
                "Ordered output dithering",
                options.dither,
                |options| options.dither ^= true,
            ))
            .child(self.flag(
                cx,
                "metadata",
                "Include safe EXIF metadata",
                options.safe_metadata,
                |options| options.safe_metadata ^= true,
            ))
            .child(self.flag(
                cx,
                "descriptive-metadata",
                "Include title, caption, keywords, creator and copyright",
                options.descriptive_metadata,
                |options| options.descriptive_metadata ^= true,
            ))
            .children(overwrite)
    }
}

impl Render for ExportDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let (title, accept) = match self.photo_count() {
            None => ("Export".to_owned(), "Export…"),
            Some(1) => ("Export 1 photo".to_owned(), "Export"),
            Some(count) => (format!("Export {count} photos"), "Export"),
        };
        div()
            .id("export-dialog")
            .role(Role::Dialog)
            .aria_label("Export")
            .test_id("export-dialog")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.accept(cx)))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(DismissEvent)))
            .w(px(440.0))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.elevated)
            .shadow_lg()
            .child(title)
            .child(self.preset_section(cx))
            .child(self.format(cx))
            .child(self.size(cx))
            // A gain-map JPEG cannot be upscaled or sharpened.
            .children((self.options.kind != ExportKind::GainMapJpeg).then(|| self.upscale(cx)))
            .children((self.options.kind != ExportKind::GainMapJpeg).then(|| self.sharpening(cx)))
            .child(self.switches(cx))
            .children(self.batch_section(cx))
            .children(self.error.clone().map(|error| {
                div()
                    .test_id("export-error")
                    .relative()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.error)
                    .child(error)
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(button(
                        "cancel",
                        "Cancel",
                        cx.listener(|_, _, _, cx| cx.emit(DismissEvent)),
                    ))
                    .child(button(
                        "accept",
                        accept,
                        cx.listener(|this, _, _, cx| this.accept(cx)),
                    )),
            )
    }
}

/// A label with what it names.
fn row(label: impl Into<SharedString>, content: impl IntoElement) -> Div {
    div()
        .flex()
        .items_start()
        .gap_3()
        .child(
            div()
                .flex_none()
                .w(px(110.0))
                .py_0p5()
                .text_size(SMALL_FONT_SIZE)
                .text_color(theme().muted)
                .child(label.into()),
        )
        .child(div().flex_1().min_w_0().child(content))
}

fn number_field(input: &Entity<TextInput>) -> impl IntoElement + use<> {
    div()
        .flex()
        .items_center()
        .w(px(96.0))
        .h(px(26.0))
        .px_2()
        .rounded(RADIUS)
        .bg(theme().editor)
        .child(input.clone())
}
