//! The **Plugin manifest** (`rohditor-plugin.toml`): parsing and validation.
//!
//! A manifest names the plugin, the WIT API version it targets, the **Capabilities** it asks
//! for and its **Plugin contributions**: `[[adjustment]]`, `[[export]]` and
//! `[[command]]` code, and
//! `[[models]]` and `[[presets]]` data packs.
//! Unknown keys and tables are rejected, so a typo never silently drops a control.

mod param;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::Path;

use serde::Deserialize;
use thiserror::Error;

use crate::error::LoadError;

pub use param::{ChoiceSpec, ParamKind, ParamSpec, SliderSpec, ToggleSpec};

/// File name of the manifest inside a plugin folder.
pub const MANIFEST_FILE: &str = "rohditor-plugin.toml";
/// Largest accepted manifest, in bytes. Parsing is bounded even when a file grows while read.
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// Largest halo (`margin`) an adjustment may declare, in pixels (see `wit/README.md`).
pub const MAX_TILE_MARGIN: u32 = 64;

/// Longest id (plugin, contribution or parameter) in bytes.
const MAX_ID_LEN: usize = 64;
/// Longest display text (plugin name, labels, choice options) in bytes.
const MAX_LABEL_LEN: usize = 80;
/// Longest file name extension of an export format in bytes.
const MAX_EXTENSION_LEN: usize = 16;

/// Extensions no export format may have, because an export that replaces files could then destroy
/// a RAW file or its saved edits: every camera RAW extension (a test in `rohditor-core` compares
/// them with `rohditor-raw`, which this crate must not depend on) and those of sidecars.
const RESERVED_EXTENSIONS: &[&str] = &[
    "3fr", "arw", "cr2", "cr3", "crw", "dcr", "dng", "erf", "fff", "iiq", "kdc", "mef", "mos",
    "mrw", "nef", "nrw", "orf", "pef", "raf", "rohdit", "rw2", "rwl", "sr2", "srf", "srw", "x3f",
    "xmp",
];
/// Longest plugin `version` string in bytes.
const MAX_VERSION_LEN: usize = 32;

/// A WIT contract version, `<major>.<minor>`, as declared by `api_version`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ApiVersion {
    pub major: u32,
    pub minor: u32,
}

impl ApiVersion {
    /// `rohditor:plugin@0.1.0`, the first contract.
    pub const V0_1: Self = Self { major: 0, minor: 1 };

    /// Every version this host has bindings for, oldest first.
    pub const SUPPORTED: &'static [Self] = &[Self::V0_1];

    fn parse(text: &str) -> Option<Self> {
        let (major, minor) = text.split_once('.')?;
        // Reject signs, spaces and leading zeros such as "+0.1" or "0.01".
        let number = |part: &str| {
            let canonical = !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_digit())
                && (part == "0" || !part.starts_with('0'));
            canonical.then(|| part.parse().ok()).flatten()
        };
        Some(Self {
            major: number(major)?,
            minor: number(minor)?,
        })
    }
}

impl std::fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// Access beyond pure computation that a plugin declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    /// Read-only access to the plugin's own folder through `host.read-asset`.
    BundleRead,
}

impl Capability {
    pub const ALL: [Self; 1] = [Self::BundleRead];

    /// The name a manifest declares it by.
    #[must_use]
    pub const fn stable_name(self) -> &'static str {
        match self {
            Self::BundleRead => "bundle-read",
        }
    }

    /// What accepting this capability allows, shown before installation or update.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::BundleRead => "Read files from this plugin's own folder",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|capability| capability.stable_name() == text)
    }
}

/// Where in the pipeline an adjustment runs. Only `rendered` exists in v0.1; `scene-linear`
/// and `display` are reserved and rejected like any unknown stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginStage {
    Rendered,
}

/// One validated `[[adjustment]]` contribution.
#[derive(Debug, Clone, PartialEq)]
pub struct AdjustmentContribution {
    pub id: String,
    pub label: String,
    pub stage: PluginStage,
    /// Halo in pixels on every side of a tile, `0..=MAX_TILE_MARGIN`.
    pub margin: u32,
    /// Declared controls, in manifest order (the order the host passes them in).
    pub params: Vec<ParamSpec>,
}

impl AdjustmentContribution {
    /// The declared parameter with `id`.
    #[must_use]
    pub fn param(&self, id: &str) -> Option<&ParamSpec> {
        self.params.iter().find(|param| param.id == id)
    }
}

/// Integer sample depth of an exported image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SampleDepth {
    Eight,
    Sixteen,
}

