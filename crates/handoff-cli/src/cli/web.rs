//! `handoff web`, `web code`, `web clients` and `web disconnect <id>`: the
//! web device's HTTP front, the one-time code for its owner, and the chats
//! connected to it (section 9, Commands; section 14).
//!
//! - `handoff web` runs the front until it is told to stop. It reads its
//!   configuration from the five variables of section 14, Operation, and
//!   does not start without `HANDOFF_WEB_URL`. It prints the address it
//!   listens on, and then one line for each request on standard error.
//! - `handoff web code` prints a code of 12 characters that works once, for
//!   10 minutes. It runs only in an interactive terminal, as `handoff
//!   accept` does.
//! - `handoff web clients` lists the connected chats, and `handoff web
//!   disconnect <id>` ends one.
//!
//! The last three read and write `web.db` in the handoff folder themselves.
//! They work whether the front runs or not.

use tokio::net::TcpListener;

use crate::hub::unix_now;
use crate::paths::Home;
use crate::terminal;
use crate::web::db::Chat;
use crate::web::{self, Db, Options, WebConfig};

use super::{Failure, age, complain, plain, print};

/// The arguments of `handoff web`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// What to do. Without it, the front is run
    #[command(subcommand)]
    command: Option<Command>,
}

/// What `handoff web` does beside running the front.
#[derive(Debug, clap::Subcommand)]
enum Command {
    /// Print a one-time code for the owner of this web device
    Code,
    /// List the chats connected to this web device
    Clients,
    /// End a connected chat
    Disconnect {
        /// The id of the chat, as `handoff web clients` lists it
        id: String,
    },
}

pub(crate) async fn run(home: &Home, args: Args) -> Result<(), Failure> {
    match args.command {
        None => serve(home).await,
        Some(Command::Code) => code(home).await,
        Some(Command::Clients) => clients(home).await,
        Some(Command::Disconnect { id }) => disconnect(home, &id).await,
    }
}

fn failed(error: impl std::fmt::Display) -> Failure {
    Failure::new(error.to_string())
}

/// `handoff web`: runs the front until SIGINT or SIGTERM.
async fn serve(home: &Home) -> Result<(), Failure> {
    let config = WebConfig::from_env().map_err(failed)?;
    let address = config.listen_address();
    let url = config.url.clone();
    let front = web::Front::open(Options::new(home.clone(), config))
        .await
        .map_err(failed)?;
    let listener = TcpListener::bind(address)
        .await
        .map_err(|error| Failure::new(format!("cannot listen on {address}: {error}")))?;
    // The address the system gave the listener, so the line is true also
    // when the port is 0 and the system chose it.
    let listening = listener.local_addr().unwrap_or(address);
    print(&format!(
        "handoff web is listening on {listening} without TLS, for {url}. The MCP endpoint is \
         {}\n",
        url.mcp()
    ))?;
    web::log_to_standard_error();
    front
        .serve(listener, told_to_stop())
        .await
        .map_err(|error| Failure::new(format!("the web front stopped: {error}")))
}

/// Completes when the process is told to stop.
#[cfg(unix)]
async fn told_to_stop() {
    use tokio::signal::unix::{SignalKind, signal};

    let (Ok(mut interrupt), Ok(mut terminate)) = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    ) else {
        // Without a handler a signal ends the process by itself.
        return std::future::pending().await;
    };
    tokio::select! {
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
}

/// Completes when the process is told to stop: Ctrl-C.
#[cfg(not(unix))]
async fn told_to_stop() {
    if tokio::signal::ctrl_c().await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// What `handoff web code` says when there is no person at a terminal.
const NOT_INTERACTIVE: &str = "`handoff web code` must be run by a person in an interactive \
terminal. No code was made";

/// `handoff web code`: a new one-time code, in the place of any earlier
/// one. `web.db` keeps its SHA-256.
///
/// Section 14: "The command refuses to run without an interactive terminal,
/// as `handoff accept` does, so that an agent with a shell on that machine
/// does not fetch a code through it." So it refuses unless standard input
/// and standard output are a terminal, before it opens anything: no code is
/// made, and the code that is good stays as it is. There is no option and
/// no variable that lets it run otherwise. Do not add one.
async fn code(home: &Home) -> Result<(), Failure> {
    if !terminal::is_interactive() {
        return Err(Failure::new(NOT_INTERACTIVE));
    }
    let code = web::new_owner_code(home, unix_now())
        .await
        .map_err(failed)?;
    print(&format!("{code}\n"))?;
    complain(
        "Enter this code on the page of your web device. It works once, for 10 minutes, and \
         five wrong tries cancel it.",
    );
    Ok(())
}

/// `handoff web clients`: the connected chats.
async fn clients(home: &Home) -> Result<(), Failure> {
    let db = Db::open(home).await.map_err(failed)?;
    let chats = db.chats().await;
    db.close().await;
    print(&render(&chats.map_err(failed)?, unix_now()))
}

/// One line for each connected chat: its id, its name, the host it was
/// connected through, since when, and when it last called a tool.
fn render(chats: &[Chat], now: i64) -> String {
    if chats.is_empty() {
        return "No chats are connected.\n".to_owned();
    }
    let ago = |then: i64| {
        handoff_core::time::Timestamp::from_unix(then)
            .map_or_else(|_| "?".to_owned(), |then| age(then, now))
    };
    chats
        .iter()
        .map(|chat| {
            let called = chat.last_call.map_or_else(
                || "no tool call yet".to_owned(),
                |then| format!("last tool call {} ago", ago(then)),
            );
            format!(
                "{}  {}  via {}  connected {} ago  {called}\n",
                chat.id,
                plain(&chat.name),
                plain(&chat.redirect_host),
                ago(chat.connected),
            )
        })
        .collect()
}

/// `handoff web disconnect <id>`: ends a connected chat, with every token
/// of it.
async fn disconnect(home: &Home, id: &str) -> Result<(), Failure> {
    let db = Db::open(home).await.map_err(failed)?;
    let ended = db.disconnect(id.trim()).await;
    db.close().await;
    match ended.map_err(failed)? {
        Some(name) => print(&format!("Disconnected {} ({}).\n", plain(&name), id.trim())),
        None => Err(Failure::new(
            "no connected chat has that id. `handoff web clients` lists the chats that are \
             connected",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handoff_core::ids::SessionId;

    #[test]
    fn the_connected_chats_are_listed_one_on_a_line() {
        assert_eq!(render(&[], 1_800_000_000), "No chats are connected.\n");
        let chat = |id: &str, name: &str, last_call| Chat {
            id: id.to_owned(),
            name: name.to_owned(),
            redirect_host: "claude.ai".to_owned(),
            session: SessionId::parse("ses_7k2m9q4x1c8p").unwrap(),
            connected: 1_800_000_000 - 7200,
            last_call,
        };
        assert_eq!(
            render(
                &[
                    chat("wcl_7k2m9q4x1c8p", "Claude", Some(1_800_000_000 - 90)),
                    chat("wcl_000000000001", "Chat\u{1b}[2JGPT", None),
                ],
                1_800_000_000
            ),
            "wcl_7k2m9q4x1c8p  Claude  via claude.ai  connected 2h ago  last tool call 1m ago\n\
             wcl_000000000001  Chat [2JGPT  via claude.ai  connected 2h ago  no tool call yet\n"
        );
    }
}
