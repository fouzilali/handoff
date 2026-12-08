//! The sessions of the connected chats (section 14, Sessions).
//!
//! Each connected chat is one session of the web device, for as long as its
//! grant lives. Its id is kept with the grant, and its label is the device's
//! name, `/`, and the client's name as it registered. The label is what a
//! sender names as `session`, and what a message of the chat carries in
//! `from_session` (section 7, Targets): the daemon holds a chat to a target
//! as it holds any session, and the front decides nothing of that.
//!
//! The session is announced to the hub while the chat has called a tool in
//! the last 10 minutes. So the front keeps a connection to the daemon for a
//! chat from its first tool call until 10 minutes after its last one: the
//! daemon reports a session to the hub for as long as its connection is
//! open, and says `bye` when it closes. A chat that was disconnected loses
//! its connection at the next look.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use handoff_core::ids::SessionId;
use tokio::time::Instant;

use crate::mcp::link::Link;
use crate::web::State;
use crate::web::db::Caller;

/// How often what has run out is removed from `web.db`.
const PRUNE_EVERY: Duration = Duration::from_secs(60);

/// The session of one chat that called a tool lately.
struct Open {
    session: SessionId,
    link: Arc<Link>,
    last_call: Instant,
}

/// The sessions of the chats that called a tool lately, by the id of the
/// chat's client.
pub(crate) struct Chats {
    open: Mutex<HashMap<String, Open>>,
    announced_for: Duration,
}

impl Chats {
    pub(crate) fn new(announced_for: Duration) -> Self {
        Self {
            open: Mutex::new(HashMap::new()),
            announced_for,
        }
    }

    /// The session of the chat that calls a tool now, opened when it is
    /// not. The call counts as the chat's last one.
    pub(crate) fn calling(&self, state: &State, caller: &Caller) -> Arc<Link> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if let Some(chat) = open.get_mut(&caller.client)
            && chat.session == caller.session
        {
            chat.last_call = now;
            return chat.link.clone();
        }
        let link = Arc::new(Link::for_chat(
            Ok(state.home.clone()),
            state.launch.clone(),
            caller.session.clone(),
            &caller.name,
        ));
        open.insert(
            caller.client.clone(),
            Open {
                session: caller.session.clone(),
                link: link.clone(),
                last_call: now,
            },
        );
        link
    }

    /// How many chats have a session open.
    pub(crate) fn len(&self) -> usize {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// The chats whose last tool call is longer ago than the session stays
    /// announced, and every chat with a session open.
    fn idle_and_all(&self) -> (Vec<String>, Vec<(String, SessionId)>) {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        let idle = open
            .iter()
            .filter(|(_, chat)| now.duration_since(chat.last_call) >= self.announced_for)
            .map(|(id, _)| id.clone())
            .collect();
        let all = open
            .iter()
            .map(|(id, chat)| (id.clone(), chat.session.clone()))
            .collect();
        (idle, all)
    }

    /// Closes the session of a chat: its connection to the daemon ends when
    /// the call that still uses it, if any, is answered.
    fn close(&self, id: &str) {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }

    /// Closes every session.
    pub(crate) fn clear(&self) {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

/// Closes the sessions of chats that called no tool for 10 minutes, and of
/// chats that are connected no more.
async fn look(state: &State) {
    let (idle, all) = state.chats.idle_and_all();
    for id in &idle {
        state.chats.close(id);
    }
    for (id, session) in all {
        if idle.contains(&id) {
            continue;
        }
        // Ended by `handoff web disconnect`, or connected anew.
        if let Ok(now_has) = state.db.session_of(&id).await
            && now_has.as_deref() != Some(session.as_str())
        {
            state.chats.close(&id);
        }
    }
}

/// Runs for as long as the front does: looks at the sessions, and removes
/// from `web.db` what has run out.
pub(crate) async fn keep(state: Arc<State>) {
    let every =
        (state.chats.announced_for / 4).clamp(Duration::from_millis(20), Duration::from_secs(15));
    let mut pruned = Instant::now();
    loop {
        tokio::time::sleep(every).await;
        look(&state).await;
        if pruned.elapsed() >= PRUNE_EVERY {
            pruned = Instant::now();
            if state.db.prune(state.now()).await.is_err() {
                tracing::warn!(target: "handoff_cli::web", "web.db could not be tidied");
            }
        }
    }
}
