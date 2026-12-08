//! The stream to the hub, catching up and applying events (section 8).
//!
//! One task owns the stream (`run`). It opens it, and opens it again when
//! it ends, waiting between tries from 1 second up to 5 minutes, with
//! jitter. On every stream it announces the connected sessions, sends the
//! `ping` that is their heartbeat, and catches up.
//!
//! # Catching up
//!
//! Events are hints (section 8, Delivery guarantees): whatever an event
//! would have said is found again by asking the hub, so a lost event loses
//! nothing. On every new stream the task goes through six steps, each of
//! which is safe to repeat:
//!
//! 1. The pre-keys on the hub are counted, and a fresh set is uploaded when
//!    they run low, or when the current set is 7 days old (`prekeys`). This
//!    comes before the messages that wait are listed or fetched (section 6,
//!    "Replacing pre-keys by time").
//! 2. The own device list is fetched and verified. A list that does not
//!    name this device means the device was revoked.
//! 3. The pins on the hub are fetched and verified, the local contacts are
//!    made equal to them, and each contact's device list is refreshed
//!    (`contacts`).
//! 4. The invites this device made are looked at (`contacts`).
//! 5. The claims of replies that this device noted and that did not come to
//!    their end are settled: the hub is asked who made each claim, and a
//!    reply this device closed with its claim is fetched again and saved
//!    (`accept::settle_closing_claims`; section 6, "A reply's key outlives
//!    its close"). This step is also done whenever the hub says that a
//!    message changed, before the boxes are listed.
//! 6. The inbox and the sent box are listed from the stored cursors, and
//!    each summary is applied. A message this device does not know is
//!    received, and a device that could not decrypt a message this device
//!    sent is sent a fresh key.
//!
//! A step that fails because the hub cannot be reached ends the round, and
//! the round is tried again later while the stream stays up. Any other
//! failure is logged by its reason code, the later steps still run, and the
//! round is tried again later too.
//!
//! A round of work runs in a task of its own (`operations`). It is not
//! dropped when the stream ends: a message that is being received is
//! received to the end, and the next stream starts no round before this one
//! is over.
//!
//! # Receiving
//!
//! The engine of `receive` is called for every `message.new`, and for every
//! message of a listing that this device has no row for. When it has stored
//! a message for this account, the notice of the message is written and the
//! sessions are told. A message it rejects is never listed or shown. Each
//! page of a listing is gone through once, and a message that comes up again
//! only because this device has just reported its rejection is passed over
//! that once ([`Link`] keeps which). An offer of the hub that reached this
//! device before it judged and rejected the message is not followed either:
//! the hub offers what it holds for a device whenever a stream opens, and
//! the listing of the same catch-up names the same messages.
//!
//! # A device that was revoked
//!
//! A device that is no longer on its account's list cannot authenticate
//! (section 4). The hub answers its requests with `unauthorized` and closes
//! its stream. The same answer is given to a device whose clock is more
//! than 120 seconds off, so the task then measures the clock: with a clock
//! that is right, `unauthorized` means the device was removed. From then on
//! the daemon does not talk to the hub again ([`Link::is_revoked`]), and
//! every request that needs the hub is answered with `forbidden`. This is
//! kept in memory: a daemon that starts later finds out again.
//!
//! # Applying a state
//!
//! [`apply_state`] is what the hub's word about a message does to the row
//! of that message in the store. It needs nothing but the store and, for a
//! message that was accepted here and waits again, the folder of that
//! message in `inbox/`, which it removes (section 7, "An approval ends with
//! its claim").
//!
//! A reply that carries a status and whose claim this device noted is left
//! exactly as it is by [`apply_state`] and by the sweep of expired messages:
//! its key outlives its close until `accept` has settled the claim (section
//! 6, "A reply's key outlives its close").
//!
//! An engine changes a message under the processing lock of the `Core`.
//! This module therefore takes that lock before it asks the hub for the
//! state of messages and keeps it until the answer is applied, so that what
//! it applies is never older than what an engine has just done.
//!
//! # Who holds a message
//!
//! Only an accept that a person approved on this device makes the device or
//! one of its sessions the holder of a message, never the hub's word
//! (section 9, Daemon). `accept::accept` records the holder. What the hub
//! says can only end that: the message waits again, another device holds it,
//! or it is over.
//!
//! When the hub says that this device holds a message, and the store does
//! not record an accept for that holder, nothing is recorded and the claim
//! is given back ([`give_back_unrecorded`]). That is what a daemon finds
//! that was killed in the middle of an accept, and what a hub that makes a
//! claim up has it find. A release that does not get through is tried again
//! on the next pass: the page of the listing that named the claim is listed
//! again.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use handoff_core::api::{ClaimedBy, Event, MessageState, RejectReason, SessionActivity};
use handoff_core::ids::{DeviceId, Handle, MessageId, SessionId};
use handoff_core::sodium;
use handoff_core::time::Timestamp;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior};

use crate::daemon::core::Core;
use crate::daemon::lists::{self, ListError, Verified};
use crate::daemon::log::{hub_code, list_code};
use crate::daemon::operations::Outcome;
use crate::daemon::protocol::NoticeKind;
use crate::daemon::receive::{EngineError, Now, Received, is_passing};
use crate::daemon::send::Rekeyed;
use crate::daemon::sessions::{self, Announcement};
use crate::daemon::{Shared, accept, contacts, prekeys, receive as receiving, send};
use crate::hub::{HubError, Mailbox, codes};
use crate::store::{Direction, Holder, Message, Phase, StoreError};
use crate::stream::{self, HubStream, StreamEnd};

/// What a connection tells the task that owns the stream.
#[derive(Debug)]
pub(crate) enum Command {
    /// A session connected: announce it to the hub.
    Hello(Announcement),
    /// A session updated its activity/summary: forward a presence frame.
    Presence {
        session: SessionId,
        activity: Option<SessionActivity>,
        summary: Option<String>,
    },
    /// A session's connection ended: tell the hub.
    Bye(SessionId),
    /// The device was found to be revoked: stop talking to the hub.
    Revoked,
    /// The sweep found this device's set of pre-keys to be 7 days old:
    /// replace it (section 6, "Replacing pre-keys by time").
    PreKeys,
}

/// How the daemon's link to the hub stands.
#[derive(Debug, Default)]
pub struct Link {
    connected: AtomicBool,
    reachable: AtomicBool,
    revoked: AtomicBool,
    last_error: Mutex<Option<String>>,
    just_rejected: Mutex<JustRejected>,
    /// Counts the moments of this link: see [`Link::moment`].
    moments: AtomicU64,
}

/// The messages this device has just rejected and reported to the hub.
///
/// Every report gives the message the next place in the hub's listings
/// (section 8, "Events are hints"). So a rejected message comes up once more
/// in the next listing, because of this device's own report. Received again
/// there, it would be rejected again, and for some reasons reported again,
/// which would bring it up again, and so on: without end within one round
/// when there are more such messages than a listing holds, and from event to
/// event when the sender is this device's own account, which hears of every
/// report.
///
/// So the one time a message comes up after it was rejected, it is passed
/// over. When it comes up again after that, something else has changed, and
/// it is looked at anew.
///
/// A `message.new` for it is the hub offering it again, after a fresh key,
/// and is followed. One kind of offer is not: an offer that reached this
/// device before the device began to judge the message. The hub offers what
/// it holds for a device whenever a stream opens (section 8,
/// "Acknowledgement per device"), and the listing of the same catch-up
/// names the same messages. Such an offer says nothing the device did not
/// know when it judged, and following it would have the device judge, log
/// and report the same message twice. So each message is kept here with the
/// moment at which its judging began ([`Link::moment`]).
///
/// At most [`MAX_GATHERED`] ids are kept, and the oldest is forgotten first.
/// They are kept in memory: a daemon that starts looks at everything anew.
#[derive(Debug, Default)]
struct JustRejected {
    /// Each message, with the moment at which this device began to judge it.
    began: BTreeMap<MessageId, u64>,
    oldest_first: VecDeque<MessageId>,
}

impl JustRejected {
    fn note(&mut self, id: &MessageId, began: u64) {
        if self.began.insert(id.clone(), began).is_some() {
            return;
        }
        self.oldest_first.push_back(id.clone());
        if self.oldest_first.len() > MAX_GATHERED
            && let Some(oldest) = self.oldest_first.pop_front()
        {
            self.began.remove(&oldest);
        }
    }

    /// Forgets the id, and returns whether it was kept.
    fn take(&mut self, id: &MessageId) -> bool {
        let kept = self.began.remove(id).is_some();
        if kept {
            self.oldest_first.retain(|noted| noted != id);
        }
        kept
    }
}

impl Link {
    /// The link of a daemon that has just started: not connected. Whether
    /// the hub holds this device's pre-keys is what the store last noted.
    pub(crate) async fn new(core: &Core) -> Self {
        let link = Self::default();
        link.reachable
            .store(prekeys::were_uploaded(core).await, Ordering::Release);
        link
    }

    /// Whether the stream to the hub is open right now.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// Whether the hub holds pre-keys for this device, so that others can
    /// send to it (section 6, "Keeping pre-keys stocked").
    pub fn is_reachable(&self) -> bool {
        self.reachable.load(Ordering::Acquire) && !self.is_revoked()
    }

