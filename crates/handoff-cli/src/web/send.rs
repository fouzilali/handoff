//! Approving where a chat sends (section 14; section 7, "Approved where it
//! was sent"; section 11, requirement 5).
//!
//! A chat can send a message that is approved where it is sent. A chat is
//! sent no form, so `handoff_send` with `approve` does not send at once: the
//! device makes the message's id and keeps the message unsent for 10
//! minutes, and its owner approves it in the chat's card or on the page
//! `<url>/send/<id>`. This module is what happens between the two:
//!
//! - [`Kept`] holds the unsent messages. They are in the memory of the front
//!   and nowhere else: `web.db` holds clients, grants and sessions (section
//!   14, Operation), and a kept message holds a body. A front that stops
//!   forgets them, and nothing was sent. A message is taken out of it once,
//!   when its owner accepts, and dropped when its owner declines or after 10
//!   minutes.
//! - **The page**, `<url>/send/<id>`. It needs the owner's session, and
//!   shows the question of section 7 with Accept and Decline as buttons of a
//!   form that carries a token bound to that session. No tool call and
//!   nothing a card or a model can send answers it.
//! - **The card's token**, which `card` checks: good once, for the id and
//!   the chat it was given for. `HANDOFF_WEB_CARD_APPROVAL=off` leaves the
//!   page as the only way.
//!
//! [`OwnerApprovedToSend`] is the only thing this front can have a kept
//! message sent with. It names one kept message and the device its owner
//! was shown, and only the two functions here make one:
//! [`OwnerApprovedToSend::on_the_page`] and
//! [`OwnerApprovedToSend::in_the_card`]. [`send_as_approved`] is the one
//! place that has it sent: through the session of the chat that asked, with
//! the one request of `crate::mcp` that writes `approved: sender`, so the
//! message carries that chat's label as its return address (section 14,
//! Sessions).
//!
//! There is no third approval. No argument of a tool, variable, file or
//! flag approves a message or skips the question, and `handoff_send` itself
//! never sends a message as approved from a chat.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use axum::Form;
use axum::extract::rejection::FormRejection;
use axum::extract::{Path, State as Shared};
use axum::http::HeaderMap;
use axum::response::Response;
use handoff_core::ids::{DeviceId, MessageId};
use zeroize::Zeroize;

use crate::daemon::protocol::{SendApproval, SendOutcome, SendParams};
use crate::framing::{self, SendNotice};
use crate::mcp::gate;
use crate::mcp::link::Failure;
use crate::mcp::server::Unsent;
use crate::web::db::Caller;
use crate::web::owner::{self, Visitor};
use crate::web::{State, pages, secrets};

/// Section 14, "Approving where a chat sends": the device "keeps the
/// message unsent for 10 minutes".
pub(crate) const KEPT_FOR_SECONDS: i64 = 10 * 60;

/// The most messages a front keeps unsent at a time. The specification
/// names no number. A kept message holds up to 256 KiB, and a chat could ask
/// for any number of them, so the oldest goes when one more than this
/// arrives: it was never sent, and its chat can ask again.
pub(crate) const MOST_KEPT: usize = 64;

/// The choice that approves on the page. Only this text, exactly.
const ACCEPT: &str = "accept";
/// The other button of the page.
const DECLINE: &str = "decline";

/// One message a chat wants approved where it is sent, kept unsent.
///
/// It has no `Debug`: it holds a subject and a body. The body is wiped when
/// it is dropped.
struct KeptSend {
    /// The id the device made for the message.
    id: MessageId,
    /// The chat that asked: the message is sent through its session.
    caller: Caller,
    /// What is sent when the owner accepts.
    params: SendParams,
    /// What the owner is shown.
    described: SendApproval,
    /// The time, in seconds since 1970, from which it is kept no longer.
    until: i64,
}

impl Drop for KeptSend {
    fn drop(&mut self) {
        self.params.body.zeroize();
        self.params.subject.zeroize();
    }
}

