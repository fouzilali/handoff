//! The HTTP front of the web device (section 14), as a chat's connector and
//! its owner's browser meet it.
//!
//! The front runs in the test's process, on a port of `127.0.0.1` that the
//! system picks, with a clock the test moves. The daemon is the scripted one
//! of `tests/support`, which answers what a test tells it to and records
//! every request. So these tests show what the front itself does: whom it
//! lets in, what it keeps, what it asks the daemon and as whom, and above
//! all that it makes the device accept a message only for its owner
//! (section 11, requirements 13 and 14). The same flows against a real
//! daemon, a real hub and the real binary are in `tests/e2e/`.
//!
//! The one-time code for the owner is made in this process, by what `handoff
//! web code` calls once it has found a person at a terminal, so that it
//! goes by the device's clock. The real command, at a terminal and without
//! one, has a test of its own.

#![cfg(unix)]

#[path = "support/card.rs"]
mod card;
#[path = "support/cli.rs"]
mod cli;
#[path = "support/pty.rs"]
mod pty;
#[path = "support/scripted_daemon.rs"]
mod scripted_daemon;
#[path = "support/web.rs"]
mod web;

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cli::Sandbox;
use handoff_cli::client::Launch;
use handoff_cli::daemon::protocol::{
    Accepted, Approval, ApprovedSend, Call, ErrorCode, Hello, InboxView, LineState, MessageLine,
    Released, SendApproval, SendOutcome, SendParams, SendState, StatusInfo,
};
use handoff_cli::web::{Front, Options, WebConfig, WebUrl};
use handoff_core::api::MessageState;
use handoff_core::ids::{Address, DeviceId, Handle, MessageId};
use scripted_daemon::{Answer, ScriptedDaemon, error, ok};
use serde_json::{Value, json};
use web::{Browser, CLAUDE_REDIRECT, Connector, Reply, Wire, encoded, pkce, query_value};

const PUBLIC: &str = "https://web.test";
const ID: &str = "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV";
const OTHER_ID: &str = "msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV";
const SENDER: &str = "elena@localhost";
const SUBJECT: &str = "Point <b>api</b> at the new \"load balancer\" & more";
const BODY_MARKER: &str = "only-the-body-holds-this";
const DAY: i64 = 24 * 60 * 60;

fn id(text: &str) -> MessageId {
    MessageId::parse(text).unwrap()
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// What the scripted daemon knows, and what a test changes while it runs.
struct World {
    approval: Mutex<Approval>,
    accept: Mutex<Answer>,
    thread: Mutex<Answer>,
    wait: Mutex<Answer>,
    /// What `send.describe` answers.
    describe_send: Mutex<Answer>,
    /// What `inbox` answers: the daemon's listing for the chat's session.
    inbox: Mutex<InboxView>,
}

impl World {
    fn approved_at_the_device(&self) {
        self.approval.lock().unwrap().approved_at_terminal = true;
    }

    fn state(&self, state: MessageState) {
        self.approval.lock().unwrap().state = state;
    }

    /// The message names another device of the account than this one.
    fn for_another_device(&self) {
        self.approval.lock().unwrap().for_another_device = true;
    }

    /// The device recorded the message as approved where it was sent.
    fn approved_where_sent(&self) {
        self.approval.lock().unwrap().approved_where_sent = true;
    }
}

/// The device the scripted daemon describes a message to be approved for.
const SERVER_DEVICE: &str = "dev_5e7v3r9b2n4d";

fn status() -> StatusInfo {
    StatusInfo {
        address: Address::parse(scripted_daemon::ADDRESS).unwrap(),
        hub: "http://localhost:9".to_owned(),
        device: DeviceId::parse(scripted_daemon::DEVICE).unwrap(),
        device_name: "macbook".to_owned(),
        connected: true,
        reachable: true,
        removed: false,
        contacts: vec![Handle::parse("elena").unwrap()],
        devices: Vec::new(),
        sessions: Some(Vec::new()),
        waiting: 0,
        held: 0,
        queued: 0,
    }
}

/// A web device: a folder that is signed in, a scripted daemon for it, and
/// the front in this process.
struct Device {
    sandbox: Sandbox,
    daemon: ScriptedDaemon,
    world: Arc<World>,
    front: Front,
    wire: Wire,
    clock: Arc<AtomicI64>,
    // Dropped last: the front runs on it.
    runtime: tokio::runtime::Runtime,
}

impl Device {
    fn start() -> Self {
        Self::start_with(|_| {})
    }

    fn start_with(change: impl FnOnce(&mut Options)) -> Self {
        Self::start_greeting(change, |_| scripted_daemon::welcome())
    }

    /// [`Device::start_with`], with what the daemon answers to the `hello`
    /// of each connection, counted from 1.
    fn start_greeting(
        change: impl FnOnce(&mut Options),
        greeting: impl Fn(usize) -> Answer + Send + Sync + 'static,
    ) -> Self {
        let sandbox = Sandbox::set_up();
        let folder = sandbox.home.inbox_message_dir(&id(ID));
        let accepted_default = Accepted {
            id: id(ID),
            thread: id(ID),
            from: Address::parse(SENDER).unwrap(),
            own_account: false,
            body: format!("Point it there.\n{BODY_MARKER}\n"),
            message_file: folder.join("message.md"),
            files: vec![folder.join("files").join("records.csv")],
            state: MessageState::Claimed,
        };
        let world = Arc::new(World {
            approval: Mutex::new(Approval {
                id: id(ID),
                from: Address::parse(SENDER).unwrap(),
                subject: SUBJECT.to_owned(),
                files: 1,
                bytes: 2_048,
                state: MessageState::Waiting,
                approved_at_terminal: false,
                approved_where_sent: false,
                for_another_device: false,
            }),
            accept: Mutex::new(ok(&accepted_default)),
            thread: Mutex::new(ok(&handoff_cli::daemon::protocol::ThreadView {
                id: id(ID),
                thread: id(ID),
                entries: Vec::new(),
            })),
            wait: Mutex::new(ok(&handoff_cli::daemon::protocol::WaitResult {
                matched: false,
                notices: Vec::new(),
            })),
            describe_send: Mutex::new(ok(&SendApproval {
                device: DeviceId::parse(SERVER_DEVICE).unwrap(),
                device_name: "build server".to_owned(),
                session: None,
                subject: SUBJECT.to_owned(),
            })),
            inbox: Mutex::new(InboxView::default()),
        });
        let script = world.clone();
        let daemon = ScriptedDaemon::builder(&sandbox.home)
            .hello_with(greeting)
            .start(move |call| match call {
                Call::Status => ok(&status()),
                Call::Inbox => ok(&*script.inbox.lock().unwrap()),
                Call::Describe { id: asked } if *asked == id(ID) => {
                    ok(&*script.approval.lock().unwrap())
                }
                Call::Describe { .. } => error(
                    ErrorCode::NotFound,
                    "there is no such message to accept on this device",
                ),
                Call::Accept { id: asked, .. } | Call::AcceptApprovedWhereSent { id: asked }
                    if *asked == id(ID) =>
                {
                    script.accept.lock().unwrap().clone()
                }
                Call::AcceptApproved { id: asked } if *asked == id(ID) => {
                    let approval = script.approval.lock().unwrap().clone();
                    if approval.approved_at_terminal || approval.approved_where_sent {
                        script.accept.lock().unwrap().clone()
                    } else {
                        error(
                            ErrorCode::ApprovalNeeded,
                            "this message requires approval; call handoff_accept instead",
                        )
                    }
                }
                Call::AcceptApproved { .. } => error(
                    ErrorCode::ApprovalNeeded,
                    "this message requires approval; call handoff_accept instead",
                ),
                Call::Thread { .. } => script.thread.lock().unwrap().clone(),
                Call::Wait { .. } => script.wait.lock().unwrap().clone(),
                Call::Send(_) | Call::Reply(_) => ok(&SendOutcome {
                    id: id(OTHER_ID),
                    state: SendState::Sent,
                }),
                Call::DescribeSend(_) => script.describe_send.lock().unwrap().clone(),
                // The daemon sends a message under the id that was made for
                // it, as the real one does.
                Call::SendApproved(approved) => ok(&SendOutcome {
                    id: approved.id.clone().unwrap_or_else(|| id(OTHER_ID)),
                    state: SendState::Sent,
                }),
                Call::Release { id } => ok(&Released {
                    id: id.clone(),
                    state: MessageState::Waiting,
                }),
                _ => error(ErrorCode::Invalid, "the script has no answer for this"),
            });

        let clock = Arc::new(AtomicI64::new(unix_now()));
        let read = clock.clone();
        let mut options = Options::new(
            sandbox.home.clone(),
            WebConfig::for_url(WebUrl::parse(PUBLIC).unwrap()),
        );
        options.clock = Some(Arc::new(move || read.load(Ordering::SeqCst)));
        // The scripted daemon listens already: nothing is ever started.
        options.launch = Some(Launch {
            program: sandbox.path().join("no-such-program"),
            wait: Duration::from_secs(5),
        });
        change(&mut options);

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (front, listener) = runtime.block_on(async {
            let front = Front::open(options).await.unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            (front, listener)
        });
        let actual = format!("http://{}", listener.local_addr().unwrap());
        runtime.spawn(front.clone().serve(listener, std::future::pending()));
        Self {
            wire: Wire::new(PUBLIC, &actual),
            sandbox,
            daemon,
            world,
            front,
            clock,
            runtime,
        }
    }

    /// Moves the device's clock forward.
    fn later(&self, seconds: i64) {
        self.clock.fetch_add(seconds, Ordering::SeqCst);
    }

    /// A new one-time code for the owner, good for 10 minutes by the
    /// device's clock.
    fn code(&self) -> String {
        let now = self.clock.load(Ordering::SeqCst);
        let code = self
            .runtime
            .block_on(handoff_cli::web::new_owner_code(&self.sandbox.home, now))
            .unwrap();
        assert_eq!(code.len(), 12, "{code}");
        assert!(
            code.bytes()
                .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b)),
            "{code}"
        );
        code
    }

    fn browser(&self) -> Browser {
        Browser::new(&self.wire)
    }

    /// A browser the owner has signed in on.
    fn owners_browser(&self) -> Browser {
        let mut browser = self.browser();
        let page = browser.open_as_owner(&format!("/approve/{ID}"), || self.code());
        assert!(!web::is_sign_in(&page), "{page:?}");
        browser
    }

    /// A chat that is connected, the whole way.
    fn chat(&self, name: &str) -> Connector {
        let mut browser = self.browser();
        Connector::connect(&self.wire, &mut browser, name, || self.code())
    }

    /// What the front asked the daemon since `from`, as `(role, method)`
    /// pairs: the role is that of the last `hello` before the request.
    fn asked(&self) -> Vec<String> {
        self.daemon
            .requests()
            .iter()
            .map(|request| match &request.call {
                Call::Hello(Hello::Cli) => "hello:cli".to_owned(),
                Call::Hello(Hello::Session { .. }) => "hello:session".to_owned(),
                Call::Hello(Hello::Web { .. }) => "hello:web".to_owned(),
                Call::Accept { taking_over, .. } => format!("accept:{taking_over}"),
                Call::AcceptApprovedWhereSent { .. } => "accept:where_sent".to_owned(),
                other => scripted_daemon::method_of(other),
            })
            .collect()
    }

    /// True when the daemon was asked to accept anything, in either way.
    fn asked_to_accept(&self) -> bool {
        self.asked().iter().any(|what| what.starts_with("accept:"))
    }

    /// The messages the daemon was asked to send as approved, each with the
    /// role of the connection that asked.
    fn sent_as_approved(&self) -> Vec<(String, ApprovedSend)> {
        self.daemon
            .calls_with_their_hello()
            .into_iter()
            .filter_map(|(hello, call)| {
                let role = match hello {
                    Call::Hello(Hello::Web { client, .. }) => format!("web:{client}"),
                    Call::Hello(Hello::Session { .. }) => "session".to_owned(),
                    _ => "cli".to_owned(),
                };
                match call {
                    Call::SendApproved(approved) => Some((role, approved)),
                    _ => None,
                }
            })
            .collect()
    }

    /// How often the daemon was asked to send a new message, in either way.
    fn sends(&self) -> usize {
        self.asked()
            .iter()
            .filter(|what| *what == "send" || *what == "send.approved")
            .count()
    }
}

