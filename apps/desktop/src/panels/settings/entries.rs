//! The settings the dialog lists: top-level sections, their sub-sections, and the individual
//! setting rows with their titles, descriptions, and search text.

use crate::ui::matching;

/// One top-level section in the settings sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SectionId {
    Appearance,
    Processing,
    NeuralModels,
    Plugins,
    Editing,
    Library,
    Performance,
}

/// One sub-section inside a settings section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubsectionId {
    Theme,
    Demosaic,
    Output,
    InstalledModels,
    InstalledPlugins,
    Defaults,
    Agents,
    LibraryFolders,
    SearchIndex,
    Culling,
    OtherEditors,
    PhoneApp,
    Exports,
    Hardware,
}

/// One row of the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    ColorTheme,
    Demosaic,
    NeuralModel,
    Plugins,
    OutputGamut,
    AutoNoiseReduction,
    AllowAgentEdits,
    CustomAgent,
    LibraryFolders,
    SearchIndex,
    AutoAdvance,
    WriteXmpSidecars,
    WriteSmartPreviews,
    DefaultCreator,
    DefaultCopyright,
    PublishFolder,
    CpuOnly,
}

/// Metadata for a sub-section within a settings section.
#[derive(Debug, Clone, Copy)]
pub struct SubsectionDef {
    pub id: SubsectionId,
    pub title: &'static str,
    pub settings: &'static [Setting],
}

/// Metadata for a top-level settings section.
#[derive(Debug, Clone, Copy)]
pub struct SectionDef {
    pub id: SectionId,
    pub title: &'static str,
    pub subsections: &'static [SubsectionDef],
}

/// The sections of the dialog, in sidebar order.
pub const SECTIONS: &[SectionDef] = &[
    SectionDef {
        id: SectionId::Appearance,
        title: "Appearance",
        subsections: &[SubsectionDef {
            id: SubsectionId::Theme,
            title: "Theme",
            settings: &[Setting::ColorTheme],
        }],
    },
    SectionDef {
        id: SectionId::Processing,
        title: "Processing",
        subsections: &[
            SubsectionDef {
                id: SubsectionId::Demosaic,
                title: "Demosaic",
                settings: &[Setting::Demosaic],
            },
            SubsectionDef {
                id: SubsectionId::Output,
                title: "Output",
                settings: &[Setting::OutputGamut],
            },
        ],
    },
    SectionDef {
        id: SectionId::NeuralModels,
        title: "Neural Models",
        subsections: &[SubsectionDef {
            id: SubsectionId::InstalledModels,
            title: "Installed models",
            settings: &[Setting::NeuralModel],
        }],
    },
    SectionDef {
        id: SectionId::Plugins,
        title: "Plugins",
        subsections: &[SubsectionDef {
            id: SubsectionId::InstalledPlugins,
            title: "Installed plugins",
            settings: &[Setting::Plugins],
        }],
    },
    SectionDef {
        id: SectionId::Editing,
        title: "Editing",
        subsections: &[
            SubsectionDef {
                id: SubsectionId::Defaults,
                title: "Defaults",
                settings: &[Setting::AutoNoiseReduction],
            },
            SubsectionDef {
                id: SubsectionId::Agents,
                title: "Agents",
                settings: &[Setting::AllowAgentEdits, Setting::CustomAgent],
            },
        ],
    },
    SectionDef {
        id: SectionId::Library,
        title: "Library",
        subsections: &[
            SubsectionDef {
                id: SubsectionId::LibraryFolders,
                title: "Library folders",
                settings: &[Setting::LibraryFolders],
            },
            SubsectionDef {
                id: SubsectionId::SearchIndex,
                title: "Search index",
                settings: &[Setting::SearchIndex],
            },
            SubsectionDef {
                id: SubsectionId::Culling,
                title: "Culling",
                settings: &[Setting::AutoAdvance],
            },
            SubsectionDef {
                id: SubsectionId::OtherEditors,
                title: "Other editors",
                settings: &[Setting::WriteXmpSidecars],
            },
            SubsectionDef {
                id: SubsectionId::PhoneApp,
                title: "Phone app",
                settings: &[Setting::WriteSmartPreviews],
            },
            SubsectionDef {
                id: SubsectionId::Exports,
                title: "Exports",
                settings: &[
                    Setting::DefaultCreator,
                    Setting::DefaultCopyright,
                    Setting::PublishFolder,
                ],
            },
        ],
    },
    SectionDef {
        id: SectionId::Performance,
        title: "Performance",
        subsections: &[SubsectionDef {
            id: SubsectionId::Hardware,
            title: "Hardware",
            settings: &[Setting::CpuOnly],
        }],
    },
];