/// What the owner is shown of a kept message: the question, and the device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Shown {
    /// The device the message is for, as the account's verified list has it.
    device: DeviceId,
    /// The two lines of section 7, "Approved where it was sent".
    question: String,
}

/// The messages this front keeps unsent, in memory.
#[derive(Default)]
pub(crate) struct Kept {
    sends: Mutex<Vec<KeptSend>>,
    /// The ids this front made for such messages lately, each with the time
    /// from which it is forgotten: see [`Kept::was_made_here`].
    made: Mutex<Vec<(MessageId, i64)>>,
}

impl Kept {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<KeptSend>> {
        self.sends.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps a message for 10 minutes from `now`, for the chat that asked.
    /// What has run out goes first, and the oldest when there are too many.
    pub(crate) fn keep(&self, caller: &Caller, unsent: Unsent, now: i64) {
        let mut sends = self.lock();
        sends.retain(|kept| kept.until > now && kept.id != unsent.id);
        while sends.len() >= MOST_KEPT {
            sends.remove(0);
        }
        {
            let mut made = self.made.lock().unwrap_or_else(PoisonError::into_inner);
            made.retain(|(_, forget_at)| *forget_at > now);
            // Longer than a card's token for the id is good.
            made.push((unsent.id.clone(), now.saturating_add(2 * KEPT_FOR_SECONDS)));
        }
        sends.push(KeptSend {
            id: unsent.id,
            caller: caller.clone(),
            params: unsent.params,
            described: unsent.described,
            until: now.saturating_add(KEPT_FOR_SECONDS),
        });
    }

    /// Whether this front made the id for a message a chat wanted approved
    /// where it is sent, lately: while a card's token given for that id can
    /// still be good, and longer.
    ///
    /// A token the card was given for such an id is a token for sending
    /// that message. Once the message was sent, declined or dropped, the id
    /// may be the id of a message that waits on this very device, and the
    /// token must not turn into an approval to accept it. So the card's
    /// tool treats an id that was made here as a send, kept or not.
    pub(crate) fn was_made_here(&self, id: &MessageId, now: i64) -> bool {
        self.made
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|(made, forget_at)| made == id && *forget_at > now)
    }

    /// Whether a message is kept under this id at `now`.
    #[cfg(test)]
    fn holds(&self, id: &MessageId, now: i64) -> bool {
        self.lock()
            .iter()
            .any(|kept| kept.id == *id && kept.until > now)
    }

    /// Whether a message is kept under this id at `now` for this chat.
    fn holds_for(&self, id: &MessageId, caller: &Caller, now: i64) -> bool {
        self.lock()
            .iter()
            .any(|kept| kept.id == *id && kept.until > now && kept.caller.session == caller.session)
    }

    /// What the owner is shown of the message kept under this id at `now`.
    fn shown(&self, id: &MessageId, now: i64) -> Option<Shown> {
        self.lock()
            .iter()
            .find(|kept| kept.id == *id && kept.until > now)
            .map(|kept| Shown {
                device: kept.described.device.clone(),
                question: question(&kept.described),
            })
    }

    /// Takes the message kept under this id out, when it is still kept at
    /// `now`. It is given out once: a second Accept finds nothing.
    fn take(&self, id: &MessageId, now: i64) -> Option<KeptSend> {
        let mut sends = self.lock();
        sends.retain(|kept| kept.until > now);
        let at = sends.iter().position(|kept| kept.id == *id)?;
        Some(sends.remove(at))
    }

    /// Drops the message kept under this id: its owner declined. Returns
    /// whether there was one.
    fn discard(&self, id: &MessageId) -> bool {
        let mut sends = self.lock();
        let before = sends.len();
        sends.retain(|kept| kept.id != *id);
        sends.len() != before
    }

    /// How many messages are kept at `now`.
    #[cfg(test)]
    fn len(&self, now: i64) -> usize {
        self.lock().iter().filter(|kept| kept.until > now).count()
    }
}

