//! Which **Agent** the panel starts, and what it gives the agent: this binary's `mcp` mode as
//! its MCP server, and Rohditor's instructions.

use std::path::{Path, PathBuf};

use rohditor_agent::{
    AgentCommand, AgentServer, CUSTOM_AGENT_ID, McpServerCommand, SYSTEM_PROMPT, SessionSettings,
    find_agent, known_agents,
};
use rohditor_engine::settings::{AppSettings, CustomAgentCommand};

/// What the panel needs before it can start an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setup {
    /// The agent edits photos through the app's live MCP socket, which only listens with
    /// "Allow agents to edit photos" on.
    AllowEdits,
    /// No agent was picked yet, or the custom one has no command.
    ChooseAgent,
    Ready(AgentServer),
}

pub fn setup(settings: &AppSettings) -> Setup {
    if !settings.allow_agent_edits() {
        return Setup::AllowEdits;
    }
    chosen_agent(settings).map_or(Setup::ChooseAgent, Setup::Ready)
}

/// The agent the settings name, if Rohditor knows how to start it.
pub fn chosen_agent(settings: &AppSettings) -> Option<AgentServer> {
    let custom = settings.custom_agent().map(custom_command);
    find_agent(settings.agent()?, custom.as_ref())
}

/// The agents to pick from: the known ones, and the user's own when they configured one.
pub fn choices(settings: &AppSettings) -> Vec<AgentServer> {
    let mut agents = known_agents();
    agents.extend(
        settings
            .custom_agent()
            .map(|command| AgentServer::custom(custom_command(command))),
    );
    agents
}

fn custom_command(command: &CustomAgentCommand) -> AgentCommand {
    AgentCommand {
        program: PathBuf::from(&command.program),
        args: command.args.clone(),
        env: command.env.clone(),
    }
}

/// What the user has to install first when the agent's program cannot be found.
pub fn install_hint(agent: &AgentServer) -> Option<&'static str> {
    if agent.command.is_available() {
        return None;
    }
    Some(if agent.command.program == Path::new("npx") {
        "Needs Node.js (npx) from nodejs.org."
    } else if agent.id == "gemini" {
        "Needs Gemini CLI: npm install -g @google/gemini-cli"
    } else if agent.id == "opencode" {
        "Needs OpenCode: npm install -g opencode-ai"
    } else if agent.id == "hermes" {
        "Needs Hermes with ACP (hermes-agent[acp]) from hermesagent.com."
    } else if agent.id == CUSTOM_AGENT_ID {
        "Its program was not found."
    } else {
        "Its program is not installed."
    })
}

/// [`install_hint`] for the user's own command.
pub fn custom_agent_hint(command: &CustomAgentCommand) -> Option<&'static str> {
    install_hint(&AgentServer::custom(custom_command(command)))
}

/// Every thread gets this binary's `mcp` mode as its MCP server, so the agent's tools act on
/// the photos open in this app.
pub fn session_settings(executable: Option<PathBuf>) -> SessionSettings {
    if executable.is_none() {
        log::warn!("the agent gets no Rohditor tools: this program's path is unknown");
    }
    SessionSettings {
        mcp_servers: executable
            .map(|program| McpServerCommand {
                name: "rohditor".to_owned(),
                command: AgentCommand {
                    program,
                    args: vec!["mcp".to_owned()],
                    env: Default::default(),
                },
            })
            .into_iter()
            .collect(),
        system_prompt: Some(SYSTEM_PROMPT.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_need_the_live_socket_and_a_choice() {
        let mut settings = AppSettings::default();
        assert_eq!(setup(&settings), Setup::AllowEdits);
        settings.set_allow_agent_edits(true);
        assert_eq!(setup(&settings), Setup::ChooseAgent);
        settings.set_agent(Some("gemini".into()));
        let Setup::Ready(agent) = setup(&settings) else {
            panic!("gemini is known");
        };
        assert_eq!(agent.name, "Gemini CLI");
        // The custom agent needs its command.
        settings.set_agent(Some(CUSTOM_AGENT_ID.into()));
        assert_eq!(setup(&settings), Setup::ChooseAgent);
        assert!(
            !choices(&settings)
                .iter()
                .any(|agent| agent.id == CUSTOM_AGENT_ID)
        );
        settings.set_custom_agent(Some(CustomAgentCommand {
            program: "/opt/agent".into(),
            args: vec!["--acp".into()],
            env: Default::default(),
        }));
        let Setup::Ready(agent) = setup(&settings) else {
            panic!("the custom agent has a command");
        };
        assert_eq!(agent.command, AgentCommand::new("/opt/agent", &["--acp"]));
        assert_eq!(install_hint(&agent), Some("Its program was not found."));
        assert!(choices(&settings).contains(&agent));
    }

    #[test]
    fn the_mcp_server_is_this_binary_in_mcp_mode() {
        let settings = session_settings(Some("/usr/bin/rohditor-desktop".into()));
        let [server] = settings.mcp_servers.as_slice() else {
            panic!("one MCP server");
        };
        assert_eq!(
            server.command,
            AgentCommand::new("/usr/bin/rohditor-desktop", &["mcp"])
        );
        assert_eq!(settings.system_prompt.as_deref(), Some(SYSTEM_PROMPT));
        assert!(session_settings(None).mcp_servers.is_empty());
    }

    #[test]
    fn install_hints_name_each_missing_agent() {
        let missing = |id: &str| AgentServer {
            id: id.to_owned(),
            name: id.to_owned(),
            command: AgentCommand::new("/definitely/not/here/agent", &[]),
        };
        assert_eq!(
            install_hint(&missing("opencode")),
            Some("Needs OpenCode: npm install -g opencode-ai")
        );
        assert_eq!(
            install_hint(&missing("hermes")),
            Some("Needs Hermes with ACP (hermes-agent[acp]) from hermesagent.com.")
        );
    }
}
