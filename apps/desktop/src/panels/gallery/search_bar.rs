//! Search field and structured metadata/marks/keyword filter bar above the gallery.

use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable, IntoElement, Render, Role, SharedString,
    Window, div, prelude::*, px,
};
use rohditor_catalog::index::IndexQuery;
use rohditor_sidecar::marks::{ColorLabel, MAX_RATING, PickFlag};

use crate::assets::Icon;
use crate::library::Library;
use crate::theme::{RADIUS, SMALL_FONT_SIZE, theme};
use crate::ui::button::{button, icon};
use crate::ui::dropdown::dropdown;
use crate::ui::keys::Cancel;
use crate::ui::menu::MenuEntry;
use crate::ui::name_form::NameForm;
use crate::ui::overlays::Overlays;
use crate::ui::test_id::TestId as _;
use crate::ui::text_input::{Changed, TextInput};

const INPUT_HEIGHT: gpui::Pixels = px(26.0);

pub struct GallerySearchBar {
    library: Entity<Library>,
    overlays: Entity<Overlays>,
    text_input: Entity<TextInput>,
    date_from_input: Entity<TextInput>,
    date_to_input: Entity<TextInput>,
    iso_min_input: Entity<TextInput>,
    iso_max_input: Entity<TextInput>,
    aperture_min_input: Entity<TextInput>,
    aperture_max_input: Entity<TextInput>,
    focal_min_input: Entity<TextInput>,
    focal_max_input: Entity<TextInput>,
    keyword_input: Entity<TextInput>,
    camera: Option<String>,
    lens: Option<String>,
    min_rating: u8,
    label: Option<ColorLabel>,
    flag: Option<PickFlag>,
    filters_open: bool,
    /// Guard against re-entrant `Changed` events while syncing inputs from the
    /// library (e.g. when a smart collection is clicked).
    syncing: bool,
    /// Last query synced from `Library`, used to detect external changes.
    last_synced_query: IndexQuery,
}

impl Focusable for GallerySearchBar {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.text_input.focus_handle(cx)
    }
}