/// The two lines of section 7, "Approved where it was sent": the device the
/// message is for, by the name and the id the account's verified list has
/// for it, and the session when one is named, then the subject, last.
fn question(described: &SendApproval) -> String {
    framing::send_approval_question(&SendNotice {
        device: &described.device,
        device_name: &described.device_name,
        session: described.session.as_deref(),
        subject: &described.subject,
    })
}

/// The owner's approval, at this web device, of one message a chat wants
/// to send as approved where it is sent.
///
/// Its fields are private, and only the two functions below make one.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OwnerApprovedToSend {
    id: MessageId,
    device: DeviceId,
}

impl OwnerApprovedToSend {
    /// The approval of the page: the request came with a session of the
    /// owner, with the token of the form that was shown for this message to
    /// that session, and with the choice Accept. Anything less is none.
    /// `shown` is what that page showed.
    fn on_the_page(
        id: &MessageId,
        shown: &Shown,
        owner: bool,
        form_token_holds: bool,
        choice: &str,
    ) -> Option<Self> {
        (owner && form_token_holds && choice == ACCEPT).then(|| OwnerApprovedToSend {
            id: id.clone(),
            device: shown.device.clone(),
        })
    }

    /// The approval of the card: `token_was_good` is what `web.db` answered
    /// when the token was used, which is true once, for the id and the chat
    /// the token was given for, within 10 minutes. `accept` is whether the
    /// card's choice was exactly `Accept`. `shown` is what the card showed.
    fn in_the_card(
        id: &MessageId,
        shown: &Shown,
        token_was_good: bool,
        accept: bool,
    ) -> Option<Self> {
        (token_was_good && accept).then(|| OwnerApprovedToSend {
            id: id.clone(),
            device: shown.device.clone(),
        })
    }
}

impl gate::ApprovalToSend for OwnerApprovedToSend {
    fn device(&self) -> &DeviceId {
        &self.device
    }

    fn made_id(&self) -> Option<&MessageId> {
        Some(&self.id)
    }
}

/// Why a kept message was not sent after its owner accepted.
enum NotSent {
    /// Nothing is kept under the id any more: it was sent, declined, or 10
    /// minutes have passed.
    NothingKept,
    /// The chat that asked is connected no more.
    ChatGone,
    /// The daemon refused, or could not be asked. The text says why, and
    /// holds nothing of the message.
    Refused(String),
}

impl NotSent {
    /// What the owner or the card is told. Nothing of the message is in it.
    fn text(&self) -> String {
        match self {
            Self::NothingKept => {
                "there is nothing to approve: no message waits here to be sent under this id. \
                 It was sent or declined already, or 10 minutes have passed. Nothing was sent"
                    .to_owned()
            }
            Self::ChatGone => "the chat that asked to send this message is connected to this web \
                               device no more. Nothing was sent"
                .to_owned(),
            Self::Refused(why) => why.clone(),
        }
    }
}

/// Sends a kept message its owner approved, as approved where it is sent
/// (section 14: "Accept ... sends the message with `approved: sender`").
///
/// The message is taken out of what is kept first, so it is sent at most
/// once. It goes through the session of the chat that asked, with the one
/// request of `crate::mcp` that writes the approval, to the device the
/// owner was shown and under the id the device made. A chat that was
/// disconnected since sends nothing. What the daemon refuses is not sent
/// and not kept again: the chat asks anew.
async fn send_as_approved(
    state: &State,
    approved: OwnerApprovedToSend,
) -> Result<SendOutcome, NotSent> {
    let mut kept = state
        .sends
        .take(&approved.id, state.now())
        .ok_or(NotSent::NothingKept)?;
    // Ended by `handoff web disconnect`, or connected anew since: the
    // session the message would be sent through is that chat's no more.
    let still_connected = state
        .db
        .session_of(&kept.caller.client)
        .await
        .ok()
        .flatten()
        .is_some_and(|session| session == kept.caller.session.as_str());
    if !still_connected {
        return Err(NotSent::ChatGone);
    }
    let link = state.chats.calling(state, &kept.caller);
    let params = SendParams {
        to: std::mem::take(&mut kept.params.to),
        subject: std::mem::take(&mut kept.params.subject),
        body: std::mem::take(&mut kept.params.body),
        files: Vec::new(),
        restrict_to: None,
        device: kept.params.device.take(),
        shared: kept.params.shared,
    };
    // Nobody can give this up half way: the owner has answered.
    link.for_call(|| (false, false))
        .send_approved(params, approved)
        .await
        .map_err(|failure: Failure| NotSent::Refused(failure.text()))
}