    /// Whether this device was found to be missing from its account's
    /// device list. The daemon then no longer talks to the hub.
    pub fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }

    /// The reason code of what last went wrong with the stream, while it is
    /// not open.
    pub fn last_error(&self) -> Option<String> {
        self.last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The next moment of this link: a number that is larger with every
    /// call. Of two things that each took a moment, the one with the smaller
    /// number came first. It tells an offer of the hub that reached this
    /// device before the device judged a message from one that came after.
    fn moment(&self) -> u64 {
        self.moments.fetch_add(1, Ordering::AcqRel)
    }

    /// Notes that a message was rejected just now, and the moment at which
    /// this device began to judge it: see [`JustRejected`].
    fn rejected(&self, id: &MessageId, began: u64) {
        self.just_rejected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .note(id, began);
    }

    /// True, once, for a message that comes up in a listing after this
    /// device rejected it: see [`JustRejected`].
    fn passes_over(&self, id: &MessageId) -> bool {
        self.just_rejected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take(id)
    }

    /// True for an offer of the hub, noted at the moment `offered`, of a
    /// message this device has rejected since: it began to judge the message
    /// after the offer had reached it. Such an offer is not followed: see
    /// [`JustRejected`]. What is kept for the listing stays as it is.
    ///
    /// An offer that came after the judging began is followed. That is the
    /// hub offering the message again, after its sender sent a fresh key.
    fn was_offered_before_it_was_rejected(&self, id: &MessageId, offered: u64) -> bool {
        self.just_rejected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .began
            .get(id)
            .is_some_and(|began| offered < *began)
    }

    pub(crate) fn set_reachable(&self, reachable: bool) {
        self.reachable.store(reachable, Ordering::Release);
    }

    fn up(&self) {
        self.connected.store(true, Ordering::Release);
        *self
            .last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    fn down(&self, reason: &str) {
        self.connected.store(false, Ordering::Release);
        *self
            .last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(reason.to_owned());
    }
}

/// Notes that this device is no longer on its account's list, and has the
/// task that owns the stream stop.
pub(crate) fn revoke(shared: &Shared) {
    if !shared.link.revoked.swap(true, Ordering::AcqRel) {
        tracing::error!(
            reason = "device_revoked",
            "this device is no longer on its account's device list"
        );
        shared.tell_sync(Command::Revoked);
    }
}

/// Why a step that talks to the hub did not finish.
#[derive(Debug)]
pub enum Failure {
    /// The hub could not be reached. Trying the next step now is pointless.
    Unreachable,
    /// The hub refused this device's proof: the device was revoked, or this
    /// machine's clock is off.
    Unauthorized,
    /// The verified device list of the own account does not name this
    /// device.
    Revoked,
    /// Something else, with its reason code.
    Other(String),
}

impl Failure {
    /// A failure with a reason code of this module's own.
    pub(crate) fn other(code: &str) -> Self {
        Self::Other(code.to_owned())
    }

    /// The reason code, for the log.
    pub(crate) fn code(&self) -> &str {
        match self {
            Self::Unreachable => "hub_unreachable",
            Self::Unauthorized => codes::UNAUTHORIZED,
            Self::Revoked => "device_revoked",
            Self::Other(code) => code,
        }
    }
}

impl From<HubError> for Failure {
    fn from(error: HubError) -> Self {
        if error.is_unreachable() {
            Self::Unreachable
        } else if error.is_code(codes::UNAUTHORIZED) {
            Self::Unauthorized
        } else {
            Self::Other(hub_code(&error).to_owned())
        }
    }
}

impl From<StoreError> for Failure {
    fn from(_: StoreError) -> Self {
        Self::other("store_failed")
    }
}

impl From<ListError> for Failure {
    fn from(error: ListError) -> Self {
        match error {
            ListError::Hub(error) => error.into(),
            other => Self::Other(list_code(&other).to_owned()),
        }
    }
}

/// The waits between two tries: the first is `min`, each further one twice
/// as long, up to `max`. Each wait is cut by a random part of up to half
/// of it, so that many clients do not come back at the same moment.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Backoff {
    min: Duration,
    max: Duration,
    next: Duration,
}

impl Backoff {
    pub(crate) fn new(min: Duration, max: Duration) -> Self {
        let max = max.max(min);
        Self {
            min,
            max,
            next: min,
        }
    }

    /// The wait before the next try.
    pub(crate) fn next(&mut self) -> Duration {
        let wait = self.next;
        self.next = wait.saturating_mul(2).min(self.max);
        jittered(wait, sodium::random_array())
    }

    /// Starts again from the shortest wait.
    pub(crate) fn reset(&mut self) {
        self.next = self.min;
    }
}

/// A wait between half of `wait` and all of it, chosen by `random`.
fn jittered(wait: Duration, random: [u8; 8]) -> Duration {
    let half = wait / 2;
    let span = half.as_nanos().max(1);
    let cut = u128::from(u64::from_le_bytes(random)) % span;
    // `cut` is below half the wait, which fits in 64 bits of nanoseconds.
    wait - Duration::from_nanos(u64::try_from(cut).unwrap_or(0))
}

/// The work that has come up and is not done yet. Events are hints, so
/// what they ask for is gathered here and done once.
#[derive(Debug, Default)]
struct Pending {
    /// Go through all six steps.
    catch_up: bool,
    /// Messages the hub offers: each needs receiving. With each, the moment
    /// at which its offer reached this device ([`Link::moment`]), the latest
    /// one when it was offered more than once.
    new: BTreeMap<MessageId, u64>,
    /// A message changed: list both boxes from their cursors.
    changed: bool,
    /// An invite of this account was accepted.
    invites: bool,
    /// Accounts whose device list changed.
    devices: BTreeSet<Handle>,
    /// This device's set of pre-keys is 7 days old: replace it.
    prekeys: bool,
}

/// How many ids are gathered before a whole round of catching up takes
/// their place. The hub offers at most 1000 messages again on one stream.
const MAX_GATHERED: usize = 4096;

impl Pending {
    fn is_empty(&self) -> bool {
        !self.catch_up
            && self.new.is_empty()
            && !self.changed
            && !self.invites
            && self.devices.is_empty()
            && !self.prekeys
    }

    /// Notes what an event asks for. `moment` is the moment at which the
    /// event reached this device.
    fn note(&mut self, event: Event, moment: u64) {
        match event {
            Event::MessageNew { id } => {
                if self.new.len() < MAX_GATHERED || self.new.contains_key(&id) {
                    self.new.insert(id, moment);
                } else {
                    self.catch_up = true;
                }
            }
            Event::MessageState { .. } => self.changed = true,
            Event::InviteAccepted { .. } => self.invites = true,
            Event::DevicesChanged { handle } => {
                if self.devices.len() < MAX_GATHERED {
                    self.devices.insert(handle);
                } else {
                    self.catch_up = true;
                }
            }
        }
    }
}

/// How a stream's time ended.
enum Ended {
    /// The stream is gone. The reason code says how.
    Lost(&'static str),
    /// The hub closed the stream. The reason code says how.
    ClosedByHub(&'static str),
    /// This device is no longer on its account's list.
    Revoked,
}

/// How a round of work ended.
enum Done {
    /// Everything was done.
    Finished,
    /// Something was not done: catch up again later.
    Again,
    /// This device is no longer on its account's list.
    Revoked,
}

/// Why a round of work stops before its last step.
enum Stop {
    /// The hub cannot be reached.
    Again,
    /// The hub refused this device's proof.
    Suspect,
    /// The own device list does not name this device.
    Revoked,
}

/// Owns the stream to the hub for as long as the daemon runs.
pub(crate) async fn run(shared: Arc<Shared>, mut commands: mpsc::UnboundedReceiver<Command>) {
    let core = &shared.core;
    let mut backoff = Backoff::new(shared.options.backoff_min, shared.options.backoff_max);
    // The batch of work that is under way. It runs in a task of its own
    // and outlives the stream it was begun on: a message that is being
    // received is received to the end when the stream is lost meanwhile.
    // The next stream starts no work before this batch has ended.
    let mut working: Option<Working> = None;
    loop {
        if shared.link.is_revoked() {
            // Section 4: a device that left its list no longer talks to
            // the hub. What connections still say goes nowhere.
            while commands.recv().await.is_some() {}
            return std::future::pending().await;
        }
        let opened = stream::connect(core.hub_url(), core.device_id(), core.signing_key()).await;
        let ended = match opened {
            Ok(stream) => {
                tracing::info!(reason = "stream_opened", "the stream to the hub is open");
                shared.link.up();
                // The hub can be reached again: what is queued is tried now.
                shared.outbox.hub_is_back();
                connected(&shared, stream, &mut commands, &mut backoff, &mut working).await
            }
            Err(_) => Ended::Lost("stream_unreachable"),
        };
        let reason = match ended {
            Ended::Revoked => {
                shared.link.down("device_revoked");
                continue;
            }
            Ended::Lost(reason) => reason,
            Ended::ClosedByHub(reason) => {
                // The hub closes the stream of a device it no longer
                // accepts, and says nothing more. A signed request tells.
                shared.link.down(reason);
                if matches!(still_listed(&shared).await, Listed::No) {
                    revoke(&shared);
                    continue;
                }
                reason
            }
        };
        shared.link.down(reason);
        let wait = backoff.next();
        tracing::warn!(
            reason,
            wait_ms = wait.as_millis() as u64,
            "the stream to the hub is not open, trying again"
        );
        pause(&mut commands, wait).await;
    }
}

/// Waits before the next try. What connections say meanwhile needs no
/// answer: the next stream announces every session that is connected then.
async fn pause(commands: &mut mpsc::UnboundedReceiver<Command>, wait: Duration) {
    let sleep = tokio::time::sleep(wait);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            () = &mut sleep => return,
            command = commands.recv() => match command {
                Some(Command::Revoked) => return,
                // The next stream begins with the pre-keys.
                Some(
                    Command::Hello(_) | Command::Presence { .. } | Command::Bye(_) | Command::PreKeys,
                ) => {}
                None => return sleep.await,
            },
        }
    }
}