/// One validated `[[export]]` contribution: a file format the plugin encodes.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportContribution {
    pub id: String,
    pub label: String,
    /// File name extensions of the format, lowercase and without a dot. Generated file names get
    /// the first one.
    pub extensions: Vec<String>,
    /// The sample depths the format can hold, in manifest order; the first is the default.
    pub bit_depths: Vec<SampleDepth>,
    /// Declared controls, in manifest order (the order the host passes them in).
    pub params: Vec<ParamSpec>,
}

/// One validated `[[command]]` contribution: a command that changes a photo's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandContribution {
    pub id: String,
    /// What the command palette shows.
    pub label: String,
}

/// A data-only `[[models]]` contribution. `path` is relative to the plugin folder,
/// naming a `.dtmodel` archive or an unpacked model package directory.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelContribution {
    pub id: String,
    pub path: String,
}

/// A data-only `[[presets]]` contribution (a **Preset pack**). `path` is relative to the plugin
/// folder, naming one preset `.json` file or a folder of them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetContribution {
    pub id: String,
    pub path: String,
}

/// A validated **Plugin manifest**.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    /// The plugin's own version (independent of `api_version`).
    pub version: String,
    pub api_version: ApiVersion,
    pub capabilities: BTreeSet<Capability>,
    pub adjustments: Vec<AdjustmentContribution>,
    pub exports: Vec<ExportContribution>,
    pub commands: Vec<CommandContribution>,
    pub models: Vec<ModelContribution>,
    pub presets: Vec<PresetContribution>,
}

impl Manifest {
    /// Parse and validate the text of a `rohditor-plugin.toml`.
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let raw: RawManifest =
            toml::from_str(text).map_err(|error| ManifestError::Syntax(error.to_string()))?;
        raw.validate()
    }

    /// Read and validate the manifest in the plugin folder `bundle_dir`.
    pub fn read(bundle_dir: &Path) -> Result<Self, LoadError> {
        let path = bundle_dir.join(MANIFEST_FILE);
        let file = std::fs::File::open(&path).map_err(|error| LoadError::Io {
            file: MANIFEST_FILE.to_owned(),
            message: error.to_string(),
        })?;
        let mut bytes = Vec::new();
        file.take(MAX_MANIFEST_BYTES.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| LoadError::Io {
                file: MANIFEST_FILE.to_owned(),
                message: error.to_string(),
            })?;
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(LoadError::Io {
                file: MANIFEST_FILE.to_owned(),
                message: format!("the manifest exceeds {MAX_MANIFEST_BYTES} bytes"),
            });
        }
        let text = String::from_utf8(bytes).map_err(|_| LoadError::Io {
            file: MANIFEST_FILE.to_owned(),
            message: "not UTF-8 text".to_owned(),
        })?;
        Ok(Self::parse(&text)?)
    }

    /// Whether the plugin declared `capability`.
    #[must_use]
    pub fn has_capability(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }

    /// The adjustment contribution with `id`.
    #[must_use]
    pub fn adjustment(&self, id: &str) -> Option<&AdjustmentContribution> {
        self.adjustments
            .iter()
            .find(|adjustment| adjustment.id == id)
    }

    /// The export format contribution with `id`.
    #[must_use]
    pub fn export(&self, id: &str) -> Option<&ExportContribution> {
        self.exports.iter().find(|export| export.id == id)
    }

    /// The command contribution with `id`.
    #[must_use]
    pub fn command(&self, id: &str) -> Option<&CommandContribution> {
        self.commands.iter().find(|command| command.id == id)
    }

    /// Whether a contribution runs code, so that the plugin needs a component. Data packs alone
    /// do not.
    #[must_use]
    pub fn has_code(&self) -> bool {
        !self.adjustments.is_empty() || !self.exports.is_empty() || !self.commands.is_empty()
    }
}

/// Why a manifest was rejected.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum ManifestError {
    #[error("the manifest is not valid TOML for a plugin manifest: {0}")]
    Syntax(String),
    #[error("{field}: {reason}")]
    Invalid { field: String, reason: String },
    #[error(
        "api_version {declared} is not supported by this version of Rohditor (supported: {supported})"
    )]
    UnsupportedApiVersion { declared: String, supported: String },
}

pub(crate) fn invalid(field: impl Into<String>, reason: impl Into<String>) -> ManifestError {
    ManifestError::Invalid {
        field: field.into(),
        reason: reason.into(),
    }
}

/// Check an id: 1 to 64 bytes of lowercase ASCII letters, digits, `-`, `_` and `.`, starting
/// with a letter or digit.
pub(crate) fn check_id(field: &str, id: &str) -> Result<(), ManifestError> {
    let starts_well = id
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let allowed = id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'));
    if !starts_well || !allowed || id.len() > MAX_ID_LEN {
        return Err(invalid(
            field,
            format!(
                "{id:?} must be 1 to {MAX_ID_LEN} lowercase letters, digits, '-', '_' or '.', \
                 starting with a letter or digit"
            ),
        ));
    }
    Ok(())
}