impl GallerySearchBar {
    pub fn new(
        library: Entity<Library>,
        overlays: Entity<Overlays>,
        cx: &mut Context<Self>,
    ) -> Self {
        let text_input = cx.new(|cx| {
            TextInput::new(
                "Search library",
                "Search photos (name, camera, lens, keyword)…",
                String::new(),
                cx,
            )
        });
        let date_from_input =
            cx.new(|cx| TextInput::new("Date from", "YYYY-MM-DD", String::new(), cx));
        let date_to_input = cx.new(|cx| TextInput::new("Date to", "YYYY-MM-DD", String::new(), cx));
        let iso_min_input = cx.new(|cx| TextInput::new("Min ISO", "Min", String::new(), cx));
        let iso_max_input = cx.new(|cx| TextInput::new("Max ISO", "Max", String::new(), cx));
        let aperture_min_input =
            cx.new(|cx| TextInput::new("Min aperture", "Min", String::new(), cx));
        let aperture_max_input =
            cx.new(|cx| TextInput::new("Max aperture", "Max", String::new(), cx));
        let focal_min_input =
            cx.new(|cx| TextInput::new("Min focal length", "Min", String::new(), cx));
        let focal_max_input =
            cx.new(|cx| TextInput::new("Max focal length", "Max", String::new(), cx));
        let keyword_input = cx.new(|cx| TextInput::new("Keyword", "Keyword", String::new(), cx));

        for input in [
            &text_input,
            &date_from_input,
            &date_to_input,
            &iso_min_input,
            &iso_max_input,
            &aperture_min_input,
            &aperture_max_input,
            &focal_min_input,
            &focal_max_input,
            &keyword_input,
        ] {
            cx.subscribe(input, |this, _, _: &Changed, cx| {
                if !this.syncing {
                    this.apply_query(cx);
                }
            })
            .detach();
        }

        cx.observe(&library, |this, library, cx| {
            let active = library.read(cx).active_query().clone();
            if active != this.last_synced_query {
                this.sync_from_query(&active, cx);
            }
            cx.notify();
        })
        .detach();

        Self {
            library,
            overlays,
            text_input,
            date_from_input,
            date_to_input,
            iso_min_input,
            iso_max_input,
            aperture_min_input,
            aperture_max_input,
            focal_min_input,
            focal_max_input,
            keyword_input,
            camera: None,
            lens: None,
            min_rating: 0,
            label: None,
            flag: None,
            filters_open: false,
            syncing: false,
            last_synced_query: IndexQuery::default(),
        }
    }

    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.text_input.focus_handle(cx).focus(window, cx);
    }

    fn build_query(&self, cx: &Context<Self>) -> IndexQuery {
        IndexQuery {
            text: non_empty(self.text_input.read(cx).text()),
            camera: self.camera.clone(),
            lens: self.lens.clone(),
            date_from: non_empty(self.date_from_input.read(cx).text()),
            date_to: non_empty(self.date_to_input.read(cx).text()),
            iso_min: parse_u32(self.iso_min_input.read(cx).text()),
            iso_max: parse_u32(self.iso_max_input.read(cx).text()),
            aperture_min: parse_f64(self.aperture_min_input.read(cx).text()),
            aperture_max: parse_f64(self.aperture_max_input.read(cx).text()),
            focal_length_min: parse_f64(self.focal_min_input.read(cx).text()),
            focal_length_max: parse_f64(self.focal_max_input.read(cx).text()),
            min_rating: self.min_rating,
            label: self.label,
            flag: self.flag,
            keyword: non_empty(self.keyword_input.read(cx).text()),
        }
        .normalized()
    }

    fn apply_query(&mut self, cx: &mut Context<Self>) {
        let query = self.build_query(cx);
        self.last_synced_query = query.clone();
        self.library
            .update(cx, |library, cx| library.run_search(query, cx));
        cx.notify();
    }

    fn sync_from_query(&mut self, query: &IndexQuery, cx: &mut Context<Self>) {
        self.syncing = true;
        self.last_synced_query = query.clone();
        self.camera = query.camera.clone();
        self.lens = query.lens.clone();
        self.min_rating = query.min_rating;
        self.label = query.label;
        self.flag = query.flag;

        set_input(&self.text_input, query.text.as_deref().unwrap_or(""), cx);
        set_input(
            &self.date_from_input,
            query.date_from.as_deref().unwrap_or(""),
            cx,
        );
        set_input(
            &self.date_to_input,
            query.date_to.as_deref().unwrap_or(""),
            cx,
        );
        set_input(
            &self.iso_min_input,
            &query.iso_min.map_or_else(String::new, |v| v.to_string()),
            cx,
        );
        set_input(
            &self.iso_max_input,
            &query.iso_max.map_or_else(String::new, |v| v.to_string()),
            cx,
        );
        set_input(
            &self.aperture_min_input,
            &query
                .aperture_min
                .map_or_else(String::new, format_compact_f64),
            cx,
        );
        set_input(
            &self.aperture_max_input,
            &query
                .aperture_max
                .map_or_else(String::new, format_compact_f64),
            cx,
        );
        set_input(
            &self.focal_min_input,
            &query
                .focal_length_min
                .map_or_else(String::new, format_compact_f64),
            cx,
        );
        set_input(
            &self.focal_max_input,
            &query
                .focal_length_max
                .map_or_else(String::new, format_compact_f64),
            cx,
        );
        set_input(
            &self.keyword_input,
            query.keyword.as_deref().unwrap_or(""),
            cx,
        );

        if query.active_filter_count() > 0 {
            self.filters_open = true;
        }
        self.syncing = false;
        cx.notify();
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.sync_from_query(&IndexQuery::default(), cx);
        self.library
            .update(cx, |library, cx| library.clear_search(cx));
    }

    fn save_smart_collection(&self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.build_query(cx);
        if query.is_empty() {
            return;
        }
        let library = self.library.clone();
        let form = cx.new(|cx| {
            NameForm::new(
                "Save Smart Collection",
                "Save",
                String::new(),
                move |name, cx| {
                    library
                        .update(cx, |library, cx| {
                            library.create_smart_collection(name, query.clone(), cx)
                        })
                        .map_err(|error| error.to_string())
                },
                cx,
            )
        });
        self.overlays.update(cx, |overlays, cx| {
            overlays.show_dialog(form, window, cx);
        });
    }

    fn filters_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme();
        let facets = self.library.read(cx).index_state().facets.clone();
        let this = cx.entity();

        let camera_label = self
            .camera
            .clone()
            .unwrap_or_else(|| "All cameras".to_owned());
        let cameras = facets.cameras.clone();
        let selected_camera = self.camera.clone();
        let this_cam = this.clone();
        let camera_dd = dropdown(
            "filter-camera",
            "Filter by camera",
            camera_label,
            self.overlays.clone(),
            move |_, _| {
                let mut entries = vec![
                    MenuEntry::new("All cameras", {
                        let this = this_cam.clone();
                        move |_, cx| {
                            this.update(cx, |bar, cx| {
                                bar.camera = None;
                                bar.apply_query(cx);
                            });
                        }
                    })
                    .checked(selected_camera.is_none()),
                ];
                for cam in &cameras {
                    let value = cam.clone();
                    let checked = selected_camera
                        .as_deref()
                        .is_some_and(|c| c.eq_ignore_ascii_case(&value));
                    let this = this_cam.clone();
                    entries.push(
                        MenuEntry::new(value.clone(), move |_, cx| {
                            this.update(cx, |bar, cx| {
                                bar.camera = Some(value.clone());
                                bar.apply_query(cx);
                            });
                        })
                        .checked(checked),
                    );
                }
                entries
            },
        );

        let lens_label = self.lens.clone().unwrap_or_else(|| "All lenses".to_owned());
        let lenses = facets.lenses.clone();
        let selected_lens = self.lens.clone();
        let this_lens = this.clone();
        let lens_dd = dropdown(
            "filter-lens",
            "Filter by lens",
            lens_label,
            self.overlays.clone(),
            move |_, _| {
                let mut entries = vec![
                    MenuEntry::new("All lenses", {
                        let this = this_lens.clone();
                        move |_, cx| {
                            this.update(cx, |bar, cx| {
                                bar.lens = None;
                                bar.apply_query(cx);
                            });
                        }
                    })
                    .checked(selected_lens.is_none()),
                ];
                for lens in &lenses {
                    let value = lens.clone();
                    let checked = selected_lens
                        .as_deref()
                        .is_some_and(|l| l.eq_ignore_ascii_case(&value));
                    let this = this_lens.clone();
                    entries.push(
                        MenuEntry::new(value.clone(), move |_, cx| {
                            this.update(cx, |bar, cx| {
                                bar.lens = Some(value.clone());
                                bar.apply_query(cx);
                            });
                        })
                        .checked(checked),
                    );
                }
                entries
            },
        );

        let min_rating = self.min_rating;
        let this_rating = this.clone();
        let rating_dd = dropdown(
            "filter-rating",
            "Filter by minimum rating",
            rating_label(min_rating),
            self.overlays.clone(),
            move |_, _| {
                (0..=MAX_RATING)
                    .map(|stars| {
                        let this = this_rating.clone();
                        MenuEntry::new(rating_label(stars), move |_, cx| {
                            this.update(cx, |bar, cx| {
                                bar.min_rating = stars;
                                bar.apply_query(cx);
                            });
                        })
                        .checked(stars == min_rating)
                    })
                    .collect()
            },
        );

        let selected_label = self.label;
        let this_label = this.clone();
        let label_dd = dropdown(
            "filter-label",
            "Filter by color label",
            selected_label.map_or("All", ColorLabel::label),
            self.overlays.clone(),
            move |_, _| {
                [None]
                    .into_iter()
                    .chain(ColorLabel::ALL.into_iter().map(Some))
                    .map(|color| {
                        let this = this_label.clone();
                        MenuEntry::new(color.map_or("All", ColorLabel::label), move |_, cx| {
                            this.update(cx, |bar, cx| {
                                bar.label = color;
                                bar.apply_query(cx);
                            });
                        })
                        .checked(color == selected_label)
                    })
                    .collect()
            },
        );

        let selected_flag = self.flag;
        let this_flag = this.clone();
        let flag_dd = dropdown(
            "filter-flag",
            "Filter by pick flag",
            selected_flag.map_or("All", PickFlag::label),
            self.overlays.clone(),
            move |_, _| {
                [None]
                    .into_iter()
                    .chain(PickFlag::ALL.into_iter().map(Some))
                    .map(|flag| {
                        let this = this_flag.clone();
                        MenuEntry::new(flag.map_or("All", PickFlag::label), move |_, cx| {
                            this.update(cx, |bar, cx| {
                                bar.flag = flag;
                                bar.apply_query(cx);
                            });
                        })
                        .checked(flag == selected_flag)
                    })
                    .collect()
            },
        );

        div()
            .test_id("gallery-filters-bar")
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_3()
            .gap_y_1p5()
            .px_3()
            .py_1p5()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.panel)
            .text_size(SMALL_FONT_SIZE)
            .child(filter_group("Camera", camera_dd))
            .child(filter_group("Lens", lens_dd))
            .child(range_group(
                "Date",
                &self.date_from_input,
                "filter-date-from",
                &self.date_to_input,
                "filter-date-to",
                px(86.0),
            ))
            .child(range_group(
                "ISO",
                &self.iso_min_input,
                "filter-iso-min",
                &self.iso_max_input,
                "filter-iso-max",
                px(54.0),
            ))
            .child(range_group(
                "f/",
                &self.aperture_min_input,
                "filter-aperture-min",
                &self.aperture_max_input,
                "filter-aperture-max",
                px(44.0),
            ))
            .child(range_group(
                "mm",
                &self.focal_min_input,
                "filter-focal-min",
                &self.focal_max_input,
                "filter-focal-max",
                px(48.0),
            ))
            .child(filter_group("Stars", rating_dd))
            .child(filter_group("Label", label_dd))
            .child(filter_group("Flag", flag_dd))
            .child(filter_group(
                "Keyword",
                compact_input(&self.keyword_input, "filter-keyword", px(96.0)),
            ))
            .into_any_element()
    }
}