/// What the token of the form of this page is for: this kept message.
fn send_form(id: &MessageId) -> String {
    format!("send\n{id}")
}

/// `GET /send/{id}`: the page on which the owner approves a message a chat
/// wants to send (section 14, "Approving where a chat sends").
pub(crate) async fn page(
    Shared(state): Shared<Arc<State>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Ok(visitor) = owner::visitor(&state, &headers).await else {
        return pages::failed("web_db_failed");
    };
    // Whoever is not the owner learns nothing here, not even whether a
    // message is kept.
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
        return owner::ask_for_the_code(&visitor, &format!("/send/{id}"), false);
    };
    let Some(shown) = state.sends.shown(&id, state.now()) else {
        return pages::nothing_to_approve();
    };
    let token = secrets::form_token(&cookie, &send_form(&id));
    let page = pages::approve_send(id.as_str(), &shown.question, &token);
    pages::with_cookie(page, &owner::keep_session(&cookie))
}

/// `POST /send/{id}`: Accept or Decline. A request without the owner's
/// session, or without the form's token, approves nothing and sends
/// nothing.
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
    let token_holds = secrets::form_token_holds(&cookie, &send_form(&id), token);
    if !token_holds {
        return pages::refused("no_form_token");
    }
    let Some(shown) = state.sends.shown(&id, state.now()) else {
        return pages::nothing_to_approve();
    };
    let choice = form.get("decision").map_or("", String::as_str);
    let Some(approved) = OwnerApprovedToSend::on_the_page(&id, &shown, true, token_holds, choice)
    else {
        return if choice == DECLINE {
            // Section 14: "Decline ... discards it: nothing is sent."
            state.sends.discard(&id);
            pages::send_declined()
        } else {
            pages::refused("no_decision")
        };
    };
    match send_as_approved(&state, approved).await {
        Ok(sent) => pages::sent_as_approved(sent.id.as_str()),
        Err(NotSent::NothingKept) => pages::nothing_to_approve(),
        Err(why) => pages::not_sent(&why.text()),
    }
}

/// What `handoff_approve` answers for a kept message, and whether it is an
/// error result (section 14: "Accept, in the card through `handoff_approve`
/// with that id and token ... sends the message with `approved: sender`.
/// Decline ... discards it").
///
/// `token_was_good` is what `web.db` answered when the card's token was
/// used: the caller has used it up, whatever the choice. A token is given
/// for one id and one chat, and the message must be the one kept for that
/// chat.
pub(crate) async fn decide_in_the_card(
    state: &State,
    caller: &Caller,
    id: &MessageId,
    token_was_good: bool,
    accept: bool,
) -> (String, bool) {
    let shown = state
        .sends
        .holds_for(id, caller, state.now())
        .then(|| state.sends.shown(id, state.now()))
        .flatten();
    let Some(shown) = shown else {
        return (NotSent::NothingKept.text(), true);
    };
    let Some(approved) = OwnerApprovedToSend::in_the_card(id, &shown, token_was_good, accept)
    else {
        if token_was_good {
            state.sends.discard(id);
            return (NOT_SENT_DECLINED.to_owned(), false);
        }
        return (NOT_APPROVED_TO_SEND.to_owned(), true);
    };
    match send_as_approved(state, approved).await {
        Ok(sent) => (
            format!(
                "{}\n{}",
                crate::mcp::render::sent(&sent),
                gate::SENT_APPROVED
            ),
            false,
        ),
        Err(why) => (why.text(), true),
    }
}

