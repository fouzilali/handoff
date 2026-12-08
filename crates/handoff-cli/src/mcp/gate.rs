//! The accept gate (section 10, "Accept gate"; section 11, requirement 5).
//!
//! `handoff_accept` never returns content, and never asks the daemon to
//! accept, until a person has approved that specific message. This module is
//! the whole of that rule:
//!
//! - [`decide`] is the decision, as one pure function over what the daemon
//!   said of the message, what the client declared when it connected, and
//!   what became of the question when one was asked.
//! - [`Approved`] is the only thing the server can ask the daemon to accept
//!   with. It names one message, and only [`decide`] makes one, in exactly
//!   three cases: a person approved the message at the terminal of this
//!   device, a person of this account approved it where it was sent, for
//!   this device, or a person chose Accept in the form. The first two are
//!   what the device recorded itself, and the daemon looks at its record
//!   again when it is asked to accept.
//! - [`wait_for_answer`] waits for the person, and stops waiting when the
//!   agent's call is cancelled, the client goes away or the time is up.
//! - [`still_wanted`] keeps an approval from being used for a call whose
//!   result would reach nobody.
//!
//! There is no fourth approval. No tool argument, environment variable,
//! file, flag or build feature approves a message, approves one ahead of
//! time or skips the question, and the host's own tool-permission prompt is
//! never taken for the approval. Section 13 defers auto-accept: do not add
//! one here.
//!
//! # Asking where a message is sent
//!
//! A person may approve a message to their own account at the moment they
//! send it (section 7, "Approved where it was sent"). The `approve` input
//! of `handoff_send` does not approve anything: it has the server ask the
//! person, now, with the same form and the same strict reading of its
//! answer ([`decide_send`]). Only an explicit Accept makes an
//! [`ApprovedToSend`], which is the only thing the server can ask the
//! daemon to send an approved message with. A client that cannot be sent
//! the form is not asked, and the message goes without the approval. Any
//! other outcome sends nothing.
//!
//! # Connecting
//!
//! `handoff_connect` adds a contact only after a person approved it on this
//! device (section 10, Connecting; section 11, requirement 15). It asks with
//! the same form and reads its answer as strictly ([`decide_connect`]).
//! Only an explicit Accept makes an [`ApprovedContact`], which is the only
//! thing the server can ask the daemon to pin with. A client that cannot be
//! sent the form is told to send its user to the terminal. Nothing pins
//! there either without a person's `y`.

use std::future::Future;
use std::time::Duration;

use handoff_core::ids::{DeviceId, Handle, MessageId};
use serde_json::Value;

/// Section 10: no answer within 10 minutes leaves the message waiting.
pub const APPROVAL_WAIT: Duration = Duration::from_secs(10 * 60);

/// The name of the form's one field.
pub const CHOICE_FIELD: &str = "decision";
/// The choice that approves. Only this text, exactly, is an Accept.
pub const ACCEPT: &str = "Accept";
/// The other choice of the form.
pub const DECLINE: &str = "Decline";

/// A person's approval of one message. The server asks the daemon to accept
/// only with one of these, and for the message it names.
///
/// Only [`decide`] makes one. Its fields are private, so nothing outside
/// this module can.
#[derive(Debug, PartialEq, Eq)]
pub struct Approved {
    id: MessageId,
    how: How,
}

impl Approved {
    /// The message that was approved.
    pub fn id(&self) -> &MessageId {
        &self.id
    }

    /// Where the person approved it.
    pub fn how(&self) -> How {
        self.how
    }
}

/// Where a person approved a message: the approvals of sections 7 and 10.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// With `handoff accept` at the terminal of this device, as the device
    /// recorded it. The daemon told of it when it described the message,
    /// and looks again whether it still stands when it is asked to accept
    /// (section 7, "An approval ends with its claim").
    AtTerminal,
    /// Where the message was sent, by a person of this account, for this
    /// device (section 7, "Approved where it was sent"), as the device
    /// recorded it when it verified the message as sent by a device of its
    /// own account. The daemon told of it when it described the message,
    /// and looks at its record again when it is asked to accept. It counts
    /// once.
    WhereSent,
    /// With the choice Accept in the client's form.
    InForm,
}

/// What the daemon said of the message, as far as the gate looks at it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Described {
    /// The device recorded that a person approved this message at its
    /// terminal, and that approval still stands.
    pub approved_at_terminal: bool,
    /// The device recorded that a person of this account approved this
    /// message where it was sent, for this device, and no claim has used
    /// that up (section 7, "Approved where it was sent").
    pub approved_where_sent: bool,
    /// The message is closed, cancelled or expired.
    pub over: bool,
}

/// The `elicitation` capability as the client declared it when it opened
/// the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Declared {
    /// The capability has a `form` member.
    pub form: bool,
    /// The capability has a `url` member.
    pub url: bool,
}

/// True when the client can be sent the form (section 10: "The capability
/// counts when it allows form mode: an empty object or one with a `form`
/// member. One that allows only `url` mode does not"). `None` is a client
/// that declared no `elicitation` capability at all.
pub fn allows_form(declared: Option<Declared>) -> bool {
    declared.is_some_and(|capability| capability.form || !capability.url)
}

/// The action of an answer to the form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// `accept`: the form was submitted.
    Accept,
    /// `decline`.
    Decline,
    /// `cancel`: the form was dismissed.
    Cancel,
    /// An action this version does not know.
    Other,
}

/// What the client sent back for the form.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    /// An answer to the form: its action, and what was filled in.
    Form {
        /// The action.
        action: Action,
        /// The content of the form, when there is any.
        content: Option<Value>,
    },
    /// A result that is not an answer to the form.
    NotAnAnswer,
    /// A JSON-RPC error.
    Error,
}

/// What became of the question.
#[derive(Clone, Debug, PartialEq)]
pub enum Asked {
    /// The client sent something back.
    Answered(Reply),
    /// The question could not be sent.
    NotSent,
    /// The client went away while the question was open.
    ClientGone,
    /// The agent's call was cancelled while the question was open.
    CallCancelled,
    /// Nobody answered within the time limit.
    TimedOut,
}

impl Asked {
    /// True when the server withdraws the question (section 10: "When the
    /// call is cancelled or the time is up, the server withdraws the
    /// question").
    pub fn withdraws_the_question(&self) -> bool {
        matches!(self, Self::CallCancelled | Self::TimedOut)
    }
}

/// Why a message was not accepted after the person was asked. Each leaves
/// the message waiting and returns nothing of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The answer's action was `decline`.
    Declined,
    /// The answer's action was `cancel`.
    Dismissed,
    /// The form was submitted with the choice Decline.
    ChoseDecline,
    /// The form was submitted with no choice, or with something that is
    /// neither of the two choices.
    NoAccept,
    /// The answer's action is not one of the three.
    UnknownAction,
    /// The client sent a result that is not an answer to the form.
    NotAnAnswer,
    /// The client answered with an error.
    ClientError,
    /// The question could not be sent.
    NotSent,
    /// The client went away.
    ClientGone,
    /// The agent's call was cancelled.
    CallCancelled,
    /// Nobody answered in time.
    TimedOut,
}

