//! Which **Agents** Rohditor knows how to start, and how to start a custom one.
//!
//! An agent is a program that speaks ACP over its stdin and stdout. The known ones are started
//! through their usual ACP adapters; the user can also give a command of their own.

use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};

/// The id of the agent the user configured with their own command.
pub const CUSTOM_AGENT_ID: &str = "custom";

/// A command line that starts an agent: the program, its arguments and extra environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

impl AgentCommand {
    pub fn new(program: impl Into<PathBuf>, args: &[&str]) -> Self {
        Self {
            program: program.into(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            env: BTreeMap::new(),
        }
    }

    /// Whether the program can be found: an existing file, or a name found on `PATH`.
    ///
    /// For an agent started through `npx` this only says that Node is installed; `npx`
    /// downloads the adapter on the first start.
    pub fn is_available(&self) -> bool {
        if self.program.components().count() > 1 {
            return self.program.is_file();
        }
        env::var_os("PATH").is_some_and(|paths| {
            env::split_paths(&paths).any(|dir| has_program(&dir, &self.program))
        })
    }
}

/// Whether `dir` holds the executable `program` (with any of the Windows executable extensions).
fn has_program(dir: &Path, program: &Path) -> bool {
    if dir.join(program).is_file() {
        return true;
    }
    cfg!(windows)
        && ["exe", "cmd", "bat"]
            .iter()
            .any(|extension| dir.join(program).with_extension(extension).is_file())
}

/// An agent the user can pick: its stable id (what the settings store), the name to show, and
/// the command that starts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentServer {
    pub id: String,
    pub name: String,
    pub command: AgentCommand,
}

impl AgentServer {
    /// The agent the user configured with their own command.
    pub fn custom(command: AgentCommand) -> Self {
        Self {
            id: CUSTOM_AGENT_ID.to_owned(),
            name: "Custom agent".to_owned(),
            command,
        }
    }
}

/// The agents Rohditor knows how to start, in the order the picker lists them.
///
/// Claude and Codex run through the ACP adapters that `npx` fetches; Gemini CLI, OpenCode and
/// Hermes speak ACP themselves.
pub fn known_agents() -> Vec<AgentServer> {
    let known = |id: &str, name: &str, command: AgentCommand| AgentServer {
        id: id.to_owned(),
        name: name.to_owned(),
        command,
    };
    vec![
        known(
            "claude",
            "Claude",
            AgentCommand::new(
                "npx",
                &[
                    "-y",
                    "--package=@agentclientprotocol/claude-agent-acp",
                    "--",
                    "claude-agent-acp",
                ],
            ),
        ),
        known(
            "codex",
            "Codex",
            AgentCommand::new(
                "npx",
                &[
                    "-y",
                    "--package=@agentclientprotocol/codex-acp",
                    "--",
                    "codex-acp",
                ],
            ),
        ),
        known(
            "gemini",
            "Gemini CLI",
            AgentCommand::new("gemini", &["--acp"]),
        ),
        known(
            "opencode",
            "OpenCode",
            AgentCommand::new("opencode", &["acp"]),
        ),
        known("hermes", "Hermes", AgentCommand::new("hermes", &["acp"])),
    ]
}

/// The agent with `id`: a known one, or the custom one when `custom` is set.
pub fn find_agent(id: &str, custom: Option<&AgentCommand>) -> Option<AgentServer> {
    if id == CUSTOM_AGENT_ID {
        return custom.cloned().map(AgentServer::custom);
    }
    known_agents().into_iter().find(|agent| agent.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_agents_have_unique_ids_and_no_custom_one() {
        let agents = known_agents();
        let mut ids: Vec<_> = agents.iter().map(|agent| agent.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), agents.len());
        assert!(!ids.contains(&CUSTOM_AGENT_ID));
    }

    #[test]
    fn find_agent_resolves_known_and_custom_ids() {
        assert_eq!(
            find_agent("gemini", None).map(|agent| agent.name),
            Some("Gemini CLI".into())
        );
        assert_eq!(
            find_agent("opencode", None).map(|agent| agent.command),
            Some(AgentCommand::new("opencode", &["acp"]))
        );
        assert_eq!(
            find_agent("hermes", None).map(|agent| agent.command),
            Some(AgentCommand::new("hermes", &["acp"]))
        );
        assert_eq!(find_agent("nobody", None), None);
        assert_eq!(find_agent(CUSTOM_AGENT_ID, None), None);
        let command = AgentCommand::new("/opt/agent", &["--acp"]);
        let custom = find_agent(CUSTOM_AGENT_ID, Some(&command));
        assert_eq!(custom.map(|agent| agent.command), Some(command));
    }

    #[test]
    fn availability_checks_paths_and_missing_programs() {
        let missing = AgentCommand::new("/definitely/not/here/agent", &[]);
        assert!(!missing.is_available());
        let unknown = AgentCommand::new("rohditor-no-such-agent-program", &[]);
        assert!(!unknown.is_available());
        let this_test = AgentCommand::new(env::current_exe().unwrap_or_default(), &[]);
        assert!(this_test.is_available());
    }
}
