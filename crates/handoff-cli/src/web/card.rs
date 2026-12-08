//! The card's approval (section 14, "Approving on the web").
//!
//! The owner approves inside the chat, in a card. Two things serve it here:
//!
//! - With an "Approval needed" result of `handoff_accept`, the device gives
//!   the card a one-time token for that message and that session, in the
//!   result's `_meta` under `handoff/approval`: 32 random bytes as
//!   base64url, good for 10 minutes, kept as its SHA-256. The token is in
//!   `_meta` and nowhere else: not in the text and not in the structured
//!   content.
//! - `handoff_approve` is a tool for the card alone: its `_meta.ui.visibility`
//!   is `["app"]`, it is not one of the web device's tools, and the server
//!   instructions do not name it. It approves only with a token the device
//!   gave for that message and session, once. A wrong, used or late token
//!   approves nothing, and five wrong tokens for one message cancel every
//!   token given for it.
//! - The same serves a message a chat wants approved where it is sent
//!   (section 14, "Approving where a chat sends"): the result of that
//!   `handoff_send` brings a token for the id the device made, and
//!   `handoff_approve` with that id and token sends the message, or drops
//!   it. What is done with the choice is in `send`.
//!
//! What this rests on is the chat's host: the MCP Apps extension says a
//! result's `_meta` is not for the model, and that a host must not offer
//! the model a tool whose visibility lacks `"model"`. A host that does
//! either lets a model approve. `HANDOFF_WEB_CARD_APPROVAL=off` turns this
//! off: no token is given, `handoff_approve` refuses, and the page is the
//! only way on the web.

use std::sync::Arc;

use handoff_core::ids::MessageId;
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, MetaObject, Tool, ToolAnnotations};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mcp::link::{Failure, Link};
use crate::mcp::{gate, guard, render, views};
use crate::web::State;
use crate::web::approve::{self, OwnerApproved};
use crate::web::db::Caller;
use crate::web::secrets::{self, Kept};
use crate::web::send;

/// The name of the card's tool.
pub(crate) const APPROVE_TOOL: &str = "handoff_approve";

/// The member of a result's `_meta` that holds the card's token.
pub(crate) const TOKEN_META: &str = "handoff/approval";

/// What `handoff_approve` answers while the card's approval is turned off.
const TURNED_OFF: &str = "Approval in the card is turned off on this web device. Nothing was \
approved. Your user approves on the device's approval page.";

/// What `handoff_approve` answers for a token that does not approve.
const NOT_APPROVED: &str = "Not approved: this is not a token this web device gave for this \
message and this chat, or it was used or is older than 10 minutes. Nothing was accepted, and the \
message stays waiting.";

/// The card's tool as `tools/list` gives it.
pub(crate) fn tool() -> Tool {
    let text = |description: &str| json!({ "type": "string", "description": description });
    let schema = json!({
        "type": "object",
        "properties": {
            "id": text("The id of the message: msg_ and 26 characters."),
            "token": text("The token this card was given for the message."),
            "decision": {
                "type": "string",
                "enum": [gate::ACCEPT, gate::DECLINE],
                "description": "What the person chose in the card.",
            },
        },
        "required": ["id", "token", "decision"],
    });
    let schema: JsonObject = match schema {
        Value::Object(schema) => schema,
        _ => JsonObject::new(),
    };
    let mut meta = JsonObject::new();
    meta.insert("ui".to_owned(), json!({ "visibility": ["app"] }));
    Tool::new(
        APPROVE_TOOL,
        "For the handoff card only: carries the choice a person made in the card, with the \
         token the card was given. It is not for a model to call, and without that token it \
         approves nothing.",
        Arc::new(schema),
    )
    .with_annotations(ToolAnnotations::new().read_only(false))
    .with_meta(MetaObject(meta))
}

/// Gives the card its token, when `answer` is an "Approval needed" result
/// of `handoff_accept`: a new token for that message and the calling chat's
/// session, in the result's `_meta`.
///
/// The same for the "Approval needed" result of a `handoff_send` with
/// `approve`: a token for the id the device made for the kept message, "as
/// for an accept" (section 14, "Approving where a chat sends").
///
/// Nothing is given when the card's approval is turned off, and nothing for
/// any other result.
pub(crate) async fn give_token(state: &State, caller: &Caller, answer: &mut CallToolResult) {
    if !state.config.card_approval || answer.is_error == Some(true) {
        return;
    }
    let id = answer
        .structured_content
        .as_ref()
        .filter(|content| {
            content[views::VIEW] == views::APPROVAL || content[views::VIEW] == views::SEND_APPROVAL
        })
        .and_then(|content| content["id"].as_str())
        .and_then(|id| MessageId::parse(id).ok());
    let Some(id) = id else {
        return;
    };
    let token = secrets::random_secret();
    let kept = state
        .db
        .add_card_token(&Kept::of(&token), &id, &caller.session, state.now())
        .await;
    // A token that could not be kept would approve nothing: none is given,
    // and the page is still there.
    if kept.is_err() {
        return;
    }
    let mut meta = answer.meta.take().map(|meta| meta.0).unwrap_or_default();
    meta.insert(TOKEN_META.to_owned(), Value::String(token));
    answer.meta = Some(MetaObject(meta));
}

