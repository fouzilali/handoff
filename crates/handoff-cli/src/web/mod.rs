//! `handoff web`: the HTTP front of the web device (section 14).
//!
//! A chat in a browser cannot start a program on the person's machine. It
//! reaches handoff through a device of the person's account that serves the
//! tools over HTTP. This module is that front. Like `handoff mcp` it is a
//! thin client of the daemon: it holds no key and no message.
//!
//! - `config` reads the five variables of section 14, Operation.
//! - `db` is `web.db`, and `secrets` is how a token, a code and a cookie are
//!   made and known again: only their SHA-256 is kept.
//! - `owner` signs the owner in with a one-time code, and `pages` is the
//!   HTML of the few pages there are.
//! - `oauth` connects a chat as an OAuth 2.1 client.
//! - `chat` serves the tools on `/mcp` to a chat with a valid token, with
//!   the server of [`crate::mcp`], and `sessions` keeps each chat's session
//!   on the device.
//! - [`approve`] is where a message is approved on the web: the device's
//!   page, and the card's token.
//! - `send` is where a message a chat wants approved where it is sent is
//!   kept unsent, and where its owner approves it: on a page, or in the
//!   card.
//!
//! # The routes
//!
//! | Route | What it is |
//! | --- | --- |
//! | `/mcp` | The tools, over Streamable HTTP, for a request with a valid token |
//! | `GET /.well-known/oauth-protected-resource` | RFC 9728 |
//! | `GET /.well-known/oauth-authorization-server` | RFC 8414 |
//! | `POST /oauth/register` | RFC 7591 |
//! | `GET`, `POST /oauth/authorize` | Sign-in, then Connect or Cancel |
//! | `POST /oauth/token` | A code or a refresh token for new tokens |
//! | `POST /signin` | The owner's one-time code |
//! | `GET`, `POST /approve/{id}` | The approval page |
//! | `GET`, `POST /send/{id}` | The page for a message a chat wants to send as approved |
//!
//! # What every answer carries
//!
//! Every page sends the two headers of section 14 that keep it out of a
//! frame, and every answer says that it is not to be stored.
//!
//! # What is logged
//!
//! One line for each request: the method, the route's template, the status
//! and a reason code. Never a path as sent, a query, a header or a body, so
//! never a token, a code, a cookie or a subject (section 14, Operation).
//! Only events of this module's own code are written: what the libraries
//! under it would log goes nowhere.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, MatchedPath, Request};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, HeaderName, HeaderValue, X_CONTENT_TYPE_OPTIONS,
    X_FRAME_OPTIONS,
};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use handoff_core::ids::Address;
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::client::Launch;
use crate::config::Config;
use crate::paths::Home;

pub mod approve;
mod card;
mod chat;
pub mod config;
pub mod db;
mod oauth;
mod owner;
mod pages;
pub mod secrets;
mod send;
mod sessions;

pub use config::{ConfigError, WebConfig, WebUrl};
pub use db::Db;

/// Section 14, "Signing in as the owner": what every page sends, so that no
/// chat and no card can put a page in a frame.
pub const CONTENT_SECURITY_POLICY_VALUE: &str =
    "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'";

/// Section 14, "Signing in as the owner": the second header every page
/// sends.
pub const X_FRAME_OPTIONS_VALUE: &str = "DENY";

/// Section 14, Sessions: a chat's session is announced to the hub while the
/// chat has called a tool in the last 10 minutes.
pub const ANNOUNCED_FOR: Duration = Duration::from_secs(10 * 60);

/// The most bytes of a request to a page or to an OAuth endpoint. `/mcp`
/// has the limit of the library that serves it.
const BODY_LIMIT_BYTES: usize = 64 * 1024;

/// The time, in seconds since 1970. A test gives a clock it can move.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// How a front is run.
#[derive(Clone)]
pub struct Options {
    /// The handoff folder of the web device. It is signed in.
    pub home: Home,
    /// The configuration of section 14, Operation.
    pub config: WebConfig,
    /// What is started when no daemon answers for the folder. `None` is
    /// this program, which is what `handoff web` uses.
    pub launch: Option<Launch>,
    /// The clock. `None` is the system's.
    pub clock: Option<Clock>,
    /// How long after its last tool call a chat's session stays announced:
    /// 10 minutes (section 14, Sessions).
    pub announced_for: Duration,
}

impl Options {
    /// What `handoff web` runs with: the timings of the specification.
    pub fn new(home: Home, config: WebConfig) -> Self {
        Self {
            home,
            config,
            launch: None,
            clock: None,
            announced_for: ANNOUNCED_FOR,
        }
    }
}

/// Why a front could not be started.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// The folder is not signed in, or its configuration cannot be read.
    #[error("{0}")]
    Folder(String),
    /// `web.db` cannot be used.
    #[error(transparent)]
    Db(#[from] db::DbError),
}