/// A batch of work that is under way, in a task of its own (`operations`).
type Working = Outcome<Done>;

/// Lives with one open stream until it ends. `working` is the batch of work
/// that is under way: it may have been begun on an earlier stream, and it
/// goes on when this stream ends.
async fn connected(
    shared: &Arc<Shared>,
    stream: HubStream,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    backoff: &mut Backoff,
    working: &mut Option<Working>,
) -> Ended {
    const LOST: Ended = Ended::Lost("stream_lost");
    let (mut sender, mut events) = stream.split();

    // Section 8: `hello` once for each session, again on every new stream.
    for session in shared.sessions.announcements() {
        if sender
            .hello_with_presence(
                &session.session,
                &session.label,
                &session.client,
                &session.named,
                session.activity,
                session.summary.clone(),
            )
            .await
            .is_err()
        {
            return LOST;
        }
    }

    let period = shared.options.ping_interval;
    let mut ping = tokio::time::interval_at(Instant::now() + period, period);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);

    let mut pending = Pending {
        catch_up: true,
        ..Pending::default()
    };
    let mut again_at: Option<Instant> = None;
    let mut again = Backoff::new(shared.options.backoff_min, shared.options.backoff_max);

    loop {
        if working.is_none() && !pending.is_empty() {
            let batch = std::mem::take(&mut pending);
            // Not dropped when this stream ends: see `run`.
            *working = Some(shared.operations.start(work(shared.clone(), batch)));
        }
        tokio::select! {
            event = events.next_event() => match event {
                Ok(event) => {
                    // The hub sends events only to a device it accepted.
                    backoff.reset();
                    pending.note(event, shared.link.moment());
                }
                Err(StreamEnd::Closed { code, .. }) => {
                    // 1008 is what the hub closes with when it refuses the
                    // proof in the first frame.
                    return Ended::ClosedByHub(if code == Some(1008) {
                        "stream_refused"
                    } else {
                        "stream_closed"
                    });
                }
                Err(StreamEnd::Lost { .. }) => return LOST,
            },
            _ = ping.tick() => {
                if sender.ping().await.is_err() {
                    return LOST;
                }
            }
            command = commands.recv() => match command {
                Some(Command::Hello(session)) => {
                    if sender
                        .hello_with_presence(
                            &session.session,
                            &session.label,
                            &session.client,
                            &session.named,
                            session.activity,
                            session.summary.clone(),
                        )
                        .await
                        .is_err()
                    {
                        return LOST;
                    }
                }
                Some(Command::Presence {
                    session,
                    activity,
                    summary,
                }) => {
                    if sender
                        .presence(&session, activity, summary)
                        .await
                        .is_err()
                    {
                        return LOST;
                    }
                }
                Some(Command::Bye(session)) => {
                    if sender.bye(&session).await.is_err() {
                        return LOST;
                    }
                }
                Some(Command::Revoked) => return Ended::Revoked,
                Some(Command::PreKeys) => pending.prekeys = true,
                None => return std::future::pending().await,
            },
            done = async { working.as_mut().expect("checked by the guard").await }, if working.is_some() => {
                *working = None;
                match done {
                    Ok(Done::Finished) => {
                        backoff.reset();
                        again.reset();
                    }
                    Ok(Done::Again) => {
                        let wait = again.next();
                        tracing::warn!(
                            reason = "catch_up_incomplete",
                            wait_ms = wait.as_millis() as u64,
                            "catching up did not finish, trying again"
                        );
                        again_at = Some(Instant::now() + wait);
                    }
                    Ok(Done::Revoked) => return Ended::Revoked,
                    // The daemon is on its way out, and this task with it.
                    Err(_) => return std::future::pending().await,
                }
            }
            () = tokio::time::sleep_until(again_at.unwrap_or_else(Instant::now)), if again_at.is_some() => {
                again_at = None;
                pending.catch_up = true;
            }
        }
    }
}

/// Does one batch of work, and says how it went.
async fn work(shared: Arc<Shared>, batch: Pending) -> Done {
    let mut round = Round::default();
    match round.run(&shared, batch).await {
        Ok(()) if round.again => Done::Again,
        Ok(()) => Done::Finished,
        Err(Stop::Again) => Done::Again,
        Err(Stop::Revoked) => {
            revoke(&shared);
            Done::Revoked
        }
        Err(Stop::Suspect) => match still_listed(&shared).await {
            Listed::No => {
                revoke(&shared);
                Done::Revoked
            }
            Listed::Yes | Listed::Unknown => Done::Again,
        },
    }
}

/// One round of work, and what it has run into so far.
#[derive(Default)]
struct Round {
    /// A step failed in a way that leaves the later steps worth doing.
    again: bool,
}

impl Round {
    /// Looks at how a step ended. `Err` ends the round.
    fn after(&mut self, step: &'static str, result: Result<(), Failure>) -> Result<(), Stop> {
        let Err(failure) = result else {
            return Ok(());
        };
        tracing::warn!(
            reason = failure.code(),
            step,
            "a step of catching up failed"
        );
        match failure {
            Failure::Unreachable => Err(Stop::Again),
            Failure::Unauthorized => Err(Stop::Suspect),
            Failure::Revoked => Err(Stop::Revoked),
            Failure::Other(_) => {
                self.again = true;
                Ok(())
            }
        }
    }

    async fn run(&mut self, shared: &Shared, batch: Pending) -> Result<(), Stop> {
        if batch.catch_up {
            self.after("prekeys", prekeys::stock(shared).await)?;
            if let Some(own) = self.own_list(shared).await? {
                self.after(
                    "pins",
                    contacts::sync_pins(shared, &own)
                        .await
                        .map_err(Failure::from),
                )?;
            }
            self.after("contact_lists", contacts::refresh_lists(shared).await)?;
            self.after("invites", contacts::process_invites(shared).await)?;
            self.after("closing_claims", closing_claims(shared).await)?;
            self.after("messages", messages(shared).await)?;
        } else {
            if batch.prekeys {
                self.after("prekeys", prekeys::stock_by_time(shared).await)?;
            }
            if batch.invites {
                self.after("invites", contacts::process_invites(shared).await)?;
            }
            for handle in &batch.devices {
                if handle == shared.core.handle() {
                    // Steps 2 and 3.
                    if let Some(own) = self.own_list(shared).await? {
                        self.after(
                            "pins",
                            contacts::sync_pins(shared, &own)
                                .await
                                .map_err(Failure::from),
                        )?;
                    }
                    self.after("contact_lists", contacts::refresh_lists(shared).await)?;
                } else {
                    let refreshed = match lists::refresh_contact(&shared.core, handle).await {
                        // An account this device holds no pin for.
                        Ok(_) | Err(ListError::NotAContact) => Ok(()),
                        // The hub serves another list under the version this
                        // device holds, or a later one that does not link to
                        // it. `lists` has said so in the log, the list this
                        // device holds stays (section 4), and there is
                        // nothing to try again for.
                        Err(error) if error.keeps_the_held_list() => Ok(()),
                        Err(error) => Err(error.into()),
                    };
                    self.after("contact_list", refreshed)?;
                }
            }
            if batch.changed {
                // The hub tells this device, too, of the change its own
                // claim made.
                self.after("closing_claims", closing_claims(shared).await)?;
                self.after("messages", messages(shared).await)?;
            }
        }
        let mut received = false;
        for (id, offered) in &batch.new {
            // An offer that reached this device before it judged and
            // rejected the message says nothing new: the hub offers what it
            // holds for a device when a stream opens, and the listing of
            // the same catch-up named the message too.
            if shared.link.was_offered_before_it_was_rejected(id, *offered) {
                continue;
            }
            // The hub offers it, perhaps again with a fresh key: whatever
            // this device made of it before, it is looked at anew.
            shared.link.passes_over(id);
            received = true;
            self.after("receive", receive(shared, id).await)?;
        }
        if received {
            // Section 6: a sender has taken one-time keys.
            self.after("prekeys", prekeys::stock_after_receiving(shared).await)?;
        }
        Ok(())
    }

    /// Step 2: the own device list, fetched and verified. When the hub's
    /// list is refused, the list the device had stays in use (section 11,
    /// requirement 4).
    async fn own_list(&mut self, shared: &Shared) -> Result<Option<Verified>, Stop> {
        let core = &shared.core;
        let failure = match lists::refresh_own(core).await {
            Ok(own) if own.has_device(core.device_id()) => return Ok(Some(own)),
            Ok(_) => Some(Failure::Revoked),
            // The hub serves another list under the version this device
            // holds, or a later one that does not link to it. `lists` has
            // said so in the log, not more than once a minute. The list this
            // device holds stays in use (section 4), and there is nothing
            // to try again for.
            Err(error) if error.keeps_the_held_list() => None,
            Err(error) => Some(error.into()),
        };
        if let Some(failure) = failure {
            self.after("own_list", Err(failure))?;
        }
        Ok(lists::stored(core, core.handle()).await.ok().flatten())
    }
}

