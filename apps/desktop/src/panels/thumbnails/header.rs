//! The parts of a thumbnail panel's header: what is shown, how many photos and which are
//! selected, and the filters and order; and what to say while there are no thumbnails.

use gpui::{AnyElement, Entity, IntoElement, div, prelude::*};
use rohditor_catalog::marks::{ColorLabel, MAX_RATING, PickFlag};
use rohditor_engine::catalog::CatalogSource;
use rohditor_engine::catalog::library::LibrarySort;

use crate::actions::{FilterByFlag, FilterByLabel, FilterByRating, SortPhotos};
use crate::library::Library;
use crate::theme::theme;
use crate::ui::dropdown::dropdown;
use crate::ui::menu::MenuEntry;
use crate::ui::overlays::Overlays;
use crate::ui::test_id::TestId as _;

/// The folder or album shown, how many photos it has, which RAW files it leaves out and how
/// many photos are selected.
pub fn summary(library: &Library) -> Vec<AnyElement> {
    let theme = theme();
    let count = library.len();
    let selected = library.selected_count();
    let title = library.source().map(CatalogSource::title);
    let photos = if count == 1 { "photo" } else { "photos" };
    let mut parts = vec![
        div()
            .min_w_0()
            .truncate()
            .children(title)
            .into_any_element(),
    ];
    if count > 0 {
        parts.push(faint(format!("{count} {photos}")));
    }
    if let Some(note) = library.unsupported_raw_note() {
        let note = div()
            .min_w_0()
            .truncate()
            .text_color(theme.faint)
            .child(note)
            .test_id("unsupported-raw");
        parts.push(note.into_any_element());
    }
    if selected > 1 {
        let label = format!("{selected} selected");
        let selected = div()
            .relative()
            .flex_none()
            .text_color(theme.accent)
            .child(label)
            .test_id(format!("selected:{selected}"));
        parts.push(selected.into_any_element());
    }
    parts
}

/// The stars, label and flag to show photos with, and their order.
pub fn filters_and_sort(library: &Library, overlays: &Entity<Overlays>) -> Vec<AnyElement> {
    let (filter, sort) = (library.filter(), library.sort());
    let rating = dropdown(
        "rating-filter",
        "Show photos with at least",
        rating_filter_label(filter.min_rating),
        overlays.clone(),
        move |_, _| {
            let entry = |rating: u8| {
                MenuEntry::new(rating_filter_label(rating), move |window, cx| {
                    window.dispatch_action(Box::new(FilterByRating(rating)), cx);
                })
                .checked(rating == filter.min_rating)
            };
            (0..=MAX_RATING).map(entry).collect()
        },
    );
    let label = dropdown(
        "label-filter",
        "Show photos labelled",
        label_filter_label(filter.label),
        overlays.clone(),
        move |_, _| {
            let entry = |label: Option<ColorLabel>| {
                MenuEntry::new(label_filter_label(label), move |window, cx| {
                    window.dispatch_action(Box::new(FilterByLabel(label)), cx);
                })
                .checked(label == filter.label)
            };
            let labels = ColorLabel::ALL.into_iter().map(Some);
            [None].into_iter().chain(labels).map(entry).collect()
        },
    );
    let flag = dropdown(
        "flag-filter",
        "Show photos flagged",
        flag_filter_label(filter.flag),
        overlays.clone(),
        move |_, _| {
            let entry = |flag: Option<PickFlag>| {
                MenuEntry::new(flag_filter_label(flag), move |window, cx| {
                    window.dispatch_action(Box::new(FilterByFlag(flag)), cx);
                })
                .checked(flag == filter.flag)
            };
            let flags = PickFlag::ALL.into_iter().map(Some);
            [None].into_iter().chain(flags).map(entry).collect()
        },
    );
    let order = dropdown(
        "sort",
        "Sort by",
        sort.label(),
        overlays.clone(),
        move |_, _| {
            let entry = |order: LibrarySort| {
                MenuEntry::new(order.label(), move |window, cx| {
                    window.dispatch_action(Box::new(SortPhotos(order)), cx);
                })
                .checked(order == sort)
            };
            LibrarySort::ALL.into_iter().map(entry).collect()
        },
    );
    vec![
        faint("Stars".to_owned()),
        rating.into_any_element(),
        faint("Label".to_owned()),
        label.into_any_element(),
        faint("Flag".to_owned()),
        flag.into_any_element(),
        faint("Sort by".to_owned()),
        order.into_any_element(),
    ]
}

/// What to say instead of thumbnails while there are none.
pub fn empty_message(library: &Library) -> String {
    if let Some(failure) = library.failure() {
        return failure.to_owned();
    }
    let text = match library.source() {
        None => "Open a folder to see its photos here.",
        Some(_) if library.scanning() => "Looking for photos…",
        Some(_) if library.unfiltered_len() > 0 => {
            "No photos match the stars, label and flag shown."
        }
        Some(CatalogSource::Folder(_)) if library.unsupported_raw_note().is_some() => {
            "No supported RAW files in this folder."
        }
        Some(CatalogSource::Folder(_)) => "No RAW files in this folder.",
        Some(CatalogSource::Album { .. }) => "No photos in this album.",
        Some(CatalogSource::Search { .. }) => "No indexed photos match this search.",
        Some(CatalogSource::SmartCollection { .. }) => {
            "No indexed photos match this smart collection."
        }
    };
    text.to_owned()
}

fn faint(text: String) -> AnyElement {
    div()
        .flex_none()
        .text_color(theme().faint)
        .child(text)
        .into_any_element()
}

/// `3+` for photos with at least three stars, `All` for every photo.
fn rating_filter_label(min_rating: u8) -> String {
    match min_rating {
        0 => "All".to_owned(),
        MAX_RATING => MAX_RATING.to_string(),
        rating => format!("{rating}+"),
    }
}

fn label_filter_label(label: Option<ColorLabel>) -> &'static str {
    label.map_or("All", ColorLabel::label)
}

fn flag_filter_label(flag: Option<PickFlag>) -> &'static str {
    flag.map_or("All", PickFlag::label)
}
