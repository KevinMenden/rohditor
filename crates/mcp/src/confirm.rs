//! Asking the user, not the agent, to confirm a tool call before it writes files.
//!
//! The question goes to the user through MCP elicitation: a form with no fields, which the
//! client shows with the message and buttons to accept or decline. How it is asked depends on
//! the protocol version the client speaks:
//!
//! * Before `2026-07-28` the server sends the client an `elicitation/create` request and
//!   waits for the answer.
//! * From `2026-07-28` on the server may not send requests. The tool answers with an
//!   `InputRequiredResult` that carries the question, and the client calls the tool again
//!   with the user's answer.
//!
//! A client that cannot ask (it declared no form elicitation) gets the call refused, unless
//! the server was started to allow it without confirmation.
//!
//! In both cases the client, not the model, shows the question and relays the user's answer,
//! so the `requestState` is a plain digest of the whole request that ties the answer to it, not
//! a secret the model must be kept from.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};

use rmcp::RoleServer;
use rmcp::model::{
    ElicitRequest, ElicitRequestParams, ElicitResult, ElicitationAction, ElicitationSchema,
    InputRequest, InputRequiredResult, InputResponses, ProtocolVersion,
};
use rmcp::service::RequestContext;

/// What the `requestState` of a tool call that asked for confirmation starts with. The client
/// echoes the state back, unread, when it calls again with the answer.
const CONFIRM_STATE: &str = "rohditor-confirm";
/// The key of the confirmation among the input requests and their responses.
const CONFIRM_KEY: &str = "confirm";

/// What the client sent back with a repeated tool call (protocol `2026-07-28` and later).
#[derive(Debug, Default)]
pub(crate) struct Retry {
    pub state: Option<String>,
    pub responses: Option<InputResponses>,
}

impl Retry {
    /// The user's answer, when this call repeats the one that asked `state`; `None` on a first
    /// call, and on a repeat whose arguments no longer give the question the user answered.
    fn answer(&self, state: &str) -> Option<Result<ElicitResult, String>> {
        if self.state.as_deref() != Some(state) {
            return None;
        }
        let response = (self.responses.as_ref()).and_then(|responses| responses.get(CONFIRM_KEY));
        Some(match response {
            Some(response) => serde_json::from_value(response.clone())
                .map_err(|error| format!("the client's confirmation could not be read: {error}")),
            None => Err("the client called again without the user's confirmation".to_owned()),
        })
    }
}

/// How a confirmation ended, when it did not refuse the call.
#[derive(Debug)]
pub(crate) enum Confirmation {
    /// The user accepted, or the server allows the call without asking.
    Confirmed,
    /// Return this to the client: it asks the user and calls the tool again.
    Ask(InputRequiredResult),
}

/// Ask the user to confirm `message`. `key` stands for everything the user confirms, also
/// what the message leaves out: an answer is used again only for a call with the same key.
/// An `Err` is the refusal to give the agent: the user declined, or the client cannot ask and
/// `allow_unasked` is false.
pub(crate) async fn confirm(
    context: &RequestContext<RoleServer>,
    retry: &Retry,
    message: String,
    key: &str,
    allow_unasked: bool,
) -> Result<Confirmation, String> {
    let can_ask = (context.client_capabilities())
        .and_then(|capabilities| capabilities.elicitation)
        .is_some_and(|elicitation| elicitation.supports_form());
    if !can_ask {
        return if allow_unasked {
            Ok(Confirmation::Confirmed)
        } else {
            Err(
                "this client cannot ask the user to confirm (it does not support MCP \
                 elicitation), so nothing was written. Start the server with --allow-export \
                 to export without asking."
                    .to_owned(),
            )
        };
    }
    let question = ElicitRequestParams::FormElicitationParams {
        meta: None,
        message,
        requested_schema: ElicitationSchema::new(BTreeMap::new()),
    };
    let stateless = (context.protocol_version())
        .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28);
    let answer = if stateless {
        // The answer holds for what it confirmed only: a repeat with other photos or other
        // settings is asked again.
        let state = answer_state(key);
        match retry.answer(&state) {
            Some(answer) => answer?,
            None => return Ok(Confirmation::Ask(ask(question, state))),
        }
    } else {
        (context.peer.create_elicitation(question).await)
            .map_err(|error| format!("could not ask the user to confirm: {error}"))?
    };
    if answer.action == ElicitationAction::Accept {
        Ok(Confirmation::Confirmed)
    } else {
        Err("the user did not confirm, so nothing was written".to_owned())
    }
}

/// The answer that makes the client ask `question` and call again with `state`.
fn ask(question: ElicitRequestParams, state: String) -> InputRequiredResult {
    let request = InputRequest::Elicitation(ElicitRequest::new(question));
    let requests = BTreeMap::from([(CONFIRM_KEY.to_owned(), request)]);
    InputRequiredResult::new(Some(requests), Some(state))
}

/// The `requestState` that ties an answer to `key`: [`CONFIRM_STATE`] and a digest of the key.
/// `DefaultHasher::new` has fixed keys, so the digest is the same for the same key for as long
/// as this server runs.
fn answer_state(key: &str) -> String {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    format!("{CONFIRM_STATE}:{:016x}", hasher.finish())
}
