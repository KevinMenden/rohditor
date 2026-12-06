//! Colours and metrics: a quiet, flat, editor-like dark theme. The viewport is a neutral grey so
//! the surround does not tint the photo; the chosen color theme only sets the accent.

use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{Hsla, Pixels, px, rgb, rgba};
use rohditor_engine::settings::ColorTheme;

/// The color theme in use, as an index into [`ColorTheme::ALL`]. A process-wide value, because
/// every view reads [`theme`] while it renders.
static COLOR_THEME: AtomicUsize = AtomicUsize::new(0);

/// Use `color_theme` from the next render on.
pub fn set_color_theme(color_theme: ColorTheme) {
    let index = ColorTheme::ALL
        .iter()
        .position(|&theme| theme == color_theme)
        .unwrap_or(0);
    COLOR_THEME.store(index, Ordering::Relaxed);
}

/// The color theme in use.
pub fn color_theme() -> ColorTheme {
    ColorTheme::ALL[COLOR_THEME.load(Ordering::Relaxed)]
}

/// The accent of each color theme, taken from its app icon's gradient and lightened enough to
/// read on the dark panels.
const fn accent(color_theme: ColorTheme) -> u32 {
    match color_theme {
        ColorTheme::Violet => 0x9d8cff,
        ColorTheme::Ocean => 0x5aa8f0,
        ColorTheme::Citrus => 0x6fd08c,
        ColorTheme::Ember => 0xf2a057,
    }
}

pub struct Theme {
    pub title_bar: Hsla,
    pub panel: Hsla,
    pub editor: Hsla,
    pub viewport: Hsla,
    pub elevated: Hsla,
    pub element: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub faint: Hsla,
    pub accent: Hsla,
    /// Filled part of a slider.
    pub fill: Hsla,
    pub warning: Hsla,
    pub error: Hsla,
    pub success: Hsla,
}

pub fn theme() -> Theme {
    let accent = accent(color_theme());
    Theme {
        title_bar: rgb(0x2c2f36).into(),
        panel: rgb(0x23262c).into(),
        editor: rgb(0x1e2126).into(),
        viewport: rgb(0x191919).into(),
        elevated: rgb(0x292c33).into(),
        element: rgb(0x2b2f37).into(),
        hover: rgb(0x343943).into(),
        selected: rgb(0x3b424e).into(),
        border: rgb(0x373b44).into(),
        text: rgb(0xd5d9e0).into(),
        muted: rgb(0x98a0ad).into(),
        faint: rgb(0x656c79).into(),
        accent: rgb(accent).into(),
        fill: rgba((accent << 8) | 0x33).into(),
        warning: rgb(0xd9b36c).into(),
        error: rgb(0xd9737a).into(),
        success: rgb(0x93bf7a).into(),
    }
}

pub const TITLE_BAR_HEIGHT: Pixels = px(36.0);
pub const TAB_HEIGHT: Pixels = px(34.0);
pub const STATUS_BAR_HEIGHT: Pixels = px(28.0);
pub const FILES_WIDTH: Pixels = px(248.0);
pub const FILMSTRIP_HEIGHT: Pixels = px(126.0);
pub const DEVELOP_WIDTH: Pixels = px(300.0);
pub const UI_FONT_SIZE: Pixels = px(13.0);
pub const SMALL_FONT_SIZE: Pixels = px(11.5);
pub const RADIUS: Pixels = px(4.0);