/// What the handlers share.
pub(crate) struct State {
    pub(crate) home: Home,
    pub(crate) config: WebConfig,
    pub(crate) db: Db,
    pub(crate) launch: Option<Launch>,
    clock: Clock,
    /// The address of the account this device belongs to.
    pub(crate) address: Address,
    /// The sessions of the chats that called a tool lately.
    pub(crate) chats: sessions::Chats,
    /// The messages chats want approved where they are sent, kept unsent
    /// until the owner has answered (section 14). In memory only.
    pub(crate) sends: send::Kept,
}

impl State {
    /// The time now, in seconds since 1970.
    pub(crate) fn now(&self) -> i64 {
        (self.clock)()
    }

    /// The address chats use, as shared text.
    pub(crate) fn url(&self) -> Arc<str> {
        Arc::from(self.config.url.as_str())
    }
}

/// A reason code for the log line of a request, carried by its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reason(pub(crate) &'static str);

/// A front that is ready to serve.
#[derive(Clone)]
pub struct Front {
    state: Arc<State>,
    /// Turns true when the front stops.
    stopping: watch::Sender<bool>,
}

impl Front {
    /// Opens `web.db` and reads who the device is. Nothing listens yet.
    pub async fn open(options: Options) -> Result<Self, StartError> {
        let signed_in = Config::load(&options.home)
            .map_err(|error| StartError::Folder(error.to_string()))?
            .ok_or_else(|| StartError::Folder(crate::cli::INIT_HINT.to_owned()))?;
        // The hub of the folder, by the rule every command has for it.
        let hub = crate::cli::hub_url(&signed_in)
            .map_err(|failure| StartError::Folder(failure.message().to_owned()))?;
        let db = Db::open(&options.home).await?;
        let clock = options
            .clock
            .unwrap_or_else(|| Arc::new(crate::hub::unix_now));
        Ok(Self {
            state: Arc::new(State {
                address: hub.address(&signed_in.handle),
                home: options.home,
                config: options.config,
                db,
                launch: options.launch,
                clock,
                chats: sessions::Chats::new(options.announced_for),
                sends: send::Kept::default(),
            }),
            stopping: watch::channel(false).0,
        })
    }

    /// How many chats have a session open on the device now: those that
    /// called a tool within the time a session stays announced.
    pub fn sessions_open(&self) -> usize {
        self.state.chats.len()
    }

    /// The routes of the front.
    pub fn router(&self) -> Router {
        router(self.state.clone(), self.stopping.subscribe())
    }

    /// Serves on `listener` until `shutdown` completes.
    pub async fn serve(
        self,
        listener: TcpListener,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> io::Result<()> {
        let keeping = tokio::spawn(sessions::keep(self.state.clone()));
        let app = self
            .router()
            .into_make_service_with_connect_info::<SocketAddr>();
        let stopping = self.stopping.clone();
        let result = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                shutdown.await;
                // Calls that are being answered are told to end.
                let _ = stopping.send(true);
            })
            .await;
        keeping.abort();
        // The chats' sessions end with the front: the daemon tells the hub.
        self.state.chats.clear();
        self.state.db.close().await;
        result
    }
}

/// Makes a new one-time code for the owner of the web device of this
/// folder, in the place of any earlier one, and returns it (section 14,
/// "Signing in as the owner"). `web.db` keeps its SHA-256, and the code is
/// good for 10 minutes from `now`.
///
/// This is what `handoff web code` does once it has found a person at a
/// terminal. Nothing in the front itself calls it: no request makes a code.
pub async fn new_owner_code(home: &Home, now: i64) -> Result<String, db::DbError> {
    let db = Db::open(home).await?;
    let code = secrets::owner_code();
    let kept = db.set_owner_code(&secrets::Kept::of(&code), now).await;
    db.close().await;
    kept.map(|()| code)
}

/// Opens a front and serves it on `listener` until `shutdown` completes.
pub async fn serve(
    listener: TcpListener,
    options: Options,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), StartError> {
    let front = Front::open(options).await?;
    front
        .serve(listener, shutdown)
        .await
        .map_err(|error| StartError::Folder(format!("the web front stopped: {error}")))
}

/// The routes.
fn router(state: Arc<State>, stopping: watch::Receiver<bool>) -> Router {
    let tools = Router::new()
        .route_service("/mcp", chat::service(state.clone(), stopping))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            chat::require_token,
        ));
    Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(oauth::resource_metadata),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth::server_metadata),
        )
        .route("/oauth/register", post(oauth::register))
        .route(
            "/oauth/authorize",
            get(oauth::authorize).post(oauth::decide),
        )
        .route("/oauth/token", post(oauth::token))
        .route("/signin", post(owner::sign_in))
        .route("/approve/{id}", get(approve::page).post(approve::decide))
        .route("/send/{id}", get(send::page).post(send::decide))
        .layer(DefaultBodyLimit::max(BODY_LIMIT_BYTES))
        .merge(tools)
        .fallback(|| async { pages::nothing_here() })
        .method_not_allowed_fallback(|| async { pages::nothing_here() })
        .layer(middleware::from_fn(headers_and_log))
        .with_state(state)
}