/// Whether the dialog lists the Plugins section. Pixel plugins use the CPU-routed render path.
pub const SHOW_PLUGINS_SECTION: bool = true;

/// The sections the dialog shows, in sidebar order.
pub fn visible_sections() -> impl Iterator<Item = &'static SectionDef> {
    SECTIONS
        .iter()
        .filter(|section| SHOW_PLUGINS_SECTION || section.id != SectionId::Plugins)
}

/// Look up the static definition for a section id.
pub fn section(id: SectionId) -> &'static SectionDef {
    SECTIONS
        .iter()
        .find(|section| section.id == id)
        .expect("every SectionId is in SECTIONS")
}

/// Matching sub-sections for a search query within one section.
pub struct SearchSection {
    pub section: &'static SectionDef,
    pub subsections: Vec<SearchSubsection>,
}

/// Matching settings for a search query within one sub-section.
pub struct SearchSubsection {
    pub subsection: &'static SubsectionDef,
    pub settings: Vec<Setting>,
}

/// Filter the visible sections and their sub-sections against `query`.
pub fn search_sections(query: &str) -> Vec<SearchSection> {
    visible_sections()
        .filter_map(|section| {
            let subsections: Vec<SearchSubsection> = section
                .subsections
                .iter()
                .filter_map(|subsection| {
                    let settings: Vec<Setting> = subsection
                        .settings
                        .iter()
                        .copied()
                        .filter(|setting| {
                            matching::words(
                                &setting.search_text(section.title, subsection.title),
                                query,
                            )
                        })
                        .collect();
                    (!settings.is_empty()).then_some(SearchSubsection {
                        subsection,
                        settings,
                    })
                })
                .collect();
            (!subsections.is_empty()).then_some(SearchSection {
                section,
                subsections,
            })
        })
        .collect()
}

impl SubsectionDef {
    /// Whether any setting in this sub-section matches `query`.
    pub fn matches(&self, section_title: &str, query: &str) -> bool {
        self.settings
            .iter()
            .any(|setting| matching::words(&setting.search_text(section_title, self.title), query))
    }
}

impl SectionDef {
    /// Whether any setting in this section matches `query`.
    pub fn matches(&self, query: &str) -> bool {
        self.subsections
            .iter()
            .any(|subsection| subsection.matches(self.title, query))
    }

    /// Position of `id` in this section's sub-sections, if present.
    pub fn subsection_index(&self, id: SubsectionId) -> Option<usize> {
        self.subsections
            .iter()
            .position(|subsection| subsection.id == id)
    }
}