/// What `handoff_approve` answers when the owner chose Decline for a kept
/// message.
pub(crate) const NOT_SENT_DECLINED: &str = "Not sent: your user chose Decline. Nothing was sent.";

/// What `handoff_approve` answers for a token that does not approve a kept
/// message.
pub(crate) const NOT_APPROVED_TO_SEND: &str = "Not approved: this is not a token this web device \
gave for this message and this chat, or it was used or is older than 10 minutes. Nothing was sent.";

#[cfg(test)]
mod tests {
    use super::*;
    use handoff_core::ids::SessionId;

    fn id(n: u64) -> MessageId {
        MessageId::generate(n)
    }

    fn caller(n: u8) -> Caller {
        Caller {
            client: format!("wcl_{n}"),
            name: "Claude".to_owned(),
            session: SessionId::parse(&format!("ses_{n:012}")).unwrap(),
        }
    }

    fn server() -> DeviceId {
        DeviceId::parse("dev_7k2m9q4x1c8p").unwrap()
    }

    fn unsent(id: &MessageId) -> Unsent {
        Unsent {
            id: id.clone(),
            params: SendParams {
                to: "finley".to_owned(),
                subject: "Run the nightly import".to_owned(),
                body: "The body.\n".to_owned(),
                files: Vec::new(),
                restrict_to: None,
                device: Some("build server".to_owned()),
                shared: false,
            },
            described: SendApproval {
                device: server(),
                device_name: "build server".to_owned(),
                session: None,
                subject: "Run the nightly import".to_owned(),
            },
        }
    }

    fn shown() -> Shown {
        Shown {
            device: server(),
            question: String::new(),
        }
    }

    /// Section 14: the device "keeps the message unsent for 10 minutes".
    /// It is taken out once, and gone after the 10 minutes or a Decline.
    #[test]
    fn req_05_a_message_is_kept_for_10_minutes_and_given_out_once() {
        const NOW: i64 = 1_800_000_000;
        assert_eq!(KEPT_FOR_SECONDS, 600);
        let kept = Kept::default();
        let (one, two, three) = (id(1), id(2), id(3));
        for id in [&one, &two, &three] {
            kept.keep(&caller(1), unsent(id), NOW);
        }
        assert_eq!(kept.len(NOW), 3);
        assert!(kept.holds(&one, NOW + 599));
        // What the owner is shown is the question of section 7.
        assert_eq!(
            kept.shown(&one, NOW).unwrap().question,
            "Approve and send handoff to your device build server (dev_7k2m9q4x1c8p)? It can be \
             accepted there once without anyone being asked.\nSubject: \"Run the nightly import\""
        );
        assert_eq!(kept.shown(&one, NOW).unwrap().device, server());

        // Taken once.
        let taken = kept.take(&one, NOW + 1).expect("it is kept");
        assert_eq!(taken.params.body, "The body.\n");
        assert!(kept.take(&one, NOW + 1).is_none());
        assert!(!kept.holds(&one, NOW + 1));
        assert!(kept.shown(&one, NOW + 1).is_none());

        // Declined.
        assert!(kept.discard(&two));
        assert!(!kept.discard(&two));
        assert!(kept.take(&two, NOW + 1).is_none());

        // After 10 minutes.
        assert!(kept.holds(&three, NOW + 599));
        for late in [NOW + 600, NOW + 601, NOW + 86_400] {
            assert!(!kept.holds(&three, late));
            assert!(kept.shown(&three, late).is_none());
            assert!(kept.take(&three, late).is_none());
        }
        assert_eq!(kept.len(NOW + 600), 0);
        // An id nobody kept anything under.
        assert!(kept.take(&id(9), NOW).is_none());

        // The ids are remembered as made here for longer than a card's
        // token for them can be good, whatever became of the messages: such
        // a token is never an approval to accept.
        for made in [&one, &two, &three] {
            assert!(kept.was_made_here(made, NOW + 600));
            assert!(kept.was_made_here(made, NOW + 1_199));
            assert!(!kept.was_made_here(made, NOW + 1_200));
        }
        assert!(!kept.was_made_here(&id(9), NOW));
    }

