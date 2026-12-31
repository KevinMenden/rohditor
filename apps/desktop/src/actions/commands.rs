//! The list of commands: what the command palette shows and the keymap binds.

use gpui::{Action, SharedString};
use rohditor_core::{HDR_HEADROOM_STOPS_MAX, HDR_HEADROOM_STOPS_MIN};
use rohditor_edit::{AiMaskKind, DemosaicMethod, LensProfileSelection, WhiteBalancePreset};
use rohditor_engine::catalog::library::LibrarySort;
use rohditor_engine::open_document::BeforeBaseline;
use rohditor_engine::tools::CropAspect;
use rohditor_engine::view::ComparisonMode;
use rohditor_sidecar::marks::{ColorLabel, MAX_RATING, PickFlag};

use super::*;
use crate::panels::adjustments::{
    HIGHLIGHT_METHODS, RENDERINGS, method_label, rendering_label, sections,
};
use crate::panels::masks::Shape;
use crate::panels::settings::{COLOR_THEMES, DEMOSAICS};

/// Where a command's key works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyContext {
    /// In every window and dialog.
    Everywhere,
    /// The workspace, so that menus and dialogs get the keys while they are open.
    Workspace,
    /// While the photo has the focus: the key also presses the focused control.
    Photo,
    /// While painting a mask.
    Painting,
    /// While the retouch tool is active.
    Retouching,
    /// Where a brush is used: painting a mask or retouching.
    Brushes,
    /// While the crop tool is active.
    Cropping,
    /// Where two photos are compared, or chosen for it.
    Compare,
}

/// An entry of the command palette and, when it has a key, of the keymap.
pub struct Command {
    pub name: SharedString,
    pub key: Option<&'static str>,
    pub context: KeyContext,
    pub action: Box<dyn Action>,
}

/// A command whose key works in the whole workspace, unless [`Command::in_context`] says else.
fn command(
    name: impl Into<SharedString>,
    key: Option<&'static str>,
    action: impl Action,
) -> Command {
    Command {
        name: name.into(),
        key,
        context: KeyContext::Workspace,
        action: Box::new(action),
    }
}

/// Compare the edit with itself, developed with `method`.
fn compare_demosaic(method: DemosaicMethod) -> Command {
    command(
        format!("view: compare with the {} demosaic", method.label()),
        None,
        CompareWith(BeforeBaseline::Demosaic(method)),
    )
}

impl Command {
    const fn in_context(mut self, context: KeyContext) -> Self {
        self.context = context;
        self
    }
}