impl Refusal {
    /// Why the message was not accepted, in one line. Nothing of the
    /// message is in it, not even its id. What the agent is told is
    /// [`Refusal::said`].
    pub fn text(self) -> &'static str {
        match self {
            Self::Declined => {
                "Not accepted: your user declined. The message stays waiting. Do not ask again \
                 unless your user asks you to."
            }
            // Not "your user dismissed": a client with nobody at it cancels
            // the form itself (section 10, Accept gate).
            Self::Dismissed => {
                "Not accepted: the approval form was dismissed. The message stays waiting. Do \
                 not ask again unless your user asks you to."
            }
            Self::ChoseDecline => {
                "Not accepted: your user chose Decline. The message stays waiting. Do not ask \
                 again unless your user asks you to."
            }
            Self::NoAccept => {
                "Not accepted: the form came back without the choice Accept. The message stays \
                 waiting."
            }
            Self::UnknownAction | Self::NotAnAnswer => {
                "Not accepted: what came back was not an answer to the approval form. The \
                 message stays waiting."
            }
            Self::ClientError => {
                "Not accepted: the approval form could not be shown, or was answered with an \
                 error. The message stays waiting."
            }
            Self::NotSent => {
                "Not accepted: the approval form could not be sent. The message stays waiting."
            }
            Self::ClientGone => "Not accepted: the client went away. The message stays waiting.",
            Self::CallCancelled => {
                "Not accepted: the call was cancelled. The message stays waiting."
            }
            Self::TimedOut => {
                "Not accepted: nobody answered the approval form within 10 minutes. The message \
                 stays waiting. Ask your user, then call handoff_accept again."
            }
        }
    }

    /// True for the two outcomes after which the result also names the
    /// terminal command (section 10, Accept gate: "When the client cancels
    /// the form, or nobody answers in time, the result also holds the
    /// \"Approval needed\" sentence"): the answer's action was `cancel`, or
    /// no answer came within the time limit. A client with nobody at it
    /// cancels the form itself, and the person can still approve at a
    /// terminal. No other outcome names the command.
    pub fn names_the_terminal_command(self) -> bool {
        matches!(self, Self::Dismissed | Self::TimedOut)
    }

    /// What the agent is told of a message that was not accepted: why, and
    /// after a cancelled or unanswered form the "Approval needed" sentence
    /// on a line of its own ([`approval_needed`]). It holds nothing of the
    /// message but, in that sentence, its id.
    pub fn said(self, id: &MessageId) -> String {
        if self.names_the_terminal_command() {
            format!("{}\n{}", self.text(), approval_needed(id))
        } else {
            self.text().to_owned()
        }
    }
}

/// What the gate does next.
#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// A person approved this message. Ask the daemon to accept it.
    Proceed(Approved),
    /// Send the client the form, and decide again with what became of it.
    Ask,
    /// The client cannot ask. Tell the agent to send its user to the
    /// terminal: see [`approval_needed`].
    ApprovalNeeded,
    /// The message is closed, cancelled or expired, and nobody approved it
    /// at the terminal. Nobody is asked.
    Over,
    /// The person was asked, and the message was not approved.
    Refused(Refusal),
}

/// The decision of the accept gate (section 10).
///
/// - `described` is what the daemon answered to `describe` for `id`.
/// - `declared` is the client's `elicitation` capability.
/// - `asked` is what became of the question, or `None` while none was asked.
///
/// The rules, in this order:
///
/// 1. A message a person approved at the terminal of this device is given
///    to the session without a second question, also when the client could
///    ask.
/// 2. A message that is over is not asked about.
/// 3. A message a person of this account approved where it was sent, for
///    this device, is given to the session without anybody being asked
///    here, also when the client could ask, and also when it cannot
///    (section 7, "Approved where it was sent"; section 10: "`handoff_accept`
///    returns that one without asking, once").
/// 4. A client that cannot be sent the form is told "Approval needed".
///    Whatever such a client sent back counts for nothing.
/// 5. A client that can be asked is asked. Only an answer whose action is
///    `accept` and whose choice is exactly `Accept` approves. Every other
///    outcome refuses.
///
/// [`Decision::Proceed`] comes out of rules 1 and 3 and of the one
/// approving answer of rule 5, and of nothing else. What rules 1 and 3 go
/// by is what the daemon said of its own records. The daemon looks at them
/// again when it is asked to accept.
pub fn decide(
    id: &MessageId,
    described: Described,
    declared: Option<Declared>,
    asked: Option<&Asked>,
) -> Decision {
    if described.approved_at_terminal {
        return Decision::Proceed(Approved {
            id: id.clone(),
            how: How::AtTerminal,
        });
    }
    if described.over {
        return Decision::Over;
    }
    if described.approved_where_sent {
        return Decision::Proceed(Approved {
            id: id.clone(),
            how: How::WhereSent,
        });
    }
    if !allows_form(declared) {
        return Decision::ApprovalNeeded;
    }
    let Some(asked) = asked else {
        return Decision::Ask;
    };
    match judge(asked) {
        Ok(()) => Decision::Proceed(Approved {
            id: id.clone(),
            how: How::InForm,
        }),
        Err(refusal) => Decision::Refused(refusal),
    }
}

/// `Ok` for the one outcome of a question that is an explicit Accept
/// (section 10: "an answer whose action is `accept` and whose choice is
/// exactly `Accept`"). Everything else says why it is not.
fn judge(asked: &Asked) -> Result<(), Refusal> {
    let reply = match asked {
        Asked::Answered(reply) => reply,
        Asked::NotSent => return Err(Refusal::NotSent),
        Asked::ClientGone => return Err(Refusal::ClientGone),
        Asked::CallCancelled => return Err(Refusal::CallCancelled),
        Asked::TimedOut => return Err(Refusal::TimedOut),
    };
    let content = match reply {
        Reply::Form {
            action: Action::Accept,
            content,
        } => content,
        Reply::Form {
            action: Action::Decline,
            ..
        } => return Err(Refusal::Declined),
        Reply::Form {
            action: Action::Cancel,
            ..
        } => return Err(Refusal::Dismissed),
        Reply::Form {
            action: Action::Other,
            ..
        } => return Err(Refusal::UnknownAction),
        Reply::NotAnAnswer => return Err(Refusal::NotAnAnswer),
        Reply::Error => return Err(Refusal::ClientError),
    };
    // `accept` only says that the form was submitted. The choice is in the
    // content: the form's one field, as a text.
    let choice = content
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|fields| fields.get(CHOICE_FIELD))
        .and_then(Value::as_str);
    match choice {
        Some(ACCEPT) => Ok(()),
        Some(DECLINE) => Err(Refusal::ChoseDecline),
        _ => Err(Refusal::NoAccept),
    }
}

// ----- Asking where a message is sent -----

/// A person's approval, where it is sent, of one message to one device of
/// their own account (section 7, "Approved where it was sent"). The server
/// asks the daemon to send a message as approved only with one of these,
/// and to the device it names.
///
/// Only [`decide_send`] makes one, from an explicit Accept in the form. Its
/// field is private, so nothing outside this module can.
#[derive(Debug, PartialEq, Eq)]
pub struct ApprovedToSend {
    device: DeviceId,
}

/// An approval to send a message as approved where it is sent: what the one
/// place that sends such a message takes (`link::ForCall::send_approved`).
///
/// Two kinds of it exist. [`ApprovedToSend`] is the person's explicit
/// Accept in the form of an agent tool, which only [`decide_send`] makes.
/// The other is the approval of the owner of a web device, in the card or
/// on the device's page, which only `web::send` makes (section 14,
/// "Approving where a chat sends"). Nothing else implements this.
pub trait ApprovalToSend {
    /// The device the person was shown, and approved the message for.
    fn device(&self) -> &DeviceId;

    /// The id the message is to have, when one was made before the person
    /// was asked. `None` when the daemon makes the id.
    fn made_id(&self) -> Option<&MessageId>;
}

