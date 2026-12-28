//! Everything the user can do by key, button or command palette.

use gpui::{
    Action, App, KeyBinding, Keystroke, Modifiers, NoAction, OperatingSystem, SharedString, actions,
};
use rohditor_core::{HDR_HEADROOM_STOPS_MAX, HDR_HEADROOM_STOPS_MIN};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{
    AiMaskKind, HighlightMethod, LensProfileSelection, MaskMode, RecipeSection,
    RenderingProfileSelection, WhiteBalancePreset,
};
use rohditor_engine::catalog::grid::GridStep;
use rohditor_engine::catalog::library::LibrarySort;
use rohditor_engine::open_document::BeforeBaseline;
use rohditor_engine::settings::ColorTheme;
use rohditor_engine::tools::CropAspect;
use rohditor_engine::view::ComparisonMode;
use rohditor_sidecar::marks::{ColorLabel, MAX_RATING, PickFlag};

use crate::panels::adjustments::{
    HIGHLIGHT_METHODS, RENDERINGS, method_label, rendering_label, sections,
};
use crate::panels::masks::Shape;
use crate::panels::settings::{COLOR_THEMES, DEMOSAICS};
use crate::{panels, ui};

actions!(
    rohditor,
    [
        OpenFile,
        OpenFolder,
        RefreshFolders,
        SearchLibrary,
        RescanIndex,
        RebuildIndex,
        WriteSmartPreviews,
        CloseFile,
        NextPhoto,
        PreviousPhoto,
        SelectAllPhotos,
        NewAlbum,
        AddToAlbum,
        RemoveFromAlbum,
        Save,
        Export,
        ExportSelection,
        CreateVirtualCopy,
        DeleteVirtualCopy,
        MergePhotos,
        Undo,
        Redo,
        CopySettings,
        PasteSettings,
        SyncSettings,
        ResetAdjustments,
        AutoTone,
        AutoNoiseReduction,
        AutoWhiteBalance,
        ImportCameraProfile,
        ImportLuts,
        RemoveLut,
        ChooseLens,
        ApplyPreset,
        ApplyPresetToSelection,
        SavePreset,
        NewSnapshot,
        PickWhiteBalance,
        PickMixerColor,
        ToggleBlackAndWhite,
        TargetTone,
        TargetToneSliders,
        EditTool,
        CropTool,
        LockCrop,
        FlipCrop,
        ResetCrop,
        StraightenLine,
        KeystoneGuides,
        RotateLeft,
        RotateRight,
        FlipHorizontal,
        FlipVertical,
        RetouchTool,
        DeleteSpot,
        MasksTool,
        DeleteMask,
        RenameMask,
        ToggleMask,
        MoveMaskUp,
        MoveMaskDown,
        ToggleMaskOverlay,
        PaintMask,
        PickMaskColors,
        SelectObject,
        ToggleErase,
        GrowBrush,
        ShrinkBrush,
        SoftenBrush,
        HardenBrush,
        ApplyTool,
        CancelTool,
        CancelAiMask,
        ZoomToFit,
        ActualPixels,
        ToggleClipping,
        ToggleHdrHeadroom,
        ComparePhotos,
        SwitchComparedPhoto,
        ToggleLinkedZoom,
        ToggleFiles,
        ShowFiles,
        ShowAlbums,
        ToggleAgentPanel,
        NewAgentThread,
        ToggleFilmstrip,
        ToggleDevelop,
        ShowGallery,
        ShowEditor,
        FocusAdjustments,
        SearchAdjustments,
        FocusPhoto,
        ToggleCommandPalette,
        OpenSettings,
        ToggleDiagnostics,
        Hide,
        Quit,
    ]
);

/// Choose the HDR headroom ceiling, in stops above diffuse white, used by both the headroom
/// preview overlay and gain-map JPEG export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct SetHdrHeadroom(pub u8);

/// Export these photos (or **Virtual copies**) with one set of options. `ExportSelection` is the
/// same for the selected photos.
#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct ExportPhotos(pub Vec<rohditor_sidecar::PhotoId>);

/// Write the smart previews of this folder and its subfolders. [`WriteSmartPreviews`] does the same
/// for the folder shown.
#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct WriteSmartPreviewsOf(pub std::path::PathBuf);