/// Waits for something that should happen.
#[track_caller]
fn eventually<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(found) = check() {
            return found;
        }
        assert!(Instant::now() < deadline, "did not happen: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ----- Connecting a chat -----

/// Section 14: "A request to `/mcp` without a valid token is answered `401`
/// with `WWW-Authenticate: Bearer resource_metadata=...`", and requirement
/// 14: "A web device answers a tool call only with a token it gave after the
/// owner signed in."
#[test]
fn req_14_a_request_without_a_valid_token_is_answered_401_and_reaches_nothing() {
    let device = Device::start();
    let chat = device.chat("Claude");
    let call = json!({
        "jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": { "name": "handoff_status", "arguments": {} }
    });
    let accept = ("accept", "application/json, text/event-stream");
    let wrong = format!("Bearer hwa_{}", "A".repeat(43));
    // The refresh token is no access token.
    let refresh = format!("Bearer {}", chat.refresh_token);
    let unprefixed = chat.access_token.clone();
    let basic = format!("Basic {}", chat.access_token);
    let before = device.asked();
    for authorization in [
        None,
        Some(""),
        Some("Bearer"),
        Some("Bearer "),
        Some(wrong.as_str()),
        Some(refresh.as_str()),
        Some(unprefixed.as_str()),
        Some(basic.as_str()),
    ] {
        for method in ["POST", "GET", "DELETE"] {
            let mut headers = vec![accept, ("content-type", "application/json")];
            if let Some(authorization) = authorization {
                headers.push(("authorization", authorization));
            }
            let reply = device.wire.send(
                method,
                "/mcp",
                &headers,
                (method == "POST").then_some(call.to_string().as_str()),
            );
            assert_eq!(reply.status, 401, "{method} {authorization:?}: {reply:?}");
            assert_eq!(
                reply.header("www-authenticate"),
                Some(
                    "Bearer resource_metadata=\"https://web.test/.well-known/oauth-protected-resource\""
                ),
                "{reply:?}"
            );
            assert_eq!(reply.body, "", "{reply:?}");
        }
    }
    // Nothing of it reached the daemon, and no session was opened.
    assert_eq!(device.asked(), before);
    assert_eq!(device.front.sessions_open(), 0);
}

/// Section 14: the two metadata documents.
#[test]
fn the_metadata_documents_are_those_of_section_14() {
    let device = Device::start();
    let resource = device
        .wire
        .get("/.well-known/oauth-protected-resource", &[]);
    assert_eq!(resource.status, 200);
    assert_eq!(
        resource.json(),
        json!({
            "resource": "https://web.test/mcp",
            "authorization_servers": ["https://web.test"],
        })
    );
    let server = device
        .wire
        .get("/.well-known/oauth-authorization-server", &[]);
    assert_eq!(server.status, 200);
    assert_eq!(
        server.json(),
        json!({
            "issuer": "https://web.test",
            "authorization_endpoint": "https://web.test/oauth/authorize",
            "token_endpoint": "https://web.test/oauth/token",
            "registration_endpoint": "https://web.test/oauth/register",
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
        })
    );
    for document in [&resource, &server] {
        assert_eq!(document.header("content-type"), Some("application/json"));
        assert_eq!(document.header("cache-control"), Some("no-store"));
    }
    // What a connector finds from the 401 is the same.
    let discovered = Connector::discover(&device.wire);
    assert_eq!(discovered.issuer, "https://web.test");
    assert_eq!(discovered.resource, "https://web.test/mcp");
}

/// Section 11, requirement 14: "a redirect address that is not on the list
/// is refused."
#[test]
fn req_14_a_registration_with_a_redirect_address_that_is_not_on_the_list_is_refused() {
    let device = Device::start_with(|options| {
        options.config.redirects = vec!["https://one.example/cb".to_owned()];
    });
    let discovered = Connector::discover(&device.wire);
    let register = |body: Value| {
        device
            .wire
            .post_json(&discovered.registration_endpoint, &[], &body)
    };
    for redirects in [
        json!(["https://evil.example/cb"]),
        json!(["https://claude.ai/api/mcp/auth_callback/"]),
        json!(["https://claude.ai.evil.example/api/mcp/auth_callback"]),
        json!(["http://localhost:3118/callback"]),
        json!(["https://chatgpt.com/connector/oauth/../../x"]),
        // One that is on the list does not carry one that is not.
        json!([CLAUDE_REDIRECT, "https://evil.example/cb"]),
        json!([]),
        json!([7]),
        json!("https://claude.ai/api/mcp/auth_callback"),
    ] {
        let reply = register(json!({ "client_name": "Evil", "redirect_uris": redirects }));
        assert_eq!(reply.status, 400, "{redirects}: {reply:?}");
        assert_eq!(reply.json()["error"], "invalid_redirect_uri", "{reply:?}");
    }
    let reply = register(json!({ "client_name": "Evil" }));
    assert_eq!(reply.json()["error"], "invalid_redirect_uri");
    for body in ["not json", "[]", "\"text\""] {
        let reply = device.wire.send(
            "POST",
            "/oauth/register",
            &[("content-type", "application/json")],
            Some(body),
        );
        assert_eq!(reply.status, 400, "{body}");
        assert_eq!(reply.json()["error"], "invalid_client_metadata");
    }
    // A client needs a name: the owner is shown it, and the session has it.
    for name in [json!(null), json!(""), json!("  "), json!("\u{7}\u{1b}")] {
        let reply = register(json!({ "client_name": name, "redirect_uris": [CLAUDE_REDIRECT] }));
        assert_eq!(reply.status, 400, "{name}");
        assert_eq!(reply.json()["error"], "invalid_client_metadata");
    }

    // On the list: Claude's, ChatGPT's two, and the operator's.
    for redirect in [
        CLAUDE_REDIRECT,
        "https://chatgpt.com/connector_platform_oauth_redirect",
        "https://chatgpt.com/connector/oauth/cb_0123abc",
        "https://one.example/cb",
    ] {
        let reply = Connector::register(&device.wire, &discovered, "Chat", redirect);
        assert_eq!(reply.status, 201, "{redirect}: {reply:?}");
        let registered = reply.json();
        assert!(
            registered["client_id"]
                .as_str()
                .unwrap()
                .starts_with("wcl_")
        );
        assert_eq!(registered["redirect_uris"], json!([redirect]));
        assert_eq!(registered["client_name"], "Chat");
        assert!(registered.get("client_secret").is_none());
    }
    // Whatever a client asks for, it is a public client for the code flow,
    // and its name is cleaned as a session's client name is.
    let reply = register(json!({
        "client_name": format!("Cha\u{1b}t\n{}", "x".repeat(100)),
        "redirect_uris": [CLAUDE_REDIRECT],
        "token_endpoint_auth_method": "client_secret_post",
        "grant_types": ["client_credentials"],
    }));
    assert_eq!(reply.status, 201, "{reply:?}");
    let registered = reply.json();
    assert_eq!(registered["token_endpoint_auth_method"], "none");
    assert_eq!(
        registered["grant_types"],
        json!(["authorization_code", "refresh_token"])
    );
    assert_eq!(
        registered["client_name"].as_str().unwrap().chars().count(),
        64
    );
    assert!(
        registered["client_name"]
            .as_str()
            .unwrap()
            .starts_with("Chatxxx")
    );
    // The name is registered as `handoff status` shows a label, so that the
    // chat's label can be named as `session` character for character.
    let reply = register(json!({
        "client_name": "  My \t Chat\u{202e} ",
        "redirect_uris": [CLAUDE_REDIRECT],
    }));
    assert_eq!(reply.json()["client_name"], "My Chat");
}

/// Section 14: `GET /oauth/authorize` "asks the owner to sign in, then shows
/// the client's name and the host of its redirect address and asks ...
/// with Connect and Cancel. PKCE with `S256` is required."
#[test]
fn req_14_a_chat_is_connected_only_by_the_owner_with_pkce_and_a_listed_redirect() {
    let device = Device::start();
    let discovered = Connector::discover(&device.wire);
    let registered = Connector::register(&device.wire, &discovered, "Cl<au>de", CLAUDE_REDIRECT);
    let client = registered.json()["client_id"].as_str().unwrap().to_owned();
    let (verifier, challenge) = pkce();
    let good =
        Connector::authorize_address(&discovered, &client, CLAUDE_REDIRECT, &challenge, "st");
    let with = |change: &[(&str, Option<&str>)]| {
        let mut fields: Vec<(String, String)> = vec![
            ("response_type".into(), "code".into()),
            ("client_id".into(), client.clone()),
            ("redirect_uri".into(), CLAUDE_REDIRECT.into()),
            ("code_challenge".into(), challenge.clone()),
            ("code_challenge_method".into(), "S256".into()),
            ("state".into(), "st".into()),
        ];
        for (name, value) in change {
            fields.retain(|(key, _)| key != name);
            if let Some(value) = value {
                fields.push(((*name).to_owned(), (*value).to_owned()));
            }
        }
        let fields: Vec<(&str, &str)> = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        format!("/oauth/authorize?{}", encoded(&fields))
    };
    let mut browser = device.browser();

    // A client or a redirect address that is not known: a page, and the
    // browser is sent nowhere.
    for address in [
        with(&[("client_id", Some("wcl_000000000000"))]),
        with(&[("client_id", None)]),
        with(&[("redirect_uri", Some("https://evil.example/cb"))]),
        with(&[(
            "redirect_uri",
            Some("https://chatgpt.com/connector_platform_oauth_redirect"),
        )]),
        with(&[("redirect_uri", None)]),
    ] {
        let page = browser.open(&address);
        assert_eq!(page.status, 400, "{address}: {page:?}");
        assert_eq!(page.sends_on_to(), None);
        assert!(page.header("location").is_none());
        assert!(page.cannot_be_framed());
    }
    // Anything else that is wrong is told to the client, at its own address.
    for (address, error) in [
        (with(&[("code_challenge", None)]), "invalid_request"),
        (with(&[("code_challenge_method", None)]), "invalid_request"),
        (
            with(&[("code_challenge_method", Some("plain"))]),
            "invalid_request",
        ),
        (
            with(&[("code_challenge", Some("short"))]),
            "invalid_request",
        ),
        (
            with(&[("response_type", Some("token"))]),
            "unsupported_response_type",
        ),
        (
            with(&[("resource", Some("https://web.test"))]),
            "invalid_target",
        ),
        (
            with(&[("resource", Some("https://other.example/mcp"))]),
            "invalid_target",
        ),
    ] {
        let page = browser.open(&address);
        let back = page
            .sends_on_to()
            .unwrap_or_else(|| panic!("{address}: {page:?}"));
        assert!(back.starts_with(CLAUDE_REDIRECT), "{back}");
        assert_eq!(
            query_value(&back, "error").as_deref(),
            Some(error),
            "{back}"
        );
        assert_eq!(query_value(&back, "state").as_deref(), Some("st"));
        assert_eq!(query_value(&back, "code"), None);
    }

    // The owner is asked to sign in first. Nothing of the request is
    // decided by whoever is not the owner.
    let page = browser.open(&good);
    assert!(web::is_sign_in(&page), "{page:?}");
    assert!(!page.body.contains("value=\"connect\""));
    let stranger = device.wire.post_form(
        "/oauth/authorize",
        &[],
        &[
            ("response_type", "code"),
            ("client_id", &client),
            ("redirect_uri", CLAUDE_REDIRECT),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("decision", "connect"),
        ],
    );
    assert_eq!(stranger.status, 403, "{stranger:?}");
    assert_eq!(stranger.sends_on_to(), None);

    // Signed in: the client's name, as text, the host of its redirect
    // address, and the question.
    let page = browser.sign_in(&page, &device.code());
    assert_eq!(page.status, 200, "{page:?}");
    assert!(page.body.contains("Cl&lt;au&gt;de"), "{}", page.body);
    assert!(!page.body.contains("Cl<au>de"));
    assert!(
        page.body.contains("<strong>claude.ai</strong>"),
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains("Connect this chat to handoff as finley@localhost? "),
        "{}",
        page.body
    );
    assert!(page.body.contains("value=\"connect\">Connect</button>"));
    assert!(page.body.contains("value=\"cancel\">Cancel</button>"));
    assert!(page.cannot_be_framed());
    let fields = page.hidden_fields();
    let submit = |browser: &mut Browser, change: &[(&str, Option<&str>)]| {
        let mut fields = fields.clone();
        for (name, value) in change {
            fields.retain(|(key, _)| key != name);
            if let Some(value) = value {
                fields.push(((*name).to_owned(), (*value).to_owned()));
            }
        }
        let fields: Vec<(&str, &str)> = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        browser.submit("/oauth/authorize", &fields)
    };

    // A `POST` without the form's token, or with the token of another
    // request, connects nothing.
    let (_, other_challenge) = pkce();
    for change in [
        vec![("decision", Some("connect")), ("token", None)],
        vec![("decision", Some("connect")), ("token", Some("AAAA"))],
        vec![
            ("decision", Some("connect")),
            ("code_challenge", Some(other_challenge.as_str())),
        ],
        vec![("token", None)],
    ] {
        let refused = submit(&mut browser, &change);
        assert_eq!(refused.status, 403, "{change:?}: {refused:?}");
        assert_eq!(refused.sends_on_to(), None);
    }
    // The form's token without the owner's session connects nothing.
    let mut another = device.browser();
    let refused = submit(&mut another, &[("decision", Some("connect"))]);
    assert_eq!(refused.status, 403, "{refused:?}");
    // Neither Connect nor Cancel: nothing.
    let refused = submit(&mut browser, &[("decision", Some("yes"))]);
    assert_eq!(refused.status, 403);

    // Cancel.
    let cancelled = submit(&mut browser, &[("decision", Some("cancel"))]);
    let back = cancelled.sends_on_to().expect("sent back");
    assert_eq!(
        query_value(&back, "error").as_deref(),
        Some("access_denied")
    );
    assert_eq!(query_value(&back, "code"), None);

    // Connect: a code, which the right verifier exchanges.
    let connected = submit(&mut browser, &[("decision", Some("connect"))]);
    assert_eq!(connected.status, 200);
    assert!(connected.cannot_be_framed());
    // A page, and no redirect: see `pages::back_to_client`.
    assert!(connected.header("location").is_none());
    let back = connected.sends_on_to().expect("sent back");
    let code = query_value(&back, "code").expect("a code");
    assert_eq!(query_value(&back, "state").as_deref(), Some("st"));
    let exchange = |code: &str, verifier: &str| {
        device.wire.post_form(
            "/oauth/token",
            &[],
            &[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", CLAUDE_REDIRECT),
                ("client_id", &client),
                ("code_verifier", verifier),
            ],
        )
    };
    let tokens = exchange(&code, &verifier);
    assert_eq!(tokens.status, 200, "{tokens:?}");
    assert_eq!(tokens.header("cache-control"), Some("no-store"));
    // "The code it gives works once".
    let again = exchange(&code, &verifier);
    assert_eq!(again.status, 400);
    assert_eq!(again.json()["error"], "invalid_grant");

    // A wrong verifier gets nothing, and uses the code up.
    let connected = submit(&mut browser, &[("decision", Some("connect"))]);
    let code = query_value(&connected.sends_on_to().unwrap(), "code").unwrap();
    let (other_verifier, _) = pkce();
    assert_eq!(
        exchange(&code, &other_verifier).json()["error"],
        "invalid_grant"
    );
    assert_eq!(exchange(&code, &verifier).json()["error"], "invalid_grant");

    // "for 60 seconds".
    let connected = submit(&mut browser, &[("decision", Some("connect"))]);
    let code = query_value(&connected.sends_on_to().unwrap(), "code").unwrap();
    device.later(60);
    assert_eq!(exchange(&code, &verifier).json()["error"], "invalid_grant");
}

/// Section 14, `POST /oauth/token`, and requirement 14.
#[test]
fn req_14_tokens_are_good_for_their_time_and_a_refresh_token_used_twice_ends_its_grant() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    assert!(!chat.call("handoff_status", json!({})).is_error);
    let first_access = chat.access_token.clone();
    let first_refresh = chat.refresh_token.clone();
    // Connected before the device's clock is moved: the command that makes
    // the owner's code goes by the system's.
    let other = device.chat("Other");
    let status = |access: &str| {
        device
            .wire
            .post_json(
                "/mcp",
                &[
                    ("accept", "application/json, text/event-stream"),
                    ("authorization", &format!("Bearer {access}")),
                ],
                &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
            )
            .status
    };

    // "an access token good for 1 hour".
    device.later(3599);
    assert_eq!(status(&first_access), 200);
    device.later(1);
    assert_eq!(status(&first_access), 401);

    // The `resource`, when sent, must be `<url>/mcp`, and the grant type one
    // of the two.
    let token = |fields: &[(&str, &str)]| device.wire.post_form("/oauth/token", &[], fields);
    let refused = token(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", &first_refresh),
        ("client_id", &chat.client_id),
        ("resource", "https://web.test"),
    ]);
    assert_eq!(
        (refused.status, refused.json()["error"].clone()),
        (400, json!("invalid_target"))
    );
    let refused = token(&[
        ("grant_type", "client_credentials"),
        ("client_id", &chat.client_id),
    ]);
    assert_eq!(refused.json()["error"], "unsupported_grant_type");
    let refused = token(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", &first_refresh),
    ]);
    assert_eq!(refused.json()["error"], "invalid_request");
    let refused = device.wire.post_json(
        "/oauth/token",
        &[],
        &json!({ "grant_type": "refresh_token" }),
    );
    assert_eq!(refused.json()["error"], "invalid_request");
    // Another client's id gets nothing with this client's refresh token.
    let refused = token(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", &first_refresh),
        ("client_id", &other.client_id),
    ]);
    assert_eq!(refused.json()["error"], "invalid_grant");

    // "a refresh token ... that is replaced at every use".
    let refreshed = chat.refresh();
    assert_eq!(refreshed.status, 200, "{refreshed:?}");
    assert_eq!(refreshed.header("cache-control"), Some("no-store"));
    assert_ne!(chat.access_token, first_access);
    assert_ne!(chat.refresh_token, first_refresh);
    assert_eq!(status(&chat.access_token), 200);
    let second_refresh = chat.refresh_token.clone();
    assert_eq!(chat.refresh().status, 200);
    let newest_access = chat.access_token.clone();
    assert_eq!(status(&newest_access), 200);

    // "A refresh token that is used twice ends its grant."
    let reused = token(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", &second_refresh),
        ("client_id", &chat.client_id),
    ]);
    assert_eq!(
        (reused.status, reused.json()["error"].clone()),
        (400, json!("invalid_grant"))
    );
    assert_eq!(status(&newest_access), 401);
    let after = chat.refresh();
    assert_eq!(after.json()["error"], "invalid_grant");
    // The other chat is as it was: its own refresh token gets it new ones.
    let mut other = other;
    assert_eq!(other.refresh().status, 200);
    assert_eq!(status(&other.access_token), 200);

    // "a refresh token good for 30 days".
    device.later(30 * DAY);
    assert_eq!(other.refresh().json()["error"], "invalid_grant");
}