    /// A kept message is for the chat that asked, and no more than
    /// [`MOST_KEPT`] are kept: the oldest goes.
    #[test]
    fn a_kept_message_is_its_chats_and_the_oldest_goes_when_there_are_too_many() {
        const NOW: i64 = 1_800_000_000;
        let kept = Kept::default();
        let first = id(0);
        kept.keep(&caller(1), unsent(&first), NOW);
        assert!(kept.holds_for(&first, &caller(1), NOW));
        assert!(!kept.holds_for(&first, &caller(2), NOW));
        assert!(!kept.holds_for(&first, &caller(1), NOW + 600));

        let more: Vec<MessageId> = (1..=MOST_KEPT as u64).map(id).collect();
        for one in &more {
            kept.keep(&caller(1), unsent(one), NOW);
        }
        assert_eq!(kept.len(NOW), MOST_KEPT);
        assert!(!kept.holds(&first, NOW), "the oldest went");
        assert!(more.iter().all(|one| kept.holds(one, NOW)));
    }

    /// Section 14, "Approving where a chat sends": the page approves only
    /// with the owner's session, the form's token and the choice Accept,
    /// and the card only with a good token and Accept. Either names the
    /// kept message and the device its owner was shown.
    #[test]
    fn req_05_the_owner_approves_a_send_on_the_page_or_in_the_card_and_nowhere_else() {
        use gate::ApprovalToSend;

        let one = id(1);
        let approved =
            OwnerApprovedToSend::on_the_page(&one, &shown(), true, true, "accept").unwrap();
        assert_eq!(approved.made_id(), Some(&one));
        assert_eq!(approved.device(), &server());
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
                OwnerApprovedToSend::on_the_page(&one, &shown(), owner, token, choice),
                None,
                "{owner} {token} {choice:?}"
            );
        }

        let approved = OwnerApprovedToSend::in_the_card(&one, &shown(), true, true).unwrap();
        assert_eq!(approved.made_id(), Some(&one));
        assert_eq!(approved.device(), &server());
        for (token, accept) in [(false, true), (true, false), (false, false)] {
            assert_eq!(
                OwnerApprovedToSend::in_the_card(&one, &shown(), token, accept),
                None
            );
        }
    }

    /// The form's token is for one kept message, and is no token of the
    /// approval page of a message that arrived.
    #[test]
    fn the_token_of_the_send_form_is_for_its_message() {
        let cookie = secrets::random_secret();
        let (one, other) = (id(1), id(2));
        let token = secrets::form_token(&cookie, &send_form(&one));
        assert!(secrets::form_token_holds(&cookie, &send_form(&one), &token));
        assert!(!secrets::form_token_holds(
            &cookie,
            &send_form(&other),
            &token
        ));
        assert!(!secrets::form_token_holds(
            &cookie,
            &format!("approve\n{one}"),
            &token
        ));
    }

    /// What is said when nothing is sent holds nothing of a message.
    #[test]
    fn what_is_said_of_a_send_that_was_not_made_says_that_nothing_was_sent() {
        for why in [NotSent::NothingKept, NotSent::ChatGone] {
            let text = why.text();
            assert!(text.ends_with("Nothing was sent"), "{text}");
            assert!(!text.contains("msg_"), "{text}");
        }
        assert!(NOT_SENT_DECLINED.ends_with("Nothing was sent."));
        assert!(NOT_APPROVED_TO_SEND.ends_with("Nothing was sent."));
    }
}
