//! The older preset files: a Lua table with the name and the settings.

use crate::lua::parse_assignment;
use crate::value::{Settings, Value};
use crate::{LightroomPresetError, PresetFile};

pub(crate) fn read(text: &str) -> Result<PresetFile, LightroomPresetError> {
    let root = parse_assignment(text).map_err(LightroomPresetError::Damaged)?;
    let table = root.table().ok_or(LightroomPresetError::NotAPreset)?;
    // Print and export templates are files of the same kind.
    if table.get("type").and_then(Value::text) != Some("Develop") {
        return Err(LightroomPresetError::NotAPreset);
    }
    let settings = (table.get("value").and_then(Value::table))
        .and_then(|value| value.get("settings"))
        .and_then(Value::table)
        .ok_or(LightroomPresetError::NotAPreset)?;
    let name = ["title", "internalName"]
        .into_iter()
        .filter_map(|key| table.get(key)?.text())
        .map(str::trim)
        .find(|name| !name.is_empty())
        .map(str::to_owned);
    Ok(PresetFile {
        name,
        settings: Settings(settings.clone()),
    })
}