/// Restore the photo's defaults in one section.
#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct ResetSection(pub RecipeSection);

/// Choose how clipped highlights are treated.
#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct SetHighlightMethod(pub HighlightMethod);

#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct SetWhiteBalance(pub WhiteBalancePreset);

#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct SetRendering(pub RenderingProfileSelection);

#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct SetLensProfile(pub LensProfileSelection);

#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct SetCropAspect(pub CropAspect);

/// Compare the edit with its before in this mode, or stop when it is shown already.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct ToggleComparison(pub ComparisonMode);

/// Choose what the before of a comparison shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct CompareWith(pub BeforeBaseline);

/// Choose the order of the photos shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct SortPhotos(pub LibrarySort);

/// Move the gallery's cursor, which selects the photo it lands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct MoveCursor(pub GridStep);

/// Give the selected photos this many stars; 0 takes them away. While two photos are compared,
/// this and the other marks go to the active one instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct RatePhotos(pub u8);

/// A click on one of a photo's stars. It rates that photo, and the other selected photos too if
/// it is one of them. Unlike [`RatePhotos`] it never auto-advances, so that a second click can
/// take the rating away.
#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct RatePhoto {
    pub photo: rohditor_sidecar::PhotoId,
    pub rating: u8,
}

/// Give the selected photos this color label, or take it away when they all have it already.
/// `None` takes any label away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct LabelPhotos(pub Option<ColorLabel>);

/// Show only the photos with at least this many stars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct FilterByRating(pub u8);

/// Show only the photos with this color label, or with any.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct FilterByLabel(pub Option<ColorLabel>);

/// Pick or reject the selected photos, or take their flag away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct FlagPhotos(pub PickFlag);

/// Show only the photos with this pick flag, or with any.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct FilterByFlag(pub Option<PickFlag>);

/// Choose the demosaic algorithm, an app setting used for every photo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct SetDemosaic(pub DemosaicAlgorithm);

/// Choose the color theme, an app setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct SetColorTheme(pub ColorTheme);

/// Make a new mask of a shape.
#[derive(Debug, Clone, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct NewMask(pub Shape);

/// Make a new mask of what a model finds on the photo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct NewAiMask(pub AiMaskKind);

/// Add a shape to the selected mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Action)]
#[action(namespace = rohditor, no_json)]
pub struct AddToMask {
    pub shape: Shape,
    pub mode: MaskMode,
}

/// An entry of the command palette and, when it has a key, of the keymap.
pub struct Command {
    pub name: SharedString,
    pub key: Option<&'static str>,
    pub action: Box<dyn Action>,
}

fn command(
    name: impl Into<SharedString>,
    key: Option<&'static str>,
    action: impl Action,
) -> Command {
    Command {
        name: name.into(),
        key,
        action: Box::new(action),
    }
}