/// All commands. Of two with the same key, the later one comes first where both are bound.
pub fn commands() -> Vec<Command> {
    [
        library_commands(),
        edit_commands(),
        develop_commands(),
        crop_commands(),
        photo_commands(),
        mask_commands(),
        view_commands(),
        app_commands(),
        sorting_commands(),
        marking_commands(),
        develop_choices(),
        crop_aspects(),
        mask_shapes(),
        rendering_and_settings_choices(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Opening, finding and choosing photos.
fn library_commands() -> Vec<Command> {
    vec![
        command("file: open", Some("secondary-o"), OpenFile),
        command("file: open folder", Some("secondary-k"), OpenFolder),
        command("file: refresh folders", Some("f5"), RefreshFolders),
        command(
            "library: search photos",
            Some("secondary-shift-f"),
            SearchLibrary,
        ),
        command("library: rescan search index", None, RescanIndex),
        command(
            "library: write smart previews of the shown folder",
            None,
            WriteSmartPreviews,
        ),
        command("library: rebuild search index", None, RebuildIndex),
        command("file: close", Some("secondary-w"), CloseFile),
        command("file: save edits", Some("secondary-s"), Save),
        command("file: export", Some("secondary-e"), Export),
        command(
            "file: export selected photos",
            Some("secondary-shift-e"),
            ExportSelection,
        ),
        command("photo: next", Some("right"), NextPhoto),
        command("photo: previous", Some("left"), PreviousPhoto),
        command("photo: select all", Some("secondary-a"), SelectAllPhotos),
        // Culling, with the keys of other editors. Before the crop's own X, which comes first
        // while cropping.
        command("photo: pick", Some("p"), FlagPhotos(PickFlag::Picked)),
        command("photo: reject", Some("x"), FlagPhotos(PickFlag::Rejected)),
        command("photo: unflag", Some("u"), FlagPhotos(PickFlag::Unflagged)),
        command("album: new album", None, NewAlbum),
        command("album: add selected photos to album", None, AddToAlbum),
        command(
            "album: remove selected photos from album",
            None,
            RemoveFromAlbum,
        ),
        command("album: publish the shown album", None, PublishAlbum),
    ]
}

fn edit_commands() -> Vec<Command> {
    vec![
        command("edit: undo", Some("secondary-z"), Undo),
        command("edit: redo", Some("secondary-shift-z"), Redo),
        command(
            "edit: copy settings",
            Some("secondary-shift-c"),
            CopySettings,
        ),
        command(
            "edit: paste settings",
            Some("secondary-shift-v"),
            PasteSettings,
        ),
        command(
            "edit: sync settings",
            Some("secondary-shift-s"),
            SyncSettings,
        ),
    ]
}

fn develop_commands() -> Vec<Command> {
    vec![
        command("develop: auto tone", Some("secondary-u"), AutoTone),
        command("develop: auto noise reduction", None, AutoNoiseReduction),
        command("develop: auto white balance", None, AutoWhiteBalance),
        command(
            "develop: reset adjustments",
            Some("secondary-shift-r"),
            ResetAdjustments,
        ),
        command(
            "develop: import camera profile (DCP)",
            None,
            ImportCameraProfile,
        ),
        command("develop: import LUTs (.cube)", None, ImportLuts),
        command("develop: remove LUT", None, RemoveLut),
        command("develop: apply preset", Some("shift-p"), ApplyPreset),
        command(
            "develop: apply preset to selected photos",
            None,
            ApplyPresetToSelection,
        ),
        command("develop: save as preset", None, SavePreset),
        command(
            "develop: import Lightroom presets (.xmp, .lrtemplate)",
            None,
            ImportLightroomPresets,
        ),
        command("develop: new snapshot", None, NewSnapshot),
        command("develop: choose lens profile", None, ChooseLens),
        command(
            "develop: lens profile automatic",
            None,
            SetLensProfile(LensProfileSelection::Automatic),
        ),
        command(
            "develop: lens profile embedded",
            None,
            SetLensProfile(LensProfileSelection::Embedded),
        ),
        command(
            "develop: lens profile off",
            None,
            SetLensProfile(LensProfileSelection::Off),
        ),
        command("develop: pick white balance", Some("w"), PickWhiteBalance),
        command("develop: pick mixer color", None, PickMixerColor),
        command(
            "develop: toggle black and white",
            Some("v"),
            ToggleBlackAndWhite,
        ),
        command("develop: adjust tone on the photo", Some("t"), TargetTone),
        command(
            "develop: adjust tone sliders on the photo",
            Some("shift-t"),
            TargetToneSliders,
        ),
    ]
}

/// The edit and crop tools.
fn crop_commands() -> Vec<Command> {
    vec![
        command("tool: edit", Some("e"), EditTool),
        command("tool: crop", Some("c"), CropTool),
        command("crop: lock ratio", None, LockCrop),
        command("crop: flip ratio", Some("x"), FlipCrop).in_context(KeyContext::Cropping),
        command("crop: reset", None, ResetCrop),
        command("crop: straighten along a line", None, StraightenLine),
        command(
            "crop: correct perspective along two guides",
            None,
            KeystoneGuides,
        ),
    ]
}

fn photo_commands() -> Vec<Command> {
    vec![
        command("photo: create virtual copy", None, CreateVirtualCopy),
        command("photo: delete virtual copy", None, DeleteVirtualCopy),
        command("photo: merge selected photos", None, MergePhotos),
        command("photo: rotate left", Some("shift-r"), RotateLeft),
        command("photo: rotate right", Some("r"), RotateRight),
        command("photo: flip horizontal", Some("shift-h"), FlipHorizontal),
        command("photo: flip vertical", Some("shift-v"), FlipVertical),
    ]
}

/// The mask and retouch tools, which share the brush.
fn mask_commands() -> Vec<Command> {
    vec![
        command("tool: retouch", Some("q"), RetouchTool),
        command("tool: masks", Some("m"), MasksTool),
        command("masks: delete selected shape", Some("delete"), DeleteMask),
        command("masks: rename mask", Some("f2"), RenameMask),
        command("masks: enable or disable mask", None, ToggleMask),
        command("masks: move mask up", Some("alt-up"), MoveMaskUp),
        command("masks: move mask down", Some("alt-down"), MoveMaskDown),
        command("masks: show or hide the mask", Some("o"), ToggleMaskOverlay),
        command("masks: paint selected brush", Some("b"), PaintMask),
        command("masks: pick colors", None, PickMaskColors),
        // After the tool with the same key, so that it comes first while painting.
        command("masks: erase or paint", Some("e"), ToggleErase).in_context(KeyContext::Painting),
        // After the mask with the same key, so that it comes first while retouching.
        command("retouch: delete selected spot", Some("delete"), DeleteSpot)
            .in_context(KeyContext::Retouching),
        command("tool: larger brush", Some("]"), GrowBrush).in_context(KeyContext::Brushes),
        command("tool: smaller brush", Some("["), ShrinkBrush).in_context(KeyContext::Brushes),
        command("tool: softer brush", Some("}"), SoftenBrush).in_context(KeyContext::Brushes),
        command("tool: harder brush", Some("{"), HardenBrush).in_context(KeyContext::Brushes),
        command("tool: apply", Some("enter"), ApplyTool).in_context(KeyContext::Photo),
    ]
}

fn view_commands() -> Vec<Command> {
    vec![
        command("view: zoom to fit", Some("secondary-0"), ZoomToFit),
        command(
            "view: actual pixels (1:1)",
            Some("secondary-1"),
            ActualPixels,
        ),
        command("view: toggle clipping overlay", Some("j"), ToggleClipping),
        command(
            "view: toggle HDR headroom overlay",
            Some("shift-j"),
            ToggleHdrHeadroom,
        ),
        command(
            "view: compare before",
            Some("\\"),
            ToggleComparison(ComparisonMode::Before),
        ),
        command(
            "view: compare split",
            Some("y"),
            ToggleComparison(ComparisonMode::Split),
        ),
        command(
            "view: compare split top/bottom",
            Some("shift-y"),
            ToggleComparison(ComparisonMode::SplitTopBottom),
        ),
        command(
            "view: compare side by side",
            None,
            ToggleComparison(ComparisonMode::SideBySide),
        ),
        // After the crop tool with the same key, so that it comes first where it is bound.
        command("view: compare two photos", Some("c"), ComparePhotos)
            .in_context(KeyContext::Compare),
        command(
            "view: switch between compared photos",
            Some("s"),
            SwitchComparedPhoto,
        )
        .in_context(KeyContext::Compare),
        command(
            "view: link zoom of compared photos",
            Some("l"),
            ToggleLinkedZoom,
        )
        .in_context(KeyContext::Compare),
        command(
            "view: compare with the default development",
            None,
            CompareWith(BeforeBaseline::Default),
        ),
        command(
            "view: compare with the photo as opened",
            None,
            CompareWith(BeforeBaseline::AtOpen),
        ),
        compare_demosaic(DemosaicMethod::Amaze),
        compare_demosaic(DemosaicMethod::Rcd),
        compare_demosaic(DemosaicMethod::MalvarHeCutler),
        compare_demosaic(DemosaicMethod::Neural),
        command(
            "view: use the compared demosaic method",
            None,
            UseComparedDemosaic,
        ),
        command("view: toggle files panel", Some("secondary-b"), ToggleFiles),
        command("view: files", None, ShowFiles),
        command("view: albums", None, ShowAlbums),
        command(
            "view: toggle agent panel",
            Some("secondary-?"),
            ToggleAgentPanel,
        ),
        command("agent: new thread", None, NewAgentThread),
        command(
            "view: toggle filmstrip",
            Some("secondary-j"),
            ToggleFilmstrip,
        ),
        command(
            "view: toggle develop panel",
            Some("secondary-r"),
            ToggleDevelop,
        ),
        command("view: toggle diagnostics", None, ToggleDiagnostics),
        command("view: gallery", Some("g"), ShowGallery),
        command("view: editor", None, ShowEditor),
        command(
            "view: focus adjustments",
            Some("secondary-d"),
            FocusAdjustments,
        ),
        command(
            "view: search adjustments",
            Some("secondary-f"),
            SearchAdjustments,
        ),
    ]
}

/// The keys that mean something everywhere, and the app itself.
fn app_commands() -> Vec<Command> {
    let mut commands = vec![
        command("view: focus photo", Some("escape"), FocusPhoto),
        // After what else the key does, so that it comes first.
        command("tool: cancel", Some("escape"), CancelTool),
        command(
            "view: command palette",
            Some("secondary-shift-p"),
            ToggleCommandPalette,
        ),
        command("rohditor: settings", Some("secondary-,"), OpenSettings),
        command("rohditor: quit", Some("secondary-q"), Quit).in_context(KeyContext::Everywhere),
    ];
    // Only macOS hides an app as a whole; its menu bar has the entry (`app_menu.rs`).
    if cfg!(target_os = "macos") {
        commands.push(command("rohditor: hide", Some("secondary-h"), Hide));
    }
    commands
}

fn sorting_commands() -> Vec<Command> {
    let sorting = LibrarySort::ALL.into_iter().map(|sort| {
        let name = format!("photo: sort by {}", sort.label().to_lowercase());
        command(name, None, SortPhotos(sort))
    });
    sorting.collect()
}

/// The digit keys rate, as in other editors: 0 to 5 for the stars, and 6 to 9 for the labels
/// Red, Yellow, Green and Blue.
fn marking_commands() -> Vec<Command> {
    const RATING_KEYS: [&str; 6] = ["0", "1", "2", "3", "4", "5"];
    const LABEL_KEYS: [Option<&str>; 5] = [Some("6"), Some("7"), Some("8"), Some("9"), None];
    let mut commands = Vec::new();
    for rating in 0..=MAX_RATING {
        let name = match rating {
            0 => "photo: no stars".to_owned(),
            1 => "photo: rate 1 star".to_owned(),
            _ => format!("photo: rate {rating} stars"),
        };
        let key = Some(RATING_KEYS[usize::from(rating)]);
        commands.push(command(name, key, RatePhotos(rating)));
    }
    for (label, key) in ColorLabel::ALL.into_iter().zip(LABEL_KEYS) {
        let name = format!("photo: label {}", label.label().to_lowercase());
        commands.push(command(name, key, LabelPhotos(Some(label))));
    }
    commands.push(command("photo: no label", None, LabelPhotos(None)));
    for rating in 0..=MAX_RATING {
        let name = match rating {
            0 => "photo: show any rating".to_owned(),
            1 => "photo: show 1 star or more".to_owned(),
            _ => format!("photo: show {rating} stars or more"),
        };
        commands.push(command(name, None, FilterByRating(rating)));
    }
    commands.push(command("photo: show any label", None, FilterByLabel(None)));
    commands.extend(ColorLabel::ALL.into_iter().map(|label| {
        let name = format!("photo: show only {}", label.label().to_lowercase());
        command(name, None, FilterByLabel(Some(label)))
    }));
    commands.push(command("photo: show any flag", None, FilterByFlag(None)));
    commands.extend(PickFlag::ALL.into_iter().map(|flag| {
        let name = format!("photo: show only {}", flag.label().to_lowercase());
        command(name, None, FilterByFlag(Some(flag)))
    }));
    commands
}

/// The choices of the develop panel, one command each.
fn develop_choices() -> Vec<Command> {
    let resets = sections().map(|section| {
        let section = section.section;
        let name = format!("develop: reset {}", section.label().to_lowercase());
        command(name, None, ResetSection(section))
    });
    let highlights = HIGHLIGHT_METHODS.into_iter().map(|method| {
        let name = format!(
            "develop: highlight reconstruction {}",
            method_label(method).to_lowercase()
        );
        command(name, None, SetHighlightMethod(method))
    });
    let white_balances = WhiteBalancePreset::ALL.into_iter().map(|preset| {
        let name = format!("develop: white balance {}", preset.label().to_lowercase());
        command(name, None, SetWhiteBalance(preset))
    });
    resets.chain(highlights).chain(white_balances).collect()
}

fn crop_aspects() -> Vec<Command> {
    let aspects = CropAspect::ALL.into_iter().map(|aspect| {
        let name = format!("crop: aspect {}", aspect.label().to_lowercase());
        command(name, None, SetCropAspect(aspect))
    });
    aspects.collect()
}

/// New masks, and shapes to add to one.
fn mask_shapes() -> Vec<Command> {
    let mut commands = Vec::new();
    for shape in Shape::ALL {
        let name = shape.name();
        commands.push(command(format!("masks: new {name}"), None, NewMask(shape)));
        commands.extend(shape.modes().iter().map(|&mode| {
            let name = format!("masks: {} {name}", mode.label().to_lowercase());
            command(name, None, AddToMask { shape, mode })
        }));
    }
    commands.extend(AiMaskKind::DETECTED.into_iter().map(|kind| {
        let name = format!("masks: new {} mask", kind.label().to_lowercase());
        command(name, None, NewAiMask(kind))
    }));
    commands.push(command("masks: select object", None, SelectObject));
    commands.push(command("masks: stop finding the mask", None, CancelAiMask));
    commands
}

/// How photos are rendered and the app looks, one command for each choice.
fn rendering_and_settings_choices() -> Vec<Command> {
    let renderings = RENDERINGS.into_iter().map(|rendering| {
        let name = format!(
            "develop: rendering {}",
            rendering_label(rendering).to_lowercase()
        );
        command(name, None, SetRendering(rendering))
    });
    let demosaics = DEMOSAICS.into_iter().map(|(algorithm, label)| {
        let name = format!("settings: demosaic {}", label.to_lowercase());
        command(name, None, SetDemosaic(algorithm))
    });
    let themes = COLOR_THEMES.into_iter().map(|(color_theme, label)| {
        let name = format!("settings: color theme {}", label.to_lowercase());
        command(name, None, SetColorTheme(color_theme))
    });
    let headrooms = (HDR_HEADROOM_STOPS_MIN..=HDR_HEADROOM_STOPS_MAX).map(|stops| {
        let name = if stops == 1 {
            "view: HDR headroom 1 stop".to_owned()
        } else {
            format!("view: HDR headroom {stops} stops")
        };
        command(name, None, SetHdrHeadroom(stops))
    });
    (renderings.chain(demosaics).chain(themes))
        .chain(headrooms)
        .collect()
}