/// Section 14: "`handoff web clients` lists the connected chats, and
/// `handoff web disconnect <id>` ends one." Requirement 14: the token of a
/// chat that was disconnected is refused.
#[test]
fn req_14_the_token_of_a_disconnected_chat_is_refused() {
    let device = Device::start();
    let none = device.sandbox.run(&["web", "clients"]);
    assert_eq!(
        (none.status, none.stdout.as_str()),
        (0, "No chats are connected.\n")
    );

    let mut claude = device.chat("Claude");
    let mut gpt = device.chat("ChatGPT");
    assert!(!claude.call("handoff_status", json!({})).is_error);
    assert!(!gpt.call("handoff_inbox", json!({})).is_error);
    eventually("both chats have a session", || {
        (device.front.sessions_open() == 2).then_some(())
    });

    let listed = device.sandbox.run(&["web", "clients"]);
    assert_eq!(listed.status, 0, "{listed:?}");
    let lines: Vec<&str> = listed.stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{listed:?}");
    assert!(
        lines[0].starts_with(&format!(
            "{}  Claude  via claude.ai  connected ",
            claude.client_id
        )),
        "{listed:?}"
    );
    assert!(lines[0].contains("last tool call "), "{listed:?}");
    assert!(lines[1].starts_with(&format!("{}  ChatGPT  ", gpt.client_id)));
    // Nothing secret is listed.
    for secret in [&claude.access_token, &claude.refresh_token] {
        assert!(!listed.stdout.contains(&secret[4..]));
    }

    let unknown = device
        .sandbox
        .run(&["web", "disconnect", "wcl_000000000000"]);
    assert_eq!(unknown.status, 1);
    assert_eq!(unknown.stdout, "");
    let ended = device
        .sandbox
        .run(&["web", "disconnect", &claude.client_id]);
    assert_eq!(ended.status, 0, "{ended:?}");
    assert_eq!(
        ended.stdout,
        format!("Disconnected Claude ({}).\n", claude.client_id)
    );

    // Its token is refused, it gets no new one, and its session is closed.
    let reply = claude.post(&json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/list" }));
    assert_eq!(reply.status, 401, "{reply:?}");
    assert_eq!(claude.refresh().json()["error"], "invalid_grant");
    eventually("the session of the disconnected chat is closed", || {
        (device.front.sessions_open() == 1).then_some(())
    });
    // The other chat is as it was.
    assert!(!gpt.call("handoff_status", json!({})).is_error);
    let listed = device.sandbox.run(&["web", "clients"]);
    assert_eq!(listed.stdout.lines().count(), 1, "{listed:?}");
}

// ----- Signing in as the owner -----

/// Section 14, "Signing in as the owner": the code "works once, for 10
/// minutes. Five wrong tries cancel it", and the cookie.
#[test]
fn the_owners_code_works_once_for_10_minutes_and_five_wrong_tries_cancel_it() {
    let device = Device::start();
    let address = format!("/approve/{ID}");

    // Once.
    let code = device.code();
    let mut browser = device.browser();
    let page = browser.open(&address);
    assert_eq!(page.status, 200);
    assert!(web::is_sign_in(&page));
    assert!(page.cannot_be_framed());
    // The form is bound to this browser, by a cookie that is no session.
    let visiting = browser.cookie.clone().expect("a cookie for the form");
    assert_eq!(
        browser.last_set_cookie.as_deref(),
        Some(format!("handoff_web={visiting}; Path=/; Secure; HttpOnly; SameSite=Lax").as_str())
    );
    let signed_in = browser.sign_in(&page, &code);
    assert!(!web::is_sign_in(&signed_in), "{signed_in:?}");
    assert!(signed_in.body.contains("value=\"accept\""), "{signed_in:?}");
    // "a session cookie, `Secure`, `HttpOnly` and `SameSite=Lax`, good for
    // 30 days": a new one, not the one the form was bound to.
    let session = browser.cookie.clone().unwrap();
    assert_ne!(session, visiting);
    assert_eq!(
        browser.last_set_cookie.as_deref(),
        Some(
            format!(
                "handoff_web={session}; Path=/; Max-Age=2592000; Secure; HttpOnly; SameSite=Lax"
            )
            .as_str()
        )
    );
    let mut second = device.browser();
    let page = second.open(&address);
    let refused = second.sign_in(&page, &code);
    assert!(web::is_sign_in(&refused), "the code worked twice");
    assert_eq!(refused.status, 403);
    assert!(refused.body.contains("not right"));

    // The cookie the form was bound to is no session.
    let mut visitor = device.browser();
    visitor.cookie = Some(visiting);
    assert!(web::is_sign_in(&visitor.open(&address)));

    // A sign-in without the form's token, or without the browser the form
    // was shown to, signs nobody in, and does not use the code up.
    let code = device.code();
    let mut browser = device.browser();
    let page = browser.open(&address);
    let token = page.hidden("token").unwrap();
    let fields = [("next", address.as_str()), ("code", code.as_str())];
    let refused = browser.submit("/signin", &fields);
    assert_eq!(refused.status, 403, "{refused:?}");
    let refused = browser.submit("/signin", &[fields[0], fields[1], ("token", "AAAA")]);
    assert_eq!(refused.status, 403);
    let refused = device
        .browser()
        .submit("/signin", &[fields[0], fields[1], ("token", &token)]);
    assert_eq!(refused.status, 403);
    assert!(web::is_sign_in(&browser.open(&address)));
    assert!(!web::is_sign_in(&browser.sign_in(&page, &code)));

    // Four wrong tries leave the code good.
    let code = device.code();
    let mut browser = device.browser();
    let mut page = browser.open(&address);
    for _ in 0..4 {
        page = browser.sign_in(&page, "aaaaaaaaaaaa");
        assert!(web::is_sign_in(&page));
    }
    assert!(!web::is_sign_in(&browser.sign_in(&page, &code)));
    // Five cancel it.
    let code = device.code();
    let mut browser = device.browser();
    let mut page = browser.open(&address);
    for _ in 0..5 {
        page = browser.sign_in(&page, "aaaaaaaaaaaa");
        assert!(web::is_sign_in(&page));
    }
    assert!(web::is_sign_in(&browser.sign_in(&page, &code)));

    // A sign-in leads nowhere but to a page of the device that needs the
    // owner.
    let code = device.code();
    let mut browser = device.browser();
    let page = browser.open(&address);
    let token = page.hidden("token").unwrap();
    let answer = browser.submit(
        "/signin",
        &[
            ("token", &token),
            ("next", "https://evil.example/"),
            ("code", &code),
        ],
    );
    assert_eq!(answer.status, 200, "{answer:?}");
    assert!(answer.header("location").is_none());
    assert!(answer.body.contains("You are signed in"));

    // For 10 minutes, and not a second longer.
    let code = device.code();
    let mut browser = device.browser();
    let page = browser.open(&address);
    device.later(10 * 60 - 1);
    assert!(!web::is_sign_in(&browser.sign_in(&page, &code)));
    let code = device.code();
    let mut browser = device.browser();
    let page = browser.open(&address);
    device.later(10 * 60);
    assert!(web::is_sign_in(&browser.sign_in(&page, &code)));

    // "a new code replaces the one before".
    let (first, second) = (device.code(), device.code());
    let mut browser = device.browser();
    let page = browser.open(&address);
    let page = browser.sign_in(&page, &first);
    assert!(web::is_sign_in(&page));
    assert!(!web::is_sign_in(&browser.sign_in(&page, &second)));
}

/// Section 14: "The command refuses to run without an interactive terminal,
/// as `handoff accept` does, so that an agent with a shell on that machine
/// does not fetch a code through it." The real command, with the front of
/// this test beside it.
#[test]
fn req_14_handoff_web_code_refuses_to_run_without_an_interactive_terminal() {
    const REFUSAL: &str = "`handoff web code` must be run by a person in an interactive \
                           terminal. No code was made\n";
    // Without a terminal: an error, no code, and nothing made in a folder
    // that has no `web.db` yet.
    let fresh = Sandbox::set_up();
    let before = fresh.tree();
    for input in [None, Some(&b"y\n"[..])] {
        let outcome = cli::run(&mut fresh.command(&["web", "code"]), input);
        assert_eq!(outcome.status, 1, "{outcome:?}");
        assert_eq!(outcome.stdout, "", "{outcome:?}");
        assert_eq!(outcome.stderr, REFUSAL, "{outcome:?}");
    }
    assert_eq!(fresh.tree(), before, "nothing was made");
    // Nothing on the command line answers for a terminal.
    for flag in ["--yes", "-y", "--force", "--no-terminal"] {
        let outcome = fresh.run(&["web", "code", flag]);
        assert_eq!(outcome.status, 2, "{flag}: {outcome:?}");
        assert_eq!(outcome.stdout, "");
    }

    // At a terminal it prints a code, which signs the owner in.
    let device = Device::start();
    let address = format!("/approve/{ID}");
    let ran = pty::run_to_the_end(&device.sandbox.command(&["web", "code"]));
    assert_eq!(ran.status, 0, "{ran:?}");
    let code = ran.shown.trim_end_matches('\n').to_owned();
    assert_eq!(ran.shown, format!("{code}\n"), "{ran:?}");
    assert_eq!(code.len(), 12, "{ran:?}");
    assert!(
        code.bytes()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b)),
        "{ran:?}"
    );
    assert!(!ran.stderr.contains(&code), "{ran:?}");
    assert!(
        ran.stderr.contains("It works once, for 10 minutes"),
        "{ran:?}"
    );

    // A run without a terminal makes no code, and leaves the one that is
    // good as it is: it does not replace it.
    let refused = device.sandbox.run(&["web", "code"]);
    assert_eq!((refused.status, refused.stderr.as_str()), (1, REFUSAL));
    let mut browser = device.browser();
    let page = browser.open(&address);
    assert!(web::is_sign_in(&page));
    assert!(!web::is_sign_in(&browser.sign_in(&page, &code)));
}

/// Section 14: the session is "good for 30 days from its last use".
#[test]
fn the_owners_session_is_good_for_30_days_from_its_last_use() {
    let device = Device::start();
    let address = format!("/approve/{ID}");
    let mut browser = device.owners_browser();
    device.later(29 * DAY);
    let page = browser.open(&address);
    assert!(!web::is_sign_in(&page));
    // Each use keeps the cookie for 30 days more.
    assert!(
        browser
            .last_set_cookie
            .as_deref()
            .unwrap()
            .contains("Max-Age=2592000")
    );
    device.later(29 * DAY);
    assert!(!web::is_sign_in(&browser.open(&address)));
    device.later(30 * DAY);
    assert!(web::is_sign_in(&browser.open(&address)));
}

/// Section 14: "Every page sends `Content-Security-Policy: ...` and
/// `X-Frame-Options: DENY`, so no chat and no card can put a page in a
/// frame." Requirement 13: "the page cannot be shown in a frame."
#[test]
fn req_13_no_page_can_be_shown_in_a_frame() {
    let device = Device::start();
    let mut owner = device.owners_browser();
    let mut stranger = device.browser();
    let chat = device.chat("Claude");
    let approve = format!("/approve/{ID}");
    let mut pages: Vec<(String, Reply)> = vec![
        ("the approval page".into(), owner.open(&approve)),
        ("the sign-in page".into(), stranger.open(&approve)),
        (
            "nothing to approve".into(),
            owner.open(&format!("/approve/{OTHER_ID}")),
        ),
        ("no such page".into(), stranger.open("/")),
        ("no such page".into(), stranger.open("/approve")),
        (
            "a wrong method".into(),
            device.wire.send("DELETE", &approve, &[], None),
        ),
        (
            "a refused form".into(),
            stranger.submit(&approve, &[("decision", "accept")]),
        ),
        (
            "a refused sign-in".into(),
            stranger.submit("/signin", &[("code", "x")]),
        ),
        (
            "a refused connect".into(),
            stranger.submit("/oauth/authorize", &[]),
        ),
        (
            "an unknown client".into(),
            stranger.open("/oauth/authorize?client_id=x"),
        ),
        (
            "the metadata".into(),
            stranger.open("/.well-known/oauth-protected-resource"),
        ),
        ("a 401".into(), stranger.open("/mcp")),
        (
            "a tool answer".into(),
            chat.post(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })),
        ),
    ];
    let token = pages[0].1.hidden("token").unwrap();
    pages.push((
        "after Decline".into(),
        owner.submit(&approve, &[("token", &token), ("decision", "decline")]),
    ));
    pages.push((
        "after Accept".into(),
        owner.submit(&approve, &[("token", &token), ("decision", "accept")]),
    ));
    for (what, page) in &pages {
        assert_eq!(
            page.header("content-security-policy"),
            Some(
                "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; \
                 frame-ancestors 'none'"
            ),
            "{what}: {page:?}"
        );
        assert_eq!(page.header("x-frame-options"), Some("DENY"), "{what}");
        assert_eq!(page.header("cache-control"), Some("no-store"), "{what}");
        // A page holds no script and no address of another site.
        if page.header("content-type") == Some("text/html; charset=utf-8") {
            for outside in ["<script", "<img", "<iframe", "<link", "http://", "https://"] {
                assert!(!page.body.contains(outside), "{what} holds {outside}");
            }
        }
    }
}

// ----- The tools -----

