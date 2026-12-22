//! The agent dock's panel, where the user chats with an **Agent** about their photos and
//! watches it edit them. It follows Zed's agent panel: a thread of messages, tool calls with
//! their status and permission requests, the agent's plan above the message box, and a list of
//! threads to switch between.
//!
//! The panel owns the [`AgentConnection`] (`rohditor-agent`) and only draws its state; the
//! agent edits photos through this binary's `mcp` mode, which reaches the live MCP socket
//! ([`crate::agent::AgentBridge`]), so every edit is an undo step of its own.

mod composer;
mod entries;
mod launch;
mod markdown;
mod mentions;
mod plan;
mod setup;
mod threads;
mod tool_call;

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, ImageFormat, IntoElement, Render, Role,
    ScrollEvent, ScrollHandle, Task, Window, div, prelude::*, px,
};
use rohditor_agent::{
    AgentConnection, AgentServer, ConnectionStatus, Image, Mention, PermissionId, SessionSettings,
    ThreadError, ThreadId, ThreadStatus, WakeFn,
};

use crate::actions::NewAgentThread;
use crate::assets::Icon;
use crate::library::Library;
use crate::panels::thumbnails::DraggedPhoto;
use crate::session::Session;
use crate::theme::{SMALL_FONT_SIZE, TAB_HEIGHT, theme};
use crate::ui::button::{command_button, icon_button};
use crate::ui::overlays::Overlays;
use crate::ui::selectable::TextSelection;
use crate::ui::test_id::TestId as _;
use crate::ui::text_input::TextInput;
use crate::wake;
use launch::Setup;
pub use launch::custom_agent_hint;
use mentions::MentionPicker;

/// Starts an agent; a test swaps in the fake one.
type Connect = fn(&AgentServer, SessionSettings, WakeFn) -> io::Result<AgentConnection>;

/// What the panel shows below its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Thread,
    /// The list of threads to switch to or resume.
    Threads,
}

/// An image of the thread, ready for GPUI.
struct CachedImage {
    /// Keeps the key's address in use.
    _data: Arc<[u8]>,
    image: Arc<gpui::Image>,
    /// Width over height, when the image's header could be read.
    aspect: Option<f32>,
}

/// A started agent.
struct Running {
    agent: AgentServer,
    connection: AgentConnection,
    _wake: Task<()>,
}

pub struct AgentPanel {
    session: Entity<Session>,
    library: Entity<Library>,
    overlays: Entity<Overlays>,
    /// The agent starts only once the user has opened the panel.
    opened: bool,
    running: Option<Running>,
    /// Why the agent could not be started.
    launch_error: Option<String>,
    /// The thread shown.
    active: Option<ThreadId>,
    view: View,
    composer: Entity<TextInput>,
    /// Photos mentioned in the draft message (sent as ACP resource links).
    mentions: Vec<Mention>,
    mention_picker: MentionPicker,
    selection: Entity<TextSelection>,
    scroll: ScrollHandle,
    /// Whether the thread scrolls along as it grows: until the user scrolls up.
    follow: bool,
    /// The tool calls and reasoning blocks the user unfolded, by [`entries::fold_key`].
    unfolded: HashSet<String>,
    plan_open: bool,
    /// The images of the thread with their aspect ratio, made once, by the address of their
    /// data. Each entry holds on to that data, so the address cannot be reused while it is
    /// cached.
    images: HashMap<usize, CachedImage>,
    /// The state's revision when the panel last drew it.
    seen_revision: u64,
    /// The setup the panel last drew.
    seen_setup: Setup,
    connect: Connect,
}

impl Focusable for AgentPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.focus_handle(cx)
    }
}

impl AgentPanel {
    pub fn new(
        session: Entity<Session>,
        library: Entity<Library>,
        overlays: Entity<Overlays>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The session changes often; only a change of what the panel needs redraws it.
        cx.observe(&session, |this: &mut Self, session, cx| {
            let setup = launch::setup(session.read(cx).settings());
            if setup != this.seen_setup {
                let edits_were_off = this.seen_setup == Setup::AllowEdits;
                this.seen_setup = setup;
                // Not while the user types the custom agent's command in the settings: that
                // would run every unfinished one.
                if edits_were_off {
                    this.ensure_started(cx);
                }
                cx.notify();
            }
        })
        .detach();
        cx.observe(&library, |this: &mut Self, _, cx| {
            if this.open_mention(cx).is_some() {
                cx.notify();
            }
        })
        .detach();
        let composer = cx.new(|cx| {
            TextInput::new(
                "Message",
                "Ask the agent to look at or edit your photos…",
                String::new(),
                cx,
            )
            .multiline(2, 10)
        });
        cx.observe(&composer, |this: &mut Self, _, cx| {
            this.sync_mention_picker(cx);
            cx.notify();
        })
        .detach();
        let selection = cx.new(TextSelection::new);
        cx.observe(&selection, |_, _, cx| cx.notify()).detach();
        let seen_setup = launch::setup(session.read(cx).settings());
        Self {
            session,
            library,
            overlays,
            opened: false,
            running: None,
            launch_error: None,
            active: None,
            view: View::Thread,
            composer,
            mentions: Vec::new(),
            mention_picker: MentionPicker::default(),
            selection,
            scroll: ScrollHandle::new(),
            follow: true,
            unfolded: HashSet::new(),
            plan_open: false,
            images: HashMap::new(),
            seen_revision: 0,
            seen_setup,
            connect: AgentConnection::launch,
        }
    }

