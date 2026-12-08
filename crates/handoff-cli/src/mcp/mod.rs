//! `handoff mcp`: the MCP server of section 10, on standard input and
//! output. Agent tools start it (section 9, Commands).
//!
//! Each agent session starts its own copy of this server, and that process
//! is the session (section 3). It gives the agent twelve tools (nine on a
//! web device) and connects the session to the daemon, which owns the keys,
//! the store and the connection to the hub. The server is a thin client of
//! the daemon, as the commands are.
//!
//! - [`gate`] is the accept gate of `handoff_accept`: that tool returns
//!   content only after a person approved that message. The two other
//!   tools that return content ask nobody, and the daemon decides what
//!   they are given: `handoff_read_approved` only a message that an
//!   approval the device recorded covers, and `handoff_thread` what
//!   section 10 lets a thread show.
//! - `server` is what the server says of itself and how it answers the
//!   tools. `tools` is their names and inputs, `render` what they return.
//! - [`card`] is the card a client that shows MCP Apps is given with a
//!   result, and `views` what each tool gives it to show.
//! - `link` is the session's connection to the daemon.
//! - `guard` keeps the account key out of the tools.
//!
//! The web device serves the same tools over HTTP (section 14). Its front,
//! [`crate::web`], answers them with the server of this module, so the tools
//! and their rules are written once.
//!
//! # What this process writes
//!
//! Nothing but lines of the protocol goes to standard output. Nothing at
//! all goes to standard error, and nothing is logged anywhere: this process
//! installs no `tracing` subscriber, so the library's own events, which at
//! their finest hold every tool argument and result, go nowhere (section
//! 11, requirement 1). A fault in the server prints nothing either.
//!
//! # How it ends
//!
//! - When standard input ends, or the client goes away: what is being
//!   answered gets a moment, and the process ends.
//! - When standard output can be written no more, because the client
//!   closed its end of it: the same. Nothing can reach that client.
//! - When `initialize` comes on a connection that began with another
//!   request and can open no session any more: it is refused, and the
//!   process ends with status 1.
//! - On SIGINT and SIGTERM: at once. Claude Code sends SIGINT, SIGTERM 100
//!   milliseconds later and SIGKILL 400 milliseconds after that.
//!
//! The process does nothing on its way out. The daemon sees the session's
//! connection close, and releases what the session held (section 9,
//! Daemon). The process is ended outright: a read of standard input that
//! has begun cannot be interrupted, and would hold a return from `main`.

use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use rmcp::ServiceExt;
use rmcp::service::ServerInitializeError;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{mpsc, watch};

use crate::client::Launch;
use crate::paths::Home;

pub mod card;
pub mod gate;
pub(crate) mod guard;
pub(crate) mod link;
pub(crate) mod render;
pub(crate) mod server;
pub(crate) mod tools;
pub(crate) mod views;

pub use gate::APPROVAL_WAIT;
pub use render::{MAX_RESULT_BYTES, MAX_RESULT_CHARS, cancelled_line, waiting_line};
pub use server::{
    CHANNEL_CAPABILITY, CHANNEL_NOTIFICATION, CHAT_INSTRUCTIONS, INSTRUCTIONS, SERVER_NAME,
};

/// How long calls that are being answered have to finish once the client's
/// end of the input has closed, before the server ends.
const LAST_ANSWERS: Duration = Duration::from_millis(500);

/// How a server is run.
#[derive(Clone, Debug)]
pub struct Options {
    /// The handoff folder, or why none can be named. A server without a
    /// folder still starts, and every tool says what is wrong.
    pub home: Result<Home, String>,
    /// The session's working directory: the directory the server was
    /// started in (section 10, Other rules).
    pub cwd: PathBuf,
    /// How long a person has to answer the approval form: 10 minutes
    /// (section 10, Accept gate).
    pub approval_wait: Duration,
    /// What is started when no daemon answers for the folder. `None` is
    /// this program, which is what `handoff mcp` uses.
    pub launch: Option<Launch>,
    /// Optional `HANDOFF_SESSION_NAME` value distinguishing multiple sessions
    /// in the same working directory (section 4, section 10).
    pub custom_name: Option<String>,
}

