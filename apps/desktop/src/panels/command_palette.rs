//! Command palette: every command, by name.

use gpui::{Context, Entity, SharedString};

use crate::actions::commands;
use crate::session::Session;
use crate::ui::matching;
use crate::ui::search_list::{SearchEntry, SearchList};

/// Rohditor's commands, then those that plugins add for the open photo.
pub fn command_palette(session: &Entity<Session>, cx: &mut Context<SearchList>) -> SearchList {
    let own = commands().into_iter().map(|command| {
        let key = command.key_label().map(SharedString::from);
        let action = command.action;
        SearchEntry::new(command.name, key, move |window, cx| {
            window.dispatch_action(action.boxed_clone(), cx);
        })
    });
    let from_plugins = (session.read(cx).plugin_commands().into_iter()).map(|command| {
        let session = session.clone();
        let name = format!("plugin: {}", command.contribution.label);
        let plugin = SharedString::from(command.plugin_name.clone());
        SearchEntry::new(name, Some(plugin), move |_, cx| {
            session.update(cx, |session, cx| {
                session.run_plugin_command(command.clone(), cx);
            });
        })
    });
    SearchList::new(
        "Command palette",
        "Run a command…",
        own.chain(from_plugins).collect(),
        matching::letters,
        cx,
    )
}