pub fn commands() -> Vec<Command> {
    let mut commands = vec![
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
        command("tool: edit", Some("e"), EditTool),
        command("tool: crop", Some("c"), CropTool),
        command("crop: lock ratio", None, LockCrop),
        command("crop: flip ratio", Some("x"), FlipCrop),
        command("crop: reset", None, ResetCrop),
        command("crop: straighten along a line", None, StraightenLine),
        command(
            "crop: correct perspective along two guides",
            None,
            KeystoneGuides,
        ),
        command("photo: create virtual copy", None, CreateVirtualCopy),
        command("photo: delete virtual copy", None, DeleteVirtualCopy),
        command("photo: merge selected photos", None, MergePhotos),
        command("photo: rotate left", Some("shift-r"), RotateLeft),
        command("photo: rotate right", Some("r"), RotateRight),
        command("photo: flip horizontal", Some("shift-h"), FlipHorizontal),
        command("photo: flip vertical", Some("shift-v"), FlipVertical),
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
        command("masks: erase or paint", Some("e"), ToggleErase),
        // After the mask with the same key, so that it comes first while retouching.
        command("retouch: delete selected spot", Some("delete"), DeleteSpot),
        command("tool: larger brush", Some("]"), GrowBrush),
        command("tool: smaller brush", Some("["), ShrinkBrush),
        command("tool: softer brush", Some("}"), SoftenBrush),
        command("tool: harder brush", Some("{"), HardenBrush),
        command("tool: apply", Some("enter"), ApplyTool),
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
        command("view: compare two photos", Some("c"), ComparePhotos),
        command(
            "view: switch between compared photos",
            Some("s"),
            SwitchComparedPhoto,
        ),
        command(
            "view: link zoom of compared photos",
            Some("l"),
            ToggleLinkedZoom,
        ),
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
        command("view: focus photo", Some("escape"), FocusPhoto),
        // After what else the key does, so that it comes first.
        command("tool: cancel", Some("escape"), CancelTool),
        command(
            "view: command palette",
            Some("secondary-shift-p"),
            ToggleCommandPalette,
        ),
        command("rohditor: settings", Some("secondary-,"), OpenSettings),
        command("rohditor: quit", Some("secondary-q"), Quit),
    ];
    // Only macOS hides an app as a whole; its menu bar has the entry (`app_menu.rs`).
    if cfg!(target_os = "macos") {
        commands.push(command("rohditor: hide", Some("secondary-h"), Hide));
    }
    commands.extend(LibrarySort::ALL.into_iter().map(|sort| {
        let name = format!("photo: sort by {}", sort.label().to_lowercase());
        command(name, None, SortPhotos(sort))
    }));
    commands.extend(marking_commands());
    commands.extend(sections().map(|section| {
        let section = section.section;
        let name = format!("develop: reset {}", section.label().to_lowercase());
        command(name, None, ResetSection(section))
    }));
    commands.extend(HIGHLIGHT_METHODS.into_iter().map(|method| {
        let name = format!(
            "develop: highlight reconstruction {}",
            method_label(method).to_lowercase()
        );
        command(name, None, SetHighlightMethod(method))
    }));
    commands.extend(WhiteBalancePreset::ALL.into_iter().map(|preset| {
        let name = format!("develop: white balance {}", preset.label().to_lowercase());
        command(name, None, SetWhiteBalance(preset))
    }));
    commands.extend(CropAspect::ALL.into_iter().map(|aspect| {
        let name = format!("crop: aspect {}", aspect.label().to_lowercase());
        command(name, None, SetCropAspect(aspect))
    }));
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
    commands.extend(RENDERINGS.into_iter().map(|rendering| {
        let name = format!(
            "develop: rendering {}",
            rendering_label(rendering).to_lowercase()
        );
        command(name, None, SetRendering(rendering))
    }));
    commands.extend(DEMOSAICS.into_iter().map(|(algorithm, label)| {
        let name = format!("settings: demosaic {}", label.to_lowercase());
        command(name, None, SetDemosaic(algorithm))
    }));
    commands.extend(COLOR_THEMES.into_iter().map(|(color_theme, label)| {
        let name = format!("settings: color theme {}", label.to_lowercase());
        command(name, None, SetColorTheme(color_theme))
    }));
    commands.extend(
        (HDR_HEADROOM_STOPS_MIN..=HDR_HEADROOM_STOPS_MAX).map(|stops| {
            let name = if stops == 1 {
                "view: HDR headroom 1 stop".to_owned()
            } else {
                format!("view: HDR headroom {stops} stops")
            };
            command(name, None, SetHdrHeadroom(stops))
        }),
    );
    commands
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

impl Command {
    /// The entry that runs `action`, which must be in the list.
    pub fn of(action: &dyn Action) -> Self {
        commands()
            .into_iter()
            .find(|command| command.action.partial_eq(action))
            .expect("every action has a command")
    }

    /// `view: zoom to fit` as `Zoom to fit`.
    pub fn title(&self) -> String {
        let name = self
            .name
            .split_once(": ")
            .map_or(self.name.as_str(), |(_, name)| name);
        capitalized(name)
    }

    pub fn key_label(&self) -> Option<String> {
        self.key.map(key_label)
    }
}

fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

/// `secondary-shift-p` as `Ctrl+Shift+P`, or as `⇧⌘P` on macOS, where the secondary key is Cmd.
///
/// The key is read the way GPUI reads it for the binding, so the label names what is bound, a
/// `-` key (`secondary--`) included.
pub fn key_label(key: &str) -> String {
    match Keystroke::parse_with_os(key, host_os()) {
        Ok(keystroke) => keystroke_label(
            keystroke.modifiers,
            &keystroke.key,
            cfg!(target_os = "macos"),
        ),
        Err(_) => key.to_owned(),
    }
}

/// The OS this build runs on, which decides what `secondary-` means in a key. Labels are made
/// without an `App` at hand, so this is read from the target rather than from GPUI.
fn host_os() -> OperatingSystem {
    if cfg!(target_os = "macos") {
        OperatingSystem::Mac
    } else if cfg!(target_os = "windows") {
        OperatingSystem::Windows
    } else {
        OperatingSystem::Linux
    }
}

/// `held` and `key` as macOS writes them (`⇧⌘P`) when `mac`, or else as `Ctrl+Shift+P`. Takes the
/// platform as an argument so that both spellings are tested everywhere.
fn keystroke_label(held: Modifiers, key: &str, mac: bool) -> String {
    let key = capitalized(key);
    if mac {
        // Apple's order: Function, Control, Option, Shift, Command.
        let glyphs = [
            (held.function, "fn"),
            (held.control, "⌃"),
            (held.alt, "⌥"),
            (held.shift, "⇧"),
            (held.platform, "⌘"),
        ];
        return glyphs
            .into_iter()
            .filter_map(|(down, glyph)| down.then_some(glyph))
            .chain([key.as_str()])
            .collect();
    }
    let names = [
        (held.control, "Ctrl"),
        (held.alt, "Alt"),
        (held.shift, "Shift"),
        (held.platform, "Super"),
        (held.function, "Fn"),
    ];
    names
        .into_iter()
        .filter_map(|(down, name)| down.then_some(name))
        .chain([key.as_str()])
        .collect::<Vec<_>>()
        .join("+")
}

pub fn bind_keys(cx: &mut App) {
    let app: &App = cx;
    let bindings = commands().into_iter().filter_map(|command| {
        // The workspace context, so that menus and dialogs get the keys while they are open.
        // Quitting always works.
        let context = if command.action.partial_eq(&Quit) {
            None
        } else if command.action.partial_eq(&ApplyTool) {
            // Enter also presses the focused control.
            Some(context(PHOTO_CONTEXT))
        } else if command.action.partial_eq(&ToggleErase) {
            Some(context(PAINTING_CONTEXT))
        } else if is_for_brushes(command.action.as_ref()) {
            Some(brush_context())
        } else if command.action.partial_eq(&DeleteSpot) {
            Some(context(RETOUCHING_CONTEXT))
        } else if command.action.partial_eq(&FlipCrop) {
            // Its X rejects the photo outside the crop tool.
            Some(context(CROPPING_CONTEXT))
        } else if is_for_comparing(command.action.as_ref()) {
            // The C is the crop tool elsewhere.
            Some(context(COMPARE_CONTEXT))
        } else {
            Some(context(WORKSPACE_CONTEXT))
        };
        KeyBinding::load(command.key?, command.action, context, false, None, app).ok()
    });
    let bindings: Vec<_> = bindings.collect();
    cx.bind_keys(bindings);
    let [larger, smaller] = BRUSH_SIZE_KEYS;
    for context in [PAINTING_CONTEXT, RETOUCHING_CONTEXT] {
        cx.bind_keys([
            KeyBinding::new(larger, GrowBrush, Some(context)),
            KeyBinding::new(smaller, ShrinkBrush, Some(context)),
        ]);
    }
    cx.bind_keys(letters_to_type());
    ui::keys::bind(cx);
    panels::controls::bind_keys(cx);
    panels::develop::bind_keys(cx);
    panels::file_tree::bind_keys(cx);
    panels::albums::bind_keys(cx);
    panels::gallery::bind_keys(cx);
}

/// Commands with a plain letter as their key, or a capital one, leave it alone in text inputs.
fn letters_to_type() -> Vec<KeyBinding> {
    let letters = commands().into_iter().filter_map(|command| command.key);
    letters
        .filter(|key| key.len() == 1 || key.starts_with("shift-"))
        .chain(BRUSH_SIZE_KEYS)
        .map(|key| KeyBinding::new(key, NoAction, Some(ui::text_input::CONTEXT)))
        .collect()
}

/// Larger and smaller, besides the brackets, which many keyboard layouts only have with AltGr.
const BRUSH_SIZE_KEYS: [&str; 2] = ["+", "-"];

/// Whether the action's key means it only where a brush is used: painting a mask or retouching.
fn is_for_brushes(action: &dyn Action) -> bool {
    let brush: [&dyn Action; 4] = [&GrowBrush, &ShrinkBrush, &SoftenBrush, &HardenBrush];
    brush.iter().any(|one| one.partial_eq(action))
}

/// Whether the action's key means it only where two photos are compared, or chosen for it.
fn is_for_comparing(action: &dyn Action) -> bool {
    let comparing: [&dyn Action; 3] = [&ComparePhotos, &SwitchComparedPhoto, &ToggleLinkedZoom];
    comparing.iter().any(|one| one.partial_eq(action))
}

pub const WORKSPACE_CONTEXT: &str = "Workspace";
/// Added while the photo has the focus.
pub const PHOTO_CONTEXT: &str = "Photo";
/// Added instead of [`PHOTO_CONTEXT`] while the gallery is shown and nothing else has the focus.
pub const GALLERY_CONTEXT: &str = "Gallery";
/// Added while painting a mask.
pub const PAINTING_CONTEXT: &str = "Painting";
/// Added while the retouch tool is active.
pub const RETOUCHING_CONTEXT: &str = "Retouching";
/// Added while the crop tool is active.
pub const CROPPING_CONTEXT: &str = "Cropping";
/// Added in the gallery, where two photos are chosen to compare, and while they are compared.
pub const COMPARE_CONTEXT: &str = "Compare";

fn context(name: &'static str) -> std::rc::Rc<gpui::KeyBindingContextPredicate> {
    std::rc::Rc::new(gpui::KeyBindingContextPredicate::Identifier(name.into()))
}

fn brush_context() -> std::rc::Rc<gpui::KeyBindingContextPredicate> {
    std::rc::Rc::new(gpui::KeyBindingContextPredicate::Or(
        Box::new(gpui::KeyBindingContextPredicate::Identifier(
            PAINTING_CONTEXT.into(),
        )),
        Box::new(gpui::KeyBindingContextPredicate::Identifier(
            RETOUCHING_CONTEXT.into(),
        )),
    ))
}

#[cfg(test)]
mod tests {
    use gpui::Modifiers;

    use super::{commands, host_os, key_label, keystroke_label};

    #[test]
    fn keys_are_labeled_for_the_platform() {
        let labels = ["secondary-shift-p", "alt-up", "f2", "secondary-,"].map(key_label);
        if cfg!(target_os = "macos") {
            assert_eq!(labels, ["⇧⌘P", "⌥Up", "F2", "⌘,"]);
        } else {
            assert_eq!(labels, ["Ctrl+Shift+P", "Alt+Up", "F2", "Ctrl+,"]);
        }
    }

    /// Both spellings, whichever platform runs the test.
    #[test]
    fn modifiers_are_spelled_as_each_platform_does() {
        let every = Modifiers {
            control: true,
            alt: true,
            shift: true,
            platform: true,
            function: true,
        };
        assert_eq!(keystroke_label(every, "p", true), "fn⌃⌥⇧⌘P");
        assert_eq!(
            keystroke_label(every, "p", false),
            "Ctrl+Alt+Shift+Super+Fn+P"
        );
        let cmd_shift = Modifiers {
            platform: true,
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(keystroke_label(cmd_shift, "up", true), "⇧⌘Up");
        let none = Modifiers::default();
        assert_eq!(keystroke_label(none, "f2", true), "F2");
        assert_eq!(keystroke_label(none, "f2", false), "F2");
    }

    /// A key can be `-` itself, which GPUI reads from a trailing `--`.
    #[test]
    fn a_minus_key_is_labeled_as_the_key() {
        let labels = ["secondary--", "-"].map(key_label);
        if cfg!(target_os = "macos") {
            assert_eq!(labels, ["⌘-", "-"]);
        } else {
            assert_eq!(labels, ["Ctrl+-", "-"]);
        }
    }

    /// `bind_keys` skips a key GPUI can't parse, so a typo would silently unbind its command.
    #[test]
    fn every_command_key_parses() {
        for key in commands().into_iter().filter_map(|command| command.key) {
            assert!(
                gpui::Keystroke::parse_with_os(key, host_os()).is_ok(),
                "{key}"
            );
        }
    }
}