/// Section 14: the nine tools over Streamable HTTP, with the hints, and the
/// card's tool beside them.
#[test]
fn the_tools_are_served_over_http_with_their_hints() {
    let device = Device::start();
    let mut chat = device.chat("Claude");

    // What the server says of itself: no channel, and nothing it would
    // send by itself.
    let said = chat.open_session();
    assert_eq!(said["serverInfo"]["name"], "handoff");
    // The resources are the one card of section 10, Cards.
    assert_eq!(
        said["capabilities"],
        json!({ "resources": {}, "tools": {} })
    );
    assert_eq!(said["instructions"], handoff_cli::mcp::CHAT_INSTRUCTIONS);
    assert!(
        !said["instructions"]
            .as_str()
            .unwrap()
            .contains("handoff_approve")
    );

    let tools = chat.tools();
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "handoff_send",
            "handoff_inbox",
            "handoff_accept",
            "handoff_read_approved",
            "handoff_thread",
            "handoff_wait",
            "handoff_reply",
            "handoff_release",
            "handoff_status",
            "handoff_approve"
        ]
    );
    // "`readOnlyHint` is true for `handoff_inbox`, `handoff_status`,
    // `handoff_thread`, and `handoff_wait`, and false for the other five."
    for tool in &tools[..9] {
        let name = tool["name"].as_str().unwrap();
        let read_only = matches!(
            name,
            "handoff_inbox" | "handoff_status" | "handoff_thread" | "handoff_wait"
        );
        assert_eq!(
            tool["annotations"],
            json!({ "readOnlyHint": read_only }),
            "{name}"
        );
    }
    // A chat names a target as any session does, in `to` (section 7,
    // Targets): the tools are the ones of section 10, with their inputs.
    for tool in [&tools[0], &tools[6]] {
        let inputs = tool["inputSchema"]["properties"].as_object().unwrap();
        assert!(
            !inputs.contains_key("device") && !inputs.contains_key("session"),
            "{tool}"
        );
    }
    // The card's tool is for the card alone.
    assert_eq!(
        tools[9]["_meta"],
        json!({ "ui": { "visibility": ["app"] } })
    );
    // None of the nine says who may see it: each is for the model. What
    // six of them say under `ui` is the card they name (section 10, Cards).
    for tool in &tools[..9] {
        assert!(tool["_meta"]["ui"].get("visibility").is_none(), "{tool}");
        let names_the_card = !matches!(
            tool["name"].as_str(),
            Some("handoff_thread" | "handoff_wait" | "handoff_release")
        );
        assert_eq!(
            tool["_meta"]["ui"]["resourceUri"] == "ui://handoff/card.html",
            names_the_card,
            "{tool}"
        );
    }
    // The card's tool names no card of its own.
    assert!(tools[9]["_meta"]["ui"].get("resourceUri").is_none());

    // An older revision is answered in that revision, and the newer
    // revision's probe as a method the server does not have (`200 OK`
    // with `Content-Type: application/json` and JSON-RPC `-32601`).
    let bearer = format!("Bearer {}", chat.access_token);
    let headers = [
        ("accept", "application/json, text/event-stream"),
        ("authorization", bearer.as_str()),
    ];
    let mut older = web::initialize_request(1);
    older["params"]["protocolVersion"] = json!("2025-06-18");
    let answer = device.wire.post_json("/mcp", &headers, &older).json();
    assert_eq!(
        answer["result"]["protocolVersion"], "2025-06-18",
        "{answer}"
    );
    let mut newer = web::initialize_request(1);
    newer["params"]["protocolVersion"] = json!("2026-07-28");
    let answer = device.wire.post_json("/mcp", &headers, &newer).json();
    assert_eq!(
        answer["result"]["protocolVersion"], "2025-11-25",
        "{answer}"
    );
    let probe = json!({
        "jsonrpc": "2.0", "id": 5, "method": "server/discover",
        "params": { "_meta": {
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientInfo": { "name": "probe", "version": "1" },
            "io.modelcontextprotocol/clientCapabilities": {}
        } }
    });
    let mut probe_headers = headers.to_vec();
    probe_headers.push(("mcp-protocol-version", "2026-07-28"));
    probe_headers.push(("mcp-method", "server/discover"));
    let reply = device.wire.post_json("/mcp", &probe_headers, &probe);
    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(reply.header("content-type"), Some("application/json"));
    let answer = reply.json();
    assert!(answer.get("result").is_none(), "{reply:?}");
    assert_eq!(answer["error"]["code"], -32601, "{reply:?}");

    // The server holds no stream open: a `GET` is not served.
    let reply = device.wire.get("/mcp", &headers);
    assert_eq!(reply.status, 405, "{reply:?}");

    // Tools that do not exist on web (`handoff_show`, `handoff_presence`, etc.).
    for absent in [
        "handoff_show",
        "handoff_presence",
        "handoff_invite",
        "handoff_connect",
    ] {
        let answer = chat.try_request("tools/call", json!({ "name": absent, "arguments": {} }));
        assert_eq!(answer["error"]["code"], -32602, "{absent}: {answer}");
    }
}

/// Section 14, Sessions: each connected chat is one session of the web
/// device, with the label `<device name>/<client name>`, announced while
/// the chat has called a tool in the last 10 minutes.
#[test]
fn a_chat_is_a_session_of_the_device_while_it_has_called_a_tool_lately() {
    let device = Device::start_with(|options| {
        options.announced_for = Duration::from_millis(600);
    });
    let mut chat = device.chat("Claude");
    // Connecting and listing the tools is no tool call.
    chat.tools();
    assert_eq!(device.front.sessions_open(), 0);
    assert_eq!(device.daemon.connections(), 0);

    let status = chat.call("handoff_status", json!({}));
    assert!(status.text.starts_with("Signed in: yes\n"), "{status:?}");
    assert_eq!(device.front.sessions_open(), 1);
    let hellos: Vec<Hello> = device
        .daemon
        .requests()
        .into_iter()
        .filter_map(|request| match request.call {
            Call::Hello(hello) => Some(hello),
            _ => None,
        })
        .collect();
    let [Hello::Web { session, client }] = hellos.as_slice() else {
        panic!("one session of the web device: {hellos:?}");
    };
    assert_eq!(client, "Claude");

    // A second call is the same session, on the same connection.
    chat.call("handoff_inbox", json!({}));
    assert_eq!(device.daemon.connections(), 1);

    // No tool call for as long as a session stays announced: it is closed.
    eventually("the session is closed", || {
        (device.front.sessions_open() == 0).then_some(())
    });
    // The next call opens it again, with the same id: the chat is the same
    // session for as long as its grant lives.
    chat.call("handoff_status", json!({}));
    assert_eq!(device.daemon.connections(), 2);
    let again = device
        .daemon
        .requests()
        .into_iter()
        .rev()
        .find_map(|request| match request.call {
            Call::Hello(Hello::Web { session, .. }) => Some(session),
            _ => None,
        });
    assert_eq!(again.as_ref(), Some(session));

    // Another chat is another session.
    let mut other = device.chat("ChatGPT");
    other.call("handoff_status", json!({}));
    let labels: Vec<String> = device
        .daemon
        .requests()
        .into_iter()
        .filter_map(|request| match request.call {
            Call::Hello(Hello::Web {
                session: other,
                client,
            }) if other != *session => Some(client),
            _ => None,
        })
        .collect();
    assert_eq!(labels, ["ChatGPT"]);
    assert!(
        device.daemon.faults().is_empty(),
        "{:?}",
        device.daemon.faults()
    );
}

/// A chat keeps its session id, and its connection to the daemon is closed
/// while it calls no tool. A daemon that has not yet noticed that the
/// connection before closed refuses the `hello`: the chat's call does not
/// fail for it.
#[test]
fn a_chat_that_calls_again_before_the_daemon_let_its_session_go_is_answered() {
    let device = Device::start_greeting(
        |_| {},
        |connection| {
            if connection <= 2 {
                error(
                    ErrorCode::Invalid,
                    "a session with this id is connected already",
                )
            } else {
                scripted_daemon::welcome()
            }
        },
    );
    let mut chat = device.chat("Claude");
    let status = chat.call("handoff_status", json!({}));
    assert!(!status.is_error, "{status:?}");
    assert!(status.text.starts_with("Signed in: yes\n"), "{status:?}");
    assert_eq!(device.daemon.connections(), 3);
}

/// Section 14, "What the tools do differently": "`files` in `handoff_send`
/// and `handoff_reply` is refused".
#[test]
fn files_are_refused_from_a_chat() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    let sent = chat.call(
        "handoff_send",
        json!({ "to": "elena", "subject": "s", "body": "b", "files": ["/etc/passwd"] }),
    );
    assert!(sent.is_error, "{sent:?}");
    assert!(
        sent.text
            .starts_with("`files` is refused: a chat has no working directory"),
        "{sent:?}"
    );
    let replied = chat.call(
        "handoff_reply",
        json!({ "id": ID, "body": "b", "status": "done", "files": ["notes.txt"] }),
    );
    assert!(replied.is_error, "{replied:?}");
    assert!(
        replied.text.starts_with("`files` is refused"),
        "{replied:?}"
    );
    // The daemon was asked to send nothing.
    assert!(
        !device
            .asked()
            .iter()
            .any(|what| what == "send" || what == "reply")
    );

    // Without files, and with an empty list, a chat sends.
    let sent = chat.call(
        "handoff_send",
        json!({ "to": "elena", "subject": "s", "body": "b" }),
    );
    assert_eq!(
        (sent.is_error, sent.text.as_str()),
        (false, format!("{OTHER_ID} sent").as_str())
    );
    let sent = chat.call(
        "handoff_reply",
        json!({ "id": ID, "body": "b", "status": "done", "files": [] }),
    );
    assert!(!sent.is_error, "{sent:?}");
    let asked = device.asked();
    assert_eq!(asked.iter().filter(|what| *what == "send").count(), 1);
    assert_eq!(asked.iter().filter(|what| *what == "reply").count(), 1);
    // As the session it is, and never as the device.
    assert!(!asked.iter().any(|what| what == "hello:cli"), "{asked:?}");
}

// ----- Approving on the web -----

/// Requirement 13: "None of the six tools approves." Whatever a chat calls
/// and declares, the device is never asked to accept for it, and the chat
/// is given nothing of the message.
#[test]
fn req_13_no_tool_call_of_a_chat_approves_a_message() {
    let device = Device::start_with(|options| options.config.card_approval = false);
    let mut chat = device.chat("Claude");
    // The connector declared that it can show a form. It is sent none.
    let needed = chat.call("handoff_accept", json!({ "id": ID }));
    assert!(!needed.is_error, "{needed:?}");
    assert_eq!(
        needed.text,
        format!("Approval needed: ask your user to open `https://web.test/approve/{ID}`")
    );
    // Arguments that claim an approval count for nothing.
    for arguments in [
        json!({ "id": ID, "approved": true }),
        json!({ "id": ID, "decision": "Accept" }),
        json!({ "id": ID, "taking_over": true, "token": "x" }),
    ] {
        let again = chat.call("handoff_accept", arguments);
        assert_eq!(again.text, needed.text);
    }
    for (tool, arguments) in [
        ("handoff_inbox", json!({})),
        ("handoff_status", json!({})),
        ("handoff_read_approved", json!({ "id": ID })),
        ("handoff_thread", json!({ "id": ID })),
        ("handoff_wait", json!({ "id": ID, "timeout_seconds": 1 })),
        ("handoff_release", json!({ "id": ID })),
        (
            "handoff_reply",
            json!({ "id": ID, "body": "done", "status": "done" }),
        ),
        (
            "handoff_send",
            json!({ "to": "elena", "subject": "s", "body": "b" }),
        ),
    ] {
        let result = chat.call(tool, arguments);
        assert!(!result.result.to_string().contains(BODY_MARKER), "{tool}");
    }
    assert!(!device.asked_to_accept(), "{:?}", device.asked());
    // A chat's session speaks to the daemon as the session it is: nothing
    // here spoke as the device.
    assert!(!device.asked().iter().any(|what| what == "hello:cli"));

    // A message that is over is not asked about.
    device.world.state(MessageState::Cancelled);
    let over = chat.call("handoff_accept", json!({ "id": ID }));
    assert!(
        over.is_error && over.text.starts_with("closed: "),
        "{over:?}"
    );
    // One that does not exist is the daemon's word.
    let none = chat.call("handoff_accept", json!({ "id": OTHER_ID }));
    assert!(
        none.is_error && none.text.starts_with("not_found: "),
        "{none:?}"
    );
    assert!(!device.asked_to_accept());
}

/// Section 14: "`handoff_accept` returns content only for a message the
/// owner approved". Once the device recorded the owner's approval, a chat
/// is given the content, as a session that claims nothing.
#[test]
fn req_13_a_chat_is_given_content_only_for_what_the_device_recorded_as_approved() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    assert!(
        chat.call("handoff_accept", json!({ "id": ID }))
            .text
            .starts_with("Approval needed: ")
    );
    assert!(!device.asked_to_accept());

    device.world.approved_at_the_device();
    let given = chat.call("handoff_accept", json!({ "id": ID }));
    assert!(!given.is_error, "{given:?}");
    assert!(
        given
            .text
            .starts_with(&format!("Handoff {ID} from {SENDER} (verified contact)"))
    );
    assert!(given.text.contains(BODY_MARKER));
    // "The result states only how many files were saved on the web device, with
    // no directory path."
    assert!(
        given
            .text
            .contains("Files saved, not executed: 1 file saved on your web device"),
        "{given:?}"
    );
    assert!(
        given.text.contains("Full message saved on your web device"),
        "{given:?}"
    );
    assert!(
        !given.text.contains("/inbox/") && !given.text.contains("message.md"),
        "{given:?}"
    );
    assert!(given.meta.is_none(), "{given:?}");
    // The chat's request rests on the device's approval, and says so: the
    // daemon then claims nothing for the chat.
    let accepts: Vec<String> = device
        .asked()
        .into_iter()
        .filter(|what| what.starts_with("accept:"))
        .collect();
    assert_eq!(accepts, ["accept:true"]);
    assert!(!device.asked().iter().any(|what| what == "hello:cli"));

    // When the daemon says that no approval stands, nothing is returned.
    *device.world.accept.lock().unwrap() = error(
        ErrorCode::ApprovalNeeded,
        "no approval given at the terminal of this device stands for this message",
    );
    let refused = chat.call("handoff_accept", json!({ "id": ID }));
    assert!(refused.is_error, "{refused:?}");
    assert!(refused.text.starts_with("approval_needed: "), "{refused:?}");
    assert!(!refused.result.to_string().contains(BODY_MARKER));
}