/// Fetches and verifies the own device list. A list that does not name
/// this device is [`Failure::Revoked`].
///
/// A pin is valid only while its signer is on this list (section 4). When
/// the list was refreshed, the caller goes on to bring the pins up to date
/// (`contacts::sync_pins`), or drops the pins of signers that left
/// (`contacts::drop_pins_of_unlisted_signers`).
pub(crate) async fn refresh_own_list(shared: &Shared) -> Result<Verified, Failure> {
    let own = lists::refresh_own(&shared.core).await?;
    if !own.has_device(shared.core.device_id()) {
        return Err(Failure::Revoked);
    }
    Ok(own)
}

/// Whether the hub still accepts this device.
enum Listed {
    /// A signed request was accepted.
    Yes,
    /// A signed request was refused, and this machine's clock is right.
    No,
    /// The hub could not be asked, or the clock may be why it refused.
    Unknown,
}

/// A clock that differs from the hub's by no more than this is not why the
/// hub refused a proof. The hub allows 120 seconds (section 6), and the
/// difference is measured to about a second.
const CLOCK_IS_RIGHT_WITHIN: i64 = 110;

/// Finds out whether the hub still accepts this device's proof.
async fn still_listed(shared: &Shared) -> Listed {
    let hub = shared.core.hub();
    match hub.sessions().await {
        Ok(_) => return Listed::Yes,
        Err(error) if error.is_code(codes::UNAUTHORIZED) => {}
        Err(_) => return Listed::Unknown,
    }
    // Refused. A proof is also refused when it is more than 120 seconds
    // old or early, so the clock is looked at before the device is.
    match hub.clock_skew().await {
        Ok(skew) if clock_is_right(skew) => Listed::No,
        Ok(_) => {
            tracing::warn!(
                reason = "clock_skew",
                "the hub refuses this device because this machine's clock is off"
            );
            Listed::Unknown
        }
        Err(_) => Listed::Unknown,
    }
}

/// True when a difference of `skew` seconds between the hub's clock and
/// this machine's cannot be why the hub refused a proof.
fn clock_is_right(skew: i64) -> bool {
    skew.unsigned_abs() <= CLOCK_IS_RIGHT_WITHIN.unsigned_abs()
}

// ----- Messages -----

/// Step 5: settles the claims of replies that this device noted before it
/// made them and that did not come to their end (section 6, "A reply's key
/// outlives its close"), with `accept::settle_closing_claims`.
///
/// A claim that could not be settled is the failure of this step, so that
/// the round is tried again: the note and the key of its reply stay
/// meanwhile. The log gets a reason code for each claim, and never the id
/// of a message.
async fn closing_claims(shared: &Shared) -> Result<(), Failure> {
    use accept::{Settled, Unsettled};

    let settled = accept::settle_closing_claims(&shared.core).await?;
    if settled.is_empty() {
        return Ok(());
    }
    let mut failure = None;
    for (_, outcome) in &settled {
        let reason = match outcome {
            Settled::Saved => "closing_claim_saved",
            Settled::NotClaimed => "closing_claim_not_made",
            Settled::Over => "closing_claim_lost",
            Settled::Lost => "closing_claim_content_lost",
            Settled::Later(why) => {
                failure.get_or_insert(match why {
                    Unsettled::HubUnreachable => Failure::Unreachable,
                    Unsettled::Unauthorized => Failure::Unauthorized,
                    Unsettled::NotSaved => Failure::other("closing_claim_not_saved"),
                    Unsettled::Failed => Failure::other("closing_claim_not_settled"),
                });
                continue;
            }
        };
        tracing::info!(
            reason,
            "what became of the claim of a reply that closes on its claim was settled"
        );
    }
    // A reply that was saved or closed waits no more.
    shared.refresh_notices().await;
    failure.map_or(Ok(()), Err)
}

/// The names the cursors are kept under in the store's `meta`.
fn cursor_name(mailbox: Mailbox) -> &'static str {
    match mailbox {
        Mailbox::Inbox => "cursor.inbox",
        Mailbox::Sent => "cursor.sent",
    }
}

/// Step 5: lists the inbox and the sent box from the stored cursors until
/// the hub has no more, applies each summary, and stores the cursor after
/// each page.
async fn messages(shared: &Shared) -> Result<(), Failure> {
    let core = &shared.core;
    for mailbox in [Mailbox::Inbox, Mailbox::Sent] {
        loop {
            let page = page(shared, mailbox).await?;
            if page.touched {
                shared.refresh_notices().await;
            }
            for (id, thread) in &page.events {
                shared.notify_event(id, thread);
            }
            for (kind, message) in &page.notices {
                match kind {
                    NoticeKind::New => {
                        shared.sessions.announce(message, core.device_id());
                    }
                    NoticeKind::Cancelled => {
                        if let Holder::Session(session) = &message.holder {
                            shared.sessions.push(
                                session,
                                sessions::notice(NoticeKind::Cancelled, message, false),
                            );
                        }
                    }
                }
            }
            if page.over > 0 {
                tracing::info!(
                    reason = "closed_messages_passed_over",
                    count = page.over,
                    "messages that were over before this device knew them were left alone"
                );
            }
            // A message this device does not know, and that is still open,
            // needs receiving. One that it has just rejected is listed once
            // more because of its own report, and that once it is passed
            // over. There is one pass for each page: a page is never listed
            // again to see whether anything changed.
            for id in &page.unknown {
                if shared.link.passes_over(id) {
                    continue;
                }
                receive(shared, id).await?;
            }
            for id in &page.sent_from_here {
                deliveries(shared, id).await?;
            }
            // A claim that could not be given back is tried again on the
            // next pass (section 9, Daemon): the cursor stays where it is,
            // so this page is listed again and names the claim again.
            if let Some(failure) = page.not_given_back {
                return Err(failure);
            }
            // Only now: a page whose messages were not all received is
            // listed again the next time.
            if page.moved && !page.deferred {
                let mut tx = core.store().begin().await?;
                tx.set_meta(cursor_name(mailbox), &page.cursor).await?;
                tx.commit().await?;
            }
            // A hub that says there is more and gives no new place to go
            // on from would be asked the same thing for ever.
            if !page.more || !page.moved || page.deferred {
                break;
            }
        }
    }
    Ok(())
}

/// What one page of a listing came to.
struct Page {
    /// Where the next listing starts.
    cursor: String,
    /// Whether that is somewhere else than this listing started.
    moved: bool,
    more: bool,
    /// A row of the store was changed.
    touched: bool,
    /// Messages this device does not know, and that are still open.
    unknown: Vec<MessageId>,
    /// How many messages this device does not know were over already.
    over: usize,
    /// Open messages that this device sent: their deliveries are looked at.
    sent_from_here: Vec<MessageId>,
    /// What the sessions are to be told. For `Cancelled`, the message is as
    /// it was before the change, so that it still names its holder.
    notices: Vec<(NoticeKind, Message)>,
    /// Messages whose state or delivery changed on this page (`id`, `thread`).
    events: Vec<(MessageId, MessageId)>,
    /// Why a claim the store does not record could not be given back yet:
    /// the first such failure of the page.
    not_given_back: Option<Failure>,
    /// True when a message on this page was deferred because an in-flight
    /// accept is transferring attachments outside the processing lock: the
    /// cursor must stay before this page until the transfer commits or rolls back.
    deferred: bool,
}

/// Fetches one page of a listing and applies it, all under the processing
/// lock: see the module's documentation.
async fn page(shared: &Shared, mailbox: Mailbox) -> Result<Page, Failure> {
    let core = &shared.core;
    let _exclusive = core.exclusive().await;
    let cursor = {
        let mut tx = core.store().begin().await?;
        tx.meta(cursor_name(mailbox)).await?
    };
    let listed = core.hub().list_messages(mailbox, cursor.as_deref()).await?;
    let mut page = Page {
        moved: cursor.as_deref() != Some(listed.cursor.as_str()),
        cursor: listed.cursor,
        more: listed.more,
        touched: false,
        unknown: Vec::new(),
        over: 0,
        sent_from_here: Vec::new(),
        notices: Vec::new(),
        events: Vec::new(),
        not_given_back: None,
        deferred: false,
    };
    let now = shared.now();
    for summary in listed.messages {
        let view = HubView {
            state: summary.state,
            claimed_by: summary.claimed_by,
            delivered: summary.delivered,
        };
        match apply_state(core, &summary.id, &view, now).await? {
            // A message in a final state is over (section 7): nothing of
            // it can be accepted, and no key for it can come. A device
            // that does not know it leaves it alone: it is not fetched,
            // and the hub is told nothing. A listing from the start names
            // every message of the account, so this is what a device that
            // was just added to an account meets.
            Applied::Unknown if summary.state.is_final() => page.over += 1,
            // One that is still open is received, so that this device can
            // ask for its key (section 6, "Broken sessions").
            Applied::Unknown => page.unknown.push(summary.id),
            Applied::Known { before, effects } => {
                // Still under the processing lock: no accept on this device
                // can have recorded the claim since the hub was asked.
                if let Some(claim) = &effects.unrecorded_claim
                    && let Err(error) = give_back_unrecorded(core, &summary.id, claim).await
                {
                    // The rest of the page is still applied, so that nobody
                    // misses what it says of other messages.
                    page.not_given_back.get_or_insert(error.into());
                }
                page.touched |= effects.changed;
                page.deferred |= effects.deferred;
                if effects.changed {
                    page.events.push((before.id.clone(), before.thread.clone()));
                }
                if effects.cancelled_for.is_some() {
                    page.notices
                        .push((NoticeKind::Cancelled, (*before).clone()));
                }
                if effects.waiting_again {
                    page.notices.push((NoticeKind::New, *before));
                }
                if effects.watch_deliveries {
                    page.sent_from_here.push(summary.id);
                }
            }
        }
    }
    Ok(page)
}

