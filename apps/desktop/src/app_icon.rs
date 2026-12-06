//! The app icon of each color theme, and keeping the installed icon in step with the theme.
//!
//! On Wayland a window cannot set its own icon: the compositor looks it up by the app id in the
//! icon theme. So when Rohditor is installed (`scripts/install-desktop.sh`), the installed icon
//! file is replaced with the chosen theme's. Docks that cache icons may show it after a restart.

use std::path::{Path, PathBuf};

use rohditor_engine::settings::ColorTheme;
use rohditor_engine::storage;

use crate::APPLICATION_ID;

/// The SVG of `color_theme`'s icon. Violet is also the icon a fresh install gets.
pub const fn svg(color_theme: ColorTheme) -> &'static [u8] {
    match color_theme {
        ColorTheme::Violet => include_bytes!("../../../assets/app-icons/violet.svg"),
        ColorTheme::Ocean => include_bytes!("../../../assets/app-icons/ocean.svg"),
        ColorTheme::Citrus => include_bytes!("../../../assets/app-icons/citrus.svg"),
        ColorTheme::Ember => include_bytes!("../../../assets/app-icons/ember.svg"),
    }
}

/// Where the install script puts the icon below `$XDG_DATA_HOME`.
pub fn installed_path(data_home: &Path) -> PathBuf {
    data_home.join(format!("icons/hicolor/scalable/apps/{APPLICATION_ID}.svg"))
}

/// Replace the installed icon at `path` with `color_theme`'s. Nothing happens when Rohditor is
/// not installed there, or the icon is already the theme's.
pub fn update_installed(path: &Path, color_theme: ColorTheme) {
    let wanted = svg(color_theme);
    match std::fs::read(path) {
        Ok(current) if current == wanted => {}
        Ok(_) => {
            if let Err(error) = storage::write_transactionally(path, wanted) {
                log::warn!("could not update the app icon {}: {error}", path.display());
            }
        }
        Err(_) => {}
    }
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

    #[test]
    fn only_an_installed_icon_is_replaced() {
        let directory =
            std::env::temp_dir().join(format!("rohditor-app-icon-{}", std::process::id()));
        let path = installed_path(&directory);
        update_installed(&path, ColorTheme::Ember);
        assert!(!path.exists(), "a missing icon is not installed");

        std::fs::create_dir_all(path.parent().expect("icon directory"))
            .expect("create icon directory");
        std::fs::write(&path, svg(ColorTheme::Violet)).expect("install the icon");
        update_installed(&path, ColorTheme::Ember);
        assert_eq!(
            std::fs::read(&path).expect("read the icon"),
            svg(ColorTheme::Ember)
        );
        std::fs::remove_dir_all(&directory).expect("clean up");
    }
}