impl Render for GallerySearchBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let query = self.build_query(cx);
        let active_filters = query.active_filter_count();
        let has_query = !query.is_empty() || self.library.read(cx).is_searching();
        let filters_label: SharedString = if active_filters > 0 {
            format!("Filters ({active_filters})").into()
        } else {
            "Filters".into()
        };

        let search_box = div()
            .test_id("gallery-search")
            .relative()
            .flex()
            .flex_1()
            .min_w(px(180.0))
            .max_w(px(420.0))
            .items_center()
            .gap_1()
            .px_2()
            .h(INPUT_HEIGHT)
            .rounded(RADIUS)
            .bg(theme.editor)
            .border_1()
            .border_color(theme.border)
            .child(icon(Icon::Search, theme.faint))
            .child(div().flex_1().min_w_0().child(self.text_input.clone()));

        let filters_active = self.filters_open || active_filters > 0;
        let toggle_filters = div()
            .id("gallery-filters-toggle")
            .role(Role::Button)
            .aria_label("Toggle filters")
            .test_id("gallery-filters-toggle")
            .tab_index(0)
            .px_2p5()
            .py_1()
            .rounded(RADIUS)
            .border_1()
            .border_color(if filters_active {
                theme.accent
            } else {
                theme.border
            })
            .bg(if filters_active {
                theme.selected
            } else {
                theme.element
            })
            .text_color(theme.text)
            .cursor_pointer()
            .hover(move |s| s.bg(theme.hover))
            .child(filters_label)
            .on_click(cx.listener(|this, _, _, cx| {
                this.filters_open = !this.filters_open;
                cx.notify();
            }));

        let save_btn = (!query.is_empty()).then(|| {
            button(
                "gallery-save-smart-collection",
                "Save Smart Collection…",
                cx.listener(|this, _, window, cx| this.save_smart_collection(window, cx)),
            )
        });

        let clear_btn = has_query.then(|| {
            button(
                "gallery-clear-search",
                "Clear",
                cx.listener(|this, _, _, cx| this.clear(cx)),
            )
        });

        let index_status = {
            let state = self.library.read(cx).index_state();
            if state.scanning {
                Some(state.status_summary())
            } else {
                None
            }
        };

        let top_row = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .border_b_1()
            .border_color(theme.border)
            .text_size(SMALL_FONT_SIZE)
            .on_action(cx.listener(|this, _: &Cancel, _, cx| this.clear(cx)))
            .child(search_box)
            .child(toggle_filters)
            .children(save_btn)
            .children(clear_btn)
            .child(div().flex_1())
            .children(index_status.map(|status| {
                div()
                    .text_size(SMALL_FONT_SIZE)
                    .text_color(theme.faint)
                    .child(status)
            }));

        div()
            .flex()
            .flex_col()
            .flex_none()
            .child(top_row)
            .when(self.filters_open, |el| el.child(self.filters_row(cx)))
    }
}

