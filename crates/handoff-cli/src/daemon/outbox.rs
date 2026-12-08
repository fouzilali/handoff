//! The outbox worker (section 8, "Sender retries").
//!
//! A message the hub has not accepted yet stays in the outbox of the store,
//! with the time of its next try. One task works through it ([`run`]): it
//! tries each message whose time has come, with `send::attempt`, and sleeps
//! until the next one is due or until it is woken.
//!
//! It is woken for two things:
//!
//! - A message was queued ([`Outbox::wake`]): it is tried at once.
//! - The stream to the hub is open again ([`Outbox::hub_is_back`]): every
//!   queued message is tried now, whenever its next try was to be. A hub
//!   that was away for an hour has pushed the next try of each message five
//!   minutes out, and there is no reason to wait for that once it is back.
//!   Only a message the hub itself asked to wait for (`rate_limited`) keeps
//!   its time.
//!
//! The engine owns the outbox of the store: `send::attempt` writes what
//! became of a try, sets the time of the next one, and gives a message up
//! when the hub refuses it or it has expired. This module only decides when
//! to call it. It never drops a try half way and sets it no time limit.
//!
//! Whoever waits to hear what became of a message, as `send` does for its
//! answer, waits on [`Outbox::tried`] and then asks the store.
//!
//! The daemon does not exit while the outbox holds a message it is still
//! trying to send (section 9, Daemon): [`is_empty`] is what its idle check
//! asks. A message that was given up does not keep it.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use handoff_core::api::MessageState;
use handoff_core::ids::MessageId;
use tokio::sync::Notify;
use tokio::sync::futures::Notified;
use tokio::time::Instant;

use crate::daemon::Shared;
use crate::daemon::core::Core;
use crate::daemon::send::{self, Attempt, Now};
use crate::daemon::sync::Backoff;
use crate::hub::codes;
use crate::store::{Direction, Phase, StoreError};

/// Wakes the worker, and those who wait for it.
#[derive(Default)]
pub(crate) struct Outbox {
    /// Wakes the worker.
    look: Notify,
    /// Set when the stream to the hub came back.
    hub_is_back: AtomicBool,
    /// Wakes whoever waits to hear what became of a message.
    tried: Notify,
}

impl Outbox {
    /// Has the worker look at the outbox now: a message was queued.
    pub(crate) fn wake(&self) {
        self.look.notify_one();
    }

    /// Has the worker try every queued message now: the hub can be reached
    /// again.
    pub(crate) fn hub_is_back(&self) {
        self.hub_is_back.store(true, Ordering::Release);
        self.look.notify_one();
    }

    /// Completes after the next try of any message has ended. Make it,
    /// `enable` it, look at the store, and only then wait on it: a try that
    /// ends in between is then not missed.
    pub(crate) fn tried(&self) -> Notified<'_> {
        self.tried.notified()
    }
}

/// True when no message is waiting to be sent. A store that cannot be read
/// counts as empty: the daemon is then not kept alive for it.
pub(crate) async fn is_empty(core: &Core) -> bool {
    send::queued(core)
        .await
        .map_or(true, |queued| queued.is_empty())
}

/// Works through the outbox for as long as the daemon runs.
pub(crate) async fn run(shared: Arc<Shared>) {
    let core = &shared.core;
    let pause = shared.options.backoff_min;
    // A message whose try ended in a failure on this device is still due in
    // the store. This says when it is tried again.
    let mut failed: BTreeMap<MessageId, (Backoff, Instant)> = BTreeMap::new();
    loop {
        // A device that left its account sends nothing more (section 4),
        // and nothing wakes it for that again.
        if shared.link.is_revoked() {
            return std::future::pending().await;
        }
        let everything = shared.outbox.hub_is_back.swap(false, Ordering::AcqRel);
        let to_try = if everything {
            queued_and_not_told_to_wait(core).await
        } else {
            send::due(core, Now::system()).await.map_err(|_| ())
        };
        let to_try = to_try.unwrap_or_else(|()| {
            tracing::warn!(reason = "store_failed", "the outbox could not be read");
            Vec::new()
        });
        for id in &to_try {
            if shared.link.is_revoked() {
                break;
            }
            if failed
                .get(id)
                .is_some_and(|(_, not_before)| Instant::now() < *not_before)
            {
                continue;
            }
            if attempt(&shared, id).await {
                failed.remove(id);
            } else {
                let (backoff, not_before) = failed.entry(id.clone()).or_insert_with(|| {
                    let waits = Backoff::new(pause, shared.options.backoff_max);
                    (waits, Instant::now())
                });
                *not_before = Instant::now() + backoff.next();
            }
        }

        // Until the next try is due. A message that is still due after the
        // pass above is one whose try failed on this device: it is looked at
        // again after a pause, and not at once.
        let now = Now::system().unix_millis();
        let wait = match send::next_due(core).await {
            Ok(Some(at)) if at > now => Some(Duration::from_millis(at - now)),
            Ok(Some(_)) | Err(_) => Some(pause),
            Ok(None) => None,
        };
        tokio::select! {
            () = shared.outbox.look.notified() => {}
            () = sleep(wait) => {}
        }
    }
}