/// Check display text: not blank, at most 80 bytes, no control characters.
pub(crate) fn check_label(field: &str, label: &str) -> Result<(), ManifestError> {
    if label.trim().is_empty() || label.len() > MAX_LABEL_LEN || label.chars().any(char::is_control)
    {
        return Err(invalid(
            field,
            format!("must be non-blank text of at most {MAX_LABEL_LEN} bytes"),
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    id: String,
    name: String,
    version: String,
    api_version: String,
    #[serde(default)]
    capabilities: Vec<String>,
    #[serde(default)]
    adjustment: Vec<RawAdjustment>,
    #[serde(default)]
    export: Vec<RawExport>,
    #[serde(default)]
    command: Vec<RawCommand>,
    #[serde(default)]
    models: Vec<ModelContribution>,
    #[serde(default)]
    presets: Vec<PresetContribution>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAdjustment {
    id: String,
    label: String,
    stage: String,
    #[serde(default)]
    margin: u32,
    #[serde(default)]
    param: Vec<param::RawParam>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExport {
    id: String,
    label: String,
    extensions: Vec<String>,
    bit_depths: Vec<u8>,
    #[serde(default)]
    param: Vec<param::RawParam>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCommand {
    id: String,
    label: String,
}

impl RawManifest {
    fn validate(self) -> Result<Manifest, ManifestError> {
        let api_version = ApiVersion::parse(&self.api_version)
            .filter(|version| ApiVersion::SUPPORTED.contains(version))
            .ok_or_else(|| ManifestError::UnsupportedApiVersion {
                declared: self.api_version.clone(),
                supported: ApiVersion::SUPPORTED
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
            })?;
        check_id("id", &self.id)?;
        check_label("name", &self.name)?;
        if self.version.is_empty()
            || self.version.len() > MAX_VERSION_LEN
            || !self.version.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(invalid(
                "version",
                format!("must be 1 to {MAX_VERSION_LEN} printable ASCII characters"),
            ));
        }

        let mut capabilities = BTreeSet::new();
        for name in &self.capabilities {
            let capability = Capability::parse(name).ok_or_else(|| {
                invalid(
                    "capabilities",
                    format!("unknown capability {name:?} (v0.1 knows only \"bundle-read\")"),
                )
            })?;
            if !capabilities.insert(capability) {
                return Err(invalid("capabilities", format!("{name:?} is listed twice")));
            }
        }

        if self.adjustment.is_empty()
            && self.export.is_empty()
            && self.command.is_empty()
            && self.models.is_empty()
            && self.presets.is_empty()
        {
            return Err(invalid(
                "adjustment",
                "a plugin must declare at least one contribution",
            ));
        }
        let mut ids = BTreeSet::new();
        let mut adjustments = Vec::with_capacity(self.adjustment.len());
        for (index, raw) in self.adjustment.into_iter().enumerate() {
            let adjustment = raw.validate(index)?;
            if !ids.insert(adjustment.id.clone()) {
                return Err(invalid(
                    format!("adjustment[{index}].id"),
                    format!("contribution id {:?} is used twice", adjustment.id),
                ));
            }
            adjustments.push(adjustment);
        }
        let mut exports = Vec::with_capacity(self.export.len());
        for (index, raw) in self.export.into_iter().enumerate() {
            let export = raw.validate(index)?;
            if !ids.insert(export.id.clone()) {
                return Err(invalid(
                    format!("export[{index}].id"),
                    format!("contribution id {:?} is used twice", export.id),
                ));
            }
            exports.push(export);
        }
        let mut commands = Vec::with_capacity(self.command.len());
        for (index, raw) in self.command.into_iter().enumerate() {
            let command = raw.validate(index)?;
            if !ids.insert(command.id.clone()) {
                return Err(invalid(
                    format!("command[{index}].id"),
                    format!("contribution id {:?} is used twice", command.id),
                ));
            }
            commands.push(command);
        }

        let data_packs = self
            .models
            .iter()
            .map(|model| ("models", &model.id, &model.path))
            .chain(
                self.presets
                    .iter()
                    .map(|pack| ("presets", &pack.id, &pack.path)),
            );
        let mut indices = BTreeMap::new();
        for (table, id, path) in data_packs {
            let index = indices.entry(table).and_modify(|n| *n += 1).or_insert(0);
            check_id(&format!("{table}[{index}].id"), id)?;
            if !ids.insert(id.clone()) {
                return Err(invalid(
                    format!("{table}[{index}].id"),
                    format!("contribution id {id:?} is used twice"),
                ));
            }
            crate::asset::check_name(path)
                .map_err(|reason| invalid(format!("{table}[{index}].path"), reason))?;
        }

        Ok(Manifest {
            id: self.id,
            name: self.name,
            version: self.version,
            api_version,
            capabilities,
            adjustments,
            exports,
            commands,
            models: self.models,
            presets: self.presets,
        })
    }
}

impl RawAdjustment {
    fn validate(self, index: usize) -> Result<AdjustmentContribution, ManifestError> {
        let field = |name: &str| format!("adjustment[{index}].{name}");
        check_id(&field("id"), &self.id)?;
        check_label(&field("label"), &self.label)?;
        let stage = match self.stage.as_str() {
            "rendered" => PluginStage::Rendered,
            "scene-linear" | "display" => {
                return Err(invalid(
                    field("stage"),
                    format!("stage {:?} is reserved and not supported yet", self.stage),
                ));
            }
            other => {
                return Err(invalid(
                    field("stage"),
                    format!("unknown stage {other:?} (v0.1 supports only \"rendered\")"),
                ));
            }
        };
        if self.margin > MAX_TILE_MARGIN {
            return Err(invalid(
                field("margin"),
                format!("{} exceeds the maximum of {MAX_TILE_MARGIN}", self.margin),
            ));
        }
        let params = validate_params(&format!("adjustment[{index}]"), self.param)?;
        Ok(AdjustmentContribution {
            id: self.id,
            label: self.label,
            stage,
            margin: self.margin,
            params,
        })
    }
}

impl RawExport {
    fn validate(self, index: usize) -> Result<ExportContribution, ManifestError> {
        let field = |name: &str| format!("export[{index}].{name}");
        check_id(&field("id"), &self.id)?;
        check_label(&field("label"), &self.label)?;
        check_extensions(&field("extensions"), &self.extensions)?;
        Ok(ExportContribution {
            bit_depths: sample_depths(&field("bit_depths"), &self.bit_depths)?,
            params: validate_params(&format!("export[{index}]"), self.param)?,
            id: self.id,
            label: self.label,
            extensions: self.extensions,
        })
    }
}

impl RawCommand {
    fn validate(self, index: usize) -> Result<CommandContribution, ManifestError> {
        check_id(&format!("command[{index}].id"), &self.id)?;
        check_label(&format!("command[{index}].label"), &self.label)?;
        Ok(CommandContribution {
            id: self.id,
            label: self.label,
        })
    }
}

/// Check file name extensions: at least one, each 1 to 16 lowercase ASCII letters and digits, and
/// none of a file an export must not replace.
fn check_extensions(field: &str, extensions: &[String]) -> Result<(), ManifestError> {
    if extensions.is_empty() {
        return Err(invalid(field, "a format needs at least one extension"));
    }
    let valid = |extension: &String| {
        (1..=MAX_EXTENSION_LEN).contains(&extension.len())
            && extension
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    };
    if let Some(extension) =
        (extensions.iter()).find(|extension| RESERVED_EXTENSIONS.contains(&extension.as_str()))
    {
        return Err(invalid(
            field,
            format!("{extension:?} is reserved for RAW files and saved edits"),
        ));
    }
    match extensions.iter().find(|extension| !valid(extension)) {
        None => Ok(()),
        Some(extension) => Err(invalid(
            field,
            format!(
                "{extension:?} must be 1 to {MAX_EXTENSION_LEN} lowercase letters or digits, \
                 without a dot"
            ),
        )),
    }
}

/// The declared sample depths: 8, 16 or both.
fn sample_depths(field: &str, bits: &[u8]) -> Result<Vec<SampleDepth>, ManifestError> {
    let mut depths = Vec::with_capacity(bits.len());
    for bits in bits {
        let depth = match bits {
            8 => SampleDepth::Eight,
            16 => SampleDepth::Sixteen,
            _ => return Err(invalid(field, format!("{bits} must be 8 or 16"))),
        };
        if depths.contains(&depth) {
            return Err(invalid(field, format!("{bits} is listed twice")));
        }
        depths.push(depth);
    }
    if depths.is_empty() {
        return Err(invalid(field, "a format needs at least one bit depth"));
    }
    Ok(depths)
}

/// Validate the controls of the contribution at `field`, whose ids must differ.
fn validate_params(
    field: &str,
    raw: Vec<param::RawParam>,
) -> Result<Vec<ParamSpec>, ManifestError> {
    let mut ids = BTreeSet::new();
    let mut params = Vec::with_capacity(raw.len());
    for (index, raw) in raw.into_iter().enumerate() {
        let param = raw.validate(&format!("{field}.param[{index}]"))?;
        if !ids.insert(param.id.clone()) {
            return Err(invalid(
                format!("{field}.param[{index}].id"),
                format!("parameter id {:?} is used twice", param.id),
            ));
        }
        params.push(param);
    }
    Ok(params)
}

#[cfg(test)]
mod tests;
