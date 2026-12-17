//! Icons compiled into the binary.

use std::borrow::Cow;

use anyhow::Result;
use gpui::{AssetSource, SharedString};

#[derive(Debug, Clone, Copy)]
pub enum Icon {
    Files,
    Album,
    Filmstrip,
    Gallery,
    Sliders,
    Undo,
    Redo,
    Reset,
    Export,
    Close,
    Minimize,
    Maximize,
    Search,
    ChevronDown,
    ChevronRight,
    Image,
    Clipping,
    Hdr,
    Pipette,
    TargetedAdjustment,
    Plus,
    Crop,
    Mask,
    Eye,
    EyeOff,
    Invert,
    Brush,
    Linear,
    Radial,
    Luminance,
    ColorRange,
    Subject,
    Sky,
    Object,
    Settings,
    Activity,
    RotateLeft,
    RotateRight,
    FlipHorizontal,
    FlipVertical,
    Star,
    Flag,
    Light,
    Color,
    Detail,
    Effects,
    Lens,
}

impl Icon {
    pub const fn path(self) -> &'static str {
        match self {
            Self::Album => "album.svg",
            Self::Files => "files.svg",
            Self::Filmstrip => "filmstrip.svg",
            Self::Gallery => "gallery.svg",
            Self::Sliders => "sliders.svg",
            Self::Undo => "undo.svg",
            Self::Redo => "redo.svg",
            Self::Reset => "reset.svg",
            Self::Export => "export.svg",
            Self::Close => "close.svg",
            Self::Minimize => "minimize.svg",
            Self::Maximize => "maximize.svg",
            Self::Search => "search.svg",
            Self::ChevronDown => "chevron-down.svg",
            Self::ChevronRight => "chevron-right.svg",
            Self::Image => "image.svg",
            Self::Clipping => "clipping.svg",
            Self::Hdr => "hdr.svg",
            Self::Pipette => "pipette.svg",
            Self::TargetedAdjustment => "targeted-adjustment.svg",
            Self::Plus => "plus.svg",
            Self::Crop => "crop.svg",
            Self::Mask => "mask.svg",
            Self::Eye => "eye.svg",
            Self::EyeOff => "eye-off.svg",
            Self::Invert => "invert.svg",
            Self::Brush => "brush.svg",
            Self::Linear => "linear.svg",
            Self::Radial => "radial.svg",
            Self::Luminance => "luminance.svg",
            Self::ColorRange => "color-range.svg",
            Self::Subject => "subject.svg",
            Self::Sky => "sky.svg",
            Self::Object => "object.svg",
            Self::Settings => "settings.svg",
            Self::Activity => "activity.svg",
            Self::RotateLeft => "rotate-left.svg",
            Self::RotateRight => "rotate-right.svg",
            Self::FlipHorizontal => "flip-horizontal.svg",
            Self::FlipVertical => "flip-vertical.svg",
            Self::Star => "star.svg",
            Self::Flag => "flag.svg",
            Self::Light => "light.svg",
            Self::Color => "color.svg",
            Self::Detail => "detail.svg",
            Self::Effects => "effects.svg",
            Self::Lens => "lens.svg",
        }
    }
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        macro_rules! icons {
            ($($name:literal),* $(,)?) => {
                match path {
                    $($name => Some(include_bytes!(concat!("../assets/icons/", $name)).as_slice()),)*
                    _ => None,
                }
            };
        }
        let bytes = icons![
            "album.svg",
            "files.svg",
            "filmstrip.svg",
            "gallery.svg",
            "sliders.svg",
            "undo.svg",
            "redo.svg",
            "reset.svg",
            "export.svg",
            "close.svg",
            "minimize.svg",
            "maximize.svg",
            "search.svg",
            "chevron-down.svg",
            "chevron-right.svg",
            "image.svg",
            "clipping.svg",
            "hdr.svg",
            "pipette.svg",
            "targeted-adjustment.svg",
            "plus.svg",
            "crop.svg",
            "mask.svg",
            "eye.svg",
            "eye-off.svg",
            "invert.svg",
            "brush.svg",
            "linear.svg",
            "radial.svg",
            "luminance.svg",
            "color-range.svg",
            "subject.svg",
            "sky.svg",
            "object.svg",
            "settings.svg",
            "activity.svg",
            "rotate-left.svg",
            "rotate-right.svg",
            "star.svg",
            "flag.svg",
            "flip-horizontal.svg",
            "flip-vertical.svg",
            "light.svg",
            "color.svg",
            "detail.svg",
            "effects.svg",
            "lens.svg",
        ];
        Ok(bytes.map(Cow::Borrowed))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
