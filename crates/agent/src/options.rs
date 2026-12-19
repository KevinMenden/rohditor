//! Per-session modes and configuration options (such as the model selector) reported by an
//! agent in `session/new`, `session/load`, and subsequent session updates.

use agent_client_protocol::v1::schema as acp;

/// The session modes an agent offers (legacy ACP mode selector).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionModes {
    /// The id of the active mode.
    pub current: String,
    pub available: Vec<SessionMode>,
}

impl SessionModes {
    /// Display name of the current mode, falling back to its id.
    pub fn current_name(&self) -> &str {
        self.available
            .iter()
            .find(|mode| mode.id == self.current)
            .map_or(self.current.as_str(), |mode| mode.name.as_str())
    }

    pub(crate) fn from_acp(state: acp::SessionModeState) -> Self {
        Self {
            current: state.current_mode_id.to_string(),
            available: state
                .available_modes
                .into_iter()
                .map(|mode| SessionMode {
                    id: mode.id.to_string(),
                    name: mode.name,
                    description: mode.description,
                })
                .collect(),
        }
    }
}

/// One mode a session can run in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMode {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

/// A single-value selector configuration option reported by an agent (for example, the model
/// or thought-level picker). Boolean and unknown option kinds are skipped because Rohditor does
/// not advertise boolean config-option support.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub category: Option<ConfigCategory>,
    /// The value id of the active choice.
    pub current: String,
    pub choices: Vec<ConfigChoice>,
}

impl ConfigOption {
    /// Display name of the current choice, falling back to its value id.
    pub fn current_name(&self) -> &str {
        self.choices
            .iter()
            .find(|choice| choice.value == self.current)
            .map_or(self.current.as_str(), |choice| choice.name.as_str())
    }

    pub(crate) fn from_acp(option: acp::SessionConfigOption) -> Option<Self> {
        let acp::SessionConfigKind::Select(select) = option.kind else {
            return None;
        };
        let choices = match select.options {
            acp::SessionConfigSelectOptions::Ungrouped(options) => options
                .into_iter()
                .map(|item| ConfigChoice::from_acp(item, None))
                .collect(),
            acp::SessionConfigSelectOptions::Grouped(groups) => groups
                .into_iter()
                .flat_map(|group| {
                    let group_name = group.name;
                    group
                        .options
                        .into_iter()
                        .map(move |item| ConfigChoice::from_acp(item, Some(group_name.clone())))
                })
                .collect(),
            _ => Vec::new(),
        };
        Some(Self {
            id: option.id.to_string(),
            name: option.name,
            description: option.description,
            category: option.category.map(ConfigCategory::from_acp),
            current: select.current_value.to_string(),
            choices,
        })
    }

    pub(crate) fn list_from_acp(options: Vec<acp::SessionConfigOption>) -> Vec<Self> {
        options.into_iter().filter_map(Self::from_acp).collect()
    }
}

/// One selectable value of a [`ConfigOption`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigChoice {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
    /// The group label when the agent returned grouped options.
    pub group: Option<String>,
}

impl ConfigChoice {
    fn from_acp(option: acp::SessionConfigSelectOption, group: Option<String>) -> Self {
        Self {
            value: option.value.to_string(),
            name: option.name,
            description: option.description,
            group,
        }
    }
}

/// Semantic category for a [`ConfigOption`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigCategory {
    Mode,
    Model,
    ModelConfig,
    Speed,
    ThoughtLevel,
    Other(String),
}

impl ConfigCategory {
    fn from_acp(category: acp::SessionConfigOptionCategory) -> Self {
        match category {
            acp::SessionConfigOptionCategory::Mode => Self::Mode,
            acp::SessionConfigOptionCategory::Model => Self::Model,
            acp::SessionConfigOptionCategory::ModelConfig => Self::ModelConfig,
            acp::SessionConfigOptionCategory::Speed => Self::Speed,
            acp::SessionConfigOptionCategory::ThoughtLevel => Self::ThoughtLevel,
            acp::SessionConfigOptionCategory::Other(other) => Self::Other(other),
            _ => Self::Other(String::new()),
        }
    }
}