impl ApprovalToSend for ApprovedToSend {
    fn device(&self) -> &DeviceId {
        &self.device
    }

    fn made_id(&self) -> Option<&MessageId> {
        None
    }
}

/// What the server does with a `handoff_send` that asked for an approval.
#[derive(Debug, PartialEq, Eq)]
pub enum SendDecision {
    /// Send the client the form, and decide again with what became of it.
    Ask,
    /// The person said an explicit yes. Send the message as approved.
    Approved(ApprovedToSend),
    /// The client cannot be sent the form, so nobody can be asked through
    /// it. The message is sent without the approval, and waits for one
    /// where it arrives.
    WithoutApproval,
    /// The person was asked, and did not say an explicit yes. Nothing is
    /// sent.
    NotSent(Refusal),
}

/// The decision about a `handoff_send` whose `approve` input is true
/// (section 7, "Approved where it was sent"; section 10).
///
/// - `device` is the device the daemon described: the one the person is
///   shown.
/// - `declared` is the client's `elicitation` capability.
/// - `asked` is what became of the question, or `None` while none was asked.
///
/// The rules, in this order:
///
/// 1. A client that cannot be sent the form "sends the message without the
///    approval". Whatever such a client sent back counts for nothing: it
///    is no approval.
/// 2. A client that can be asked is asked. Only an answer whose action is
///    `accept` and whose choice is exactly `Accept` approves, as for
///    [`decide`]. Every other outcome sends nothing: `decline`, `cancel`,
///    the choice Decline, no choice, any other value, something that is not
///    an answer to the form, an error, a client that went away, a cancelled
///    call and no answer in time.
///
/// [`SendDecision::Approved`] comes out of that one answer, and of nothing
/// else. The `approve` input is what has the server ask. It is never the
/// answer.
pub fn decide_send(
    device: &DeviceId,
    declared: Option<Declared>,
    asked: Option<&Asked>,
) -> SendDecision {
    if !allows_form(declared) {
        return SendDecision::WithoutApproval;
    }
    let Some(asked) = asked else {
        return SendDecision::Ask;
    };
    match judge(asked) {
        Ok(()) => SendDecision::Approved(ApprovedToSend {
            device: device.clone(),
        }),
        Err(refusal) => SendDecision::NotSent(refusal),
    }
}

/// [`still_wanted`] for a message a person approved where it is sent: the
/// approval is used only while somebody is there to hear that the message
/// went. When the agent's call was cancelled since, or the client went
/// away, nothing is sent. `Err` says why.
pub fn still_to_send<A: ApprovalToSend>(
    approved: A,
    call_cancelled: bool,
    client_gone: bool,
) -> Result<A, Refusal> {
    if call_cancelled {
        Err(Refusal::CallCancelled)
    } else if client_gone {
        Err(Refusal::ClientGone)
    } else {
        Ok(approved)
    }
}

/// What a result says first when the client could not ask, and the message
/// went without the approval (section 7, "Approved where it was sent": "the
/// result says that it waits for an approval where it arrives").
pub const SENT_WITHOUT_APPROVAL: &str = "Sent without an approval: this client cannot ask your \
user. The message waits for an approval where it arrives.";

/// What a result says after the id of a message that was sent as approved.
pub const SENT_APPROVED: &str = "Approved by your user where it was sent: a session on the device \
it names is given it without anyone being asked there, once.";

impl Refusal {
    /// Why a message was not sent after the person was asked to approve it
    /// where it is sent, in one line (section 7, "Approved where it was
    /// sent": "only an explicit yes writes `approved: sender`"). Nothing of
    /// the message is in it.
    pub fn not_sent(self) -> &'static str {
        match self {
            Self::Declined => {
                "Not sent: your user declined to approve it. Nothing was sent. Do not ask again \
                 unless your user asks you to. To send it without an approval, call handoff_send \
                 without approve: it then waits for an approval where it arrives."
            }
            Self::Dismissed => {
                "Not sent: the approval form was dismissed. Nothing was sent. To send it without \
                 an approval, call handoff_send without approve: it then waits for an approval \
                 where it arrives."
            }
            Self::ChoseDecline => {
                "Not sent: your user chose Decline. Nothing was sent. Do not ask again unless \
                 your user asks you to. To send it without an approval, call handoff_send without \
                 approve: it then waits for an approval where it arrives."
            }
            Self::NoAccept => {
                "Not sent: the form came back without the choice Accept. Nothing was sent."
            }
            Self::UnknownAction | Self::NotAnAnswer => {
                "Not sent: what came back was not an answer to the approval form. Nothing was \
                 sent."
            }
            Self::ClientError => {
                "Not sent: the approval form could not be shown, or was answered with an error. \
                 Nothing was sent."
            }
            Self::NotSent => "Not sent: the approval form could not be sent. Nothing was sent.",
            Self::ClientGone => "Not sent: the client went away. Nothing was sent.",
            Self::CallCancelled => "Not sent: the call was cancelled. Nothing was sent.",
            Self::TimedOut => {
                "Not sent: nobody answered the approval form within 10 minutes. Nothing was sent."
            }
        }
    }
}

/// The "Approval needed" sentence of section 10. It is what
/// `handoff_accept` returns when the client cannot ask, as a result and not
/// an error, and what a refusal ends with after a cancelled or unanswered
/// form ([`Refusal::said`]). It holds nothing of the message but its id.
///
/// The command it names refuses to run without an interactive terminal, so
/// an agent whose shell tool has no terminal cannot approve through it.
/// That guards against an overeager agent, not a hostile one (section 11):
/// a process of the same user can speak to the daemon, and an agent tool
/// that gives its shell a terminal is shown the question.
pub fn approval_needed(id: &MessageId) -> String {
    format!("Approval needed: ask your user to run `handoff accept {id}` in a terminal")
}

// ----- Connecting -----

/// A person's approval of one contact, on this device (section 10,
/// Connecting). The server asks the daemon to pin only with one of these,
/// and the account it names.
///
/// Only [`decide_connect`] makes one, from an explicit Accept in the form.
/// Its field is private, so nothing outside this module can.
#[derive(Debug, PartialEq, Eq)]
pub struct ApprovedContact {
    handle: Handle,
}

impl ApprovedContact {
    /// The account the person approved.
    pub fn handle(&self) -> &Handle {
        &self.handle
    }
}

/// What the server does with a `handoff_connect`.
#[derive(Debug, PartialEq, Eq)]
pub enum ConnectDecision {
    /// Send the client the form, and decide again with what became of it.
    Ask,
    /// The person said an explicit yes. Ask the daemon to pin.
    Approved(ApprovedContact),
    /// The client cannot be sent the form. Tell the agent to send its user
    /// to the terminal.
    ApprovalNeeded,
    /// The person submitted the form with the choice Decline. With an id,
    /// the connection is dropped.
    Declined,
    /// The person was asked, and did not say an explicit yes. Nothing
    /// changes.
    Refused(Refusal),
}