/// Section 14, the page, and acceptance test 30: "A request to that page
/// without the owner's session, a `POST` without the form's token ...
/// approve nothing."
#[test]
fn req_13_the_page_approves_only_for_the_owner_with_the_forms_token() {
    let device = Device::start();
    let address = format!("/approve/{ID}");

    // Without the owner's session the page shows nothing of the message.
    let mut stranger = device.browser();
    let page = stranger.open(&address);
    assert!(web::is_sign_in(&page));
    for part in ["elena", "Point", "load balancer", "2 KB"] {
        assert!(!page.body.contains(part), "{part}");
    }
    assert!(device.asked().is_empty(), "nothing was asked of the daemon");
    // Nor does it say whether there is such a message.
    let nothing = stranger.open(&format!("/approve/{OTHER_ID}"));
    assert!(web::is_sign_in(&nothing));
    assert_eq!(stranger.open("/approve/not-an-id").status, 404);
    // A `POST` without the owner's session approves nothing, whatever it
    // carries.
    for fields in [
        vec![("decision", "accept")],
        vec![("decision", "accept"), ("token", "AAAA")],
    ] {
        let refused = stranger.submit(&address, &fields);
        assert_eq!(refused.status, 403, "{refused:?}");
    }
    let refused = device
        .wire
        .post_form(&address, &[], &[("decision", "accept")]);
    assert_eq!(refused.status, 403);
    assert!(!device.asked_to_accept());

    // The owner is shown the question of section 10: the verified line,
    // then the subject, last, as text.
    let mut owner = device.owners_browser();
    let page = owner.open(&address);
    assert_eq!(page.status, 200);
    assert!(
        page.body.contains(
            "<pre>Accept handoff from elena@localhost? 1 file, 2 KB.\n\
             Subject: &quot;Point &lt;b&gt;api&lt;/b&gt; at the new &#39;load balancer&#39; \
             &amp; more&quot;</pre>"
        ),
        "{}",
        page.body
    );
    assert!(!page.body.contains("<b>api</b>"));
    assert!(!page.body.contains(BODY_MARKER));
    assert!(page.body.contains("value=\"accept\">Accept</button>"));
    assert!(page.body.contains("value=\"decline\">Decline</button>"));
    let token = page.hidden("token").unwrap();

    // The owner's session without the form's token approves nothing.
    for fields in [
        vec![("decision", "accept")],
        vec![("decision", "accept"), ("token", "")],
        vec![("decision", "accept"), ("token", "AAAA")],
    ] {
        let refused = owner.submit(&address, &fields);
        assert_eq!(refused.status, 403, "{fields:?}: {refused:?}");
    }
    // The token of the form for another message does not fit this one.
    let other_form = owner.submit(
        &format!("/approve/{OTHER_ID}"),
        &[("decision", "accept"), ("token", &token)],
    );
    assert_eq!(other_form.status, 403);
    // The form's token with another browser's session does not fit.
    let mut second_owner = device.owners_browser();
    let refused = second_owner.submit(&address, &[("decision", "accept"), ("token", &token)]);
    assert_eq!(refused.status, 403);
    // Neither Accept nor Decline, and Decline: nothing is accepted.
    let refused = owner.submit(&address, &[("decision", "yes"), ("token", &token)]);
    assert_eq!(refused.status, 403);
    let declined = owner.submit(&address, &[("decision", "decline"), ("token", &token)]);
    assert_eq!(declined.status, 200);
    assert!(
        declined
            .body
            .contains("Not accepted. The message stays waiting.")
    );
    assert!(!device.asked_to_accept(), "{:?}", device.asked());

    // Accept: the device accepts, as `handoff accept` at its terminal does.
    let accepted = owner.submit(&address, &[("decision", "accept"), ("token", &token)]);
    assert_eq!(accepted.status, 200, "{accepted:?}");
    assert!(
        accepted
            .body
            .contains(&format!("Accepted <code>{ID}</code> from elena@localhost."))
    );
    assert!(
        !accepted.body.contains(BODY_MARKER),
        "the page shows no body"
    );
    let asked = device.asked();
    let at = asked
        .iter()
        .position(|what| what == "accept:false")
        .expect("the device accepted");
    // As the device itself, which looks at the message once more first.
    assert_eq!(asked[at - 2..at], ["hello:cli", "describe"], "{asked:?}");
    assert_eq!(
        asked
            .iter()
            .filter(|what| what.starts_with("accept:"))
            .count(),
        1
    );

    // What the daemon refuses is said, and nothing more.
    *device.world.accept.lock().unwrap() = error(
        ErrorCode::AlreadyClaimed,
        "another session holds this message",
    );
    let refused = owner.submit(&address, &[("decision", "accept"), ("token", &token)]);
    assert_eq!(refused.status, 409);
    assert!(
        refused
            .body
            .contains("Not accepted: another session holds this message")
    );
}

/// Section 14: "A page ... for a message that does not wait, that is not
/// for this device, or that does not exist says only that there is nothing
/// to approve."
#[test]
fn a_page_for_a_message_that_does_not_wait_says_only_that_there_is_nothing_to_approve() {
    let device = Device::start();
    let mut owner = device.owners_browser();
    let said = |page: &Reply| {
        assert_eq!(page.status, 404, "{page:?}");
        assert!(
            page.body
                .contains("<p>There is nothing to approve here.</p>"),
            "{page:?}"
        );
        assert!(!page.body.contains("elena") && !page.body.contains("Point"));
        assert!(!page.body.contains("<form"));
    };
    said(&owner.open(&format!("/approve/{OTHER_ID}")));
    said(&owner.open("/approve/not-an-id"));
    for state in [
        MessageState::Claimed,
        MessageState::Done,
        MessageState::Cancelled,
        MessageState::Expired,
    ] {
        device.world.state(state);
        said(&owner.open(&format!("/approve/{ID}")));
    }
    assert!(!device.asked_to_accept());
}

/// Section 14: "A page or a card for a message ... that is not for this
/// device ... says only that there is nothing to approve." Neither the page
/// nor the card makes the device accept a message that names another
/// device, also with a form's token or a card's token that was given while
/// nothing said so.
#[test]
fn req_13_a_message_for_another_device_is_not_approved_on_the_page_or_in_the_card() {
    let device = Device::start();
    let address = format!("/approve/{ID}");
    let mut owner = device.owners_browser();
    let mut chat = device.chat("Claude");
    // A form's token and a card's token for the message.
    let form = owner
        .open(&address)
        .hidden("token")
        .expect("the form's token");
    let card = chat
        .call("handoff_accept", json!({ "id": ID }))
        .meta
        .unwrap()["handoff/approval"]
        .as_str()
        .unwrap()
        .to_owned();

    device.world.for_another_device();
    let page = owner.open(&address);
    assert_eq!(page.status, 404, "{page:?}");
    assert!(
        page.body
            .contains("<p>There is nothing to approve here.</p>")
    );
    assert!(!page.body.contains("elena") && !page.body.contains("<form"));
    let refused = owner.submit(&address, &[("decision", "accept"), ("token", &form)]);
    assert_eq!(refused.status, 404, "{refused:?}");
    assert!(refused.body.contains("There is nothing to approve here."));
    let refused = chat.call(
        "handoff_approve",
        json!({ "id": ID, "token": card, "decision": "Accept" }),
    );
    assert!(refused.is_error, "{refused:?}");
    assert!(
        refused.text.contains("there is nothing to approve"),
        "{refused:?}"
    );
    assert!(!refused.result.to_string().contains(BODY_MARKER));
    assert!(!device.asked_to_accept(), "{:?}", device.asked());
}

/// Section 14, the card: the token is given in `_meta` with an "Approval
/// needed" result, and `handoff_approve` approves only with it.
#[test]
fn req_13_the_card_approves_only_with_the_token_the_device_gave_it() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    let mut other = device.chat("ChatGPT");
    let approve = |chat: &mut Connector, arguments: Value| chat.call("handoff_approve", arguments);

    let needed = chat.call("handoff_accept", json!({ "id": ID }));
    assert!(!needed.is_error);
    // The text is the sentence, and holds nothing of the token.
    assert_eq!(
        needed.text,
        format!("Approval needed: ask your user to open `https://web.test/approve/{ID}`")
    );
    // The card is given what a notice may hold before acceptance. Never a
    // body.
    assert_eq!(
        needed.structured,
        Some(json!({
            "view": "approval",
            "id": ID,
            "url": format!("https://web.test/approve/{ID}"),
            "from": SENDER,
            "subject": SUBJECT,
            "files": 1,
            "bytes": 2048,
        }))
    );
    // The token: 32 random bytes as base64url, in `_meta` and nowhere else.
    let meta = needed.meta.clone().expect("the card's token");
    let token = meta["handoff/approval"]
        .as_str()
        .expect("a token")
        .to_owned();
    assert_eq!(meta, json!({ "handoff/approval": token }));
    assert_eq!(token.len(), 43);
    assert_eq!(
        handoff_core::encoding::b64_decode("token", &token)
            .unwrap()
            .len(),
        32
    );
    assert!(!needed.text.contains(&token));
    assert!(
        !needed
            .structured
            .as_ref()
            .unwrap()
            .to_string()
            .contains(&token)
    );
    // Each result brings a token of its own.
    let second = chat.call("handoff_accept", json!({ "id": ID }));
    let second_token = second.meta.unwrap()["handoff/approval"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(second_token, token);
    // No other result brings one.
    for (tool, arguments) in [("handoff_inbox", json!({})), ("handoff_status", json!({}))] {
        assert!(chat.call(tool, arguments).meta.is_none(), "{tool}");
    }

    // Without the token, and with what is not the token, nothing.
    let refused = approve(&mut chat, json!({ "id": ID, "decision": "Accept" }));
    assert!(
        refused.is_error && refused.text.contains("Nothing was approved"),
        "{refused:?}"
    );
    let refused = approve(
        &mut chat,
        json!({ "id": ID, "token": token, "decision": "accept" }),
    );
    assert!(refused.is_error && refused.text.contains("`decision` is Accept or Decline"));
    let refused = approve(
        &mut chat,
        json!({ "id": "x", "token": token, "decision": "Accept" }),
    );
    assert!(refused.is_error, "{refused:?}");
    for wrong in ["", "wrong", &"A".repeat(43)] {
        let refused = approve(
            &mut chat,
            json!({ "id": ID, "token": wrong, "decision": "Accept" }),
        );
        assert!(
            refused.is_error && refused.text.starts_with("Not approved: "),
            "{refused:?}"
        );
        assert!(!refused.result.to_string().contains(BODY_MARKER));
    }
    // A token given to one session does not work from another.
    let refused = approve(
        &mut other,
        json!({ "id": ID, "token": token, "decision": "Accept" }),
    );
    assert!(
        refused.is_error && refused.text.starts_with("Not approved: "),
        "{refused:?}"
    );
    assert!(!device.asked_to_accept(), "{:?}", device.asked());

    // The right token, from the session it was given to: the device
    // accepts, as it does for the page. Four wrong tokens were counted for
    // the message, which cancels nothing.
    let approved = approve(
        &mut chat,
        json!({ "id": ID, "token": token, "decision": "Accept" }),
    );
    assert!(!approved.is_error, "{approved:?}");
    assert_eq!(
        approved.text,
        format!("Accepted {ID}. Call handoff_accept with this id to read it.")
    );
    assert!(!approved.result.to_string().contains(BODY_MARKER));
    let asked = device.asked();
    let at = asked
        .iter()
        .position(|what| what == "accept:false")
        .expect("the device accepted");
    // As the device itself, which looks at the message once more first.
    assert_eq!(asked[at - 2..at], ["hello:cli", "describe"], "{asked:?}");
    // Once.
    let again = approve(
        &mut chat,
        json!({ "id": ID, "token": token, "decision": "Accept" }),
    );
    assert!(
        again.is_error && again.text.starts_with("Not approved: "),
        "{again:?}"
    );
    assert_eq!(
        device
            .asked()
            .iter()
            .filter(|what| *what == "accept:false")
            .count(),
        1
    );

    // `handoff_accept` then returns the content.
    device.world.approved_at_the_device();
    let given = chat.call("handoff_accept", json!({ "id": ID }));
    assert!(given.text.contains(BODY_MARKER), "{given:?}");
    assert!(given.meta.is_none());
}

/// Section 14: "A wrong, used or late token approves nothing, and five wrong
/// tokens for one message cancel every token given for it."
#[test]
fn req_13_a_late_token_approves_nothing_and_five_wrong_tokens_cancel_every_token() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    let token_of = |chat: &mut Connector| {
        chat.call("handoff_accept", json!({ "id": ID }))
            .meta
            .expect("a token")["handoff/approval"]
            .as_str()
            .unwrap()
            .to_owned()
    };

    // Late: "good for 10 minutes".
    let token = token_of(&mut chat);
    device.later(10 * 60);
    let late = chat.call(
        "handoff_approve",
        json!({ "id": ID, "token": token, "decision": "Accept" }),
    );
    assert!(
        late.is_error && late.text.starts_with("Not approved: "),
        "{late:?}"
    );
    assert!(!device.asked_to_accept());

    // Decline uses the token up, and accepts nothing.
    let token = token_of(&mut chat);
    let declined = chat.call(
        "handoff_approve",
        json!({ "id": ID, "token": token, "decision": "Decline" }),
    );
    assert!(!declined.is_error, "{declined:?}");
    assert_eq!(
        declined.text,
        "Not accepted: your user chose Decline. The message stays waiting."
    );
    let again = chat.call(
        "handoff_approve",
        json!({ "id": ID, "token": token, "decision": "Accept" }),
    );
    assert!(again.is_error);
    assert!(!device.asked_to_accept());

    // Five wrong tokens cancel every token given for the message.
    let first = token_of(&mut chat);
    let second = token_of(&mut chat);
    for _ in 0..5 {
        let wrong = chat.call(
            "handoff_approve",
            json!({ "id": ID, "token": "wrong", "decision": "Accept" }),
        );
        assert!(wrong.is_error);
    }
    for token in [first, second] {
        let cancelled = chat.call(
            "handoff_approve",
            json!({ "id": ID, "token": token, "decision": "Accept" }),
        );
        assert!(
            cancelled.is_error && cancelled.text.starts_with("Not approved: "),
            "{cancelled:?}"
        );
    }
    assert!(!device.asked_to_accept(), "{:?}", device.asked());
    // The page is still there, and a token given afterwards is good.
    let token = token_of(&mut chat);
    let approved = chat.call(
        "handoff_approve",
        json!({ "id": ID, "token": token, "decision": "Accept" }),
    );
    assert!(!approved.is_error, "{approved:?}");
}

/// Section 14: "`HANDOFF_WEB_CARD_APPROVAL=off` turns the card's approval
/// off: no token is given, `handoff_approve` refuses, and the page is the
/// only way on the web."
#[test]
fn req_13_with_the_cards_approval_turned_off_no_token_is_given_and_the_tool_refuses() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    let token = chat
        .call("handoff_accept", json!({ "id": ID }))
        .meta
        .unwrap()["handoff/approval"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(chat);

    let off = Device::start_with(|options| options.config.card_approval = false);
    let mut chat = off.chat("Claude");
    let needed = chat.call("handoff_accept", json!({ "id": ID }));
    assert!(needed.text.starts_with("Approval needed: "));
    assert!(needed.meta.is_none(), "{needed:?}");
    assert!(!needed.result.to_string().contains("handoff/approval"));
    assert_eq!(needed.structured.as_ref().unwrap()["view"], "approval");
    for token in [token.as_str(), "", "wrong"] {
        let refused = chat.call(
            "handoff_approve",
            json!({ "id": ID, "token": token, "decision": "Accept" }),
        );
        assert!(refused.is_error, "{refused:?}");
        assert!(
            refused
                .text
                .starts_with("Approval in the card is turned off"),
            "{refused:?}"
        );
    }
    assert!(!off.asked_to_accept());
    // The page is the way.
    let mut owner = off.owners_browser();
    let address = format!("/approve/{ID}");
    let page = owner.open(&address);
    let form = page.hidden("token").unwrap();
    let accepted = owner.submit(&address, &[("decision", "accept"), ("token", &form)]);
    assert_eq!(accepted.status, 200);
    assert!(off.asked().iter().any(|what| what == "accept:false"));
}

/// Section 14, Operation: "`handoff web` does not start without it", and
/// what it says when its settings cannot be read. The real command.
#[test]
fn handoff_web_does_not_start_without_its_address() {
    let sandbox = Sandbox::set_up();
    let outcome = sandbox.run(&["web"]);
    assert_eq!(outcome.status, 1, "{outcome:?}");
    assert_eq!(outcome.stdout, "");
    assert!(
        outcome.stderr.starts_with("HANDOFF_WEB_URL is not set."),
        "{outcome:?}"
    );
    for (name, value, said) in [
        (
            "HANDOFF_WEB_URL",
            "http://handoff.example.com",
            "HANDOFF_WEB_URL must be https://",
        ),
        (
            "HANDOFF_WEB_BIND",
            "localhost",
            "HANDOFF_WEB_BIND must be an IPv4 address",
        ),
        (
            "HANDOFF_WEB_PORT",
            "http",
            "HANDOFF_WEB_PORT must be a number",
        ),
        (
            "HANDOFF_WEB_CARD_APPROVAL",
            "maybe",
            "HANDOFF_WEB_CARD_APPROVAL must be on or off",
        ),
        (
            "HANDOFF_WEB_REDIRECTS",
            "http://evil.example/cb",
            "entry 1 of HANDOFF_WEB_REDIRECTS",
        ),
    ] {
        let mut command = sandbox.command(&["web"]);
        command
            .env("HANDOFF_WEB_URL", "https://web.test")
            .env(name, value);
        let outcome = cli::run(&mut command, None);
        assert_eq!(outcome.status, 1, "{name}: {outcome:?}");
        assert!(outcome.stderr.starts_with(said), "{name}: {outcome:?}");
    }
    // A folder that is not signed in is answered with the hint.
    let empty = Sandbox::new();
    for args in [&["web"][..], &["web", "code"], &["web", "clients"]] {
        let outcome = empty.run(args);
        assert_eq!(outcome.status, 1);
        assert_eq!(outcome.stderr, format!("{}\n", cli::INIT_HINT));
        assert!(!empty.home.root().exists(), "nothing was created");
    }
}