/// Puts the headers of section 14 on every answer, and logs one line for
/// the request: the method, the route's template, the status and the reason
/// code.
///
/// The template is the route as the router knows it, such as
/// `/approve/{id}`, and never the path as sent. A request that matches no
/// route is logged with `-`.
async fn headers_and_log(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| "-".to_owned(), |matched| matched.as_str().to_owned());
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        (CONTENT_SECURITY_POLICY, CONTENT_SECURITY_POLICY_VALUE),
        (X_FRAME_OPTIONS, X_FRAME_OPTIONS_VALUE),
        (CACHE_CONTROL, "no-store"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        set(headers, name, value);
    }
    let reason = response
        .extensions()
        .get::<Reason>()
        .map_or("ok", |reason| reason.0);
    tracing::info!(
        target: "handoff_cli::web",
        "{method} {route} {} {reason}",
        response.status().as_u16()
    );
    response
}

fn set(headers: &mut axum::http::HeaderMap, name: HeaderName, value: &'static str) {
    headers.insert(name, HeaderValue::from_static(value));
}

/// Writes the events of this module's own code to standard error, for as
/// long as the process runs. Nothing a library logs is written: at their
/// finest, the libraries under this front log what a request holds.
pub fn log_to_standard_error() {
    use tracing_subscriber::Layer;
    use tracing_subscriber::filter::filter_fn;
    use tracing_subscriber::layer::SubscriberExt;

    let own = |name: &str| {
        name.strip_prefix("handoff_cli::web")
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
    };
    let layer = tracing_subscriber::fmt::layer()
        .with_writer(io::stderr)
        .with_ansi(false)
        .with_filter(filter_fn(move |metadata| {
            metadata.is_event()
                && *metadata.level() <= tracing::Level::INFO
                && own(metadata.target())
                && metadata.module_path().is_some_and(own)
        }));
    let subscriber = tracing_subscriber::registry().with(layer);
    // A second call changes nothing.
    let _ = tracing::subscriber::set_global_default(subscriber);
}

#[cfg(test)]
mod tests {
    /// Section 11, requirement 13: the daemon is asked to make the device
    /// accept in one place of this front, which takes an approval of the
    /// owner, and such an approval is made in two places only: for the page
    /// and for the card.
    #[test]
    fn req_13_the_device_is_asked_to_accept_in_one_place_only() {
        let request = ["Call", "::", "Accept"].concat();
        let sources = [
            ("mod.rs", include_str!("mod.rs")),
            ("approve.rs", include_str!("approve.rs")),
            ("card.rs", include_str!("card.rs")),
            ("chat.rs", include_str!("chat.rs")),
            ("config.rs", include_str!("config.rs")),
            ("db.rs", include_str!("db.rs")),
            ("oauth.rs", include_str!("oauth.rs")),
            ("owner.rs", include_str!("owner.rs")),
            ("pages.rs", include_str!("pages.rs")),
            ("secrets.rs", include_str!("secrets.rs")),
            ("send.rs", include_str!("send.rs")),
            ("sessions.rs", include_str!("sessions.rs")),
        ];
        let mut found = Vec::new();
        for (name, source) in sources {
            for line in source.lines().filter(|line| line.contains(&request)) {
                found.push((name, line.trim()));
            }
        }
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "approve.rs");

