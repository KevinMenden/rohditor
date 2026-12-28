//! The **Photo metadata** of the open photo, or of all selected photos if it is one of them:
//! title, caption, keywords, creator and copyright. The develop panel shows it as a section.
//!
//! A field is saved when it is left, on Enter, and when other photos are shown. Only what was
//! typed is written, so that photos that differ keep what they have.

mod keywords;

use gpui::{
    App, Context, Entity, Focusable as _, IntoElement, Pixels, Render, SharedString, Task, Window,
    div, prelude::*, px,
};
use rohditor_engine::catalog::describing::{describe_photos, load_shared_metadata};
use rohditor_sidecar::photo_metadata::{MetadataChange, SharedMetadata};
use rohditor_sidecar::{PhotoId, SidecarError};

use crate::actions::FocusPhoto;
use crate::library::Library;
use crate::session::Session;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::keys::{Cancel, Confirm};
use crate::ui::overlays::{Overlays, ToastKind};
use crate::ui::test_id::TestId as _;
use crate::ui::text_input::{self, Changed, TextInput};
use keywords::Completion;

/// What a search of the develop panel finds the section by.
pub const SEARCH_TEXT: &str = "Metadata Title Caption Keywords Creator Copyright";

const LABEL_WIDTH: Pixels = px(58.0);
const LABEL_GAP: Pixels = px(8.0);

pub struct MetadataPanel {
    session: Entity<Session>,
    library: Entity<Library>,
    overlays: Entity<Overlays>,
    /// Whose metadata is shown.
    photos: Vec<PhotoId>,
    /// What it is on disk, once it is read.
    shared: Option<SharedMetadata>,
    /// Why it could not be read.
    error: Option<SharedString>,
    fields: Fields,
    completion: Completion,
    loading: Option<Task<()>>,
}

struct Fields {
    title: Field,
    caption: Field,
    keywords: Field,
    creator: Field,
    copyright: Field,
}

struct Field {
    label: &'static str,
    input: Entity<TextInput>,
    /// The text it was last filled with.
    filled: String,
}

impl Field {
    fn new(
        label: &'static str,
        rows: Option<(usize, usize)>,
        window: &mut Window,
        cx: &mut Context<MetadataPanel>,
    ) -> Self {
        let input = cx.new(|cx| {
            let input = TextInput::new(label, "", String::new(), cx);
            match rows {
                Some((least, most)) => input.multiline(least, most),
                None => input,
            }
        });
        let focus = input.focus_handle(cx);
        cx.on_blur(&focus, window, |panel, _, cx| panel.save(cx))
            .detach();
        Self {
            label,
            input,
            filled: String::new(),
        }
    }

    fn fill(&mut self, text: &str, placeholder: &'static str, cx: &mut App) {
        self.input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, cx);
            if input.text() != text {
                // The cursor goes to the end: in a field that already has the focus, a selected
                // text would be lost to the next key.
                input.replace_range(0..input.text().len(), text, cx);
            }
        });
        // As the input has it: a single line holds no line breaks.
        self.filled = self.input.read(cx).text().to_owned();
    }

    /// Fill it with a text that is `None` where the photos differ.
    fn fill_shared(&mut self, text: Option<&String>, cx: &mut App) {
        let placeholder = if text.is_none() {
            "Different texts"
        } else {
            ""
        };
        self.fill(text.map_or("", String::as_str), placeholder, cx);
    }

    /// The text, if another one was typed.
    fn typed(&self, cx: &App) -> Option<String> {
        let text = self.input.read(cx).text().trim();
        (text != self.filled.trim()).then(|| text.to_owned())
    }
}

