//! The settings the dialog lists, with what they are called and do.

/// One row of the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    ColorTheme,
    Demosaic,
    NeuralModel,
    OutputGamut,
    AutoNoiseReduction,
    CpuOnly,
}

/// The sections of the dialog, in order.
pub const SECTIONS: [(&str, &[Setting]); 4] = [
    ("Appearance", &[Setting::ColorTheme]),
    (
        "Processing",
        &[
            Setting::Demosaic,
            Setting::NeuralModel,
            Setting::OutputGamut,
        ],
    ),
    ("Editing", &[Setting::AutoNoiseReduction]),
    ("Performance", &[Setting::CpuOnly]),
];

impl Setting {
    pub const fn title(self) -> &'static str {
        match self {
            Self::ColorTheme => "Color theme",
            Self::Demosaic => "Demosaic algorithm",
            Self::NeuralModel => "Neural models",
            Self::OutputGamut => "Output gamut mapping",
            Self::AutoNoiseReduction => "Automatic noise reduction",
            Self::CpuOnly => "CPU only",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::ColorTheme => {
                "The tint of the panels and text, and the accent color. The photo's surround \
                 stays neutral grey."
            }
            Self::Demosaic => {
                "How the sensor's color mosaic becomes full-color pixels, for the preview, 1:1 \
                 and export. AMaZE is the default."
            }
            Self::NeuralModel => {
                "Install .dtmodel packages or ONNX models and choose which one each task uses. \
                 Demosaic changes take effect after a restart."
            }
            Self::OutputGamut => {
                "How colors outside sRGB are brought into it. Clipping is the most compatible."
            }
            Self::AutoNoiseReduction => {
                "Estimate each new photo's noise and start noisy ones with color noise \
                 reduction; low-ISO photos are left alone. Photos with saved edits keep them."
            }
            Self::CpuOnly => {
                "Don't use the GPU for image processing. Takes effect after a restart."
            }
        }
    }

    /// What a search looks through.
    pub fn search_text(self, section: &str) -> String {
        let extra = match self {
            Self::NeuralModel => " dtmodel onnx demosaic upscale mask license",
            _ => "",
        };
        format!("{section} {} {}{extra}", self.title(), self.description())
    }
}