    /// The panel came into view: start the agent if it can, and put the focus in the message
    /// box.
    pub fn opened(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.opened = true;
        self.ensure_started(cx);
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Start the chosen agent unless it runs already. A different choice replaces the running
    /// agent and its threads.
    fn ensure_started(&mut self, cx: &mut Context<Self>) {
        let Setup::Ready(agent) = launch::setup(self.session.read(cx).settings()) else {
            return;
        };
        let current = self.running.as_ref().map(|running| &running.agent.id);
        if self.opened && current != Some(&agent.id) {
            self.start(agent, cx);
        }
    }

    fn start(&mut self, agent: AgentServer, cx: &mut Context<Self>) {
        self.running = None;
        self.active = None;
        self.view = View::Thread;
        self.unfolded.clear();
        self.images.clear();
        self.mentions.clear();
        self.mention_picker.reset();
        self.selection.update(cx, TextSelection::clear);
        let (wake, woken) = wake::channel();
        let settings = launch::session_settings(std::env::current_exe().ok());
        match (self.connect)(&agent, settings, wake) {
            Ok(connection) => {
                self.launch_error = None;
                self.running = Some(Running {
                    agent,
                    connection,
                    _wake: woken.run(cx, Self::agent_changed),
                });
                self.new_thread(cx);
            }
            Err(error) => {
                self.launch_error = Some(format!("{} could not be started: {error}", agent.name));
            }
        }
        cx.notify();
    }

    /// Start the agent again after it stopped, with its command as it is now.
    fn restart(&mut self, cx: &mut Context<Self>) {
        if let Some(running) = self.running.take() {
            let chosen = launch::chosen_agent(self.session.read(cx).settings());
            self.start(chosen.unwrap_or(running.agent), cx);
        } else {
            self.ensure_started(cx);
        }
    }

    /// Use the agent with `id` from now on, in a new thread.
    fn choose_agent(&mut self, id: String, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            session.change_settings(|settings| settings.set_agent(Some(id)), cx);
        });
        let settings = self.session.read(cx).settings();
        let chosen = launch::chosen_agent(settings);
        // The custom agent's command may have changed since it started.
        if self.running.as_ref().map(|running| &running.agent) == chosen.as_ref() {
            self.new_thread(cx);
        } else if let Setup::Ready(agent) = launch::setup(settings) {
            self.start(agent, cx);
        }
    }

    /// Open a new thread with the running agent, in the library's folder.
    pub fn new_thread(&mut self, cx: &mut Context<Self>) {
        let cwd = self.cwd(cx);
        let Some(running) = &self.running else {
            self.ensure_started(cx);
            return;
        };
        self.active = Some(running.connection.new_thread(cwd));
        self.view = View::Thread;
        self.follow = true;
        self.plan_open = false;
        self.selection.update(cx, TextSelection::clear);
        cx.notify();
    }

    /// Where the agent's session runs: the folder shown in the library, as the photos are there.
    fn cwd(&self, cx: &App) -> PathBuf {
        self.library
            .read(cx)
            .folder()
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("/"))
    }

    fn connection(&self) -> Option<&AgentConnection> {
        self.running.as_ref().map(|running| &running.connection)
    }

    /// The agent's state changed: redraw, and follow the thread's end.
    fn agent_changed(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection() else {
            return;
        };
        let (revision, signed_in_after_failure) = connection.read(|state| {
            let failed = self
                .active
                .and_then(|id| state.thread(id))
                .is_some_and(|thread| thread.error == Some(ThreadError::AuthRequired));
            (
                state.revision,
                failed && state.auth == rohditor_agent::AuthStatus::SignedIn,
            )
        });
        if revision == self.seen_revision {
            return;
        }
        self.seen_revision = revision;
        // A thread that failed for want of a sign-in cannot go on; a new one can.
        if signed_in_after_failure {
            self.new_thread(cx);
        }
        if self.follow {
            self.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    fn add_mention(&mut self, mention: Mention) {
        if !self
            .mentions
            .iter()
            .any(|existing| existing.path == mention.path)
        {
            self.mentions.push(mention);
        }
    }

    fn remove_mention(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.mentions.retain(|mention| mention.path != path);
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn pick_mention(&mut self, mention: Mention, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active) = self.open_mention(cx) else {
            return;
        };
        let replacement = format!("@{} ", mention.name);
        self.composer.update(cx, |input, cx| {
            input.replace_range(active.start..active.end, &replacement, cx);
        });
        self.add_mention(mention);
        self.mention_picker.reset();
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn drop_photo(&mut self, dragged: &DraggedPhoto, window: &mut Window, cx: &mut Context<Self>) {
        let insertion = {
            let input = self.composer.read(cx);
            let cursor = input.cursor().min(input.text().len());
            mentions::drop_insertion(&input.text()[..cursor], &dragged.name)
        };
        self.composer.update(cx, |input, cx| {
            input.insert(&insertion, cx);
        });
        self.add_mention(Mention {
            name: dragged.name.clone(),
            path: dragged.path.clone(),
        });
        self.mention_picker.reset();
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn step_mention(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some((_, matches)) = self.mention_matches(cx) else {
            return false;
        };
        if matches.is_empty() {
            return false;
        }
        self.mention_picker.step(delta, matches.len());
        cx.notify();
        true
    }

    fn confirm_mention(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((_, matches)) = self.mention_matches(cx) else {
            return false;
        };
        let Some(mention) = matches
            .get(
                self.mention_picker
                    .selected
                    .min(matches.len().saturating_sub(1)),
            )
            .cloned()
        else {
            return false;
        };
        self.pick_mention(mention, window, cx);
        true
    }

    fn dismiss_mention(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(active) = self.open_mention(cx) else {
            return false;
        };
        self.mention_picker.dismiss(active.start);
        cx.notify();
        true
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).text().trim().to_owned();
        let (Some(connection), Some(thread)) = (self.connection(), self.active) else {
            return;
        };
        if (text.is_empty() && self.mentions.is_empty())
            || connection
                .prompt_with_mentions(thread, &text, &self.mentions)
                .is_err()
        {
            return;
        }
        self.composer.update(cx, TextInput::clear);
        self.mentions.clear();
        self.mention_picker.reset();
        self.follow = true;
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let (Some(connection), Some(thread)) = (self.connection(), self.active) {
            let _ = connection.cancel(thread);
        }
        cx.notify();
    }

    fn answer(&mut self, permission: PermissionId, option: &str, cx: &mut Context<Self>) {
        if let Some(connection) = self.connection() {
            let _ = connection.answer_permission(permission, option);
        }
        cx.notify();
    }

    fn sign_in(&mut self, method: &str, cx: &mut Context<Self>) {
        if let Some(connection) = self.connection() {
            let _ = connection.authenticate(method);
        }
        cx.notify();
    }

    fn choose_mode(&mut self, mode_id: String, cx: &mut Context<Self>) {
        if let (Some(connection), Some(thread)) = (self.connection(), self.active) {
            let _ = connection.set_mode(thread, &mode_id);
        }
        cx.notify();
    }

    fn choose_config_option(&mut self, config_id: String, value: String, cx: &mut Context<Self>) {
        if let (Some(connection), Some(thread)) = (self.connection(), self.active) {
            let _ = connection.set_config_option(thread, &config_id, &value);
        }
        cx.notify();
    }

    fn allow_agent_edits(&mut self, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            session.change_settings(|settings| settings.set_allow_agent_edits(true), cx);
        });
    }

    fn toggle_fold(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.unfolded.remove(&key) {
            self.unfolded.insert(key);
        }
        cx.notify();
    }

    /// The image for GPUI, and its width over its height when its header can be read; made
    /// once per image of the thread.
    fn image(&mut self, image: &Image) -> (Arc<gpui::Image>, Option<f32>) {
        let key = image.data.as_ptr() as usize;
        let format = match image.mime_type.as_str() {
            "image/png" => ImageFormat::Png,
            "image/webp" => ImageFormat::Webp,
            "image/gif" => ImageFormat::Gif,
            _ => ImageFormat::Jpeg,
        };
        let cached = self.images.entry(key).or_insert_with(|| {
            let aspect = aspect_ratio(&image.data);
            CachedImage {
                _data: Arc::clone(&image.data),
                image: Arc::new(gpui::Image::from_bytes(format, image.data.to_vec())),
                aspect,
            }
        });
        (Arc::clone(&cached.image), cached.aspect)
    }

    /// Stop following the thread's end while the user scrolls up, and follow again once they
    /// are back at the end.
    fn scrolled(&mut self, event: &ScrollEvent, window: &Window, cx: &mut Context<Self>) {
        let up = event.delta.pixel_delta(window.line_height()).y > px(0.0);
        let at_end = self.scroll.offset().y <= -self.scroll.max_offset().y + px(2.0);
        let follow = !up && at_end;
        if follow != self.follow {
            self.follow = follow;
            cx.notify();
        }
    }

    /// The panel's title: the thread's, or what the user asked first.
    fn title(&self) -> String {
        if self.view == View::Threads {
            return "Threads".to_owned();
        }
        if self.running.is_none() {
            return "Agent".to_owned();
        }
        let title = self.connection().and_then(|connection| {
            connection.read(|state| {
                let thread = state.thread(self.active?)?;
                thread
                    .title
                    .clone()
                    .or_else(|| entries::first_user_text(thread))
            })
        });
        title.unwrap_or_else(|| "New thread".to_owned())
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = theme();
        let threads = self.view == View::Threads;
        let has_agent = self.running.is_some();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(TAB_HEIGHT)
            .pl_3()
            .pr_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .test_id("agent-title")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(self.title()),
            )
            .child(
                icon_button(
                    "agent-threads",
                    Icon::History,
                    if threads {
                        "Back to the thread"
                    } else {
                        "Threads"
                    },
                    has_agent,
                    cx.listener(|this, _, _, cx| this.toggle_threads(cx)),
                )
                .when(threads, |button| button.bg(theme.selected)),
            )
            .child(command_button(
                "new-agent-thread",
                Icon::Plus,
                NewAgentThread,
                has_agent,
            ))
    }

    fn toggle_threads(&mut self, cx: &mut Context<Self>) {
        self.view = match self.view {
            View::Thread => View::Threads,
            View::Threads => View::Thread,
        };
        if self.view == View::Threads {
            let cwd = self.cwd(cx);
            // Only agents that keep their sessions can list them.
            if let Some(connection) = self.connection() {
                let _ = connection.list_sessions(Some(cwd));
            }
        }
        cx.notify();
    }

    fn body(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.running.is_none() {
            return self.setup_view(cx).into_any_element();
        }
        match self.view {
            View::Threads => self.threads_view(cx).into_any_element(),
            View::Thread => self.thread_view(cx).into_any_element(),
        }
    }

    #[cfg(test)]
    pub fn use_fake_agent(&mut self) {
        self.connect = |_, settings, wake| AgentConnection::connect_fake(settings, wake);
    }

    #[cfg(test)]
    pub fn composer(&self) -> &Entity<TextInput> {
        &self.composer
    }

    #[cfg(test)]
    pub fn read_state<R>(&self, read: impl FnOnce(&rohditor_agent::AgentState) -> R) -> Option<R> {
        self.connection().map(|connection| connection.read(read))
    }
}