impl Options {
    /// What `handoff mcp` runs with: the folder and the working directory of
    /// this process, and the timings of the specification.
    pub fn from_env() -> Self {
        Self {
            home: Home::from_env().map_err(|error| error.to_string()),
            // A process without a working directory has none to send files
            // from: the daemon refuses a session's files then.
            cwd: std::env::current_dir().unwrap_or_default(),
            approval_wait: APPROVAL_WAIT,
            launch: None,
            custom_name: std::env::var_os("HANDOFF_SESSION_NAME").and_then(|value| {
                (!value.is_empty()).then(|| value.to_string_lossy().into_owned())
            }),
        }
    }
}

/// How a server ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// A session was open, and the client closed the input or went away.
    ClientGone,
    /// The input ended before any session was opened: the process was only
    /// probed, or started and dropped. Nothing was registered.
    NeverOpened,
    /// The first thing the client sent was not something a session can
    /// begin with, or it was a request that left the connection unable to
    /// open one, and `initialize` came after it.
    NotOpened,
}

/// Serves one MCP session on a pair of streams until the client goes away.
///
/// `handoff mcp` calls this with standard input and output. A test calls it
/// with streams of its own.
///
/// The session is registered with the daemon once the client has opened it
/// with `initialize`, when the client's name is known. A process that is
/// only probed registers nothing (section 10, Other rules).
pub async fn serve<R, W>(input: R, output: W, options: Options) -> Ended
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let (ended, gone) = watch::channel(false);
    let ended = Arc::new(ended);
    let input = EndWatch {
        input,
        ended: ended.clone(),
    };
    let output = WriteWatch { output, ended };
    let (notices, pushed) = mpsc::unbounded_channel();
    let link = Arc::new(
        link::Link::new(options.home, options.cwd, options.launch, notices)
            .with_custom_name(options.custom_name),
    );
    let handler = server::Server::new(link.clone(), options.approval_wait, gone.clone());

    let (cannot_open, mut told) = watch::channel(false);
    let serving = server::InitializeOnly::new(handler, cannot_open).serve((input, output));
    let running = match serving.await {
        Ok(running) => running,
        Err(ServerInitializeError::ConnectionClosed(_)) => return Ended::NeverOpened,
        Err(_) => return Ended::NotOpened,
    };
    let peer = running.peer().clone();

    // Section 10: the session registers once `initialize` has opened it.
    // The connection is made beside the serving, which has begun: starting
    // a daemon can take seconds.
    let registering = peer.peer_info().map(|client| {
        link.client_is(&client.client_info.name);
        let link = link.clone();
        tokio::spawn(async move { link.register().await })
    });
    let pushing = tokio::spawn(server::push_notices(pushed, peer));

    let service = running.waiting();
    tokio::pin!(service);
    let mut gone = gone;
    let client_gone = async move {
        // Also when the input itself is no more: the client is gone.
        let _ = gone.wait_for(|ended| *ended).await;
    };
    let cannot_open = async move {
        // The one that would tell is gone with the service: nobody tells.
        if told.wait_for(|cannot| *cannot).await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    let ended = tokio::select! {
        _ = &mut service => Ended::ClientGone,
        () = client_gone => {
            // The client has gone. The library gives calls that are being
            // answered five seconds. Nobody is left to wait that long for.
            let _ = tokio::time::timeout(LAST_ANSWERS, &mut service).await;
            Ended::ClientGone
        }
        () = cannot_open => {
            // `initialize` came on a connection that can open no session
            // any more, and was refused. That answer gets a moment, and the
            // server ends: the client starts another.
            let _ = tokio::time::timeout(LAST_ANSWERS, &mut service).await;
            Ended::NotOpened
        }
    };
    pushing.abort();
    if let Some(registering) = registering {
        registering.abort();
    }
    ended
}

/// Passes reads through, and says when the input has ended.
///
/// The library tells a call that is being answered that the client has
/// gone only after it has waited five seconds for that call. A call that
/// waits for a person's answer would hold the process that long, so it is
/// told from here.
struct EndWatch<R> {
    input: R,
    ended: Arc<watch::Sender<bool>>,
}