/// Sleeps for `wait`, or for ever when nothing is queued.
async fn sleep(wait: Option<Duration>) {
    match wait {
        Some(wait) => tokio::time::sleep(wait).await,
        None => std::future::pending::<()>().await,
    }
}

/// Every queued message, except those the hub itself asked to wait for: a
/// message whose last try was answered `rate_limited` keeps its time.
async fn queued_and_not_told_to_wait(core: &Core) -> Result<Vec<MessageId>, ()> {
    let queued = send::queued(core).await.map_err(|_| ())?;
    let mut tx = core.store().begin().await.map_err(|_| ())?;
    let mut to_try = Vec::with_capacity(queued.len());
    for id in queued {
        let entry = tx.outbox_entry(&id).await.map_err(|_| ())?;
        let told_to_wait = entry
            .as_ref()
            .and_then(|entry| entry.last_error.as_deref())
            .is_some_and(|code| code == codes::RATE_LIMITED);
        if !told_to_wait {
            to_try.push(id);
        }
    }
    Ok(to_try)
}

/// Call site 3: one try at sending a queued message, with `send::attempt`,
/// which also sets the time of the next try. Returns false when the try
/// failed on this device, so that nothing was decided.
///
/// The try is awaited here to its end. This task ends only with the daemon.
async fn attempt(shared: &Shared, id: &MessageId) -> bool {
    let outcome = send::attempt(&shared.core, id, Now::system()).await;
    let decided = match outcome {
        Ok(Attempt::Sent) => {
            tracing::info!(reason = "message_sent", "the hub took a message");
            sent(shared, id).await;
            true
        }
        Ok(Attempt::Later { .. }) => {
            let code = why(shared, id).await;
            tracing::warn!(
                reason = "send_later",
                code = code.as_str(),
                "a message stays queued, trying again"
            );
            true
        }
        Ok(Attempt::Failed) => {
            let code = why(shared, id).await;
            tracing::warn!(
                reason = "send_failed",
                code = code.as_str(),
                "a message was given up and is not sent"
            );
            true
        }
        Err(error) => {
            tracing::warn!(
                reason = "send_error",
                code = error_code(&error),
                "a try at sending a message failed on this device"
            );
            false
        }
    };
    shared.outbox.tried.notify_waiters();
    decided
}

/// The reason code the engine left in the outbox entry of a message after a
/// try. It is one of the engine's own words or an error code of the hub,
/// which the client of the hub takes only as a short word of `a-z`, `0-9`
/// and `_`: nothing of the message.
async fn why(shared: &Shared, id: &MessageId) -> String {
    let entry = async {
        let mut tx = shared.core.store().begin().await?;
        tx.outbox_entry(id).await
    };
    let entry: Result<_, StoreError> = entry.await;
    entry
        .ok()
        .flatten()
        .and_then(|entry| entry.last_error)
        .unwrap_or_else(|| "unknown".to_owned())
}

/// The reason code of a failure of the engine on this device.
fn error_code(error: &send::EngineError) -> &'static str {
    use send::EngineError;
    match error {
        EngineError::HubUnavailable(_) => "hub_unreachable",
        EngineError::HubRefused(_) => "hub_refused",
        EngineError::NoSuchMessage => "no_such_message",
        EngineError::Store(_) => "store_failed",
        EngineError::Io { .. } => "io_failed",
        EngineError::Damaged(_) => "damaged",
    }
}

/// What follows when the hub has taken a message: one this device sent to
/// its own account waits from now on, so its notice is written and every
/// session but the one that sent it is told (section 7, "Own sessions").
async fn sent(shared: &Shared, id: &MessageId) {
    let message = async {
        let mut tx = shared.core.store().begin().await?;
        tx.message(id).await
    };
    let message: Result<_, StoreError> = message.await;
    let Ok(Some(message)) = message else {
        return;
    };
    if message.direction != Direction::Own {
        shared.notify_event(&message.id, &message.thread);
        return;
    }
    shared.refresh_notices().await;
    shared.notify_event(&message.id, &message.thread);
    let waits = message.hub_state == MessageState::Waiting
        && message.phase == Phase::Pending
        && message.expires_at > shared.now();
    if waits {
        shared.sessions.announce(&message, shared.core.device_id());
    }
}