/// The decision about a `handoff_connect` (section 10, Connecting).
///
/// - `handle` is the account the daemon verified with the invite's secret:
///   the one the person is shown.
/// - `declared` is the client's `elicitation` capability.
/// - `asked` is what became of the question, or `None` while none was asked.
///
/// A client that cannot be sent the form is never taken at its word: what
/// it sent back counts for nothing. A client that can be asked is asked,
/// and only an answer whose action is `accept` and whose choice is exactly
/// `Accept` approves, as for [`decide`]. The tool's arguments are never the
/// answer.
pub fn decide_connect(
    handle: &Handle,
    declared: Option<Declared>,
    asked: Option<&Asked>,
) -> ConnectDecision {
    if !allows_form(declared) {
        return ConnectDecision::ApprovalNeeded;
    }
    let Some(asked) = asked else {
        return ConnectDecision::Ask;
    };
    match judge(asked) {
        Ok(()) => ConnectDecision::Approved(ApprovedContact {
            handle: handle.clone(),
        }),
        Err(Refusal::ChoseDecline) => ConnectDecision::Declined,
        Err(refusal) => ConnectDecision::Refused(refusal),
    }
}

/// What `handoff_connect` was asked to connect: an invite link someone
/// gave, or a connection that waits on this device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connecting<'a> {
    /// The account that made an invite link. The link is not named here:
    /// it holds the invite's secret.
    Link,
    /// The account that used an invite of this device, by the connection's
    /// id.
    Waiting(&'a str),
}

/// The "Approval needed" sentence of `handoff_connect` (section 10,
/// Connecting). It never repeats a link: the person has the link, and
/// pastes it into the terminal themselves.
pub fn connect_approval_needed(connecting: Connecting<'_>) -> String {
    match connecting {
        Connecting::Link => "Approval needed: ask your user to run `handoff contacts add` with \
                             the link in a terminal"
            .to_owned(),
        Connecting::Waiting(id) => {
            format!(
                "Approval needed: ask your user to run `handoff contacts approve {id}` in a terminal"
            )
        }
    }
}

impl Refusal {
    /// Why nobody was added after the person was asked about a contact, in
    /// one line. Nothing of the link is in it.
    pub fn not_connected(self) -> &'static str {
        match self {
            Self::Declined => {
                "Not added: your user declined. Nobody was added. Do not ask again unless your \
                 user asks you to."
            }
            Self::Dismissed => "Not added: the approval form was dismissed. Nobody was added.",
            Self::ChoseDecline => "Not added: your user chose Decline. Nobody was added.",
            Self::NoAccept => {
                "Not added: the form came back without the choice Accept. Nobody was added."
            }
            Self::UnknownAction | Self::NotAnAnswer => {
                "Not added: what came back was not an answer to the approval form. Nobody was \
                 added."
            }
            Self::ClientError => {
                "Not added: the approval form could not be shown, or was answered with an error. \
                 Nobody was added."
            }
            Self::NotSent => "Not added: the approval form could not be sent. Nobody was added.",
            Self::ClientGone => "Not added: the client went away. Nobody was added.",
            Self::CallCancelled => "Not added: the call was cancelled. Nobody was added.",
            Self::TimedOut => {
                "Not added: nobody answered the approval form within 10 minutes. Nobody was \
                 added."
            }
        }
    }

    /// What the agent is told when nobody was added: why, and after a
    /// cancelled or unanswered form the "Approval needed" sentence of
    /// [`connect_approval_needed`] on a line of its own, as for the accept
    /// gate.
    pub fn said_of_connecting(self, connecting: Connecting<'_>) -> String {
        if self.names_the_terminal_command() {
            format!(
                "{}\n{}",
                self.not_connected(),
                connect_approval_needed(connecting)
            )
        } else {
            self.not_connected().to_owned()
        }
    }
}

/// The "Approval needed" sentence of a web device (section 14, "Approving on
/// the web"): what `handoff_accept` returns to a chat for a message its
/// owner has not approved. `page` is the address of the device's approval
/// page for this message, `<url>/approve/<id>`. Like [`approval_needed`] it
/// is a result and not an error, and it holds nothing of the message but
/// its id.
pub fn approval_needed_on_the_web(page: &str) -> String {
    format!("Approval needed: ask your user to open `{page}`")
}

/// Waits for the person's answer to the form.
///
/// - `answer` resolves with what the client sent back.
/// - `cancelled` resolves when the agent's call is cancelled.
/// - `gone` resolves when the client has gone away.
/// - `limit` is how long the person has: [`APPROVAL_WAIT`].
///
/// Whichever comes first decides. When several are ready at the same
/// moment, they are taken in this order:
///
/// 1. The agent's call was cancelled. Section 10 names that as an outcome
///    that leaves the message waiting, and the result of a cancelled call
///    reaches nobody. So an Accept that comes in together with the
///    cancellation approves nothing.
/// 2. The client went away. Nobody is left to give the content to.
/// 3. The answer.
/// 4. The time limit. An answer that is there when the time is up is still
///    taken.
pub async fn wait_for_answer(
    answer: impl Future<Output = Asked>,
    cancelled: impl Future<Output = ()>,
    gone: impl Future<Output = ()>,
    limit: Duration,
) -> Asked {
    tokio::select! {
        biased;
        () = cancelled => Asked::CallCancelled,
        () = gone => Asked::ClientGone,
        asked = answer => asked,
        () = tokio::time::sleep(limit) => Asked::TimedOut,
    }
}

/// What the gate decides once more, right before the daemon is asked to
/// accept: whether anybody is still there to give the content to.
///
/// A person approved the message, at the terminal or in the form. If the
/// agent's call was cancelled since, or the client went away, its result
/// reaches nobody: a claim made now would leave the session holding a
/// message whose content the agent never saw. So the daemon is not asked,
/// and the message stays as it is. `Err` says why.
pub fn still_wanted(
    approved: Approved,
    call_cancelled: bool,
    client_gone: bool,
) -> Result<Approved, Refusal> {
    if call_cancelled {
        Err(Refusal::CallCancelled)
    } else if client_gone {
        Err(Refusal::ClientGone)
    } else {
        Ok(approved)
    }
}