impl<R: AsyncRead + Unpin> AsyncRead for EndWatch<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let read = Pin::new(&mut this.input).poll_read(cx, buf);
        let ended = match &read {
            // A read that adds nothing to a buffer with room left is the
            // end of the input.
            Poll::Ready(Ok(())) => buf.filled().len() == before && buf.remaining() > 0,
            Poll::Ready(Err(_)) => true,
            Poll::Pending => false,
        };
        if ended {
            let _ = this.ended.send(true);
        }
        read
    }
}

/// Passes writes through, and says when the output can be written no more.
///
/// A client that closes its end of the output, and keeps the input open,
/// can be given no answer and no notice any more. The library goes on
/// serving all the same: it drops what it cannot write. So the client is
/// taken for gone from here, as it is when the input ends, and the daemon
/// then gives back what the session held (section 9, Daemon).
struct WriteWatch<W> {
    output: W,
    ended: Arc<watch::Sender<bool>>,
}

impl<W> WriteWatch<W> {
    /// Notes a write that failed, and passes its outcome on.
    fn noted<T>(&self, outcome: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        if matches!(outcome, Poll::Ready(Err(_))) {
            let _ = self.ended.send(true);
        }
        outcome
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for WriteWatch<W> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let wrote = Pin::new(&mut this.output).poll_write(cx, buf);
        // An output that takes none of what there is to write is closed.
        if matches!(wrote, Poll::Ready(Ok(0))) && !buf.is_empty() {
            let _ = this.ended.send(true);
        }
        this.noted(wrote)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let flushed = Pin::new(&mut this.output).poll_flush(cx);
        this.noted(flushed)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.output).poll_shutdown(cx)
    }
}

/// Runs the server of `handoff mcp` on standard input and output, and ends
/// the process when the client is gone or a signal says to stop.
pub async fn run() -> ! {
    // A fault in this process prints nothing: what it would say could hold
    // what a tool was given. The call that met it is answered with an
    // error result.
    std::panic::set_hook(Box::new(|_| {}));
    let serving = serve(tokio::io::stdin(), tokio::io::stdout(), Options::from_env());
    let status = tokio::select! {
        ended = serving => match ended {
            Ended::ClientGone | Ended::NeverOpened => 0,
            Ended::NotOpened => 1,
        },
        status = told_to_stop() => status,
    };
    // Not a return: the runtime would wait for the thread that reads
    // standard input, which nothing can interrupt.
    std::process::exit(status)
}

/// Completes when the process is told to stop, with the exit status that
/// says by which signal: SIGINT or SIGTERM.
#[cfg(unix)]
async fn told_to_stop() -> i32 {
    use tokio::signal::unix::{SignalKind, signal};

    let (Ok(mut interrupt), Ok(mut terminate)) = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    ) else {
        // Without a handler a signal ends the process by itself.
        return std::future::pending().await;
    };
    tokio::select! {
        _ = interrupt.recv() => 130,
        _ = terminate.recv() => 143,
    }
}

