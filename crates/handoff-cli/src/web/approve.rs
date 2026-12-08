//! Approving on the web (section 14; section 11, requirement 13).
//!
//! On a web device, message content reaches a chat only after the owner
//! approved that message: on the device's own page, at its terminal, or in
//! the card with a token the device gave the card alone. None of the web
//! device's tools approves. This module is the two approvals that come over
//! HTTP:
//!
//! - **The page**, `<url>/approve/<id>`. It needs the owner's session, and
//!   shows the question of section 10, Accept gate, with Accept and Decline
//!   as buttons of a form that carries a token bound to that session. It
//!   does not rest on the chat's host: no tool call and nothing a card or a
//!   model can send answers it.
//! - **The card's token**, which `card` checks. It is good once, for the
//!   message and the session it was given for.
//!
//! [`OwnerApproved`] is the only thing this front can make the device
//! accept with. It names one message, and only the two functions here make
//! one: [`OwnerApproved::on_the_page`] and [`OwnerApproved::in_the_card`].
//! [`accept_at_device`] is the one place that asks the daemon, and it asks
//! as `handoff accept` at a terminal does: the device claims the message
//! and saves it under `inbox/`, and the claim stays with the device.
//!
//! There is no third approval. No argument of a tool, variable, file or
//! flag approves a message or skips the question.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Form;
use axum::extract::rejection::FormRejection;
use axum::extract::{Path, State as Shared};
use axum::http::HeaderMap;
use axum::response::Response;
use handoff_core::api::MessageState;
use handoff_core::ids::MessageId;

use crate::client::{ClientError, DaemonClient};
use crate::daemon::protocol::{Accepted, Approval, Call, ErrorCode, Hello, IpcError};
use crate::framing::{self, Notice};
use crate::web::owner::{self, Visitor};
use crate::web::{State, pages, secrets};

/// The choice that approves on the page. Only this text, exactly.
const ACCEPT: &str = "accept";
/// The other button of the page.
const DECLINE: &str = "decline";

/// The owner's approval of one message at this web device.
///
/// Its field is private, and only the two functions below make one.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OwnerApproved {
    id: MessageId,
}

impl OwnerApproved {
    /// The approval of the page: the request came with a session of the
    /// owner, with the token of the form that was shown for this message to
    /// that session, and with the choice Accept. Anything less is none.
    fn on_the_page(
        id: &MessageId,
        owner: bool,
        form_token_holds: bool,
        choice: &str,
    ) -> Option<Self> {
        (owner && form_token_holds && choice == ACCEPT).then(|| OwnerApproved { id: id.clone() })
    }

    /// The approval of the card: `token_was_good` is what `web.db` answered
    /// when the token was used, which is true once, for the message and the
    /// session the token was given for, within 10 minutes. `accept` is
    /// whether the card's choice was exactly `Accept`.
    pub(crate) fn in_the_card(id: &MessageId, token_was_good: bool, accept: bool) -> Option<Self> {
        (token_was_good && accept).then(|| OwnerApproved { id: id.clone() })
    }

    /// The message that was approved.
    pub(crate) fn id(&self) -> &MessageId {
        &self.id
    }
}

/// A connection to the daemon as the device itself, as a command has it.
async fn device(state: &State) -> Result<DaemonClient, ClientError> {
    let mut client = match &state.launch {
        Some(launch) => DaemonClient::connect_with(&state.home, Hello::Cli, launch).await?,
        None => DaemonClient::connect_as(&state.home, Hello::Cli).await?,
    };
    // The device has no use for pushes: they are skipped.
    drop(client.take_pushes());
    Ok(client)
}

/// Asks the daemon, as the device, what a person is shown of a message.
async fn describe(daemon: &mut DaemonClient, id: &MessageId) -> Result<Approval, ClientError> {
    daemon.call(Call::Describe { id: id.clone() }).await
}

/// True for a message that can be approved at this web device now: it is
/// the message that was asked for, it waits, and it is not for another
/// device (section 14: "A page or a card for a message that does not wait,
/// that is not for this device, or that does not exist says only that there
/// is nothing to approve").
///
/// A message that names a session of this device, whatever its label, can
/// be approved here, as a person at the terminal of the device can accept
/// it (section 7, Targets: "the target chooses among sessions, and never
/// keeps the device's owner from a message"). It is then read only by the
/// sessions it is offered to.
fn waits_here(approval: &Approval, id: &MessageId) -> bool {
    approval.id == *id && approval.state == MessageState::Waiting && !approval.for_another_device
}

/// What the owner is shown of a message before approving, when it waits
/// for approval at this device. `None` for one that does not wait, that is
/// not for this device, or that does not exist: the three look alike.
pub(crate) async fn waiting(state: &State, id: &MessageId) -> Option<Approval> {
    let mut daemon = device(state).await.ok()?;
    let approval = describe(&mut daemon, id).await.ok()?;
    waits_here(&approval, id).then_some(approval)
}

/// What is answered to an Accept for a message that cannot be approved at
/// this device. It holds nothing of the message.
fn nothing_to_approve() -> ClientError {
    ClientError::Daemon(IpcError::new(
        ErrorCode::NotFound,
        "there is nothing to approve: the message does not wait, or it is not for this device. \
         Nothing was accepted",
    ))
}