/// For a message this device sent: looks at what each device made of it.
/// A device that answered `no_key` needs a fresh key (section 6, "Broken
/// sessions"), at most 3 times for one device of one message.
///
/// The engine counts the keys and keeps to the limit. It is called only for
/// a device the hub shows as `rejected:no_key` right now: a call without
/// that need would use up one of the three.
async fn deliveries(shared: &Shared, id: &MessageId) -> Result<(), Failure> {
    let detail = shared.core.hub().message(id).await?;
    let Some(deliveries) = detail.deliveries else {
        return Ok(());
    };
    for (device, outcome) in deliveries {
        if outcome.strip_prefix("rejected:") == Some(RejectReason::NoKey.as_str()) {
            rekey(shared, id, &device).await?;
        }
    }
    Ok(())
}

/// The hub's word about a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubView {
    /// The message's state on the hub.
    pub state: MessageState,
    /// Who holds it. The hub shows this to the recipient's account only.
    pub claimed_by: Option<ClaimedBy>,
    /// Whether a device of the recipient has acknowledged it.
    pub delivered: bool,
}

/// What applying a state changed, beyond the row itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Effects {
    /// The row was changed.
    pub changed: bool,
    /// The session on this device that held the message when its sender
    /// withdrew it. It is to be told to stop (section 7, Cancelling).
    pub cancelled_for: Option<SessionId>,
    /// The message was held by someone and is `waiting` again: the
    /// sessions are told once more (section 7, Lease).
    pub waiting_again: bool,
    /// The message was sent by this device and is still open: a device may
    /// ask for a fresh key for it.
    pub watch_deliveries: bool,
    /// The hub says that this device holds the message, and the store does
    /// not record an accept for that holder. Nothing was recorded, and the
    /// claim is to be given back with [`give_back_unrecorded`] (section 9,
    /// Daemon).
    pub unrecorded_claim: Option<UnrecordedClaim>,
    /// True when [`apply_state`] deferred this message because another task is
    /// actively accepting it outside the lock, so cursors must not advance.
    pub deferred: bool,
}

/// A claim the hub attributes to this device that the store does not record
/// (section 9, Daemon).
///
/// The store records a claim when an accept that a person approved came to
/// its end on this device. A claim without that is one whose accept was cut
/// short, for example because the daemon was killed, or one the hub made up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnrecordedClaim {
    /// The session the hub names as the holder, or none for a claim it says
    /// was made from the terminal.
    pub session: Option<SessionId>,
}

/// What became of the hub's word about a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applied {
    /// This device has no message with that id.
    Unknown,
    /// The message is known, and its row is now as the hub says.
    Known {
        /// The message as it was before.
        before: Box<Message>,
        /// What changed.
        effects: Effects,
    },
}

/// Applies the hub's word about a message to the store, in one transaction.
///
/// - The state and the delivered flag are stored (section 7, Receipts).
/// - A message that is over stays over: nothing the hub says later changes
///   a message whose state here is final (section 7).
/// - A message whose `expires_at` has passed at `now` is `expired`,
///   whatever the hub says (section 7, "Expiry is exact").
/// - A final state deletes the message key (section 6, "Decrypt once"),
///   marks the message closed and leaves nobody holding it, for a sent
///   message too.
/// - The hub's word never makes this device or one of its sessions the
///   holder of a message: only an accept that a person approved on this
///   device does (section 9, Daemon). For a message to this account, the
///   hub's word ends what the store records: nobody holds the message here
///   when it waits, when another device holds it, or when it is over.
/// - When the hub says that this device holds the message, and the store
///   does not record an accept for exactly that holder, nothing at all is
///   recorded, and [`Effects::unrecorded_claim`] names the claim, which the
///   caller gives back. A reply that carries a status is closed by its
///   claim, which cannot be given back: it is closed here like any message
///   that is over, without its content.
/// - A message that is `waiting` again is pending again on this device,
///   also when it had been accepted here: whoever claims it next needs a
///   person's approval again (section 7, "Accepting is approval plus
///   claim"). The same holds when another device holds a message that was
///   accepted here: it has been `waiting` in between.
/// - An approval ends with its claim (section 7): when a message that was
///   accepted here is pending again, its copy in `inbox/` is removed, before
///   the row says so. That is the one thing this function does outside the
///   store. A message that is closed while it is accepted keeps its copy.
///
/// - An approval given where the message was sent counts once (section 7,
///   "Approved where it was sent"): when the hub says that the message is
///   claimed, by whomever, or over, the record this device keeps of that
///   approval is taken away. The hub's word can end that approval, and
///   never makes one.
///
/// A message that was rejected on receipt is left as it is. So is a reply
/// whose claim this device noted before it made it, for as long as the note
/// stands: its key outlives its close, and `accept::settle_closing_claims`
/// decides what becomes of it (section 6, "A reply's key outlives its
/// close").
pub async fn apply_state(
    core: &Core,
    id: &MessageId,
    view: &HubView,
    now: Timestamp,
) -> Result<Applied, StoreError> {
    let mut tx = core.store().begin().await?;
    let Some(before) = tx.message(id).await? else {
        return Ok(Applied::Unknown);
    };
    let mut effects = Effects::default();
    let over = before.hub_state.is_final() || before.phase == Phase::Closed;
    if before.phase == Phase::Rejected || over {
        return Ok(Applied::Known {
            before: Box::new(before),
            effects,
        });
    }
    // Section 6, "A reply's key outlives its close": the hub's word that
    // such a reply is over does not delete its key while this device may
    // have closed it with a claim a person approved here. Similarly leave an
    // active attachment download alone until it commits or rolls back.
    if core.is_accepting(id) || accept::closing_claim(&mut tx, id).await?.is_some() {
        effects.deferred = core.is_accepting(id);
        return Ok(Applied::Known {
            before: Box::new(before),
            effects,
        });
    }

    let state = if !view.state.is_final() && before.expires_at <= now {
        MessageState::Expired
    } else {
        view.state
    };
    effects.watch_deliveries =
        !state.is_final() && before.direction.is_sent() && before.from_device == *core.device_id();

    // Who the hub says holds the message on this device. Its word is acted
    // on only where it agrees with an accept the store records, and where
    // it names nobody here. Before anything is written: a claim the store
    // does not record leaves the row as it is.
    let named = if !state.is_final() && before.direction.is_incoming() {
        holder_on_hub(core.device_id(), state, view.claimed_by.as_ref())
    } else {
        Holder::Nobody
    };
    if let Some(claim) = unrecorded_claim(&named, before.phase, &before.holder) {
        if before.phase != Phase::Accepted {
            // An accept that was cut short after it had written the message
            // can have left a copy. The message is not accepted here, so the
            // copy goes (section 7, "An approval ends with its claim").
            accept::forget_stale_copy(core, id).await;
        }
        // Section 7, "Approved where it was sent": "It counts once." The
        // hub says that the message is claimed, here: by an accept that
        // did not come to its end, or by nothing this device did. Either
        // way, when the claim is given back, accepting the message again
        // needs a person where it arrives.
        if accept::end_senders_approval(&mut tx, id).await? {
            tx.commit().await?;
        }
        effects.unrecorded_claim = Some(claim);
        return Ok(Applied::Known {
            before: Box::new(before),
            effects,
        });
    }

    if state != before.hub_state {
        tx.set_message_hub_state(id, state).await?;
        effects.changed = true;
    }
    if view.delivered && !before.delivered {
        tx.set_message_delivered(id, true).await?;
        effects.changed = true;
    }
    // Section 7, "Approved where it was sent": "It counts once. When the
    // message returns to `waiting`, accepting it again needs a person where
    // it arrives." Whatever the hub says but `waiting`, the message is
    // claimed or over, and the approval is used up.
    let approval_ended =
        state != MessageState::Waiting && accept::end_senders_approval(&mut tx, id).await?;

    let mut holder = before.holder.clone();
    let mut phase = before.phase;
    let mut revoked_lease = false;
    if state.is_final() {
        if state == MessageState::Cancelled {
            if let Holder::Session(session) = &before.holder {
                effects.cancelled_for = Some(session.clone());
            }
            if before.direction == Direction::Own {
                revoked_lease = tx.revoke_approved_thread(&before.thread).await?;
            }
        }
        tx.delete_message_key(id).await?;
        holder = Holder::Nobody;
        phase = Phase::Closed;
    } else if before.direction.is_incoming() {
        // Here the hub names nobody on this device, or the holder the store
        // records already. So a holder is only ever taken away.
        // For `shared: true` own-account messages claimed by another own
        // device, keep this device's accepted local copy until returned to `waiting`.
        if named == Holder::Nobody {
            holder = Holder::Nobody;
            if before.phase == Phase::Accepted
                && (state == MessageState::Waiting
                    || !(before.shared && before.direction == Direction::Own))
            {
                phase = Phase::Pending;
            }
        }
        if state == MessageState::Waiting {
            phase = Phase::Pending;
            effects.waiting_again = before.hub_state != MessageState::Waiting;
            // Section 7, Thread continuation lease: "The lease is revoked
            // immediately when a message in the thread is released". A
            // message of the own account that waits again was given back,
            // or its claim lapsed. Where that happened on another device,
            // this is how this device learns of it: `accept::release`
            // revokes the lease only for a release made here.
            if effects.waiting_again && before.direction == Direction::Own {
                revoked_lease = tx.revoke_approved_thread(&before.thread).await?;
            }
        }
    }
    if before.phase == Phase::Accepted && phase == Phase::Pending {
        // Section 7, "An approval ends with its claim". The copy goes
        // before the row says that the message is pending again.
        accept::forget_copy(core, id).await;
    }
    if holder != before.holder {
        tx.set_message_holder(id, &holder).await?;
        effects.changed = true;
    }
    if phase != before.phase {
        tx.set_message_phase(id, phase).await?;
        effects.changed = true;
    }

    if effects.changed || approval_ended || revoked_lease {
        tx.commit().await?;
    }
    Ok(Applied::Known {
        before: Box::new(before),
        effects,
    })
}