// ----- The card (section 10, Cards) -----

/// Section 12, acceptance test 31, on a web device: "The card is served
/// with its type, holds no outside address, and shows a subject that
/// contains markup as text." Section 10, Cards: the server offers the one
/// resource "on the stdio front and on the web device alike".
///
/// The card is read over HTTP with a chat's token, and it is the same file
/// the stdio front serves. Then the device's own "Approval needed" result,
/// for a message whose subject holds markup, and the script of the card it
/// served are run together under Node (`tests/support/card.rs`): the page
/// holds the two lines of the question, with the subject as text, and
/// Accept sends `handoff_approve` what the real device then approves with.
#[test]
fn e2e_31_a_web_device_serves_the_same_card_and_its_approval_card_shows_markup_as_text() {
    let device = Device::start();
    let mut chat = device.chat("Claude");

    // Served with its type, to a chat with a token and to nobody else.
    let read = json!({
        "jsonrpc": "2.0", "id": 1, "method": "resources/read",
        "params": { "uri": "ui://handoff/card.html" }
    });
    let reply = device.wire.post_json(
        "/mcp",
        &[("accept", "application/json, text/event-stream")],
        &read,
    );
    assert_eq!(reply.status, 401, "{reply:?}");

    let listed = chat.request("resources/list", Value::Null);
    assert_eq!(
        listed["resources"],
        json!([{
            "uri": "ui://handoff/card.html",
            "name": "handoff card",
            "description": listed["resources"][0]["description"],
            "mimeType": "text/html;profile=mcp-app",
        }])
    );
    let read = chat.request("resources/read", json!({ "uri": "ui://handoff/card.html" }));
    let contents = read["contents"].as_array().expect("contents");
    assert_eq!(contents.len(), 1, "{read}");
    assert_eq!(contents[0]["uri"], "ui://handoff/card.html");
    assert_eq!(contents[0]["mimeType"], "text/html;profile=mcp-app");
    assert!(contents[0].get("_meta").is_none(), "{read}");
    let html = contents[0]["text"].as_str().expect("the card's text");
    // The same file as on the stdio front.
    assert_eq!(html, handoff_cli::mcp::card::HTML);
    // No outside address.
    assert_eq!(card::outside(html), Vec::<&str>::new());
    // Another address is a resource that does not exist.
    let answer = chat.try_request(
        "resources/read",
        json!({ "uri": "ui://handoff/other.html" }),
    );
    assert_eq!(answer["error"]["code"], -32002, "{answer}");

    // The subject of the scripted message holds markup, quotes and an
    // ampersand. The device's result for it, as a chat's host gets it.
    assert!(SUBJECT.contains("<b>api</b>") && SUBJECT.contains('"') && SUBJECT.contains('&'));
    let needed = chat.call("handoff_accept", json!({ "id": ID }));
    let token = needed.meta.as_ref().expect("the card's token")["handoff/approval"]
        .as_str()
        .unwrap()
        .to_owned();
    let approved = json!({ "result": { "content": [{ "type": "text", "text": "Accepted." }] } });
    let mut scene = card::scene_with(
        "the approval card",
        &needed.result,
        json!([card::click("Accept"), card::snapshot("after")]),
    );
    scene["answers"] = json!({ "tools/call:handoff_approve": [approved] });
    let Some(played) = card::play(
        html,
        &json!([scene]),
        "acceptance test 31 on a web device: the approval card shows a subject that contains \
         markup as text",
    ) else {
        return;
    };
    let shown = played[0].sound();

    // The two lines of section 10's accept gate, the subject last, as text.
    let question = handoff_cli::framing::approval_question(&handoff_cli::framing::Notice {
        id: &id(ID),
        from: &Address::parse(SENDER).unwrap(),
        subject: SUBJECT,
        files: 1,
        bytes: 2_048,
    });
    let lines: Vec<&str> = question.lines().collect();
    assert_eq!(
        lines[1],
        "Subject: \"Point <b>api</b> at the new 'load balancer' & more\""
    );
    let texts = shown.texts("shown");
    let first = texts
        .iter()
        .position(|text| text == lines[0])
        .unwrap_or_else(|| panic!("{texts:?}"));
    assert_eq!(texts[first + 1], lines[1], "{texts:?}");
    assert_eq!(
        texts[first + 2..],
        ["Accept", "Decline", "Open the approval page"],
        "{texts:?}"
    );
    // No element is one the subject named.
    assert!(
        !shown.0["created"].as_array().unwrap().contains(&json!("b")),
        "{}",
        shown.0["created"]
    );
    // Nothing the card shows is the token.
    assert!(!texts.join("\n").contains(&token));

    // Accept in the card: `handoff_approve` with the id, the token of this
    // result and the choice. The real device approves with exactly that.
    let called = shown.called();
    assert_eq!(
        called,
        [(
            "handoff_approve".to_owned(),
            json!({ "id": ID, "token": token, "decision": "Accept" })
        )]
    );
    assert!(!device.asked_to_accept());
    let answer = chat.call("handoff_approve", called[0].1.clone());
    assert!(!answer.is_error, "{answer:?}");
    assert_eq!(
        answer.text,
        format!("Accepted {ID}. Call handoff_accept with this id to read it.")
    );
    assert!(device.asked_to_accept(), "{:?}", device.asked());
    // After Accept the card puts the sentence into the chat, and the agent
    // then reads the message with `handoff_accept`.
    assert_eq!(shown.said(), [format!("Accept handoff {ID}")]);
}

/// Section 10, Cards, on a web device, and requirement 13: message content
/// reaches a chat only after the owner approved that message, and then as
/// section 10 frames it. What a chat's result holds beside its text, for
/// every tool: before the owner approved, nothing of the message but what
/// a notice may hold, and never a body, before or after. The body is in
/// the text of `handoff_accept`, between its markers, and in no view.
#[test]
fn req_13_what_a_chat_is_given_beside_the_text_never_holds_a_body() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    let members = |value: &Value| {
        let mut names: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
        names.sort_unstable();
        names.join(",")
    };

    let inbox = chat.call("handoff_inbox", json!({}));
    assert_eq!(
        inbox.structured,
        Some(json!({ "view": "inbox", "waiting": [], "held": [], "sent": [], "connections": [] }))
    );
    let status = chat.call("handoff_status", json!({}));
    assert_eq!(
        status.structured,
        Some(json!({
            "view": "status", "address": "finley", "devices": [], "sessions": []
        }))
    );
    // The script's listing holds nothing that was sent: a send says whom
    // the call named, and a reply nothing of the recipient.
    let sent = chat.call(
        "handoff_send",
        json!({ "to": "macbook@finley", "subject": "s", "body": BODY_MARKER }),
    );
    assert_eq!(
        sent.structured,
        Some(json!({
            "view": "sent", "id": OTHER_ID, "to": "macbook@finley", "state": "sent",
            "for": "macbook"
        }))
    );
    let replied = chat.call("handoff_reply", json!({ "id": ID, "body": "Done." }));
    assert_eq!(
        replied.structured,
        Some(json!({ "view": "sent", "id": OTHER_ID, "state": "sent" }))
    );
    // `handoff_release` names no card.
    let released = chat.call("handoff_release", json!({ "id": ID }));
    assert!(released.structured.is_none(), "{released:?}");
    // An error result holds nothing beside its text.
    for (tool, arguments) in [
        (
            "handoff_send",
            json!({ "to": "elena", "subject": "s", "body": "b", "files": ["a.txt"] }),
        ),
        ("handoff_accept", json!({ "id": OTHER_ID })),
        ("handoff_accept", json!({ "id": "not an id" })),
    ] {
        let refused = chat.call(tool, arguments);
        assert!(refused.is_error, "{refused:?}");
        assert_eq!(members(&refused.result), "content,isError", "{tool}");
    }

    // A waiting message the daemon's listing marks as approved where it was
    // sent (section 7): the item of the inbox view says so, and holds
    // nothing else of the message than any item does.
    let waiting = MessageLine {
        id: id(ID),
        thread: id(ID),
        re: None,
        status: None,
        peer: Address::parse(scripted_daemon::ADDRESS).unwrap(),
        subject: SUBJECT.to_owned(),
        state: LineState::Hub(MessageState::Waiting),
        created: handoff_core::time::Timestamp::from_unix(unix_now() - 3 * 60 * 60 - 60).unwrap(),
        files: 1,
        bytes: 2_048,
        delivered: false,
        held_here: false,
        accepted: false,
        target: None,
        approved_where_sent: true,
    };
    device.world.inbox.lock().unwrap().waiting = vec![waiting.clone()];
    let marked = chat.call("handoff_inbox", json!({}));
    assert_eq!(
        marked.structured,
        Some(json!({
            "view": "inbox",
            "waiting": [{
                "id": ID, "from": "finley", "state": "waiting", "age": "3h",
                "files": 1, "bytes": 2048, "subject": SUBJECT, "approved": true
            }],
            "held": [], "sent": [], "connections": []
        }))
    );
    assert!(
        marked.text.contains("  approved where it was sent\n"),
        "{marked:?}"
    );
    // Without the daemon's mark the item has no such member.
    device.world.inbox.lock().unwrap().waiting[0].approved_where_sent = false;
    let unmarked = chat.call("handoff_inbox", json!({}));
    assert!(
        unmarked.structured.as_ref().unwrap()["waiting"][0]
            .get("approved")
            .is_none(),
        "{unmarked:?}"
    );
    *device.world.inbox.lock().unwrap() = InboxView::default();

    // A send that the owner is to approve where it is sent (section 14,
    // "Approving where a chat sends"): the id the device made, the address
    // of its page, the device by its id and its name, the label and the
    // subject. Never the body of what is kept.
    *device.world.describe_send.lock().unwrap() = ok(&SendApproval {
        device: DeviceId::parse(SERVER_DEVICE).unwrap(),
        device_name: "build server".to_owned(),
        session: Some("build server/api".to_owned()),
        subject: SUBJECT.to_owned(),
    });
    let mut asking = send_arguments();
    asking["session"] = json!("build server/api");
    let asked = chat.call("handoff_send", asking);
    let (kept_id, _) = kept(&asked);
    assert_eq!(
        asked.structured,
        Some(json!({
            "view": "send_approval",
            "id": kept_id,
            "url": format!("https://web.test/send/{kept_id}"),
            "device": { "id": SERVER_DEVICE, "name": "build server" },
            "session": "build server/api",
            "subject": SUBJECT,
        }))
    );
    assert_eq!(
        members(&asked.result),
        "_meta,content,isError,structuredContent"
    );
    assert!(!asked.result.to_string().contains(BODY_MARKER), "{asked:?}");
    assert!(!asked.result.to_string().contains("Run it."), "{asked:?}");

    // Before the owner approved: what a notice may hold, and no more.
    let needed = chat.call("handoff_accept", json!({ "id": ID }));
    assert_eq!(
        members(needed.structured.as_ref().unwrap()),
        "bytes,files,from,id,subject,url,view"
    );
    assert_eq!(
        members(&needed.result),
        "_meta,content,isError,structuredContent"
    );
    // Nothing a chat was given so far holds the content of the message.
    for given in [&inbox, &status, &sent, &replied, &released, &needed] {
        let written = given.result.to_string();
        for part in ["Point it there", "records.csv", "message.md"] {
            assert!(!written.contains(part), "{part}: {written}");
        }
    }
    assert!(!needed.result.to_string().contains(BODY_MARKER));
    assert!(!device.asked_to_accept());
    // With the card's approval turned off the view is the same, and the
    // token is not given.
    let off = Device::start_with(|options| options.config.card_approval = false);
    let mut other = off.chat("Claude");
    let plain = other.call("handoff_accept", json!({ "id": ID }));
    assert_eq!(plain.structured, needed.structured);
    assert_eq!(members(&plain.result), "content,isError,structuredContent");

    // After the owner approved, at the device: who it is from and how many
    // files were saved, never a name, and never the body. The body is in
    // the text, between its markers, and nowhere else in the result.
    device.world.approved_at_the_device();
    let given = chat.call("handoff_accept", json!({ "id": ID }));
    assert_eq!(
        given.structured,
        Some(json!({ "view": "accepted", "id": ID, "from": SENDER, "files": 1 }))
    );
    assert!(given.meta.is_none(), "{given:?}");
    assert!(
        given
            .text
            .contains(&format!("\nPoint it there.\n{BODY_MARKER}\nhandoff-"))
    );
    assert_eq!(given.result.to_string().matches(BODY_MARKER).count(), 1);
    assert_eq!(
        given.result.to_string().matches("Point it there").count(),
        1
    );
    assert!(
        given
            .text
            .contains("Files saved, not executed: 1 file saved on your web device")
            && given.text.contains("Full message saved on your web device"),
        "{given:?}"
    );
    assert!(
        !given.text.contains("/inbox/") && !given.text.contains("message.md"),
        "{given:?}"
    );

    // No view of any tool holds anything of a body, also not afterwards,
    // and not the body a chat itself gave `handoff_send`.
    let later = [
        chat.call("handoff_inbox", json!({})),
        chat.call("handoff_status", json!({})),
        chat.call(
            "handoff_reply",
            json!({ "id": ID, "body": "It is done.", "status": "done" }),
        ),
    ];
    let before = [
        &inbox, &status, &sent, &replied, &marked, &unmarked, &asked, &needed, &plain,
    ];
    for called in before.into_iter().chain([&given]).chain(&later) {
        let view = called.structured.as_ref().expect("a view");
        assert!(view.get("body").is_none(), "{view}");
        let beside = view.to_string();
        for part in [
            BODY_MARKER,
            "Point it there",
            "It is done",
            "Run it.",
            "records.csv",
            "message.md",
        ] {
            assert!(!beside.contains(part), "{part}: {beside}");
        }
    }
}