        // That place is the function that takes the owner's approval.
        let approve = include_str!("approve.rs");
        let (before, _) = approve.split_once(&request).unwrap();
        let function = before.rsplit("pub(crate) async fn ").next().unwrap();
        let (name, rest) = function.split_once('(').unwrap();
        let (parameters, _) = rest.split_once(')').unwrap();
        assert_eq!(name, "accept_at_device");
        let parameters: Vec<&str> = parameters
            .split(',')
            .map(str::trim)
            .filter(|parameter| !parameter.is_empty())
            .collect();
        assert_eq!(parameters, ["state: &State", "approved: OwnerApproved"]);
        // Nothing but that file makes such an approval, and it does so
        // twice: for the page's form, and for the card's token.
        let made = ["OwnerApproved", " {"].concat();
        for (name, source) in sources {
            let makes = source
                .lines()
                .filter(|line| line.contains(&made))
                .filter(|line| !line.contains("struct ") && !line.contains("impl "))
                .count();
            assert_eq!(makes, if name == "approve.rs" { 2 } else { 0 }, "{name}");
        }
        // A chat's session never sends the daemon anything but through the
        // server of `crate::mcp`: this front names no other request of the
        // local protocol than the two of the approval.
        let call = ["Call", "::"].concat();
        for (name, source) in sources {
            let calls = source.lines().filter(|line| line.contains(&call)).count();
            assert_eq!(calls, if name == "approve.rs" { 2 } else { 0 }, "{name}");
        }
    }

    /// Section 14, "Approving where a chat sends", and section 11,
    /// requirement 5: a message a chat wants approved where it is sent is
    /// sent in one place of this front, which takes an approval of the
    /// owner, and such an approval is made in two places only: for the page
    /// and for the card. The front names no request of the local protocol
    /// for it: the message goes through the one place of `crate::mcp` that
    /// writes `approved: sender`.
    #[test]
    fn req_05_a_kept_message_is_sent_as_approved_in_one_place_only() {
        let sources = [
            ("mod.rs", include_str!("mod.rs")),
            ("approve.rs", include_str!("approve.rs")),
            ("card.rs", include_str!("card.rs")),
            ("chat.rs", include_str!("chat.rs")),
            ("config.rs", include_str!("config.rs")),
            ("db.rs", include_str!("db.rs")),
            ("oauth.rs", include_str!("oauth.rs")),
            ("owner.rs", include_str!("owner.rs")),
            ("pages.rs", include_str!("pages.rs")),
            ("secrets.rs", include_str!("secrets.rs")),
            ("send.rs", include_str!("send.rs")),
            ("sessions.rs", include_str!("sessions.rs")),
        ];
        // The one place that has a message sent as approved.
        let sends = [".send_", "approved("].concat();
        let mut found = Vec::new();
        for (name, source) in sources {
            for line in source.lines().filter(|line| line.contains(&sends)) {
                found.push((name, line.trim()));
            }
        }
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "send.rs");
        let send = include_str!("send.rs");
        let (before, _) = send.split_once(&sends).unwrap();
        let function = before.rsplit("async fn ").next().unwrap();
        let (name, rest) = function.split_once('(').unwrap();
        let (parameters, _) = rest.split_once(')').unwrap();
        assert_eq!(name, "send_as_approved");
        let parameters: Vec<&str> = parameters
            .split(',')
            .map(str::trim)
            .filter(|parameter| !parameter.is_empty())
            .collect();
        assert_eq!(
            parameters,
            ["state: &State", "approved: OwnerApprovedToSend"]
        );
        // Nothing but that file makes such an approval, and it does so
        // twice: for the page's form, and for the card's token.
        let made = ["OwnerApprovedToSend", " {"].concat();
        for (name, source) in sources {
            let makes = source
                .lines()
                .filter(|line| line.contains(&made))
                .filter(|line| !line.contains("struct ") && !line.contains("impl "))
                .count();
            assert_eq!(makes, if name == "send.rs" { 2 } else { 0 }, "{name}");
        }
        // No request of the local protocol that sends is named here, and
        // nothing here writes the header's field.
        for (name, source) in sources {
            for request in [
                ["Send", "Approved("].concat(),
                ["Approved", "Send {"].concat(),
                ["approved", ": sender\""].concat(),
                ["Approved", "::Sender"].concat(),
            ] {
                assert!(!source.contains(&request), "{name} names {request}");
            }
        }
        // A chat's `handoff_send` is answered by the server of `crate::mcp`,
        // which sends nothing as approved from a chat: what it set aside is
        // taken in one place, and kept.
        let takes = ["take_", "unsent()"].concat();
        for (name, source) in sources {
            let count = source.matches(&takes).count();
            assert_eq!(count, usize::from(name == "chat.rs"), "{name}");
        }
    }

    /// No variable approves a message: the front reads its environment in
    /// `config.rs` alone, for the five variables of section 14.
    #[test]
    fn req_13_the_front_reads_no_variable_that_could_approve() {
        let variable = ["env::", "var"].concat();
        for (name, source) in [
            ("mod.rs", include_str!("mod.rs")),
            ("approve.rs", include_str!("approve.rs")),
            ("card.rs", include_str!("card.rs")),
            ("chat.rs", include_str!("chat.rs")),
            ("db.rs", include_str!("db.rs")),
            ("oauth.rs", include_str!("oauth.rs")),
            ("owner.rs", include_str!("owner.rs")),
            ("pages.rs", include_str!("pages.rs")),
            ("secrets.rs", include_str!("secrets.rs")),
            ("send.rs", include_str!("send.rs")),
            ("sessions.rs", include_str!("sessions.rs")),
        ] {
            assert!(!source.contains(&variable), "{name}");
        }
        assert_eq!(include_str!("config.rs").matches(&variable).count(), 1);
    }
}