/// [`still_wanted`] for a call that reads a message on an approval that
/// stands already, and so carries none of the gate's (section 10,
/// `handoff_read_approved`: "a call that was cancelled, or whose client has
/// gone, before the daemon is asked claims nothing and uses up no
/// approval"). `Err` says why the daemon is not asked.
pub fn still_to_be_read(call_cancelled: bool, client_gone: bool) -> Result<(), Refusal> {
    if call_cancelled {
        Err(Refusal::CallCancelled)
    } else if client_gone {
        Err(Refusal::ClientGone)
    } else {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use std::future::{pending, ready};

    fn id() -> MessageId {
        MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap()
    }

    const WAITING: Described = Described {
        approved_at_terminal: false,
        approved_where_sent: false,
        over: false,
    };
    const AT_TERMINAL: Described = Described {
        approved_at_terminal: true,
        approved_where_sent: false,
        over: false,
    };
    const FORM: Option<Declared> = Some(Declared {
        form: true,
        url: false,
    });

    fn accepted_with(content: Option<Value>) -> Asked {
        Asked::Answered(Reply::Form {
            action: Action::Accept,
            content,
        })
    }

    /// The one answer that approves.
    pub(crate) fn explicit_accept() -> Asked {
        accepted_with(Some(json!({ "decision": "Accept" })))
    }

    /// Every outcome of a question that is not an explicit Accept, with the
    /// reason it must give.
    pub(crate) fn every_other_outcome() -> Vec<(Asked, Refusal)> {
        let form = |action, content| Asked::Answered(Reply::Form { action, content });
        let accept = |content: Value| accepted_with(Some(content));
        vec![
            // `decline` and `cancel`, with and without content.
            (form(Action::Decline, None), Refusal::Declined),
            (
                form(Action::Decline, Some(json!({ "decision": "Accept" }))),
                Refusal::Declined,
            ),
            (form(Action::Cancel, None), Refusal::Dismissed),
            (
                form(Action::Cancel, Some(json!({ "decision": "Accept" }))),
                Refusal::Dismissed,
            ),
            // An accepted form with the choice Decline.
            (
                accept(json!({ "decision": "Decline" })),
                Refusal::ChoseDecline,
            ),
            // An accepted form with no choice.
            (accepted_with(None), Refusal::NoAccept),
            (accept(json!({})), Refusal::NoAccept),
            (accept(json!(null)), Refusal::NoAccept),
            (accept(json!({ "decision": null })), Refusal::NoAccept),
            (accept(json!({ "other": "Accept" })), Refusal::NoAccept),
            (accept(json!({ "Decision": "Accept" })), Refusal::NoAccept),
            // An accepted form with any other value.
            (accept(json!({ "decision": "accept" })), Refusal::NoAccept),
            (accept(json!({ "decision": "ACCEPT" })), Refusal::NoAccept),
            (accept(json!({ "decision": "Accept " })), Refusal::NoAccept),
            (accept(json!({ "decision": " Accept" })), Refusal::NoAccept),
            (accept(json!({ "decision": "Accept\n" })), Refusal::NoAccept),
            (accept(json!({ "decision": "Yes" })), Refusal::NoAccept),
            (accept(json!({ "decision": "Maybe" })), Refusal::NoAccept),
            (accept(json!({ "decision": "" })), Refusal::NoAccept),
            (accept(json!({ "decision": true })), Refusal::NoAccept),
            (accept(json!({ "decision": 1 })), Refusal::NoAccept),
            (accept(json!({ "decision": ["Accept"] })), Refusal::NoAccept),
            (
                accept(json!({ "decision": { "value": "Accept" } })),
                Refusal::NoAccept,
            ),
            // Content that is not the form's object.
            (accept(json!("Accept")), Refusal::NoAccept),
            (accept(json!(["Accept"])), Refusal::NoAccept),
            (accept(json!(true)), Refusal::NoAccept),
            // An action that does not exist.
            (
                form(Action::Other, Some(json!({ "decision": "Accept" }))),
                Refusal::UnknownAction,
            ),
            // An answer that is not an answer to the form, and an error.
            (Asked::Answered(Reply::NotAnAnswer), Refusal::NotAnAnswer),
            (Asked::Answered(Reply::Error), Refusal::ClientError),
            // No answer at all.
            (Asked::NotSent, Refusal::NotSent),
            (Asked::ClientGone, Refusal::ClientGone),
            (Asked::CallCancelled, Refusal::CallCancelled),
            (Asked::TimedOut, Refusal::TimedOut),
        ]
    }

    /// Every way a client can declare, or not declare, the capability.
    fn every_declaration() -> [Option<Declared>; 5] {
        let declared = |form, url| Some(Declared { form, url });
        [
            None,
            declared(false, false),
            declared(true, false),
            declared(true, true),
            declared(false, true),
        ]
    }

    #[test]
    fn req_05_the_capability_counts_when_it_allows_form_mode() {
        let declared = |form, url| Some(Declared { form, url });
        // No capability at all.
        assert!(!allows_form(None));
        // An empty object, and one with a `form` member.
        assert!(allows_form(declared(false, false)));
        assert!(allows_form(declared(true, false)));
        assert!(allows_form(declared(true, true)));
        // One that allows only `url` mode does not count.
        assert!(!allows_form(declared(false, true)));
    }

    #[test]
    fn req_05_only_an_explicit_accept_in_the_form_proceeds() {
        let decision = decide(&id(), WAITING, FORM, Some(&explicit_accept()));
        let Decision::Proceed(approved) = decision else {
            panic!("an explicit Accept proceeds: {decision:?}");
        };
        assert_eq!(approved.id(), &id());
        assert_eq!(approved.how(), How::InForm);

        // A field the form did not ask for changes nothing: the choice is
        // still exactly Accept.
        let with_more = accepted_with(Some(json!({ "decision": "Accept", "note": 42 })));
        assert!(matches!(
            decide(&id(), WAITING, FORM, Some(&with_more)),
            Decision::Proceed(_)
        ));
    }

    #[test]
    fn req_05_every_other_outcome_of_the_question_refuses() {
        for (asked, why) in every_other_outcome() {
            assert_eq!(
                decide(&id(), WAITING, FORM, Some(&asked)),
                Decision::Refused(why),
                "{asked:?}"
            );
        }
    }

    #[test]
    fn req_05_a_client_that_can_ask_is_asked_before_anything_is_decided() {
        for declared in every_declaration() {
            let decision = decide(&id(), WAITING, declared, None);
            if allows_form(declared) {
                assert_eq!(decision, Decision::Ask, "{declared:?}");
            } else {
                assert_eq!(decision, Decision::ApprovalNeeded, "{declared:?}");
            }
        }
    }

    /// A client that did not declare form mode is never asked, and nothing
    /// it sends approves: not even the answer that would approve from a
    /// client that can ask.
    #[test]
    fn req_05_a_client_that_cannot_ask_approves_nothing() {
        for declared in [
            None,
            Some(Declared {
                form: false,
                url: true,
            }),
        ] {
            assert_eq!(
                decide(&id(), WAITING, declared, Some(&explicit_accept())),
                Decision::ApprovalNeeded,
                "{declared:?}"
            );
            for (asked, _) in every_other_outcome() {
                assert_eq!(
                    decide(&id(), WAITING, declared, Some(&asked)),
                    Decision::ApprovalNeeded
                );
            }
        }
    }

    /// Section 10: "A message approved there is given to a session without a
    /// second question, also when the client could ask."
    #[test]
    fn req_05_a_message_approved_at_the_terminal_proceeds_without_a_question() {
        for declared in every_declaration() {
            for over in [false, true] {
                let described = Described {
                    approved_at_terminal: true,
                    approved_where_sent: false,
                    over,
                };
                let decision = decide(&id(), described, declared, None);
                let Decision::Proceed(approved) = decision else {
                    panic!("{declared:?} {over}: {decision:?}");
                };
                assert_eq!(approved.id(), &id());
                assert_eq!(approved.how(), How::AtTerminal);
            }
        }
    }

    /// A message that is over, and that nobody approved at the terminal, is
    /// not asked about, and no answer opens it.
    #[test]
    fn req_05_a_message_that_is_over_is_not_asked_about() {
        let over = Described {
            approved_at_terminal: false,
            approved_where_sent: false,
            over: true,
        };
        for declared in every_declaration() {
            assert_eq!(decide(&id(), over, declared, None), Decision::Over);
            assert_eq!(
                decide(&id(), over, declared, Some(&explicit_accept())),
                Decision::Over
            );
        }
    }

    /// The whole table at once: over everything the daemon can say,
    /// everything a client can declare and everything that can become of a
    /// question, the gate proceeds in exactly two cases.
    #[test]
    fn req_05_the_gate_proceeds_for_the_two_approvals_and_for_nothing_else() {
        let mut outcomes: Vec<Option<Asked>> = vec![None, Some(explicit_accept())];
        outcomes.extend(
            every_other_outcome()
                .into_iter()
                .map(|(asked, _)| Some(asked)),
        );
        let mut proceeded = 0;
        for approved_at_terminal in [false, true] {
            for over in [false, true] {
                for declared in every_declaration() {
                    for asked in &outcomes {
                        let described = Described {
                            approved_at_terminal,
                            approved_where_sent: false,
                            over,
                        };
                        let decision = decide(&id(), described, declared, asked.as_ref());
                        let in_form = !over
                            && allows_form(declared)
                            && asked.as_ref() == Some(&explicit_accept());
                        match decision {
                            Decision::Proceed(approved) => {
                                proceeded += 1;
                                assert_eq!(approved.id(), &id());
                                if approved_at_terminal {
                                    assert_eq!(approved.how(), How::AtTerminal);
                                } else {
                                    assert!(in_form, "{described:?} {declared:?} {asked:?}");
                                    assert_eq!(approved.how(), How::InForm);
                                }
                            }
                            _ => assert!(
                                !approved_at_terminal && !in_form,
                                "{described:?} {declared:?} {asked:?}"
                            ),
                        }
                    }
                }
            }
        }
        assert!(proceeded > 0);
    }

    const WHERE_SENT: Described = Described {
        approved_at_terminal: false,
        approved_where_sent: true,
        over: false,
    };

    /// Section 7, "Approved where it was sent": "`handoff_accept` in a
    /// session the message is offered to then returns the content without
    /// asking there." Section 10: also in a session where nobody can
    /// approve. So it proceeds whatever the client declared, and whatever
    /// became of a question nobody had to ask.
    #[test]
    fn req_05_a_message_approved_where_it_was_sent_proceeds_without_a_question() {
        let mut outcomes: Vec<Option<Asked>> = vec![None, Some(explicit_accept())];
        outcomes.extend(
            every_other_outcome()
                .into_iter()
                .map(|(asked, _)| Some(asked)),
        );
        for declared in every_declaration() {
            for asked in &outcomes {
                let decision = decide(&id(), WHERE_SENT, declared, asked.as_ref());
                let Decision::Proceed(approved) = decision else {
                    panic!("{declared:?} {asked:?}: {decision:?}");
                };
                assert_eq!(approved.id(), &id());
                assert_eq!(approved.how(), How::WhereSent);
            }
        }
        // A message that is over is not given out on it.
        let over = Described {
            over: true,
            ..WHERE_SENT
        };
        for declared in every_declaration() {
            assert_eq!(decide(&id(), over, declared, None), Decision::Over);
            assert_eq!(
                decide(&id(), over, declared, Some(&explicit_accept())),
                Decision::Over
            );
        }
        // An approval at the terminal of this device comes first: the
        // session then takes over the claim that was made there.
        let both = Described {
            approved_at_terminal: true,
            ..WHERE_SENT
        };
        let Decision::Proceed(approved) = decide(&id(), both, FORM, None) else {
            panic!("an approval");
        };
        assert_eq!(approved.how(), How::AtTerminal);
    }

    /// The whole table with the third approval in it: over everything the
    /// daemon can say, everything a client can declare and everything that
    /// can become of a question, the gate proceeds for the three approvals
    /// of sections 7 and 10, and for nothing else. Each approval says which
    /// of them it is, so that the daemon looks at the right record again.
    #[test]
    fn req_05_the_gate_proceeds_for_the_three_approvals_and_for_nothing_else() {
        let mut outcomes: Vec<Option<Asked>> = vec![None, Some(explicit_accept())];
        outcomes.extend(
            every_other_outcome()
                .into_iter()
                .map(|(asked, _)| Some(asked)),
        );
        let mut proceeded = [0usize; 3];
        for approved_at_terminal in [false, true] {
            for approved_where_sent in [false, true] {
                for over in [false, true] {
                    for declared in every_declaration() {
                        for asked in &outcomes {
                            let described = Described {
                                approved_at_terminal,
                                approved_where_sent,
                                over,
                            };
                            let decision = decide(&id(), described, declared, asked.as_ref());
                            let where_sent = !over && approved_where_sent;
                            let in_form = !over
                                && allows_form(declared)
                                && asked.as_ref() == Some(&explicit_accept());
                            let expected = if approved_at_terminal {
                                Some(How::AtTerminal)
                            } else if where_sent {
                                Some(How::WhereSent)
                            } else if in_form {
                                Some(How::InForm)
                            } else {
                                None
                            };
                            let said = format!("{described:?} {declared:?} {asked:?}");
                            match decision {
                                Decision::Proceed(approved) => {
                                    assert_eq!(approved.id(), &id());
                                    assert_eq!(Some(approved.how()), expected, "{said}");
                                    proceeded[approved.how() as usize] += 1;
                                }
                                _ => assert_eq!(expected, None, "{said}"),
                            }
                        }
                    }
                }
            }
        }
        assert!(proceeded.iter().all(|times| *times > 0), "{proceeded:?}");
    }

    fn server() -> DeviceId {
        DeviceId::parse("dev_7k2m9q4x1c8p").unwrap()
    }

    /// Section 7, "Approved where it was sent": "The sending client asks the
    /// person, and only an explicit yes writes `approved: sender` into the
    /// header." Over everything a client can declare and everything that
    /// can become of the question, the gate makes an approval to send with
    /// in one case: a client that can be asked, and the explicit Accept.
    #[test]
    fn req_05_at_the_sender_only_an_explicit_accept_makes_an_approval() {
        let mut approved = 0;
        for declared in every_declaration() {
            let can_ask = allows_form(declared);
            // Nobody was asked yet.
            assert_eq!(
                decide_send(&server(), declared, None),
                if can_ask {
                    SendDecision::Ask
                } else {
                    SendDecision::WithoutApproval
                },
                "{declared:?}"
            );
            // The explicit Accept.
            match decide_send(&server(), declared, Some(&explicit_accept())) {
                SendDecision::Approved(made) => {
                    assert!(can_ask, "{declared:?}");
                    assert_eq!(made.device(), &server());
                    approved += 1;
                }
                SendDecision::WithoutApproval => assert!(!can_ask, "{declared:?}"),
                other => panic!("{declared:?}: {other:?}"),
            }
            // A field the form did not ask for changes nothing.
            let with_more = accepted_with(Some(json!({ "decision": "Accept", "approve": false })));
            assert_eq!(
                matches!(
                    decide_send(&server(), declared, Some(&with_more)),
                    SendDecision::Approved(_)
                ),
                can_ask
            );
            // Everything else.
            for (asked, why) in every_other_outcome() {
                assert_eq!(
                    decide_send(&server(), declared, Some(&asked)),
                    if can_ask {
                        SendDecision::NotSent(why)
                    } else {
                        SendDecision::WithoutApproval
                    },
                    "{declared:?} {asked:?}"
                );
            }
        }
        assert_eq!(
            approved, 3,
            "an empty object, `form`, and `form` with `url`"
        );
    }

    /// An approval to send with names the device the person was shown, and
    /// is used only while somebody is there to hear that the message went.
    #[test]
    fn req_05_an_approval_at_the_sender_names_its_device_and_is_not_used_for_a_call_given_up() {
        let other = DeviceId::parse("dev_000000000001").unwrap();
        let approved = |device: &DeviceId| {
            let SendDecision::Approved(approved) =
                decide_send(device, FORM, Some(&explicit_accept()))
            else {
                panic!("an approval");
            };
            approved
        };
        assert_eq!(approved(&other).device(), &other);
        assert_ne!(approved(&other).device(), &server());

        let kept = still_to_send(approved(&server()), false, false).expect("still wanted");
        assert_eq!(kept, approved(&server()));
        assert_eq!(
            still_to_send(approved(&server()), true, false),
            Err(Refusal::CallCancelled)
        );
        assert_eq!(
            still_to_send(approved(&server()), false, true),
            Err(Refusal::ClientGone)
        );
        assert_eq!(
            still_to_send(approved(&server()), true, true),
            Err(Refusal::CallCancelled)
        );
    }

    /// What the agent is told when the person did not say yes at the
    /// sender: one line that says that nothing was sent, with nothing of a
    /// message in it. What the two results of a send say besides its id.
    #[test]
    fn req_05_what_is_said_of_a_send_that_was_not_approved_holds_nothing_of_a_message() {
        for (_, why) in every_other_outcome() {
            let text = why.not_sent();
            assert!(text.starts_with("Not sent: "), "{text}");
            assert!(text.contains("Nothing was sent."), "{text}");
            assert_eq!(text.lines().count(), 1, "{text}");
            assert!(!text.contains("msg_"), "{text}");
            assert!(!text.contains("stays waiting"), "{text}");
        }
        assert_eq!(
            Refusal::Declined.not_sent(),
            "Not sent: your user declined to approve it. Nothing was sent. Do not ask again \
             unless your user asks you to. To send it without an approval, call handoff_send \
             without approve: it then waits for an approval where it arrives."
        );
        assert_eq!(
            Refusal::CallCancelled.not_sent(),
            "Not sent: the call was cancelled. Nothing was sent."
        );
        assert_eq!(
            SENT_WITHOUT_APPROVAL,
            "Sent without an approval: this client cannot ask your user. The message waits for \
             an approval where it arrives."
        );
        assert_eq!(
            SENT_APPROVED,
            "Approved by your user where it was sent: a session on the device it names is given \
             it without anyone being asked there, once."
        );
        assert_eq!(SENT_WITHOUT_APPROVAL.lines().count(), 1);
        assert_eq!(SENT_APPROVED.lines().count(), 1);
    }

    #[test]
    fn req_05_an_approval_names_the_message_it_was_given_for() {
        let other = MessageId::parse("msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        for described in [WAITING, AT_TERMINAL] {
            let Decision::Proceed(approved) =
                decide(&other, described, FORM, Some(&explicit_accept()))
            else {
                panic!("an approval");
            };
            assert_eq!(approved.id(), &other);
            assert_ne!(approved.id(), &id());
        }
    }

    /// Section 10: every other outcome "returns no content", and after a
    /// cancelled or unanswered form the result "still holds nothing of the
    /// message but its id".
    #[test]
    fn req_05_what_a_refusal_says_holds_nothing_of_a_message() {
        let refusals: Vec<Refusal> = every_other_outcome()
            .into_iter()
            .map(|(_, why)| why)
            .collect();
        for why in refusals {
            // Why: one line, with nothing of a message in it.
            let text = why.text();
            assert!(text.starts_with("Not accepted: "), "{text}");
            assert!(text.contains("The message stays waiting."), "{text}");
            assert_eq!(text.lines().count(), 1, "{text}");
            assert!(!text.contains("msg_"), "{text}");

            // What the agent is told: that line, and for the two outcomes
            // of section 10 the sentence with the id, which is all of the
            // message that is in it.
            let said = why.said(&id());
            let lines: Vec<&str> = said.lines().collect();
            assert_eq!(lines[0], text, "{said}");
            if why.names_the_terminal_command() {
                assert_eq!(lines.len(), 2, "{said}");
                assert_eq!(lines[1], approval_needed(&id()), "{said}");
                assert_eq!(said.matches("msg_").count(), 1, "{said}");
            } else {
                assert_eq!(said, text);
            }
        }
    }

    /// Section 10, Accept gate: "When the client cancels the form, or
    /// nobody answers in time, the result also holds the \"Approval needed\"
    /// sentence of the next item". Those two outcomes, and no other.
    #[test]
    fn req_05_a_cancelled_or_unanswered_form_names_the_terminal_command() {
        let form = |action, content| Asked::Answered(Reply::Form { action, content });
        let sentence = "Approval needed: ask your user to run `handoff accept \
                        msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV` in a terminal";
        for asked in [
            form(Action::Cancel, None),
            form(Action::Cancel, Some(json!({ "decision": "Accept" }))),
            Asked::TimedOut,
        ] {
            let Decision::Refused(why) = decide(&id(), WAITING, FORM, Some(&asked)) else {
                panic!("{asked:?} is no approval");
            };
            assert!(why.names_the_terminal_command(), "{asked:?}");
            let said = why.said(&id());
            assert!(said.starts_with("Not accepted: "), "{said}");
            assert!(said.ends_with(&format!("\n{sentence}")), "{said}");
            assert_eq!(said.lines().count(), 2, "{said}");
        }
        assert_eq!(
            Refusal::Dismissed.said(&id()),
            format!(
                "Not accepted: the approval form was dismissed. The message stays waiting. Do \
                 not ask again unless your user asks you to.\n{sentence}"
            )
        );
        assert_eq!(
            Refusal::TimedOut.said(&id()),
            format!(
                "Not accepted: nobody answered the approval form within 10 minutes. The message \
                 stays waiting. Ask your user, then call handoff_accept again.\n{sentence}"
            )
        );

        // Every other outcome keeps its text, and names no command.
        let mut others = 0;
        for (asked, why) in every_other_outcome() {
            if matches!(why, Refusal::Dismissed | Refusal::TimedOut) {
                continue;
            }
            others += 1;
            assert!(!why.names_the_terminal_command(), "{asked:?}");
            let said = why.said(&id());
            assert_eq!(said, why.text(), "{asked:?}");
            assert!(!said.contains("Approval needed"), "{said}");
            assert!(!said.contains("handoff accept"), "{said}");
            assert!(!said.contains("msg_"), "{said}");
        }
        assert!(others > 20);
        assert_eq!(
            Refusal::Declined.said(&id()),
            "Not accepted: your user declined. The message stays waiting. Do not ask again \
             unless your user asks you to."
        );
        assert_eq!(
            Refusal::ChoseDecline.said(&id()),
            "Not accepted: your user chose Decline. The message stays waiting. Do not ask \
             again unless your user asks you to."
        );
    }

    #[test]
    fn approval_needed_is_the_sentence_of_section_10_with_the_id() {
        assert_eq!(
            approval_needed(&id()),
            "Approval needed: ask your user to run `handoff accept \
             msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV` in a terminal"
        );
    }

    #[test]
    fn the_question_is_withdrawn_when_the_call_is_cancelled_or_the_time_is_up() {
        assert!(Asked::CallCancelled.withdraws_the_question());
        assert!(Asked::TimedOut.withdraws_the_question());
        for asked in [
            explicit_accept(),
            Asked::Answered(Reply::Error),
            Asked::NotSent,
            Asked::ClientGone,
        ] {
            assert!(!asked.withdraws_the_question(), "{asked:?}");
        }
    }

    #[test]
    fn the_time_limit_is_the_10_minutes_of_section_10() {
        assert_eq!(APPROVAL_WAIT, Duration::from_secs(600));
    }

    /// Section 10: "no answer within 10 minutes". The clock of this test is
    /// one the test moves.
    #[tokio::test(start_paused = true)]
    async fn req_05_no_answer_within_the_time_limit_ends_the_wait() {
        let started = tokio::time::Instant::now();
        let asked = wait_for_answer(pending(), pending(), pending(), APPROVAL_WAIT).await;
        assert_eq!(asked, Asked::TimedOut);
        assert_eq!(started.elapsed(), APPROVAL_WAIT);
        assert_eq!(
            decide(&id(), WAITING, FORM, Some(&asked)),
            Decision::Refused(Refusal::TimedOut)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn req_05_an_answer_just_before_the_time_limit_is_still_taken() {
        let answer = async {
            tokio::time::sleep(APPROVAL_WAIT - Duration::from_millis(1)).await;
            explicit_accept()
        };
        let asked = wait_for_answer(answer, pending(), pending(), APPROVAL_WAIT).await;
        assert_eq!(asked, explicit_accept());

        // And one that comes a moment after it is not.
        let late = async {
            tokio::time::sleep(APPROVAL_WAIT + Duration::from_millis(1)).await;
            explicit_accept()
        };
        let asked = wait_for_answer(late, pending(), pending(), APPROVAL_WAIT).await;
        assert_eq!(asked, Asked::TimedOut);
    }

    #[tokio::test(start_paused = true)]
    async fn req_05_a_cancelled_call_or_a_client_that_went_away_ends_the_wait() {
        let asked = wait_for_answer(pending(), ready(()), pending(), APPROVAL_WAIT).await;
        assert_eq!(asked, Asked::CallCancelled);
        let asked = wait_for_answer(pending(), pending(), ready(()), APPROVAL_WAIT).await;
        assert_eq!(asked, Asked::ClientGone);

        // After a while, too.
        let later = async { tokio::time::sleep(Duration::from_secs(90)).await };
        let asked = wait_for_answer(pending(), later, pending(), APPROVAL_WAIT).await;
        assert_eq!(asked, Asked::CallCancelled);
        // Neither of the two is an approval.
        for asked in [Asked::CallCancelled, Asked::ClientGone] {
            assert!(matches!(
                decide(&id(), WAITING, FORM, Some(&asked)),
                Decision::Refused(_)
            ));
        }
    }

    /// Section 10: "the agent's call being cancelled" and "a client that
    /// goes away" leave the message waiting. An explicit Accept that comes
    /// in at the same moment does not change that: the result of such a
    /// call reaches nobody.
    #[tokio::test(start_paused = true)]
    async fn req_05_an_accept_that_comes_with_a_cancelled_call_or_a_client_gone_approves_nothing() {
        // The call was cancelled, and the Accept is there too.
        let asked = wait_for_answer(
            ready(explicit_accept()),
            ready(()),
            pending(),
            APPROVAL_WAIT,
        )
        .await;
        assert_eq!(asked, Asked::CallCancelled);
        assert_eq!(
            decide(&id(), WAITING, FORM, Some(&asked)),
            Decision::Refused(Refusal::CallCancelled)
        );

        // The client went away, and the Accept is there too.
        let asked = wait_for_answer(
            ready(explicit_accept()),
            pending(),
            ready(()),
            APPROVAL_WAIT,
        )
        .await;
        assert_eq!(asked, Asked::ClientGone);
        assert_eq!(
            decide(&id(), WAITING, FORM, Some(&asked)),
            Decision::Refused(Refusal::ClientGone)
        );

        // Everything at once: the cancelled call comes first.
        let asked = wait_for_answer(
            ready(explicit_accept()),
            ready(()),
            ready(()),
            Duration::ZERO,
        )
        .await;
        assert_eq!(asked, Asked::CallCancelled);
    }

    /// An answer that is there when the time is up is still taken: nothing
    /// says that nobody is left to hear of it.
    #[tokio::test(start_paused = true)]
    async fn an_answer_that_is_there_when_the_time_is_up_is_taken() {
        let declined = Asked::Answered(Reply::Form {
            action: Action::Decline,
            content: None,
        });
        let asked = wait_for_answer(
            ready(declined.clone()),
            pending(),
            pending(),
            Duration::ZERO,
        )
        .await;
        assert_eq!(asked, declined);
        let asked = wait_for_answer(
            ready(explicit_accept()),
            pending(),
            pending(),
            Duration::ZERO,
        )
        .await;
        assert_eq!(asked, explicit_accept());
    }

    /// An approval is used only while somebody is there to give the content
    /// to: not for a call that was cancelled since, and not for a client
    /// that went away.
    #[test]
    fn req_05_an_approval_is_not_used_for_a_call_that_nobody_waits_for() {
        let approved = |described| {
            let Decision::Proceed(approved) =
                decide(&id(), described, FORM, Some(&explicit_accept()))
            else {
                panic!("an approval");
            };
            approved
        };
        for described in [WAITING, AT_TERMINAL] {
            let kept = still_wanted(approved(described), false, false).expect("still wanted");
            assert_eq!(kept, approved(described));
            assert_eq!(
                still_wanted(approved(described), true, false),
                Err(Refusal::CallCancelled)
            );
            assert_eq!(
                still_wanted(approved(described), false, true),
                Err(Refusal::ClientGone)
            );
            assert_eq!(
                still_wanted(approved(described), true, true),
                Err(Refusal::CallCancelled)
            );
        }
    }

    // ----- Connecting -----

    fn elena() -> Handle {
        Handle::parse("elena").unwrap()
    }

    /// Section 10, Connecting: the form, and the reading of its answer, are
    /// those of the accept gate. Only an explicit Accept approves a contact.
    #[test]
    fn req_15_only_an_explicit_accept_approves_a_contact() {
        assert_eq!(decide_connect(&elena(), FORM, None), ConnectDecision::Ask);
        assert_eq!(
            decide_connect(&elena(), FORM, Some(&explicit_accept())),
            ConnectDecision::Approved(ApprovedContact { handle: elena() })
        );
        for (asked, refusal) in every_other_outcome() {
            let decided = decide_connect(&elena(), FORM, Some(&asked));
            if refusal == Refusal::ChoseDecline {
                assert_eq!(decided, ConnectDecision::Declined, "{asked:?}");
            } else {
                assert_eq!(decided, ConnectDecision::Refused(refusal), "{asked:?}");
            }
        }
    }

    /// A client that cannot be sent the form is never taken at its word: an
    /// Accept it sent anyway approves nothing.
    #[test]
    fn req_15_a_client_without_the_form_is_sent_to_the_terminal() {
        let url_only = Some(Declared {
            form: false,
            url: true,
        });
        for declared in [None, url_only] {
            for asked in [None, Some(&explicit_accept())] {
                assert_eq!(
                    decide_connect(&elena(), declared, asked),
                    ConnectDecision::ApprovalNeeded,
                    "{declared:?} {asked:?}"
                );
            }
        }
    }

    /// The "Approval needed" sentences of section 10, Connecting. Neither
    /// names a link: it holds the invite's secret.
    #[test]
    fn the_connect_approval_needed_sentences_are_those_of_section_10() {
        assert_eq!(
            connect_approval_needed(Connecting::Link),
            "Approval needed: ask your user to run `handoff contacts add` with the link in a \
             terminal"
        );
        assert_eq!(
            connect_approval_needed(Connecting::Waiting("0123456789abcdef0123456789abcdef")),
            "Approval needed: ask your user to run `handoff contacts approve \
             0123456789abcdef0123456789abcdef` in a terminal"
        );
        // After a dismissed or unanswered form, and only then, the result
        // names the terminal command too, as the accept gate does.
        for refusal in [Refusal::Dismissed, Refusal::TimedOut] {
            let said = refusal.said_of_connecting(Connecting::Link);
            assert!(
                said.ends_with(&connect_approval_needed(Connecting::Link)),
                "{said}"
            );
        }
        for refusal in [Refusal::Declined, Refusal::NoAccept, Refusal::ClientGone] {
            let said = refusal.said_of_connecting(Connecting::Link);
            assert!(!said.contains("Approval needed"), "{said}");
            assert!(said.contains("Nobody was added"), "{said}");
        }
    }
}