impl MetadataPanel {
    pub fn new(
        session: Entity<Session>,
        library: Entity<Library>,
        overlays: Entity<Overlays>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&session, |panel, _, cx| panel.follow_photos(cx))
            .detach();
        cx.observe(&library, |panel, _, cx| panel.follow_photos(cx))
            .detach();
        let fields = Fields {
            title: Field::new("Title", None, window, cx),
            caption: Field::new("Caption", Some((2, 6)), window, cx),
            keywords: Field::new("Keywords", Some((1, 4)), window, cx),
            creator: Field::new("Creator", None, window, cx),
            copyright: Field::new("Copyright", None, window, cx),
        };
        cx.subscribe(&fields.keywords.input, |panel, input, _: &Changed, cx| {
            let typed = input.read(cx).text() != panel.fields.keywords.filled;
            panel.completion.typed(typed);
            cx.notify();
        })
        .detach();
        Self {
            session,
            library,
            overlays,
            photos: Vec::new(),
            shared: None,
            error: None,
            fields,
            completion: Completion::default(),
            loading: None,
        }
    }

    /// The open photo, and with it the other selected ones if it is one of them. While two
    /// photos are compared, both are selected but the panel is about the open one.
    fn photos_to_show(&self, cx: &App) -> Vec<PhotoId> {
        let session = self.session.read(cx);
        let Some(document) = session.document() else {
            return Vec::new();
        };
        let library = self.library.read(cx);
        let id = document.photo_id();
        if session.candidate().is_none() && library.is_selected_id(&id) {
            library.selected_photos()
        } else {
            vec![id]
        }
    }

    fn follow_photos(&mut self, cx: &mut Context<Self>) {
        let photos = self.photos_to_show(cx);
        if self.photos != photos {
            // What was typed belongs to the photos shown so far.
            self.save(cx);
            self.photos = photos;
            self.load(cx);
        }
    }

    /// Read what the photos have, dropping what was typed.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.shared = None;
        self.error = None;
        self.fill(cx);
        let photos = self.photos.clone();
        self.loading = (!photos.is_empty()).then(|| {
            let read = cx.background_spawn(async move { load_shared_metadata(&photos) });
            cx.spawn(async move |this, cx| {
                let result = read.await;
                // Gone only while the application quits.
                let _ = this.update(cx, |panel, cx| panel.loaded(result, cx));
            })
        });
    }

    fn loaded(&mut self, result: Result<SharedMetadata, SidecarError>, cx: &mut Context<Self>) {
        match result {
            Ok(shared) => self.shared = Some(shared),
            Err(error) => {
                self.error = Some(format!("The metadata could not be read: {error}").into());
            }
        }
        self.fill(cx);
    }

    /// Show what the photos have, dropping what was typed.
    fn fill(&mut self, cx: &mut Context<Self>) {
        // While nothing is read yet, the fields are empty.
        let shared = self.shared.clone().unwrap_or_else(|| SharedMetadata {
            title: Some(String::new()),
            caption: Some(String::new()),
            creator: Some(String::new()),
            copyright: Some(String::new()),
            ..SharedMetadata::default()
        });
        let fields = &mut self.fields;
        fields.title.fill_shared(shared.title.as_ref(), cx);
        fields.caption.fill_shared(shared.caption.as_ref(), cx);
        let keywords = keywords::format(&shared.keywords);
        fields.keywords.fill(&keywords, "Separated by commas", cx);
        fields.creator.fill_shared(shared.creator.as_ref(), cx);
        fields.copyright.fill_shared(shared.copyright.as_ref(), cx);
        self.completion.typed(false);
        cx.notify();
    }

    /// Write what was typed to the sidecars of the photos shown.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(shared) = &self.shared else {
            return;
        };
        let fields = &self.fields;
        let keywords = fields.keywords.typed(cx);
        let change = MetadataChange {
            title: fields.title.typed(cx),
            caption: fields.caption.typed(cx),
            creator: fields.creator.typed(cx),
            copyright: fields.copyright.typed(cx),
            ..keywords.map_or_else(MetadataChange::default, |text| {
                shared.keyword_change(&keywords::parse(&text))
            })
        };
        if !change.is_empty() {
            let write_xmp = self.session.read(cx).settings().write_xmp_sidecars();
            let errors = describe_photos(&self.photos, &change, write_xmp);
            self.library.update(cx, |library, _| {
                for photo in &self.photos {
                    library.notify_sidecar_saved(photo.clone());
                }
            });
            if let Some(first) = errors.first() {
                let count = errors.len();
                let photos = if count == 1 { "photo" } else { "photos" };
                let text = format!("The metadata of {count} {photos} could not be saved: {first}");
                self.overlays.update(cx, |overlays, cx| {
                    overlays.toast(ToastKind::Error, text, cx);
                });
                // Some may have it and others not.
                return self.load(cx);
            }
            self.shared = self.shared.take().map(|shared| shared.with(&change));
        }
        self.fill(cx);
    }

    fn row(&self, field: &Field) -> impl IntoElement + use<> {
        let theme = theme();
        let label = field.label;
        div()
            .flex()
            .gap(LABEL_GAP)
            .child(
                div()
                    .flex_none()
                    .w(LABEL_WIDTH)
                    .pt(px(4.0))
                    .text_color(theme.faint)
                    .child(label),
            )
            .child(
                div()
                    .test_id(format!("metadata:{label}"))
                    .relative()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .px_1p5()
                    .py(px(3.0))
                    .rounded(RADIUS)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.editor)
                    .child(field.input.clone()),
            )
    }

    /// Which photos a change goes to, if there are several, and which keywords the field leaves
    /// out.
    fn notes(&self) -> impl Iterator<Item = String> + use<> {
        let count = self.photos.len();
        let several = (count > 1).then(|| format!("Changes go to the {count} selected photos."));
        let other = self.shared.as_ref().map(|shared| &shared.other_keywords);
        let other = other.filter(|keywords| !keywords.is_empty());
        let other =
            other.map(|keywords| format!("Only some photos have: {}", keywords::format(keywords)));
        several.into_iter().chain(other)
    }
}

impl Render for MetadataPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let list = div().flex().flex_col().gap_1().text_size(SMALL_FONT_SIZE);
        if let Some(error) = self.error.clone() {
            return list
                .test_id("metadata-error")
                .text_color(theme.error)
                .child(error)
                .into_any_element();
        }
        let fields = &self.fields;
        let keywords = div()
            .flex()
            .flex_col()
            .gap_1()
            // Before the input, which moves its cursor with them.
            .capture_action(cx.listener(|this, _: &text_input::Up, window, cx| {
                if this.step_suggestion(false, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &text_input::Down, window, cx| {
                if this.step_suggestion(true, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(self.row(&fields.keywords))
            .children(self.suggestion_list(window, cx));
        let notes = self.notes().enumerate().map(|(index, note)| {
            div()
                .test_id(format!("metadata-note:{index}"))
                .text_color(theme.muted)
                .child(note)
        });
        list.id("metadata")
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                if !this.accept_suggestion(window, cx) {
                    this.save(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Cancel, window, cx| {
                if !this.close_suggestions(window, cx) {
                    this.fill(cx);
                    window.dispatch_action(Box::new(FocusPhoto), cx);
                }
            }))
            .child(self.row(&fields.title))
            .child(self.row(&fields.caption))
            .child(keywords)
            .child(self.row(&fields.creator))
            .child(self.row(&fields.copyright))
            .children(notes)
            .into_any_element()
    }
}
