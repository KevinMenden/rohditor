//! Colors and metrics: a quiet, flat, editor-like dark theme. The chosen color theme sets the
//! hue the UI's surfaces and text lean toward, and the accent. The viewport stays neutral grey in
//! every theme, so the surround does not tint the photo.

use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{Hsla, Pixels, Point, Rgba, hsla, px, rgb, rgba};
use rohditor_catalog::marks::ColorLabel;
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

/// What sets a color theme apart. Everything else (the lightness of each surface, the status
/// colors, the viewport) is the same in every theme.
struct Palette {
    /// The hue the surfaces and text lean toward, in degrees, taken from the app icon.
    hue: f32,
    /// The HSL saturation of the surfaces and text. Warm hues look stronger on dark surfaces at
    /// the same saturation, so they get less.
    tint: f32,
    /// Taken from the app icon's gradient and lightened enough to read on the dark panels.
    accent: u32,
    /// The app icon's gradient: offsets along it and their sRGB colors.
    logo: [(f32, u32); 3],
}

const fn palette(color_theme: ColorTheme) -> Palette {
    match color_theme {
        ColorTheme::Violet => Palette {
            hue: 250.0,
            tint: 0.16,
            accent: 0x9d8cff,
            logo: [(0.05, 0x7c5cff), (0.55, 0xff5fa2), (0.95, 0xffb86b)],
        },
        ColorTheme::Ocean => Palette {
            hue: 215.0,
            tint: 0.20,
            accent: 0x5aa8f0,
            logo: [(0.05, 0x22d3ee), (0.55, 0x3b82f6), (0.95, 0x6366f1)],
        },
        ColorTheme::Citrus => Palette {
            hue: 155.0,
            tint: 0.12,
            accent: 0x6fd08c,
            logo: [(0.05, 0xd9f99d), (0.55, 0x4ade80), (0.95, 0x14b8a6)],
        },
        ColorTheme::Ember => Palette {
            hue: 22.0,
            tint: 0.13,
            accent: 0xf2a057,
            logo: [(0.05, 0xfde68a), (0.5, 0xfb923c), (0.95, 0xef4444)],
        },
    }
}

impl Palette {
    /// The theme's tinted grey at HSL `lightness`.
    fn grey(&self, lightness: f32) -> Hsla {
        hsla(self.hue / 360.0, self.tint, lightness, 1.0)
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
    /// The app icon's gradient, for drawing the icon: offsets along it and their colors.
    pub logo_gradient: [(f32, Rgba); 3],
}

pub fn theme() -> Theme {
    let palette = palette(color_theme());
    Theme {
        title_bar: palette.grey(0.19),
        panel: palette.grey(0.155),
        editor: palette.grey(0.133),
        // Neutral in every theme: the surround must not tint the photo.
        viewport: rgb(0x191919).into(),
        elevated: palette.grey(0.18),
        element: palette.grey(0.192),
        hover: palette.grey(0.233),
        selected: palette.grey(0.269),
        border: palette.grey(0.241),
        text: palette.grey(0.857),
        muted: palette.grey(0.637),
        faint: palette.grey(0.435),
        accent: rgb(palette.accent).into(),
        fill: rgba((palette.accent << 8) | 0x33).into(),
        warning: rgb(0xd9b36c).into(),
        error: rgb(0xd9737a).into(),
        success: rgb(0x93bf7a).into(),
        logo_gradient: palette.logo.map(|(offset, color)| (offset, rgb(color))),
    }
}

/// The swatch of a photo's color label, the same in every theme.
pub fn label_color(label: ColorLabel) -> Hsla {
    let color = match label {
        ColorLabel::Red => 0xd9534f,
        ColorLabel::Yellow => 0xe6c229,
        ColorLabel::Green => 0x5cb85c,
        ColorLabel::Blue => 0x4a90d9,
        ColorLabel::Purple => 0x9b6bcc,
    };
    rgb(color).into()
}

pub const TITLE_BAR_HEIGHT: Pixels = px(36.0);
/// Where macOS puts the close button, so that the three traffic lights sit in the middle of the
/// title bar: `y` is half of what the buttons leave of `TITLE_BAR_HEIGHT`.
pub const TRAFFIC_LIGHT_POSITION: Point<Pixels> = Point {
    x: px(12.0),
    y: px(11.0),
};
/// The title bar's left padding on macOS, which keeps its content clear of the traffic lights.
pub const TRAFFIC_LIGHTS_WIDTH: Pixels = px(80.0);
pub const TAB_HEIGHT: Pixels = px(34.0);
pub const STATUS_BAR_HEIGHT: Pixels = px(28.0);
pub const FILES_WIDTH: Pixels = px(248.0);
/// The left dock while it shows the agent panel.
pub const AGENT_WIDTH: Pixels = px(400.0);
/// Minimum width the agent panel can be dragged to.
pub const AGENT_MIN_WIDTH: Pixels = px(280.0);
/// Maximum width the agent panel can be dragged to.
pub const AGENT_MAX_WIDTH: Pixels = px(800.0);
/// The original 126 px of filmstrip content, plus the horizontal scrollbar lane.
pub const FILMSTRIP_HEIGHT: Pixels = px(138.0);
pub const FILMSTRIP_SCROLLBAR_HEIGHT: Pixels = px(12.0);
pub const DEVELOP_WIDTH: Pixels = px(300.0);
pub const UI_FONT_SIZE: Pixels = px(13.0);
pub const SMALL_FONT_SIZE: Pixels = px(11.5);
pub const RADIUS: Pixels = px(4.0);

/// The platform's monospace family for code and tool details. GPUI has no portable generic
/// monospace family; if the name is unavailable, its normal font fallback applies.
pub fn mono_font_family() -> &'static str {
    if cfg!(target_os = "macos") {
        "Menlo"
    } else if cfg!(target_os = "windows") {
        "Consolas"
    } else {
        "DejaVu Sans Mono"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_logo_gradient_is_the_app_icons() {
        for color_theme in ColorTheme::ALL {
            let svg = String::from_utf8_lossy(crate::app_icon::svg(color_theme)).into_owned();
            let stops: Vec<_> = palette(color_theme)
                .logo
                .iter()
                .map(|(offset, color)| {
                    let offset = format!("{offset}").trim_start_matches('0').to_owned();
                    format!(r##"<stop offset="{offset}" stop-color="#{color:06x}"/>"##)
                })
                .collect();
            assert!(svg.contains(&stops.concat()), "{color_theme:?}: {stops:?}");
        }
    }
}
