//! Everything the user can do by key, button or command palette.

mod commands;

use std::rc::Rc;

use gpui::{
    Action, App, KeyBinding, KeyBindingContextPredicate, Keystroke, Modifiers, NoAction,
    OperatingSystem, actions,
};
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
use rohditor_sidecar::marks::{ColorLabel, PickFlag};

use crate::panels::masks::Shape;
use crate::{panels, ui};

pub use commands::{Command, KeyContext, commands};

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
        PublishAlbum,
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
        ImportLightroomPresets,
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
        UseComparedDemosaic,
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

/// Choose what the edit is compared with.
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

/// Choose the demosaic algorithm, an app setting: the default for photos whose edit names none.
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
        let context = command.context.predicate();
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

impl KeyContext {
    /// `None` binds the key everywhere.
    fn predicate(self) -> Option<Rc<KeyBindingContextPredicate>> {
        let is = |name: &'static str| KeyBindingContextPredicate::Identifier(name.into());
        Some(Rc::new(match self {
            Self::Everywhere => return None,
            Self::Workspace => is(WORKSPACE_CONTEXT),
            Self::Photo => is(PHOTO_CONTEXT),
            Self::Painting => is(PAINTING_CONTEXT),
            Self::Retouching => is(RETOUCHING_CONTEXT),
            Self::Brushes => KeyBindingContextPredicate::Or(
                Box::new(is(PAINTING_CONTEXT)),
                Box::new(is(RETOUCHING_CONTEXT)),
            ),
            Self::Cropping => is(CROPPING_CONTEXT),
            Self::Compare => is(COMPARE_CONTEXT),
        }))
    }
}

#[cfg(test)]
mod tests {
    use gpui::Modifiers;

    use super::{KeyContext, commands, host_os, key_label, keystroke_label};

    /// Every other key works in the whole workspace. The order matters too: of two commands with
    /// the same key, the later one comes first.
    #[test]
    fn only_these_keys_are_bound_elsewhere_than_in_the_workspace() {
        let elsewhere: Vec<_> = commands()
            .into_iter()
            .filter(|command| command.context != KeyContext::Workspace)
            .map(|command| (command.name.to_string(), command.key, command.context))
            .collect();
        let expected = [
            ("crop: flip ratio", "x", KeyContext::Cropping),
            ("masks: erase or paint", "e", KeyContext::Painting),
            (
                "retouch: delete selected spot",
                "delete",
                KeyContext::Retouching,
            ),
            ("tool: larger brush", "]", KeyContext::Brushes),
            ("tool: smaller brush", "[", KeyContext::Brushes),
            ("tool: softer brush", "}", KeyContext::Brushes),
            ("tool: harder brush", "{", KeyContext::Brushes),
            ("tool: apply", "enter", KeyContext::Photo),
            ("view: compare two photos", "c", KeyContext::Compare),
            (
                "view: switch between compared photos",
                "s",
                KeyContext::Compare,
            ),
            (
                "view: link zoom of compared photos",
                "l",
                KeyContext::Compare,
            ),
            ("rohditor: quit", "secondary-q", KeyContext::Everywhere),
        ];
        let expected = expected.map(|(name, key, context)| (name.to_owned(), Some(key), context));
        assert_eq!(elsewhere, expected);
    }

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