/// The arguments of `handoff_approve`. It has no `Debug`: it holds a token.
#[derive(Deserialize)]
struct Arguments {
    id: String,
    token: String,
    decision: String,
}

/// A result of the card's tool: one text.
fn result(text: impl Into<String>, is_error: bool) -> CallToolResult {
    let content = vec![ContentBlock::text(text.into())];
    if is_error {
        CallToolResult::error(content)
    } else {
        CallToolResult::success(content)
    }
}

/// `handoff_approve`: the choice a person made in the card.
///
/// It approves only with a token this device gave for this message and the
/// calling chat's session, once. The result never holds anything of the
/// message but its id: the content comes from `handoff_accept`, afterwards.
pub(crate) async fn approve(
    state: &State,
    caller: &Caller,
    link: &Link,
    arguments: JsonObject,
) -> CallToolResult {
    let (text, is_error) = decide(state, caller, link, arguments).await;
    let lines = render::last_lines(link.waiting().await.unwrap_or(0), 0, &[]);
    result(render::with_last_lines(text, &lines), is_error)
}

/// What `handoff_approve` answers, and whether it is an error result.
async fn decide(
    state: &State,
    caller: &Caller,
    link: &Link,
    arguments: JsonObject,
) -> (String, bool) {
    if let Err(failure) = link.check_signed_in() {
        return (failure.text(), true);
    }
    if guard::arguments_hold_account_key(&arguments) {
        return (guard::REFUSAL.to_owned(), true);
    }
    if !state.config.card_approval {
        return (TURNED_OFF.to_owned(), true);
    }
    let Ok(given) = serde_json::from_value::<Arguments>(Value::Object(arguments)) else {
        return (
            "The arguments do not fit handoff_approve: it takes `id`, `token` and `decision`. \
             Nothing was approved."
                .to_owned(),
            true,
        );
    };
    let Ok(id) = MessageId::parse(given.id.trim()) else {
        return (
            "`id` is not a message id. Nothing was approved.".to_owned(),
            true,
        );
    };
    let accept = match given.decision.as_str() {
        gate::ACCEPT => true,
        gate::DECLINE => false,
        _ => {
            return (
                "`decision` is Accept or Decline. Nothing was approved.".to_owned(),
                true,
            );
        }
    };
    // The token is used up here, whatever the choice is.
    let good = match state
        .db
        .use_card_token(&given.token, &id, &caller.session, state.now())
        .await
    {
        Ok(good) => good,
        Err(_) => {
            return (
                "The web device could not look the token up. Nothing was approved.".to_owned(),
                true,
            );
        }
    };
    // Section 14, "Approving where a chat sends": an id this device made
    // for a message a chat wanted approved where it is sent is a send to
    // approve, not a message to accept, also once the message is kept no
    // more. What follows is `send`'s: Accept sends a message that is still
    // kept as approved, Decline drops it, and a token given for sending
    // never accepts anything.
    if state.sends.was_made_here(&id, state.now()) {
        return send::decide_in_the_card(state, caller, &id, good, accept).await;
    }
    if !good {
        return (NOT_APPROVED.to_owned(), true);
    }
    let Some(approved) = OwnerApproved::in_the_card(&id, good, accept) else {
        return (
            "Not accepted: your user chose Decline. The message stays waiting.".to_owned(),
            false,
        );
    };
    match approve::accept_at_device(state, approved).await {
        Ok(accepted) => (
            format!(
                "Accepted {}. Call handoff_accept with this id to read it.",
                accepted.id
            ),
            false,
        ),
        Err(error) => (Failure::Client(error).text(), true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Section 14: "`handoff_approve` is a tool for the card alone: its
    /// `_meta.ui.visibility` is `["app"]`, it is not one of the web
    /// device's tools, and the server instructions do not name it."
    #[test]
    fn the_cards_tool_is_for_the_card_alone() {
        let entry = serde_json::to_value(tool()).unwrap();
        assert_eq!(entry["name"], "handoff_approve");
        assert_eq!(entry["_meta"], json!({ "ui": { "visibility": ["app"] } }));
        assert_eq!(entry["annotations"], json!({ "readOnlyHint": false }));
        assert_eq!(
            entry["inputSchema"]["required"],
            json!(["id", "token", "decision"])
        );
        assert_eq!(
            entry["inputSchema"]["properties"]["decision"]["enum"],
            json!(["Accept", "Decline"])
        );
        assert!(crate::mcp::tools::ToolName::named(APPROVE_TOOL).is_none());
        assert!(!crate::mcp::CHAT_INSTRUCTIONS.contains(APPROVE_TOOL));
        // The instructions a chat is given speak of a message "approved
        // where it was sent" (section 10). They name no tool that approves:
        // every tool they name is one of the nine a web device serves.
        let named: Vec<&str> = crate::mcp::CHAT_INSTRUCTIONS
            .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
            .filter(|word| word.starts_with("handoff_"))
            .collect();
        assert!(!named.is_empty());
        for tool in named {
            assert!(
                crate::mcp::tools::ToolName::named_on_the_web(tool).is_some(),
                "{tool}"
            );
        }
    }
}