impl Setting {
    pub const fn title(self) -> &'static str {
        match self {
            Self::ColorTheme => "Color theme",
            Self::Demosaic => "Demosaic algorithm",
            Self::NeuralModel => "Neural models",
            Self::Plugins => "Plugins",
            Self::OutputGamut => "Output gamut mapping",
            Self::AutoNoiseReduction => "Automatic noise reduction",
            Self::AllowAgentEdits => "Allow agents to edit photos",
            Self::CustomAgent => "Custom agent",
            Self::LibraryFolders => "Library folders",
            Self::SearchIndex => "Search index",
            Self::AutoAdvance => "Auto-advance",
            Self::WriteXmpSidecars => "Write ratings, labels and keywords to XMP sidecars",
            Self::WriteSmartPreviews => "Write smart previews",
            Self::DefaultCreator => "Default creator",
            Self::DefaultCopyright => "Default copyright",
            Self::PublishFolder => "Folder for published albums",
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
                "The default for photos whose edit names no method: how the sensor's color mosaic \
                 becomes full-color pixels, for the preview, 1:1 and export. Choose one for a \
                 single photo in the Develop panel."
            }
            Self::NeuralModel => {
                "Download Rohditor's Sky mask and upscale models, or install .dtmodel packages or \
                 ONNX models, and choose which one each task uses. Demosaic changes take effect \
                 after a restart."
            }
            Self::Plugins => {
                "Install plugin folders or .zip and .tar.gz archives, review their capabilities, \
                 and update or remove them. Adjustments run sandboxed on the CPU."
            }
            Self::OutputGamut => {
                "How colors outside sRGB are brought into it. Clipping is the most compatible."
            }
            Self::AutoNoiseReduction => {
                "Estimate each new photo's noise and start noisy ones with color noise \
                 reduction; low-ISO photos are left alone. Photos with saved edits keep them."
            }
            Self::AllowAgentEdits => {
                "Listen on a local socket so MCP agents (such as Claude Code) can read and edit \
                 photos in the current folder, all library folders and folders of open tabs. \
                 Edits to photos that are not open are saved to their sidecars."
            }
            Self::CustomAgent => {
                "The command of an agent that speaks the Agent Client Protocol (ACP), to choose in \
                 the Agent panel. Put arguments with spaces in double quotes and each environment \
                 variable on its own line. They are saved as plain text, so set secrets such as \
                 API keys in the environment Rohditor starts in instead."
            }
            Self::LibraryFolders => {
                "Root folders Rohditor watches and indexes in the background for cross-folder \
                 search and smart collections."
            }
            Self::SearchIndex => {
                "SQLite cache of capture metadata, marks and keywords. Sidecars stay the source \
                 of truth, so rebuilding loses nothing."
            }
            Self::AutoAdvance => {
                "Open the next photo after rating, labelling, picking or rejecting the open one \
                 by key, to cull a shoot one key per photo."
            }
            Self::WriteXmpSidecars => {
                "Keep each photo's .xmp file beside the RAW up to date, so Lightroom, Capture One \
                 and darktable show what you rate and label here. Only those properties are \
                 changed; the rest of the file stays as it is. Marks already in an .xmp file are \
                 always read."
            }
            Self::WriteSmartPreviews => {
                "Keep a small copy of each photo you open or edit beside the RAW (.rohsmart), for \
                 the phone app to edit instead of the RAW. Each takes about 1 to 3 MB. Outdated ones \
                 are renewed when you open their folder. They are written in the background."
            }
            Self::DefaultCreator => {
                "Written into exported files as who took the photo, unless the photo names \
                 someone itself."
            }
            Self::DefaultCopyright => {
                "Written into exported files as the copyright notice, unless the photo has its \
                 own."
            }
            Self::PublishFolder => {
                "The main folder: an album that you publish for the first time is proposed a folder \
                 of its own inside it."
            }
            Self::CpuOnly => {
                "Don't use the GPU for image processing. Takes effect after a restart."
            }
        }
    }

    /// What a search looks through.
    pub fn search_text(self, section: &str, subsection: &str) -> String {
        let extra = match self {
            Self::NeuralModel => " dtmodel onnx demosaic upscale mask license",
            Self::Plugins => {
                " wasm adjustment capability consent install update remove zip archive enable disable"
            }
            Self::AllowAgentEdits => " mcp claude socket live",
            Self::CustomAgent => " acp program arguments",
            Self::LibraryFolders => " roots directories watch scan folders",
            Self::SearchIndex => " sqlite database rebuild rescan metadata smart collection",
            Self::WriteXmpSidecars => " lightroom capture one darktable interoperability metadata",
            Self::WriteSmartPreviews => " mobile android rohsmart sync onedrive",
            Self::DefaultCreator | Self::DefaultCopyright => {
                " artist author photographer rights metadata credits"
            }
            Self::PublishFolder => " export publishing",
            _ => "",
        };
        format!(
            "{section} {subsection} {} {}{extra}",
            self.title(),
            self.description()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_section_id_resolves() {
        for id in [
            SectionId::Appearance,
            SectionId::Processing,
            SectionId::NeuralModels,
            SectionId::Plugins,
            SectionId::Editing,
            SectionId::Library,
            SectionId::Performance,
        ] {
            assert_eq!(section(id).id, id);
            assert!(!section(id).subsections.is_empty());
        }
    }

    #[test]
    fn search_matches_section_and_subsection_names() {
        let hardware = search_sections("hardware");
        assert_eq!(hardware.len(), 1);
        assert_eq!(hardware[0].section.id, SectionId::Performance);
        assert_eq!(hardware[0].subsections[0].settings, vec![Setting::CpuOnly]);

        let output = search_sections("output");
        assert_eq!(output.len(), 1);
        assert_eq!(output[0].section.id, SectionId::Processing);
        assert_eq!(output[0].subsections.len(), 1);
        assert_eq!(output[0].subsections[0].subsection.id, SubsectionId::Output);
    }

    #[test]
    fn search_finds_plugins_only_while_the_section_is_shown() {
        let plugins = search_sections("wasm");
        if !SHOW_PLUGINS_SECTION {
            assert!(plugins.is_empty());
            return;
        }
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].section.id, SectionId::Plugins);
        assert_eq!(plugins[0].subsections[0].settings, vec![Setting::Plugins]);
    }

    #[test]
    fn the_plugins_section_is_listed_only_while_shown() {
        let listed = visible_sections().any(|section| section.id == SectionId::Plugins);
        assert_eq!(listed, SHOW_PLUGINS_SECTION);
    }
}