fn filter_group(label: &'static str, control: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(div().text_color(theme().faint).child(label))
        .child(control)
}

fn range_group(
    label: &'static str,
    from: &Entity<TextInput>,
    from_id: &'static str,
    to: &Entity<TextInput>,
    to_id: &'static str,
    width: gpui::Pixels,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(div().text_color(theme().faint).child(label))
        .child(compact_input(from, from_id, width))
        .child(div().text_color(theme().faint).child("–"))
        .child(compact_input(to, to_id, width))
}

fn compact_input(
    input: &Entity<TextInput>,
    test_id: &'static str,
    width: gpui::Pixels,
) -> impl IntoElement {
    let theme = theme();
    div()
        .test_id(test_id)
        .relative()
        .flex()
        .items_center()
        .w(width)
        .h(INPUT_HEIGHT)
        .px_1p5()
        .rounded(RADIUS)
        .bg(theme.editor)
        .border_1()
        .border_color(theme.border)
        .child(div().flex_1().min_w_0().child(input.clone()))
}

fn set_input(input: &Entity<TextInput>, value: &str, cx: &mut Context<GallerySearchBar>) {
    if input.read(cx).text() != value {
        input.update(cx, |input, cx| input.set_text(value.to_owned(), cx));
    }
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn parse_u32(value: &str) -> Option<u32> {
    value.trim().parse::<u32>().ok()
}

fn parse_f64(value: &str) -> Option<f64> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
}

fn format_compact_f64(value: f64) -> String {
    let formatted = format!("{value:.1}");
    formatted
        .strip_suffix(".0")
        .map_or(formatted.clone(), str::to_owned)
}

fn rating_label(min_rating: u8) -> String {
    match min_rating {
        0 => "All".to_owned(),
        MAX_RATING => format!("{MAX_RATING}★"),
        stars => format!("{stars}+★"),
    }
}