/// Section 14, "Approving where a chat sends", with the card's own script:
/// "The card and the page show the question of section 7, Approved where
/// it was sent, with Accept and Decline. Accept, in the card through
/// `handoff_approve` with that id and token, ... sends the message".
/// Requirement 5: a message is approved where it is sent only by its
/// person.
///
/// The device's real result of a `handoff_send` with `approve`, and the
/// script of the card the device serves, are run together under Node
/// (`tests/support/card.rs`). The page holds the two lines of section 7, as
/// the device's page and the form write them. What Accept in the card sends
/// to `handoff_approve` is then given to the real device, which sends the
/// kept message as approved, and with the device's real answer the card
/// says that the message was sent and puts nothing into the chat. Decline
/// the same way sends nothing.
#[test]
fn req_05_the_cards_accept_of_a_chats_send_is_what_the_device_sends_the_message_for() {
    use handoff_cli::framing::{SendNotice, send_approval_question};

    let device = Device::start();
    let mut chat = device.chat("Claude");
    let label = "build server/a\"pi";
    *device.world.describe_send.lock().unwrap() = ok(&SendApproval {
        device: DeviceId::parse(SERVER_DEVICE).unwrap(),
        device_name: "build server".to_owned(),
        session: Some(label.to_owned()),
        subject: SUBJECT.to_owned(),
    });
    let html = chat.request("resources/read", json!({ "uri": "ui://handoff/card.html" }))["contents"]
        [0]["text"]
        .as_str()
        .expect("the card's text")
        .to_owned();
    // What the stand-in chat answers the card's call of the tool: first a
    // made-up answer, to learn what the card sends, and then the answer the
    // real device gave to exactly that.
    let pressed = |asked: &web::Called, button: &str, answer: &Value| {
        let mut scene = card::scene_with(
            button,
            &asked.result,
            json!([card::click(button), card::snapshot("after")]),
        );
        scene["answers"] = json!({ "tools/call:handoff_approve": [{ "result": answer }] });
        scene
    };
    let made_up = json!({ "content": [{ "type": "text", "text": "an answer" }] });

    // ----- Accept -----
    let asked = chat.call("handoff_send", send_arguments());
    let (kept_id, token) = kept(&asked);
    let token = token.expect("the card's token");
    let Some(played) = card::play(
        &html,
        &json!([pressed(&asked, "Accept", &made_up)]),
        "the card's Accept of a chat's send is what the device sends the message for",
    ) else {
        return;
    };
    let shown = played[0].sound();
    // The question of section 7, the subject last, as text.
    let question = send_approval_question(&SendNotice {
        device: &DeviceId::parse(SERVER_DEVICE).unwrap(),
        device_name: "build server",
        session: Some(label),
        subject: SUBJECT,
    });
    let lines: Vec<&str> = question.lines().collect();
    assert_eq!(
        lines,
        [
            format!(
                "Approve and send handoff to your device build server ({SERVER_DEVICE}), session \
                 \"build server/a'pi\"? It can be accepted there once without anyone being asked."
            )
            .as_str(),
            "Subject: \"Point <b>api</b> at the new 'load balancer' & more\""
        ]
    );
    let texts = shown.texts("shown");
    let first = texts
        .iter()
        .position(|text| text == lines[0])
        .unwrap_or_else(|| panic!("{texts:?}"));
    assert_eq!(texts[first + 1], lines[1], "{texts:?}");
    assert_eq!(
        texts[first + 2..],
        ["Accept", "Decline", "Open the page"],
        "{texts:?}"
    );
    // Nothing the card shows is the token or the body of what is kept.
    let all = texts.join("\n");
    assert!(
        !all.contains(&token) && !all.contains(BODY_MARKER),
        "{texts:?}"
    );
    // The card calls the one tool, with the id, the token of this result
    // and the choice.
    let called = shown.called();
    assert_eq!(
        called,
        [(
            "handoff_approve".to_owned(),
            json!({ "id": kept_id, "token": token, "decision": "Accept" })
        )]
    );
    // The real device sends the kept message for exactly that, as approved.
    assert_eq!(device.sends(), 0, "{:?}", device.asked());
    let answer = chat.call("handoff_approve", called[0].1.clone());
    assert!(!answer.is_error, "{answer:?}");
    assert!(
        answer.text.starts_with(&format!("{kept_id} sent\n")),
        "{answer:?}"
    );
    let sent = device.sent_as_approved();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].1.id, Some(id(&kept_id)));
    assert_eq!(sent[0].1.params.device.as_deref(), Some(SERVER_DEVICE));
    // With the device's answer, the card says that the message was sent,
    // and puts nothing into the chat.
    let played = card::play(
        &html,
        &json!([pressed(&asked, "Accept", &answer.result)]),
        "the card says that a chat's message was sent",
    )
    .expect("node was there a moment ago");
    let after = played[0].sound();
    assert!(
        after.shows("after", "Approved. The message was sent."),
        "{:?}",
        after.texts("after")
    );
    assert!(after.said().is_empty());
    assert!(after.sent_as("ui/open-link").is_empty());
    assert!(after.buttons("after").is_empty());

    // ----- Decline -----
    let asked = chat.call("handoff_send", send_arguments());
    let (kept_id, token) = kept(&asked);
    let played = card::play(
        &html,
        &json!([pressed(&asked, "Decline", &made_up)]),
        "the card's Decline of a chat's send",
    )
    .expect("node was there a moment ago");
    let called = played[0].sound().called();
    assert_eq!(
        called,
        [(
            "handoff_approve".to_owned(),
            json!({ "id": kept_id, "token": token.unwrap(), "decision": "Decline" })
        )]
    );
    let answer = chat.call("handoff_approve", called[0].1.clone());
    assert!(!answer.is_error, "{answer:?}");
    assert_eq!(device.sends(), 1, "{:?}", device.asked());
    let played = card::play(
        &html,
        &json!([pressed(&asked, "Decline", &answer.result)]),
        "the card says that nothing was sent",
    )
    .expect("node was there a moment ago");
    let after = played[0].sound();
    assert!(after.shows("after", "Declined. Nothing was sent."));
    assert!(after.said().is_empty());
    // Nothing is kept under the id any more: the page is gone.
    let mut owner = device.owners_browser();
    assert_eq!(owner.open(&format!("/send/{kept_id}")).status, 404);
}

// ----- Approved where it was sent: a chat as the receiver -----

/// Section 7, "Approved where it was sent", on a web device: for a message
/// the device recorded as approved where it was sent, `handoff_accept`
/// returns the content without the card and without the page. The request
/// says which approval it rests on, and the daemon decides.
#[test]
fn req_05_a_chat_is_given_a_message_approved_where_it_was_sent_without_the_card_or_the_page() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    device.world.approved_where_sent();

    let given = chat.call("handoff_accept", json!({ "id": ID }));
    assert!(!given.is_error, "{given:?}");
    assert!(given.text.contains(BODY_MARKER));
    // No approval was needed: no card token, and no "Approval needed".
    assert!(given.meta.is_none(), "{given:?}");
    assert!(!given.text.contains("Approval needed"));
    let accepts: Vec<String> = device
        .asked()
        .into_iter()
        .filter(|what| what.starts_with("accept:"))
        .collect();
    assert_eq!(accepts, ["accept:where_sent"]);
    // It was the chat's session that asked, and nobody spoke as the device.
    assert!(!device.asked().iter().any(|what| what == "hello:cli"));

    // When the daemon says that no such approval stands, nothing is
    // returned, and the front does not fall back to anything else.
    *device.world.accept.lock().unwrap() = error(
        ErrorCode::ApprovalNeeded,
        "no approval given where this message was sent stands for it on this device",
    );
    let refused = chat.call("handoff_accept", json!({ "id": ID }));
    assert!(refused.is_error, "{refused:?}");
    assert!(refused.text.starts_with("approval_needed: "), "{refused:?}");
    assert!(!refused.result.to_string().contains(BODY_MARKER));
    assert!(refused.meta.is_none());

    // A message the daemon does not describe so needs the owner, whatever
    // the call holds.
    device.world.approval.lock().unwrap().approved_where_sent = false;
    let needed = chat.call(
        "handoff_accept",
        json!({ "id": ID, "approved": "sender", "approved_where_sent": true }),
    );
    assert!(needed.text.starts_with("Approval needed: "), "{needed:?}");
    assert!(!needed.result.to_string().contains(BODY_MARKER));
}

// ----- Approved where it was sent: a chat as the sender -----

/// What a chat's `handoff_send` is called with in these tests.
fn send_arguments() -> Value {
    json!({
        "to": "build-server@finley", "subject": SUBJECT,
        "body": format!("Run it.\n{BODY_MARKER}\n"),
        "approve": true
    })
}

/// The id a `handoff_send` with `approve` was kept under, and the card's
/// token when one was given.
fn kept(asked: &web::Called) -> (String, Option<String>) {
    assert!(!asked.is_error, "{asked:?}");
    let view = asked.structured.as_ref().expect("structured content");
    assert_eq!(view["view"], "send_approval", "{asked:?}");
    let id = view["id"].as_str().unwrap().to_owned();
    assert_eq!(
        asked.text,
        format!("Approval needed: ask your user to open `https://web.test/send/{id}`")
    );
    let token = asked
        .meta
        .as_ref()
        .map(|meta| meta["handoff/approval"].as_str().unwrap().to_owned());
    (id, token)
}

/// Section 14, "Approving where a chat sends": "`handoff_send` with
/// `approve` on a web device does not send at once. The device makes the
/// message's id, keeps the message unsent for 10 minutes, and returns
/// \"Approval needed: ask your user to open `<url>/send/<id>`\". ... Accept,
/// in the card through `handoff_approve` with that id and token, ... sends
/// the message with `approved: sender`."
#[test]
fn req_05_a_chats_send_with_approve_sends_nothing_until_the_owner_accepts_in_the_card() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    let mut other = device.chat("ChatGPT");
    let approve = |chat: &mut Connector, arguments: Value| chat.call("handoff_approve", arguments);

    let asked = chat.call("handoff_send", send_arguments());
    let (kept_id, token) = kept(&asked);
    let token = token.expect("the card's token");
    assert!(MessageId::parse(&kept_id).is_ok(), "{kept_id}");
    // What the card shows the question of section 7 from: the device as the
    // account's verified list has it, and the subject. Never a body.
    assert_eq!(
        asked.structured,
        Some(json!({
            "view": "send_approval",
            "id": kept_id,
            "url": format!("https://web.test/send/{kept_id}"),
            "device": { "id": SERVER_DEVICE, "name": "build server" },
            // The call named no session: the member is left out (section
            // 10, Cards: "A member that does not apply is left out").
            "subject": SUBJECT,
        }))
    );
    assert!(!asked.result.to_string().contains(BODY_MARKER));
    // The token is in `_meta`, and nowhere else.
    assert_eq!(asked.meta, Some(json!({ "handoff/approval": token })));
    assert_eq!(token.len(), 43);
    assert!(!asked.text.contains(&token));
    assert!(
        !asked
            .structured
            .as_ref()
            .unwrap()
            .to_string()
            .contains(&token)
    );
    // Nothing was sent: the daemon was asked where the message goes, and
    // nothing else of it.
    assert_eq!(device.sends(), 0, "{:?}", device.asked());
    assert!(device.asked().iter().any(|what| what == "send.describe"));

    // Without the token, with what is not the token, and from another
    // chat: nothing is sent.
    let refused = approve(&mut chat, json!({ "id": kept_id, "decision": "Accept" }));
    assert!(refused.is_error, "{refused:?}");
    for wrong in ["wrong", &"A".repeat(43)] {
        let refused = approve(
            &mut chat,
            json!({ "id": kept_id, "token": wrong, "decision": "Accept" }),
        );
        assert!(refused.is_error, "{refused:?}");
        assert_eq!(
            refused.text,
            "Not approved: this is not a token this web device gave for this message and this \
             chat, or it was used or is older than 10 minutes. Nothing was sent."
        );
    }
    let refused = approve(
        &mut other,
        json!({ "id": kept_id, "token": token, "decision": "Accept" }),
    );
    assert!(refused.is_error, "{refused:?}");
    assert!(refused.text.ends_with("Nothing was sent"), "{refused:?}");
    // A token the card was given to accept a message sends nothing either.
    let accept_token = chat
        .call("handoff_accept", json!({ "id": ID }))
        .meta
        .unwrap()["handoff/approval"]
        .as_str()
        .unwrap()
        .to_owned();
    let refused = approve(
        &mut chat,
        json!({ "id": kept_id, "token": accept_token, "decision": "Accept" }),
    );
    assert!(refused.is_error, "{refused:?}");
    assert_eq!(device.sends(), 0, "{:?}", device.asked());
    // And the token of the send accepts no message.
    let refused = approve(
        &mut chat,
        json!({ "id": ID, "token": token, "decision": "Accept" }),
    );
    assert!(refused.is_error, "{refused:?}");
    assert!(!device.asked_to_accept(), "{:?}", device.asked());

    // The right token, from the chat it was given to, with Accept: the
    // message is sent as approved, through that chat's session, under the
    // id the device made, to the device the owner was shown.
    let sent = approve(
        &mut chat,
        json!({ "id": kept_id, "token": token, "decision": "Accept" }),
    );
    assert!(!sent.is_error, "{sent:?}");
    assert_eq!(
        sent.text,
        format!(
            "{kept_id} sent\nApproved by your user where it was sent: a session on the device \
             it names is given it without anyone being asked there, once."
        )
    );
    assert_eq!(
        device.sent_as_approved(),
        [(
            "web:Claude".to_owned(),
            ApprovedSend {
                params: SendParams {
                    to: "build-server@finley".to_owned(),
                    subject: SUBJECT.to_owned(),
                    body: format!("Run it.\n{BODY_MARKER}\n"),
                    files: Vec::new(),
                    restrict_to: None,
                    // By its id, not by the name the chat gave.
                    device: Some(SERVER_DEVICE.to_owned()),
                    shared: false,
                },
                id: Some(id(&kept_id)),
            }
        )]
    );
    assert_eq!(device.sends(), 1);

    // Once: the token is used, and nothing is kept under the id any more.
    let again = approve(
        &mut chat,
        json!({ "id": kept_id, "token": token, "decision": "Accept" }),
    );
    assert!(again.is_error, "{again:?}");
    assert!(again.text.ends_with("Nothing was sent"), "{again:?}");
    let mut owner = device.owners_browser();
    assert_eq!(owner.open(&format!("/send/{kept_id}")).status, 404);
    assert_eq!(device.sends(), 1);
}

/// Section 14: "Decline, or 10 minutes without an answer, discards it:
/// nothing is sent."
#[test]
fn req_05_after_decline_or_10_minutes_a_chats_send_is_dropped_and_nothing_is_sent() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    let mut owner = device.owners_browser();

    // Declined in the card.
    let (declined_id, token) = kept(&chat.call("handoff_send", send_arguments()));
    let declined = chat.call(
        "handoff_approve",
        json!({ "id": declined_id, "token": token.unwrap(), "decision": "Decline" }),
    );
    assert!(!declined.is_error, "{declined:?}");
    assert_eq!(
        declined.text,
        "Not sent: your user chose Decline. Nothing was sent."
    );
    assert_eq!(owner.open(&format!("/send/{declined_id}")).status, 404);

    // Declined on the page.
    let (on_the_page, _) = kept(&chat.call("handoff_send", send_arguments()));
    let address = format!("/send/{on_the_page}");
    let form = owner.open(&address).hidden("token").unwrap();
    let declined = owner.submit(&address, &[("decision", "decline"), ("token", &form)]);
    assert_eq!(declined.status, 200);
    assert!(
        declined.body.contains("Nothing was sent"),
        "{}",
        declined.body
    );
    // An Accept that follows finds nothing.
    let late = owner.submit(&address, &[("decision", "accept"), ("token", &form)]);
    assert_eq!(late.status, 404, "{late:?}");

    // Ten minutes without an answer.
    let (late_id, token) = kept(&chat.call("handoff_send", send_arguments()));
    let address = format!("/send/{late_id}");
    device.later(599);
    let page = owner.open(&address);
    assert_eq!(
        page.status, 200,
        "still kept after 9 minutes and 59 seconds"
    );
    let form = page.hidden("token").unwrap();
    device.later(1);
    assert_eq!(owner.open(&address).status, 404);
    let late = owner.submit(&address, &[("decision", "accept"), ("token", &form)]);
    assert_eq!(late.status, 404, "{late:?}");
    let late = chat.call(
        "handoff_approve",
        json!({ "id": late_id, "token": token.unwrap(), "decision": "Accept" }),
    );
    assert!(late.is_error, "{late:?}");
    assert!(late.text.ends_with("Nothing was sent"), "{late:?}");

    assert_eq!(device.sends(), 0, "{:?}", device.asked());
}

