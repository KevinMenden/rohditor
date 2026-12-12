//! The app icon of each color theme, shown in the title bar.
//!
//! The desktop always shows the Violet icon that `scripts/install-desktop.sh` installs: on Wayland
//! a window cannot set its own icon, and desktops cache the installed one. So the chosen theme's
//! icon is only shown inside the app.

use std::sync::{Arc, LazyLock};

use gpui::{Image, ImageFormat, Pixels, px};
use rohditor_engine::settings::ColorTheme;

/// The icon's size in the title bar.
pub const SIZE: Pixels = px(20.0);

/// The size attributes of every icon's root element (followed by its `viewBox`).
const SOURCE_SIZE: &str = r#"width="256" height="256" viewBox"#;

/// The SVG of `color_theme`'s icon.
pub(crate) const fn svg(color_theme: ColorTheme) -> &'static [u8] {
    match color_theme {
        ColorTheme::Violet => include_bytes!("../../../assets/app-icons/violet.svg"),
        ColorTheme::Ocean => include_bytes!("../../../assets/app-icons/ocean.svg"),
        ColorTheme::Citrus => include_bytes!("../../../assets/app-icons/citrus.svg"),
        ColorTheme::Ember => include_bytes!("../../../assets/app-icons/ember.svg"),
    }
}

/// `svg` with its intrinsic size set to [`SIZE`].
///
/// GPUI rasterizes an SVG image once, at twice its intrinsic size, and the renderer samples it
/// without mipmaps. Drawn from 512 px down to 20, most of the grid's gaps are skipped and the
/// few that are hit become hard lines through the icon. From 40 px it shrinks cleanly.
fn at_title_bar_size(svg: &[u8]) -> Vec<u8> {
    let svg = std::str::from_utf8(svg).expect("the icons are UTF-8");
    let size = f32::from(SIZE);
    svg.replacen(
        SOURCE_SIZE,
        &format!(r#"width="{size}" height="{size}" viewBox"#),
        1,
    )
    .into_bytes()
}

/// Made once, so the title bar does not copy and hash the SVG on every render.
static ICONS: LazyLock<[Arc<Image>; 4]> = LazyLock::new(|| {
    ColorTheme::ALL.map(|theme| {
        Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            at_title_bar_size(svg(theme)),
        ))
    })
});

/// The icon of `color_theme`, for an `img` element.
pub fn image(color_theme: ColorTheme) -> Arc<Image> {
    let index = ColorTheme::ALL
        .iter()
        .position(|&theme| theme == color_theme)
        .unwrap_or(0);
    ICONS[index].clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_has_its_own_icon() {
        for (index, theme) in ColorTheme::ALL.into_iter().enumerate() {
            assert!(svg(theme).starts_with(b"<svg"));
            // Guards `at_title_bar_size` against an icon whose size attributes changed.
            assert!(String::from_utf8_lossy(svg(theme)).contains(SOURCE_SIZE));
            for other in &ColorTheme::ALL[index + 1..] {
                assert_ne!(svg(theme), svg(*other));
            }
        }
    }
}