/// Completes when the process is told to stop: Ctrl-C.
#[cfg(not(unix))]
async fn told_to_stop() -> i32 {
    match tokio::signal::ctrl_c().await {
        Ok(()) => 130,
        Err(_) => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    /// Section 11, requirement 5: the daemon is asked to accept in one
    /// place of the server, which takes an approval of the accept gate.
    /// Nothing else in these modules names that request.
    ///
    /// There are two requests to accept: `accept`, and
    /// `accept.approved_where_sent` for a message a person approved where
    /// it was sent (section 7, "Approved where it was sent"). The name of
    /// the second starts with the name of the first, so both are looked
    /// for here, and both are made in that one place.
    #[test]
    fn req_05_the_daemon_is_asked_to_accept_in_one_place_only() {
        let request = ["Call::", "Accept"].concat();
        let sources = [
            ("mod.rs", include_str!("mod.rs")),
            ("card.rs", include_str!("card.rs")),
            ("views.rs", include_str!("views.rs")),
            ("gate.rs", include_str!("gate.rs")),
            ("guard.rs", include_str!("guard.rs")),
            ("link.rs", include_str!("link.rs")),
            ("render.rs", include_str!("render.rs")),
            ("server.rs", include_str!("server.rs")),
            ("tools.rs", include_str!("tools.rs")),
        ];
        let mut found = Vec::new();
        for (name, source) in sources {
            for line in source.lines().filter(|line| line.contains(&request)) {
                found.push((name, line.trim()));
            }
        }
        // Three daemon accept requests live in `link.rs`: prompted and
        // where-sent accept inside `accept(&self, approved: gate::Approved)`
        // (one `.request(`), and standing-only read inside
        // `accept_approved(&self, id)` for `handoff_read_approved`.
        assert_eq!(found.len(), 3, "{found:?}");
        let where_sent = ["Call::", "AcceptApprovedWhereSent"].concat();
        assert_eq!(
            found
                .iter()
                .filter(|(_, line)| line.contains(&where_sent))
                .count(),
            1,
            "{found:?}"
        );
        let standing = [&request, "Appr", "oved {"].concat();
        assert_eq!(
            found
                .iter()
                .filter(|(_, line)| line.contains(&standing))
                .count(),
            1,
            "{found:?}"
        );
        for (name, _) in &found {
            assert_eq!(*name, "link.rs", "{found:?}");
        }

        // Prompted/explicit accepts go through `accept(approved)` (which
        // sends one daemon request); standing-only reads go through
        // `accept_approved(id)`.
        let link = include_str!("link.rs");
        let starts: Vec<usize> = link.match_indices(&request).map(|(at, _)| at).collect();
        assert_eq!(starts.len(), 3);
        let mut prompted = 0;
        let mut read_approved = 0;
        for at in &starts {
            let function = link[..*at].rsplit("pub(crate) async fn ").next().unwrap();
            if link[*at..].starts_with(&standing) {
                assert!(
                    function.starts_with("accept_approved(&self, id: &MessageId)"),
                    "{function}"
                );
                read_approved += 1;
            } else {
                assert!(
                    function.starts_with("accept(&self, approved: gate::Approved)"),
                    "{function}"
                );
                prompted += 1;
            }
        }
        assert_eq!((prompted, read_approved), (2, 1));
        let (_, function) = link
            .split_once("pub(crate) async fn accept(&self, approved: gate::Approved)")
            .unwrap();
        let function = function.split("pub(crate) async fn ").next().unwrap();
        assert_eq!(function.matches(".request(").count(), 1, "{function}");
        // The standing-only read sends one request too, and only after it
        // has asked whether the call is still waited for (section 10,
        // `handoff_read_approved`: "a call that was cancelled, or whose
        // client has gone, before the daemon is asked claims nothing").
        let (_, function) = link
            .split_once("pub(crate) async fn accept_approved(&self, id: &MessageId)")
            .unwrap();
        let function = function.split("pub(crate) async fn ").next().unwrap();
        assert_eq!(function.matches(".request(").count(), 1, "{function}");
        let asks = function.find("(self.given_up)()").expect("it asks");
        let sends = function.find(".request(").expect("it sends");
        assert!(asks < sends, "{function}");
        // Nothing but the gate makes an approval, and it does so three
        // times: for the terminal's, for the one given where the message
        // was sent, and for the form's.
        let made = ["Approved", " {"].concat();
        let daemon_call = ["Accept", &made].concat();
        for (name, source) in sources {
            let makes = source
                .lines()
                .filter(|line| line.contains(&made))
                .filter(|line| {
                    !line.contains("struct ")
                        && !line.contains("impl ")
                        && !line.contains(&daemon_call)
                })
                .count();
            assert_eq!(makes, if name == "gate.rs" { 3 } else { 0 }, "{name}");
        }
    }

    /// Section 7, "Approved where it was sent": the daemon is asked to send
    /// a message as approved in one place of the server, which takes an
    /// approval that only the gate makes, from a person's explicit yes.
    /// Nothing else in these modules names that request, and the `approve`
    /// input of `handoff_send` is read in one place, where it only decides
    /// whether the person is asked.
    #[test]
    fn req_05_the_daemon_is_asked_to_send_as_approved_in_one_place_only() {
        let request = ["Call::", "SendApproved"].concat();
        let sources = [
            ("mod.rs", include_str!("mod.rs")),
            ("card.rs", include_str!("card.rs")),
            ("views.rs", include_str!("views.rs")),
            ("gate.rs", include_str!("gate.rs")),
            ("guard.rs", include_str!("guard.rs")),
            ("link.rs", include_str!("link.rs")),
            ("render.rs", include_str!("render.rs")),
            ("server.rs", include_str!("server.rs")),
            ("tools.rs", include_str!("tools.rs")),
        ];
        let mut found = Vec::new();
        for (name, source) in sources {
            for line in source.lines().filter(|line| line.contains(&request)) {
                found.push((name, line.trim()));
            }
        }
        assert_eq!(found.len(), 1, "{found:?}");
        let (name, line) = found[0];
        assert_eq!(name, "link.rs");
        assert!(line.contains(".request("), "{line}");
        let link = include_str!("link.rs");
        let (before, _) = link.split_once(&request).unwrap();
        let function = before.rsplit("pub(crate) async fn ").next().unwrap();
        assert!(function.starts_with("send_approved("), "{function}");
        let signature = function.split(") -> ").next().unwrap();
        assert!(
            signature.contains("approved: impl gate::ApprovalToSend"),
            "{signature}"
        );
        // An approval to send is one of two kinds, and no more: the form's
        // Accept, which the gate makes below, and the approval of the owner
        // of a web device, which `web::send` makes (section 14, "Approving
        // where a chat sends").
        let kind = ["ApprovalToSend", " for "].concat();
        let kinds = |source: &str| -> Vec<String> {
            source
                .lines()
                .filter(|line| line.contains(&kind))
                .map(|line| line.trim().to_owned())
                .collect()
        };
        for (name, source) in sources {
            let expected = if name == "gate.rs" {
                vec![["impl ", &kind, "ApprovedToSend {"].concat()]
            } else {
                Vec::new()
            };
            assert_eq!(kinds(source), expected, "{name}");
        }
        assert_eq!(
            kinds(include_str!("../web/send.rs")),
            [["impl gate::", &kind, "OwnerApprovedToSend {"].concat()]
        );
        for other in [
            include_str!("../web/approve.rs"),
            include_str!("../web/card.rs"),
            include_str!("../web/chat.rs"),
            include_str!("../cli/send.rs"),
            include_str!("../daemon/ipc.rs"),
        ] {
            assert!(kinds(other).is_empty());
        }

        // Nothing but the gate makes such an approval, and it does so once:
        // for an explicit Accept in the form.
        let made = ["ApprovedToSend", " {"].concat();
        for (name, source) in sources {
            let makes = source
                .lines()
                .filter(|line| line.contains(&made))
                .filter(|line| !line.contains("struct ") && !line.contains("impl "))
                .count();
            assert_eq!(makes, usize::from(name == "gate.rs"), "{name}");
        }

        // The input is read once, in the server, as the question whether to
        // ask. It is passed to nothing that sends.
        let read = [".", "approve", "."].concat();
        for (name, source) in sources {
            let reads = source.matches(&read).count();
            assert_eq!(reads, usize::from(name == "server.rs"), "{name}");
        }
        let server = include_str!("server.rs");
        let read_as = ["let approve = given", &read, "unwrap_or(false);"].concat();
        assert!(
            server.contains(&read_as),
            "the input is read as a plain yes or no to asking"
        );
        let asks = ["if approve", " {"].concat();
        assert_eq!(server.matches(&asks).count(), 1);
        let then = [
            &asks,
            "\n            return self.send_with_approval(params, context).await;",
        ]
        .concat();
        assert!(server.contains(&then));
    }

    /// Section 13 defers auto-accept, and no variable approves a message:
    /// the server looks at its environment in this file only, for where its
    /// folder, working directory and optional `HANDOFF_SESSION_NAME` are,
    /// and reads no variable that could approve.
    #[test]
    fn req_05_the_server_reads_no_variable_that_could_approve() {
        let environment = ["std::", "env"].concat();
        let variable = ["env::", "var"].concat();
        for (name, source) in [
            ("card.rs", include_str!("card.rs")),
            ("views.rs", include_str!("views.rs")),
            ("gate.rs", include_str!("gate.rs")),
            ("guard.rs", include_str!("guard.rs")),
            ("link.rs", include_str!("link.rs")),
            ("render.rs", include_str!("render.rs")),
            ("server.rs", include_str!("server.rs")),
            ("tools.rs", include_str!("tools.rs")),
        ] {
            assert!(!source.contains(&environment), "{name}");
            assert!(!source.contains(&variable), "{name}");
        }
        let here = include_str!("mod.rs");
        assert_eq!(here.matches(&environment).count(), 2);
        assert_eq!(here.matches(&variable).count(), 1);
        let session_var = ["env::", "var_os(\"HANDOFF_SESSION_NAME\")"].concat();
        assert!(here.contains(&session_var));
    }

    /// Section 10, Accept gate: "no answer within 10 minutes". The server
    /// that `handoff mcp` starts waits that long for the form, and no other
    /// time: `run` serves with what [`Options::from_env`] gives, and with
    /// nothing else.
    #[test]
    fn the_server_that_handoff_mcp_starts_waits_10_minutes_for_the_form() {
        assert_eq!(
            Options::from_env().approval_wait,
            Duration::from_secs(10 * 60)
        );
        assert!(Options::from_env().launch.is_none());
        // The one place that serves standard input and output.
        let here = include_str!("mod.rs");
        let served = [
            "serve(tokio::io::stdin(), tokio::io::stdout(), ",
            "Options::from_env())",
        ]
        .concat();
        assert_eq!(here.matches(&served).count(), 1);
    }

    #[tokio::test]
    async fn the_end_of_the_input_is_noticed_and_reads_pass_through() {
        let (mut far, near) = tokio::io::duplex(64);
        let (ended, mut gone) = watch::channel(false);
        let mut input = EndWatch {
            input: near,
            ended: Arc::new(ended),
        };

        tokio::io::AsyncWriteExt::write_all(&mut far, b"one line\n")
            .await
            .unwrap();
        let mut read = [0u8; 32];
        let count = input.read(&mut read).await.unwrap();
        assert_eq!(&read[..count], b"one line\n");
        assert!(!*gone.borrow_and_update());

        drop(far);
        assert_eq!(input.read(&mut read).await.unwrap(), 0);
        assert!(*gone.borrow_and_update());
    }

    /// A client that closes its end of the output, and keeps the input
    /// open, can be given no answer any more. The server ends then, as it
    /// does when the input closes.
    #[tokio::test]
    async fn a_server_whose_output_can_no_longer_be_written_ends() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let (mut to_server, input) = tokio::io::duplex(64 * 1024);
        let (output, from_server) = tokio::io::duplex(64 * 1024);
        let options = Options {
            home: Err("no folder in this test".to_owned()),
            cwd: PathBuf::new(),
            approval_wait: APPROVAL_WAIT,
            launch: None,
            custom_name: None,
        };
        let serving = tokio::spawn(serve(input, output, options));

        let initialize = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"#,
            r#""protocolVersion":"2025-11-25","capabilities":{},"#,
            r#""clientInfo":{"name":"test-client","version":"0.0.1"}}}"#,
            "\n"
        );
        to_server.write_all(initialize.as_bytes()).await.unwrap();
        let mut answers = BufReader::new(from_server).lines();
        let answer = answers.next_line().await.unwrap().expect("an answer");
        assert!(
            answer.contains(r#""protocolVersion":"2025-11-25""#),
            "{answer}"
        );

        // The client closes its reading end, and keeps the input open.
        drop(answers);
        let list = "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n";
        to_server.write_all(list.as_bytes()).await.unwrap();

        let ended = tokio::time::timeout(Duration::from_secs(60), serving).await;
        let ended = ended.expect("the server ends when it can write no answer");
        assert_eq!(ended.unwrap(), Ended::ClientGone);
        // The input was open all the while.
        to_server.write_all(b"\n").await.ok();
    }

    /// A process that is started and gets no `initialize` registers
    /// nothing and ends when its input does.
    #[tokio::test]
    async fn a_server_whose_input_ends_before_a_session_was_never_opened() {
        let (far, near) = tokio::io::duplex(1024);
        let (input, output) = tokio::io::split(near);
        let options = Options {
            home: Err("no folder in this test".to_owned()),
            cwd: PathBuf::new(),
            approval_wait: APPROVAL_WAIT,
            launch: None,
            custom_name: None,
        };
        drop(far);
        assert_eq!(serve(input, output, options).await, Ended::NeverOpened);
    }
}