/// Makes the device accept a message its owner approved: the device claims
/// it and saves it under `inbox/`, exactly as `handoff accept` at its
/// terminal does (section 14: "Accept, in the card or on the page, is an
/// approval at that device"). The claim is the device's and has no lease.
///
/// The device looks at the message once more first: only one that waits and
/// is for this device is accepted here. A message's target never changes,
/// so what is found here still holds when the daemon acts, and whether the
/// message still waits is the daemon's to decide with the claim.
pub(crate) async fn accept_at_device(
    state: &State,
    approved: OwnerApproved,
) -> Result<Accepted, ClientError> {
    let mut daemon = device(state).await?;
    if !waits_here(&describe(&mut daemon, approved.id()).await?, approved.id()) {
        return Err(nothing_to_approve());
    }
    let accept = Call::Accept {
        id: approved.id().clone(),
        taking_over: false,
    };
    let accepted: Accepted = daemon.call(accept).await?;
    if accepted.id != *approved.id() {
        return Err(ClientError::Unreadable);
    }
    Ok(accepted)
}

/// The two lines of section 10, Accept gate: the line with the verified
/// sender and files, then the subject, last.
pub(crate) fn question(approval: &Approval) -> String {
    framing::approval_question(&Notice {
        id: &approval.id,
        from: &approval.from,
        subject: &approval.subject,
        files: approval.files,
        bytes: approval.bytes,
    })
}

/// What the token of the approval form is for: this message.
fn approval_form(id: &MessageId) -> String {
    format!("approve\n{id}")
}

/// `GET /approve/{id}`: the approval page.
pub(crate) async fn page(
    Shared(state): Shared<Arc<State>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Ok(visitor) = owner::visitor(&state, &headers).await else {
        return pages::failed("web_db_failed");
    };
    // Whoever is not the owner learns nothing here, not even whether there
    // is such a message.
    let Ok(id) = MessageId::parse(&id) else {
        return if visitor.owner {
            pages::nothing_to_approve()
        } else {
            pages::nothing_here()
        };
    };
    let Visitor {
        cookie: Some(cookie),
        owner: true,
    } = visitor
    else {
        return owner::ask_for_the_code(&visitor, &format!("/approve/{id}"), false);
    };
    let Some(approval) = waiting(&state, &id).await else {
        return pages::nothing_to_approve();
    };
    let token = secrets::form_token(&cookie, &approval_form(&id));
    let page = pages::approve(id.as_str(), &question(&approval), &token);
    pages::with_cookie(page, &owner::keep_session(&cookie))
}

/// `POST /approve/{id}`: Accept or Decline. A request without the owner's
/// session, or without the form's token, approves nothing.
pub(crate) async fn decide(
    Shared(state): Shared<Arc<State>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    form: Result<Form<HashMap<String, String>>, FormRejection>,
) -> Response {
    let Ok(Form(form)) = form else {
        return pages::bad_form();
    };
    let Ok(visitor) = owner::visitor(&state, &headers).await else {
        return pages::failed("web_db_failed");
    };
    let Ok(id) = MessageId::parse(&id) else {
        return pages::refused("no_session");
    };
    let Visitor {
        cookie: Some(cookie),
        owner: true,
    } = visitor
    else {
        return pages::refused("no_session");
    };
    let token = form.get("token").map_or("", String::as_str);
    let token_holds = secrets::form_token_holds(&cookie, &approval_form(&id), token);
    if !token_holds {
        return pages::refused("no_form_token");
    }
    let choice = form.get("decision").map_or("", String::as_str);
    let Some(approved) = OwnerApproved::on_the_page(&id, true, token_holds, choice) else {
        return if choice == DECLINE {
            // Section 10: a declined request leaves the message waiting.
            pages::declined()
        } else {
            pages::refused("no_decision")
        };
    };
    match accept_at_device(&state, approved).await {
        Ok(accepted) => pages::accepted(accepted.id.as_str(), &accepted.from.to_string()),
        Err(ClientError::Daemon(refused)) if refused.code == ErrorCode::NotFound => {
            pages::nothing_to_approve()
        }
        Err(ClientError::Daemon(refused)) => pages::not_accepted(&refused.message),
        Err(other) => pages::not_accepted(&other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> MessageId {
        MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap()
    }

    /// Section 11, requirement 13, and acceptance test 30: "A request to
    /// that page without the owner's session, a `POST` without the form's
    /// token ... approve nothing."
    #[test]
    fn req_13_the_page_approves_only_with_the_owners_session_the_forms_token_and_accept() {
        let approved = OwnerApproved::on_the_page(&id(), true, true, "accept");
        assert_eq!(approved.as_ref().map(OwnerApproved::id), Some(&id()));
        for (owner, token, choice) in [
            (false, true, "accept"),
            (true, false, "accept"),
            (false, false, "accept"),
            (true, true, "decline"),
            (true, true, ""),
            (true, true, "Accept"),
            (true, true, "accept "),
            (true, true, "yes"),
            (true, true, "true"),
        ] {
            assert_eq!(
                OwnerApproved::on_the_page(&id(), owner, token, choice),
                None,
                "{owner} {token} {choice:?}"
            );
        }
    }

    /// Section 14: `handoff_approve` "approves only with a token the device
    /// gave for that message and session, once".
    #[test]
    fn req_13_the_card_approves_only_with_a_good_token_and_accept() {
        assert!(OwnerApproved::in_the_card(&id(), true, true).is_some());
        assert_eq!(OwnerApproved::in_the_card(&id(), false, true), None);
        assert_eq!(OwnerApproved::in_the_card(&id(), true, false), None);
        assert_eq!(OwnerApproved::in_the_card(&id(), false, false), None);
    }

    /// The form's token is for one message.
    #[test]
    fn the_token_of_the_approval_form_is_for_its_message() {
        let cookie = secrets::random_secret();
        let other = MessageId::parse("msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        let token = secrets::form_token(&cookie, &approval_form(&id()));
        assert!(secrets::form_token_holds(
            &cookie,
            &approval_form(&id()),
            &token
        ));
        assert!(!secrets::form_token_holds(
            &cookie,
            &approval_form(&other),
            &token
        ));
    }
}