/// Who the hub says holds a message on this device: the device or one of
/// its sessions when the claim names this device, and nobody otherwise.
///
/// This is the hub's word and nothing more. It never makes anyone a holder:
/// see [`unrecorded_claim`].
fn holder_on_hub(own: &DeviceId, state: MessageState, claimed_by: Option<&ClaimedBy>) -> Holder {
    match claimed_by {
        Some(claim) if state == MessageState::Claimed && claim.device == *own => claim
            .session
            .clone()
            .map_or(Holder::Device, Holder::Session),
        _ => Holder::Nobody,
    }
}

/// Decides what the hub's word about the holder of a message means on this
/// device (section 9, Daemon): `named` is who the hub says holds it here,
/// and `phase` and `holder` are what the store records.
///
/// The store records a claim when the message is accepted here, for exactly
/// the holder the hub names. Then, and when the hub names nobody on this
/// device, there is nothing to give back. Every other claim the hub
/// attributes to this device is one no person approved here to its end, and
/// is returned to be given back: a message that is not accepted here, and
/// one that is accepted here for another holder than the hub names.
fn unrecorded_claim(named: &Holder, phase: Phase, holder: &Holder) -> Option<UnrecordedClaim> {
    let recorded = phase == Phase::Accepted && holder == named;
    match named {
        Holder::Nobody => None,
        _ if recorded => None,
        Holder::Device => Some(UnrecordedClaim { session: None }),
        Holder::Session(session) => Some(UnrecordedClaim {
            session: Some(session.clone()),
        }),
    }
}

/// Gives back a claim the hub attributes to this device that the store does
/// not record (section 9, Daemon), with the session the hub names, or none.
/// Nothing is written to the store.
///
/// Call it right after [`apply_state`] has returned the claim, and while the
/// processing lock of the [`Core`] is still held since before the hub was
/// asked: then no accept on this device can have recorded the claim
/// meanwhile.
///
/// `Ok` when the hub took the claim back, and also when it refused for good:
/// the claim is then no longer this device's to give back, and asking again
/// would get the same answer. `Err` when the release did not get through and
/// is to be tried again on the next pass: the hub could not be reached,
/// answered as no hub does or with a `5xx`, said `rate_limited`, or refused
/// this device's proof.
///
/// The log gets a reason code each time, and never the id of the message.
pub async fn give_back_unrecorded(
    core: &Core,
    id: &MessageId,
    claim: &UnrecordedClaim,
) -> Result<(), HubError> {
    match core.hub().release(id, claim.session.as_ref()).await {
        Ok(_) => {
            tracing::warn!(
                reason = "claim_given_back",
                "the hub said that this device holds a message that was not accepted here, and \
                 the claim was given back"
            );
            Ok(())
        }
        Err(error) if is_passing(&error) || error.is_code(codes::UNAUTHORIZED) => {
            tracing::warn!(
                reason = "claim_not_given_back",
                code = hub_code(&error),
                "a claim that was not accepted here could not be given back, trying again"
            );
            Err(error)
        }
        Err(error) => {
            tracing::warn!(
                reason = "claim_release_refused",
                code = hub_code(&error),
                "the hub refused to take back a claim that was not accepted here"
            );
            Ok(())
        }
    }
}

// ----- Expiry -----

/// Sweeps expired messages every [`crate::daemon::Options::sweep_interval`].
pub(crate) async fn sweep_forever(shared: Arc<Shared>) {
    let period = shared.options.sweep_interval;
    let mut tick = tokio::time::interval_at(Instant::now() + period, period);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        sweep(&shared).await;
    }
}

/// Closes what has expired or is over, and brings `state/` up to date. It
/// also looks at the age of this device's pre-keys: a set that is 7 days old
/// is replaced by the task that owns the stream (section 6, "Replacing
/// pre-keys by time").
pub(crate) async fn sweep(shared: &Shared) {
    // Section 6, "A reply's key outlives its close": until its content is
    // in `inbox/`. What is there already needs no hub.
    match accept::finish_saved_closing_claims(&shared.core).await {
        Ok(0) => {}
        Ok(_) => tracing::info!(
            reason = "closing_claim_saved",
            "a reply that was saved before its accept was recorded is recorded as accepted"
        ),
        Err(_) => tracing::warn!(reason = "store_failed", "the noted claims were not read"),
    }
    if close_what_is_over(&shared.core, shared.now())
        .await
        .is_err()
    {
        tracing::warn!(reason = "store_failed", "expired messages were not swept");
    }
    if crate::daemon::named::write_state(&shared.core)
        .await
        .is_err()
    {
        tracing::warn!(reason = "state_failed", "state/named.json was not written");
    }
    shared.refresh_notices().await;
    let max_age = shared.options.prekey_max_age;
    if prekeys::is_due(&shared.core, max_age, Now::system())
        .await
        .unwrap_or(false)
    {
        shared.tell_sync(Command::PreKeys);
    }
}

/// Deletes the key of every message that is over, and closes every message
/// whose `expires_at` has passed at `now`, whatever the hub last said
/// (section 6, "Decrypt once"; section 7, "Expiry is exact"). Returns how
/// many messages were changed.
///
/// A message expires without any word from the hub, so the daemon does
/// this when it starts and from time to time.
///
/// A reply whose claim this device noted before it made it is left as it
/// is: its key outlives its close until the claim is settled (section 6, "A
/// reply's key outlives its close").
///
/// The outbox is left as it is. A queued message that has expired is given
/// up by `send::attempt` at its next try, which first posts once more what
/// was posted before, because the hub may have taken it without this device
/// hearing of it (section 8, "Sender retries").
pub async fn close_what_is_over(core: &Core, now: Timestamp) -> Result<usize, StoreError> {
    // Not in the middle of an engine's work on one of these messages.
    let _exclusive = core.exclusive().await;
    let mut tx = core.store().begin().await?;
    let noted: Vec<MessageId> = accept::closing_claims(&mut tx)
        .await?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let with_a_key = tx.messages_with_a_key_to_delete(now).await?;
    let mut over: Vec<Message> = Vec::new();
    for message in with_a_key {
        if noted.contains(&message.id) || core.is_accepting(&message.id) {
            continue;
        }
        tx.delete_message_key(&message.id).await?;
        over.push(message);
    }
    // A message without a key expires all the same.
    for message in tx.messages_incoming_open().await? {
        let is_new = !over.iter().any(|known| known.id == message.id);
        if message.expires_at <= now
            && is_new
            && !noted.contains(&message.id)
            && !core.is_accepting(&message.id)
        {
            over.push(message);
        }
    }
    for message in &over {
        if matches!(message.phase, Phase::Pending | Phase::Accepted) {
            tx.set_message_phase(&message.id, Phase::Closed).await?;
        }
        if !message.hub_state.is_final() && message.expires_at <= now {
            tx.set_message_hub_state(&message.id, MessageState::Expired)
                .await?;
        }
        if message.holder != Holder::Nobody {
            tx.set_message_holder(&message.id, &Holder::Nobody).await?;
        }
    }
    if !over.is_empty() {
        tx.commit().await?;
    }
    Ok(over.len())
}

// ----- The engines -----
//
// The two functions below are where this module calls into `receive` and
// `send`. Both are called from a batch of work, which runs in a task of its
// own and is not dropped when the stream ends (`run`).

/// Call site 2: a message the hub offers is received with
/// `receive::receive_with`, also when its id is known, because the hub
/// offers a message again after a re-key.
///
/// Before the engine would reject the message for want of a pin, it has the
/// account's pins fetched once more (section 4): another device of the
/// account may have made the contact since this one last fetched them.
///
/// `Ok` means that this message is dealt with, whatever became of it. `Err`
/// means that nothing was decided, and that the caller tries again later.
async fn receive(shared: &Shared, id: &MessageId) -> Result<(), Failure> {
    // Before anything is asked of the hub: an offer of this message that
    // reaches the device from now on is newer than this judging of it.
    let began = shared.link.moment();
    let pins_once_more = contacts::pins_once_more(shared);
    match receiving::receive_with(&shared.core, id, Now::system(), pins_once_more).await {
        Ok(Received::Incoming) => {
            tracing::info!(reason = "message_received", "a message was received");
            received(shared, id).await
        }
        Ok(Received::Mirror) => {
            tracing::info!(
                reason = "message_mirrored",
                "a message another device of this account sent was received"
            );
            Ok(())
        }
        Ok(Received::Known) => Ok(()),
        Ok(Received::Rejected(reason)) => {
            // Never shown, never listed, and the hub was told.
            tracing::warn!(
                reason = "message_rejected",
                code = reason.as_str(),
                "a message failed a check and was rejected"
            );
            shared.link.rejected(id, began);
            Ok(())
        }
        Err(error) => match failure_of(error) {
            Some(failure) => Err(failure),
            None => Ok(()),
        },
    }
}

