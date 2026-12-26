//! What a command reads from a [`Photo`], and the [`Change`]s it returns.

use crate::{Change, Photo, Rgb, Setting};

impl Photo {
    /// The setting `name` (such as `light.exposure`), or `None` when this version of Rohditor
    /// does not have it.
    pub fn setting(&self, name: &str) -> Option<&Setting> {
        self.settings.iter().find(|setting| setting.name == name)
    }

    /// Every pixel, row by row: linear Rec.2020/D65, before exposure and later settings.
    pub fn rgb(&self) -> impl Iterator<Item = Rgb> + '_ {
        self.pixels.as_chunks::<3>().0.iter().copied()
    }
}

impl Change {
    /// Set `name` to `value`, in the unit of the setting. The host moves the value into the
    /// setting's range, and refuses all changes of the command when it does not know the name.
    pub fn new(name: &str, value: f32) -> Self {
        Self {
            name: name.to_owned(),
            value,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Capture;

    use super::*;

    #[test]
    fn a_photo_gives_its_settings_by_name_and_its_pixels_in_order() {
        let photo = Photo {
            settings: vec![Setting {
                name: "light.exposure".to_owned(),
                value: 0.5,
                default: 0.0,
                minimum: -5.0,
                maximum: 5.0,
            }],
            capture: Capture {
                make: String::new(),
                model: String::new(),
                lens: None,
                iso: None,
                exposure_time: None,
                aperture: None,
                focal_length: None,
            },
            width: 2,
            height: 1,
            pixels: vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
        };
        assert_eq!(photo.setting("light.exposure").unwrap().value, 0.5);
        assert!(photo.setting("light.nothing").is_none());
        let pixels: Vec<_> = photo.rgb().collect();
        assert_eq!(pixels, [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]);
    }
}