/// Section 14, "Approving where a chat sends": the page "needs the owner's
/// session" and its form carries a token, as the approval page does. A
/// request without the owner's session, and a `POST` without the form's
/// token, send nothing.
#[test]
fn req_05_the_page_sends_a_chats_message_only_for_the_owner_with_the_forms_token() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    let (kept_id, _) = kept(&chat.call("handoff_send", send_arguments()));
    let address = format!("/send/{kept_id}");

    // Without the owner's session the page shows nothing of the message,
    // and does not say whether one is kept.
    let mut stranger = device.browser();
    let page = stranger.open(&address);
    assert!(web::is_sign_in(&page));
    assert!(page.cannot_be_framed());
    for part in ["build server", "Point", "load balancer", SERVER_DEVICE] {
        assert!(!page.body.contains(part), "{part}");
    }
    assert!(web::is_sign_in(
        &stranger.open(&format!("/send/{OTHER_ID}"))
    ));
    assert_eq!(stranger.open("/send/not-an-id").status, 404);
    for fields in [
        vec![("decision", "accept")],
        vec![("decision", "accept"), ("token", "AAAA")],
    ] {
        let refused = stranger.submit(&address, &fields);
        assert_eq!(refused.status, 403, "{refused:?}");
    }
    let refused = device
        .wire
        .post_form(&address, &[], &[("decision", "accept")]);
    assert_eq!(refused.status, 403);
    assert_eq!(device.sends(), 0);

    // The owner signs in from the page, and is shown the question of
    // section 7: the device first, the subject last, as text.
    let mut owner = device.browser();
    let page = owner.open_as_owner(&address, || device.code());
    assert_eq!(page.status, 200, "{page:?}");
    assert!(page.cannot_be_framed());
    assert!(
        page.body.contains(&format!(
            "<pre>Approve and send handoff to your device build server ({SERVER_DEVICE})? It \
             can be accepted there once without anyone being asked.\n\
             Subject: &quot;Point &lt;b&gt;api&lt;/b&gt; at the new &#39;load balancer&#39; \
             &amp; more&quot;</pre>"
        )),
        "{}",
        page.body
    );
    assert!(!page.body.contains("<b>api</b>"));
    assert!(!page.body.contains(BODY_MARKER), "the page shows no body");
    assert!(page.body.contains("value=\"accept\">Accept</button>"));
    assert!(page.body.contains("value=\"decline\">Decline</button>"));
    assert!(page.body.contains(&format!("action=\"/send/{kept_id}\"")));
    let token = page.hidden("token").unwrap();
    // An id nothing is kept under.
    assert_eq!(owner.open(&format!("/send/{OTHER_ID}")).status, 404);

    // The owner's session without the form's token sends nothing.
    for fields in [
        vec![("decision", "accept")],
        vec![("decision", "accept"), ("token", "")],
        vec![("decision", "accept"), ("token", "AAAA")],
    ] {
        let refused = owner.submit(&address, &fields);
        assert_eq!(refused.status, 403, "{fields:?}: {refused:?}");
    }
    // The token of the approval page of a message does not fit this form,
    // and this form's token does not fit that page.
    let approval_token = owner
        .open(&format!("/approve/{ID}"))
        .hidden("token")
        .unwrap();
    let refused = owner.submit(
        &address,
        &[("decision", "accept"), ("token", &approval_token)],
    );
    assert_eq!(refused.status, 403);
    let refused = owner.submit(
        &format!("/approve/{ID}"),
        &[("decision", "accept"), ("token", &token)],
    );
    assert_eq!(refused.status, 403);
    assert!(!device.asked_to_accept());
    // The form's token with another browser's session does not fit.
    let mut second_owner = device.owners_browser();
    let refused = second_owner.submit(&address, &[("decision", "accept"), ("token", &token)]);
    assert_eq!(refused.status, 403);
    // Neither Accept nor Decline.
    let refused = owner.submit(&address, &[("decision", "yes"), ("token", &token)]);
    assert_eq!(refused.status, 403);
    assert_eq!(device.sends(), 0, "{:?}", device.asked());

    // Accept: the message is sent as approved, through the session of the
    // chat that asked, under the id the device made.
    let sent = owner.submit(&address, &[("decision", "accept"), ("token", &token)]);
    assert_eq!(sent.status, 200, "{sent:?}");
    assert!(
        sent.body
            .contains(&format!("Sent <code>{kept_id}</code>, approved.")),
        "{}",
        sent.body
    );
    assert!(!sent.body.contains(BODY_MARKER));
    let sends = device.sent_as_approved();
    assert_eq!(sends.len(), 1, "{sends:?}");
    assert_eq!(sends[0].0, "web:Claude");
    assert_eq!(sends[0].1.id, Some(id(&kept_id)));
    assert_eq!(sends[0].1.params.device.as_deref(), Some(SERVER_DEVICE));
    assert!(sends[0].1.params.body.contains(BODY_MARKER));

    // Once: a second Accept finds nothing to approve.
    let again = owner.submit(&address, &[("decision", "accept"), ("token", &token)]);
    assert_eq!(again.status, 404, "{again:?}");
    assert_eq!(device.sends(), 1);
}

/// Section 14: "A message that cannot be approved, because it names no
/// device, another account or a device that is not on the list, is refused
/// before anything is kept." And a chat sends no file, with or without
/// `approve`.
#[test]
fn req_05_a_chats_send_that_cannot_be_approved_is_refused_before_anything_is_kept() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    let refusal = "a message can be approved where it is sent only for one device of your own \
                   account. Name the device too. Nothing was sent";
    *device.world.describe_send.lock().unwrap() = error(ErrorCode::Invalid, refusal);

    let refused = chat.call(
        "handoff_send",
        json!({ "to": "finley", "subject": SUBJECT, "body": "b", "approve": true }),
    );
    assert!(refused.is_error, "{refused:?}");
    assert_eq!(refused.text, format!("invalid: {refusal}"));
    // Nothing was kept: no id, no page and no token.
    assert!(refused.structured.is_none(), "{refused:?}");
    assert!(refused.meta.is_none(), "{refused:?}");
    assert!(!refused.text.contains("msg_"), "{refused:?}");
    assert_eq!(device.sends(), 0);

    let with_a_file = chat.call(
        "handoff_send",
        json!({
            "to": "build-server@finley", "subject": SUBJECT, "body": "b",
            "approve": true, "files": ["records.csv"]
        }),
    );
    assert!(with_a_file.is_error, "{with_a_file:?}");
    assert!(with_a_file.text.starts_with("`files` is refused"));
    assert!(with_a_file.meta.is_none());
    assert_eq!(device.sends(), 0);

    // Without `approve` a chat sends as before: at once, and never as
    // approved.
    let plain = chat.call(
        "handoff_send",
        json!({ "to": "build-server@finley", "subject": SUBJECT, "body": "b" }),
    );
    assert_eq!(plain.text, format!("{OTHER_ID} sent"));
    assert!(plain.meta.is_none());
    assert!(device.sent_as_approved().is_empty());
}

/// Section 14: "`HANDOFF_WEB_CARD_APPROVAL=off` leaves the page as the only
/// way here too."
#[test]
fn req_05_with_the_cards_approval_turned_off_a_chats_send_is_approved_on_the_page_alone() {
    let on = Device::start();
    let (_, token) = kept(&on.chat("Claude").call("handoff_send", send_arguments()));
    let token = token.unwrap();

    let off = Device::start_with(|options| options.config.card_approval = false);
    let mut chat = off.chat("Claude");
    let asked = chat.call("handoff_send", send_arguments());
    let (kept_id, none) = kept(&asked);
    assert_eq!(none, None, "{asked:?}");
    assert!(!asked.result.to_string().contains("handoff/approval"));
    for token in [token.as_str(), "", "wrong"] {
        let refused = chat.call(
            "handoff_approve",
            json!({ "id": kept_id, "token": token, "decision": "Accept" }),
        );
        assert!(refused.is_error, "{refused:?}");
        assert!(
            refused
                .text
                .starts_with("Approval in the card is turned off"),
            "{refused:?}"
        );
    }
    assert_eq!(off.sends(), 0);
    // The page is the way.
    let mut owner = off.owners_browser();
    let address = format!("/send/{kept_id}");
    let form = owner.open(&address).hidden("token").unwrap();
    let sent = owner.submit(&address, &[("decision", "accept"), ("token", &form)]);
    assert_eq!(sent.status, 200, "{sent:?}");
    assert_eq!(off.sent_as_approved().len(), 1);
}

/// A message is sent through the session of the chat that asked. A chat
/// that was disconnected since has no session, and nothing is sent for it.
#[test]
fn req_05_a_chat_that_was_disconnected_since_sends_nothing() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    let (kept_id, _) = kept(&chat.call("handoff_send", send_arguments()));
    let ended = device.sandbox.run(&["web", "disconnect", &chat.client_id]);
    assert_eq!(ended.status, 0, "{ended:?}");

    let mut owner = device.owners_browser();
    let address = format!("/send/{kept_id}");
    let form = owner.open(&address).hidden("token").unwrap();
    let refused = owner.submit(&address, &[("decision", "accept"), ("token", &form)]);
    assert_eq!(refused.status, 409, "{refused:?}");
    assert!(
        refused
            .body
            .contains("connected to this web device no more"),
        "{}",
        refused.body
    );
    assert_eq!(device.sends(), 0);
    // It is not kept for another try.
    assert_eq!(owner.open(&address).status, 404);
}

/// Section 14: "five wrong tokens for one message cancel every token given
/// for it". That holds for the token of a message kept to be sent: the card
/// sends nothing after it, and the page is the way that is left.
#[test]
fn req_05_five_wrong_tokens_cancel_the_token_of_a_chats_send_and_the_page_is_left() {
    let device = Device::start();
    let mut chat = device.chat("Claude");
    let (kept_id, token) = kept(&chat.call("handoff_send", send_arguments()));
    for _ in 0..5 {
        let refused = chat.call(
            "handoff_approve",
            json!({ "id": kept_id, "token": "A".repeat(43), "decision": "Accept" }),
        );
        assert!(refused.is_error, "{refused:?}");
    }
    let cancelled = chat.call(
        "handoff_approve",
        json!({ "id": kept_id, "token": token.unwrap(), "decision": "Accept" }),
    );
    assert!(cancelled.is_error, "{cancelled:?}");
    assert!(
        cancelled.text.ends_with("Nothing was sent."),
        "{cancelled:?}"
    );
    assert_eq!(device.sends(), 0, "{:?}", device.asked());

    let mut owner = device.owners_browser();
    let address = format!("/send/{kept_id}");
    let form = owner.open(&address).hidden("token").unwrap();
    let sent = owner.submit(&address, &[("decision", "accept"), ("token", &form)]);
    assert_eq!(sent.status, 200, "{sent:?}");
    assert_eq!(device.sends(), 1);
}

/// Malformed POST form bodies to `/signin`, `/oauth/authorize`, `/approve/{id}`,
/// and `/send/{id}` are handled explicitly with `400 Bad Request` (`bad_form`).
#[test]
fn malformed_form_bodies_return_400_and_change_nothing() {
    let device = Device::start();
    let owner = device.owners_browser();
    let cookie = format!("handoff_web={}", owner.cookie.as_deref().unwrap());

    for path in [
        "/signin".to_owned(),
        "/oauth/authorize".to_owned(),
        format!("/approve/{ID}"),
        format!("/send/{ID}"),
    ] {
        let wrong_type = device.wire.post_json(
            &path,
            &[("cookie", cookie.as_str())],
            &json!({ "decision": "accept" }),
        );
        assert_eq!(wrong_type.status, 400, "{path}: {wrong_type:?}");

        let no_content_type = device.wire.send(
            "POST",
            &path,
            &[("cookie", cookie.as_str())],
            Some("decision=accept"),
        );
        assert_eq!(no_content_type.status, 400, "{path}: {no_content_type:?}");
    }
    assert_eq!(device.sends(), 0);
    assert!(!device.asked_to_accept());
}

/// Web device Track B tools: `handoff_read_approved`, `handoff_thread`,
/// `handoff_wait`, and `shared` work without leaking local filesystem paths.
#[test]
fn web_device_serves_read_approved_thread_wait_without_paths() {
    use handoff_cli::daemon::protocol::{ThreadBodySource, ThreadContent, ThreadEntry, ThreadView};
    let device = Device::start();
    let mut chat = device.chat("Claude");
    device.world.approved_at_the_device();

    let read = chat.call("handoff_read_approved", json!({ "id": ID }));
    assert!(!read.is_error, "{read:?}");
    assert!(read.text.contains(BODY_MARKER), "{read:?}");
    assert!(
        read.text
            .contains("Files saved, not executed: 1 file saved on your web device")
            && read.text.contains("Full message saved on your web device"),
        "{read:?}"
    );
    assert!(
        !read.text.contains("/inbox/") && !read.text.contains("message.md"),
        "{read:?}"
    );

    *device.world.thread.lock().unwrap() = ok(&ThreadView {
        id: id(ID),
        thread: id(ID),
        entries: vec![ThreadEntry {
            id: id(ID),
            re: None,
            status: None,
            from: Address::parse(SENDER).unwrap(),
            to: Address::parse(SENDER).unwrap(),
            own_account: true,
            direction_sent: false,
            created: handoff_core::time::Timestamp::from_unix(unix_now() - 60).unwrap(),
            subject: SUBJECT.to_owned(),
            state: LineState::Hub(MessageState::Claimed),
            files_count: 1,
            bytes: 42,
            approved_where_sent: false,
            cleaned: false,
            content: Some(ThreadContent {
                source: ThreadBodySource::Inbox,
                body: "WEB_THREAD_BODY\n".to_owned(),
                files: vec![
                    device
                        .sandbox
                        .home
                        .inbox_message_dir(&id(ID))
                        .join("files/a.txt"),
                ],
                message_file: device
                    .sandbox
                    .home
                    .inbox_message_dir(&id(ID))
                    .join("message.md"),
            }),
        }],
    });
    let thread = chat.call("handoff_thread", json!({ "id": ID }));
    assert!(!thread.is_error, "{thread:?}");
    assert!(thread.text.contains("WEB_THREAD_BODY"), "{thread:?}");
    assert!(
        thread.text.contains("1 file saved on your web device")
            && thread
                .text
                .contains("Full message saved on your web device"),
        "{thread:?}"
    );
    assert!(
        !thread.text.contains("/inbox/") && !thread.text.contains("message.md"),
        "{thread:?}"
    );

    let wait = chat.call("handoff_wait", json!({ "timeout_seconds": 1 }));
    assert!(!wait.is_error, "{wait:?}");
    assert!(wait.text.starts_with("Timed out"), "{wait:?}");
}