/// What a failure of an engine means for the round of work: the failure to
/// stop on or to try again after, or `None` when it is final for the one
/// message and the round goes on to the next.
fn failure_of(error: EngineError) -> Option<Failure> {
    match error {
        // Also a hub that says `rate_limited`, or answers with a `5xx`.
        EngineError::HubUnavailable(_) => Some(Failure::Unreachable),
        EngineError::HubRefused(refusal) if refusal.is_code(codes::UNAUTHORIZED) => {
            Some(Failure::Unauthorized)
        }
        // The hub refuses for good, for example because the message is no
        // longer there. Asking again would get the same answer.
        EngineError::HubRefused(refusal) => {
            tracing::warn!(
                reason = "message_refused_by_hub",
                code = hub_code(&refusal),
                "the hub refused a request about a message"
            );
            None
        }
        EngineError::NoSuchMessage => None,
        EngineError::Store(_) => Some(Failure::other("store_failed")),
        EngineError::Io { .. } => Some(Failure::other("io_failed")),
        EngineError::Damaged(_) => Some(Failure::other("damaged")),
    }
}

/// What follows when a message to this account was received and stored: its
/// notice is written, and the sessions are told that it waits.
///
/// The engine has stored the hub's state and whether the message was
/// delivered. A message that arrives already claimed is held by another
/// device of the account, and nobody holds it here. The hub is asked once
/// more for such a one: a claim it attributes to this device, which has not
/// accepted the message, is given back (section 9, Daemon).
async fn received(shared: &Shared, id: &MessageId) -> Result<(), Failure> {
    let row = async |shared: &Shared| -> Result<Option<Message>, StoreError> {
        let mut tx = shared.core.store().begin().await?;
        tx.message(id).await
    };
    let Some(mut message) = row(shared).await? else {
        return Ok(());
    };
    if message.hub_state == MessageState::Claimed {
        look_again(shared, id).await?;
        match row(shared).await? {
            Some(now) => message = now,
            None => return Ok(()),
        }
    }
    shared.refresh_notices().await;
    shared.notify_event(&message.id, &message.thread);
    let waits = message.direction.is_incoming()
        && message.phase == Phase::Pending
        && message.hub_state == MessageState::Waiting
        && message.expires_at > shared.now();
    if waits {
        shared.sessions.announce(&message, shared.core.device_id());
    }
    Ok(())
}

/// Asks the hub how one message stands, and applies the answer, under the
/// processing lock: see the module's documentation. A claim the store does
/// not record is given back, and a release that does not get through is the
/// failure of this call.
async fn look_again(shared: &Shared, id: &MessageId) -> Result<(), Failure> {
    let core = &shared.core;
    let _exclusive = core.exclusive().await;
    let detail = core.hub().message(id).await?;
    let view = HubView {
        state: detail.state,
        claimed_by: detail.claimed_by,
        delivered: detail.delivered,
    };
    if let Applied::Known { effects, .. } = apply_state(core, id, &view, shared.now()).await?
        && let Some(claim) = &effects.unrecorded_claim
    {
        give_back_unrecorded(core, id, claim).await?;
    }
    Ok(())
}