impl Render for AgentPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let warning = self.edits_warning(cx);
        let plan = self.plan(cx);
        let composer = self.running.is_some() && self.view == View::Thread;
        let mention_picker = composer.then(|| self.mention_picker_view(cx)).flatten();
        div()
            .id("agent-panel")
            .role(Role::Region)
            .aria_label("Agent")
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .bg(theme.panel)
            .text_color(theme.text)
            .child(self.header(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(self.body(cx)),
            )
            .children(warning)
            .when(composer, |panel| {
                panel
                    .children(plan)
                    .children(mention_picker)
                    .child(self.composer_view(cx))
            })
            .text_size(SMALL_FONT_SIZE.max(px(12.5)))
    }
}

/// An encoded image's width over its height, read from its header.
fn aspect_ratio(data: &[u8]) -> Option<f32> {
    image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
        .filter(|&(width, height)| width > 0 && height > 0)
        .map(|(width, height)| width as f32 / height as f32)
}

/// Whether the thread is waiting for the user, so the message box takes a message.
fn accepts_messages(status: ThreadStatus) -> bool {
    status == ThreadStatus::Idle
}

/// A short note on why the agent's connection ended.
fn closed_message(agent: &str, status: &ConnectionStatus) -> Option<String> {
    match status {
        ConnectionStatus::Closed(Some(message)) => Some(format!("{agent} stopped: {message}")),
        ConnectionStatus::Closed(None) => Some(format!("{agent} stopped.")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::aspect_ratio;

    #[test]
    fn the_aspect_ratio_is_width_over_height() {
        let mut png = Vec::new();
        image::RgbImage::new(3, 2)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("a PNG encodes");
        assert_eq!(aspect_ratio(&png), Some(1.5));
        assert_eq!(aspect_ratio(b"not an image"), None);
    }
}
