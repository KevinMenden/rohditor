//! The app icon of each color theme, shown in the title bar.
//!
//! The desktop always shows the Violet icon that `scripts/install-desktop.sh` installs: on Wayland
//! a window cannot set its own icon, and desktops cache the installed one. So the chosen theme's
//! icon is only shown inside the app.

use std::sync::{Arc, LazyLock};

use gpui::{Image, ImageFormat};
use rohditor_engine::settings::ColorTheme;

/// The SVG of `color_theme`'s icon.
const fn svg(color_theme: ColorTheme) -> &'static [u8] {
    match color_theme {
        ColorTheme::Violet => include_bytes!("../../../assets/app-icons/violet.svg"),
        ColorTheme::Ocean => include_bytes!("../../../assets/app-icons/ocean.svg"),
        ColorTheme::Citrus => include_bytes!("../../../assets/app-icons/citrus.svg"),
        ColorTheme::Ember => include_bytes!("../../../assets/app-icons/ember.svg"),
    }
}

/// Made once, so the title bar does not copy and hash the SVG on every render.
static ICONS: LazyLock<[Arc<Image>; 4]> = LazyLock::new(|| {
    ColorTheme::ALL.map(|theme| Arc::new(Image::from_bytes(ImageFormat::Svg, svg(theme).to_vec())))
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
            for other in &ColorTheme::ALL[index + 1..] {
                assert_ne!(svg(theme), svg(*other));
            }
        }
    }
}