/// Call site 2, for a device that answered `no_key`: it is sent a fresh
/// key with `send::rekey`, which counts the keys and keeps to the limit of
/// three.
async fn rekey(shared: &Shared, id: &MessageId, device: &DeviceId) -> Result<(), Failure> {
    match send::rekey(&shared.core, id, device, Now::system()).await {
        Ok(Rekeyed::Sent) => {
            tracing::info!(reason = "rekeyed", "a device was sent a fresh key");
            Ok(())
        }
        // Nothing was sent, and calling again would send nothing either. The
        // reason is one of the engine's words or an error code of the hub.
        Ok(Rekeyed::Refused { reason }) => {
            tracing::info!(
                reason = "rekey_refused",
                code = reason.as_str(),
                "a device was not sent a fresh key"
            );
            Ok(())
        }
        Err(error) => match failure_of(error) {
            Some(failure) => Err(failure),
            None => Ok(()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u64) -> MessageId {
        MessageId::generate(n)
    }

    #[test]
    fn a_wait_doubles_from_the_shortest_to_the_longest_and_starts_again_when_reset() {
        let (min, max) = (Duration::from_secs(1), Duration::from_secs(300));
        let mut backoff = Backoff::new(min, max);
        // Each wait is between half of its step and all of it.
        let steps = [1u64, 2, 4, 8, 16, 32, 64, 128, 256, 300, 300, 300];
        for step in steps {
            let wait = backoff.next();
            let step = Duration::from_secs(step);
            assert!(wait <= step, "{wait:?} for {step:?}");
            assert!(wait > step / 2, "{wait:?} for {step:?}");
        }
        backoff.reset();
        assert!(backoff.next() <= min);
        assert!(backoff.next() > min);
    }

    #[test]
    fn jitter_takes_up_to_half_of_a_wait_and_never_more() {
        let wait = Duration::from_secs(8);
        assert_eq!(jittered(wait, [0; 8]), wait);
        let most = jittered(wait, (4_000_000_000u64 - 1).to_le_bytes());
        assert_eq!(most, Duration::from_nanos(4_000_000_001));
        // The random number wraps around the half.
        assert_eq!(jittered(wait, 4_000_000_000u64.to_le_bytes()), wait);
        for random in [[0xff; 8], [0x80; 8], [1, 2, 3, 4, 5, 6, 7, 8]] {
            let jittered = jittered(wait, random);
            assert!(jittered <= wait && jittered > wait / 2, "{jittered:?}");
        }
        // No wait at all stays none.
        assert_eq!(jittered(Duration::ZERO, [0xff; 8]), Duration::ZERO);
    }

    #[test]
    fn a_longest_wait_below_the_shortest_is_the_shortest() {
        let mut backoff = Backoff::new(Duration::from_secs(4), Duration::from_secs(1));
        for _ in 0..4 {
            let wait = backoff.next();
            assert!(wait <= Duration::from_secs(4) && wait > Duration::from_secs(2));
        }
    }

    #[test]
    fn events_are_gathered_and_the_same_one_twice_is_one() {
        let mut pending = Pending::default();
        assert!(pending.is_empty());

        let (first, second) = (id(1), id(2));
        pending.note(Event::MessageNew { id: first.clone() }, 10);
        pending.note(Event::MessageNew { id: first.clone() }, 11);
        pending.note(Event::MessageNew { id: second.clone() }, 12);
        pending.note(Event::MessageState { id: first.clone() }, 13);
        pending.note(Event::MessageState { id: id(3) }, 14);
        let alice = Handle::parse("alice").unwrap();
        pending.note(
            Event::DevicesChanged {
                handle: alice.clone(),
            },
            15,
        );
        pending.note(
            Event::DevicesChanged {
                handle: alice.clone(),
            },
            16,
        );

        assert!(!pending.is_empty());
        assert_eq!(pending.new.len(), 2);
        assert!(pending.changed);
        assert!(!pending.invites);
        assert_eq!(pending.devices.len(), 1);
        assert!(!pending.catch_up);

        let taken = std::mem::take(&mut pending);
        assert!(pending.is_empty());
        // An offer that came twice is kept with the moment of the later one.
        assert_eq!(taken.new.get(&first), Some(&11));
        assert_eq!(taken.new.get(&second), Some(&12));
    }

    #[test]
    fn more_events_than_can_be_gathered_become_one_round_of_catching_up() {
        let mut pending = Pending::default();
        let ids: Vec<MessageId> = (0..MAX_GATHERED as u64).map(id).collect();
        for (moment, id) in ids.iter().enumerate() {
            pending.note(Event::MessageNew { id: id.clone() }, moment as u64);
        }
        assert!(!pending.catch_up);
        // One that is gathered already is offered again: nothing overflows.
        pending.note(Event::MessageNew { id: ids[0].clone() }, u64::MAX - 1);
        assert!(!pending.catch_up);
        assert_eq!(pending.new.get(&ids[0]), Some(&(u64::MAX - 1)));
        pending.note(Event::MessageNew { id: id(u64::MAX) }, u64::MAX);
        assert!(pending.catch_up);
        assert_eq!(pending.new.len(), MAX_GATHERED);
    }

    /// Section 9, Daemon: only an accept that a person approved on this
    /// device makes it or one of its sessions a holder. So a claim the hub
    /// attributes to this device stands only when the store records an
    /// accept for exactly that holder, and every other one is given back.
    #[test]
    fn req_05_a_claim_the_hub_names_counts_only_when_the_store_records_its_accept() {
        let session = SessionId::parse("ses_7k2m9q4x1c8p").unwrap();
        let other = SessionId::parse("ses_a1b2c3d4e5f6").unwrap();
        let by = |session: &SessionId| Holder::Session(session.clone());
        let give_back = |session: Option<&SessionId>| {
            Some(UnrecordedClaim {
                session: session.cloned(),
            })
        };

        // The hub names nobody on this device: there is nothing to give
        // back, whatever the store records.
        for phase in [
            Phase::Pending,
            Phase::Accepted,
            Phase::Closed,
            Phase::Rejected,
        ] {
            for holder in [Holder::Nobody, Holder::Device, by(&session)] {
                assert_eq!(unrecorded_claim(&Holder::Nobody, phase, &holder), None);
            }
        }

        // The store records the accept the hub names: the claim stands.
        assert_eq!(
            unrecorded_claim(&Holder::Device, Phase::Accepted, &Holder::Device),
            None
        );
        assert_eq!(
            unrecorded_claim(&by(&session), Phase::Accepted, &by(&session)),
            None
        );

        // The message was not accepted here: whoever the store names, the
        // claim is given back, with the session the hub names.
        for phase in [Phase::Pending, Phase::Closed, Phase::Rejected] {
            for holder in [Holder::Nobody, Holder::Device, by(&session)] {
                assert_eq!(
                    unrecorded_claim(&Holder::Device, phase, &holder),
                    give_back(None),
                    "{phase:?} {holder:?}"
                );
                assert_eq!(
                    unrecorded_claim(&by(&session), phase, &holder),
                    give_back(Some(&session)),
                    "{phase:?} {holder:?}"
                );
            }
        }

        // It was accepted here, and for another holder than the hub names.
        assert_eq!(
            unrecorded_claim(&by(&session), Phase::Accepted, &Holder::Device),
            give_back(Some(&session))
        );
        assert_eq!(
            unrecorded_claim(&Holder::Device, Phase::Accepted, &by(&session)),
            give_back(None)
        );
        assert_eq!(
            unrecorded_claim(&by(&other), Phase::Accepted, &by(&session)),
            give_back(Some(&other))
        );
        assert_eq!(
            unrecorded_claim(&Holder::Device, Phase::Accepted, &Holder::Nobody),
            give_back(None)
        );
    }

    #[test]
    fn the_hub_names_a_holder_on_this_device_only_with_a_claim_of_this_device() {
        let own = DeviceId::parse("dev_7k2m9q4x1c8p").unwrap();
        let other = DeviceId::parse("dev_a1b2c3d4e5f6").unwrap();
        let session = SessionId::parse("ses_7k2m9q4x1c8p").unwrap();
        let claim = |device: &DeviceId, session: Option<&SessionId>| ClaimedBy {
            device: device.clone(),
            session: session.cloned(),
        };

        assert_eq!(
            holder_on_hub(
                &own,
                MessageState::Claimed,
                Some(&claim(&own, Some(&session)))
            ),
            Holder::Session(session.clone())
        );
        // A claim made from the terminal is held by the device.
        assert_eq!(
            holder_on_hub(&own, MessageState::Claimed, Some(&claim(&own, None))),
            Holder::Device
        );
        // A claim of another device, and no claim at all.
        assert_eq!(
            holder_on_hub(
                &own,
                MessageState::Claimed,
                Some(&claim(&other, Some(&session)))
            ),
            Holder::Nobody
        );
        assert_eq!(
            holder_on_hub(&own, MessageState::Claimed, None),
            Holder::Nobody
        );
        // Nobody holds a message that waits, whatever else the hub says.
        assert_eq!(
            holder_on_hub(
                &own,
                MessageState::Waiting,
                Some(&claim(&own, Some(&session)))
            ),
            Holder::Nobody
        );
    }

    #[test]
    fn a_refused_proof_means_a_removed_device_only_when_the_clock_is_right() {
        // Well inside the 120 seconds the hub allows: the clock is not why.
        for skew in [0, 1, -1, 60, -60, 110, -110] {
            assert!(clock_is_right(skew), "{skew}");
        }
        // At the edge of what the hub allows, and beyond: it may be the
        // clock, so the device is not taken for removed.
        for skew in [111, -111, 120, -120, 121, 3600, -86_400, i64::MAX, i64::MIN] {
            assert!(!clock_is_right(skew), "{skew}");
        }
    }

    #[test]
    fn a_message_that_was_just_rejected_is_passed_over_once_and_then_looked_at_anew() {
        let link = Link::default();
        let (rejected, other) = (id(1), id(2));
        assert!(!link.passes_over(&rejected), "nothing was rejected yet");

        link.rejected(&rejected, link.moment());
        // Rejected twice before it came up: still one time.
        link.rejected(&rejected, link.moment());
        assert!(!link.passes_over(&other));
        assert!(link.passes_over(&rejected), "the one time after its report");
        assert!(!link.passes_over(&rejected), "then it is looked at anew");

        // Rejected again, it is passed over once again.
        link.rejected(&rejected, link.moment());
        assert!(link.passes_over(&rejected));
        assert!(!link.passes_over(&rejected));
    }

    /// The hub offers what it holds for a device when a stream opens, and
    /// the listing of the same catch-up names the same messages. An offer
    /// that reached the device before it judged a message, and rejected it,
    /// is not followed: the device would judge, log and report the message a
    /// second time. An offer that comes afterwards is the hub offering the
    /// message again, after a fresh key (section 6, "Broken sessions"), and
    /// is followed.
    #[test]
    fn an_offer_from_before_a_message_was_judged_is_not_followed_and_a_later_one_is() {
        let link = Link::default();
        let (message, other) = (id(1), id(2));
        // The stream opens, and the hub offers the message.
        let offered = link.moment();
        // Nothing was rejected yet: every offer is followed.
        assert!(!link.was_offered_before_it_was_rejected(&message, offered));

        // The listing has the device judge the message, and it rejects it.
        let began = link.moment();
        link.rejected(&message, began);
        assert!(link.was_offered_before_it_was_rejected(&message, offered));
        // Asking does not use up what is kept for the listing.
        assert!(link.was_offered_before_it_was_rejected(&message, offered));
        assert!(!link.was_offered_before_it_was_rejected(&other, offered));
        assert!(link.passes_over(&message), "the one time in the listing");
        // Once it was passed over in the listing, nothing is kept of it.
        assert!(!link.was_offered_before_it_was_rejected(&message, offered));

        // Rejected again. The sender sends a fresh key, and the hub offers
        // the message again: that offer came after the judging, and is
        // followed.
        let began = link.moment();
        link.rejected(&message, began);
        let offered_again = link.moment();
        assert!(!link.was_offered_before_it_was_rejected(&message, offered_again));
        // So is an offer that came while the message was being judged: it
        // may be the one with the fresh key.
        let began = link.moment();
        let meanwhile = link.moment();
        link.rejected(&other, began);
        assert!(!link.was_offered_before_it_was_rejected(&other, meanwhile));
        // Every moment is later than the one before.
        assert!(link.moment() < link.moment());
    }

    #[test]
    fn only_so_many_rejected_messages_are_kept_and_the_oldest_is_forgotten_first() {
        let link = Link::default();
        // One more than is kept.
        let ids: Vec<MessageId> = (0..=MAX_GATHERED as u64).map(id).collect();
        for id in &ids {
            link.rejected(id, link.moment());
        }
        {
            let kept = link.just_rejected.lock().unwrap();
            assert_eq!(kept.began.len(), MAX_GATHERED);
            assert_eq!(kept.oldest_first.len(), MAX_GATHERED);
        }
        assert!(!link.passes_over(&ids[0]), "the oldest was forgotten");
        assert!(link.passes_over(&ids[1]));
        assert!(link.passes_over(&ids[MAX_GATHERED]));
        // What was passed over makes room again.
        link.rejected(&id(u64::MAX), link.moment());
        let kept = link.just_rejected.lock().unwrap();
        assert_eq!(kept.began.len(), MAX_GATHERED - 1);
        assert_eq!(kept.oldest_first.len(), MAX_GATHERED - 1);
    }

    #[test]
    fn a_failure_of_an_engine_stops_the_round_or_is_final_for_the_one_message() {
        let api = |status: u16, code: &str| HubError::Api {
            method: "GET",
            path: "/v1/messages/msg_x".to_owned(),
            status,
            code: code.to_owned(),
            message: "text from the hub".to_owned(),
        };
        // The hub cannot be reached, or asks to wait: try again later.
        assert!(matches!(
            failure_of(EngineError::HubUnavailable(api(429, "rate_limited"))),
            Some(Failure::Unreachable)
        ));
        // The hub does not accept this device: the device may be revoked.
        assert!(matches!(
            failure_of(EngineError::HubRefused(api(401, "unauthorized"))),
            Some(Failure::Unauthorized)
        ));
        // The hub refuses for good: final for this message, on to the next.
        assert!(failure_of(EngineError::HubRefused(api(404, "not_found"))).is_none());
        assert!(failure_of(EngineError::NoSuchMessage).is_none());
        // Something on this device: nothing was decided, try again later.
        let damaged = failure_of(EngineError::Damaged("half way")).unwrap();
        assert_eq!(damaged.code(), "damaged");
    }

    #[test]
    fn a_failure_keeps_the_hubs_code_and_never_its_text() {
        let unreachable = HubError::Unreachable {
            method: "GET",
            path: "/v1/contacts".to_owned(),
            reason: "refused".to_owned(),
        };
        assert!(matches!(Failure::from(unreachable), Failure::Unreachable));
        let api = |code: &str| HubError::Api {
            method: "GET",
            path: "/v1/contacts".to_owned(),
            status: 401,
            code: code.to_owned(),
            message: "text from the hub".to_owned(),
        };
        assert!(matches!(
            Failure::from(api("unauthorized")),
            Failure::Unauthorized
        ));
        let other = Failure::from(api("rate_limited"));
        assert_eq!(other.code(), "rate_limited");
        assert!(matches!(other, Failure::Other(_)));
        assert_eq!(
            Failure::from(ListError::RolledBack { seen: 2, got: 1 }).code(),
            "list_rolled_back"
        );
        assert!(matches!(
            Failure::from(ListError::Hub(api("unauthorized"))),
            Failure::Unauthorized
        ));
        assert_eq!(Failure::Revoked.code(), "device_revoked");
    }
}
