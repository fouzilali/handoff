//! The commands of section 9.
//!
//! `handoff` is one binary. `init` sets a device up, `doctor` checks an
//! install and `daemon` runs the daemon. Every other command is a thin
//! client of the daemon, which owns the keys, the store and the connection
//! to the hub: it sends one or two requests over the local socket
//! ([`crate::client`]) and prints the answer.
//!
//! `web` runs the HTTP front of a web device and manages it (section 14).
//!
//! `mcp` is the one that is not for a person: it runs the MCP server of
//! section 10 ([`crate::mcp`]) for an agent tool, until that tool goes
//! away. It prints nothing but the lines of the protocol, and what is wrong
//! with a folder is said by its tools.
//!
//! What all other commands share:
//!
//! - The folder is `HANDOFF_HOME`, or `~/.handoff`.
//! - When the folder has no `config.json`, every command except `init` and
//!   `doctor` prints [`INIT_HINT`] and exits with status 1. It starts no
//!   daemon and creates nothing (section 9, Rules).
//! - When the folder's path is so long that `daemon.sock` in it could not
//!   be a socket, every command says so, with the limit, and exits with
//!   status 1 before it does anything else (section 9, Daemon). `doctor`
//!   reports it among its findings.
//! - A result goes to standard output as plain text, one item per line. An
//!   error goes to standard error as one line, and the exit status is 1.
//!   Wrong usage is status 2.
//! - Nothing a command prints holds a key or a secret, except the two that
//!   are the point of the command: `init` shows the account key once, and
//!   `invite` prints the link.
//! - Text that someone else wrote, such as a subject or the name of another
//!   device, is printed without control characters, so that it cannot move
//!   the cursor or start a line of its own. A message body is printed only
//!   by `show`, inside the framed layout of section 10.
//! - `notify` is the exception to the rules above about a folder that is
//!   not set up or cannot be used. A hook runs it, so it prints nothing
//!   then and ends with status 0 (section 10, Notices).

use std::io::{self, Write};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use handoff_core::time::Timestamp;

use crate::client::ClientError;
use crate::config::Config;
use crate::daemon::core::CoreError;
use crate::daemon::platform::check_socket_path;
use crate::hub_url::{HUB_VAR, HubUrl, HubUrlError};
use crate::paths::Home;

pub mod accept;
pub mod clean;
pub mod contacts;
pub mod daemon;
pub mod devices;
pub mod doctor;
pub mod inbox;
pub mod init;
pub mod invite;
pub mod notify;
pub mod release;
pub mod reply;
pub mod send;
pub mod show;
pub mod status;
pub mod thread;
pub mod trust;
pub mod web;

/// What every command but `init` and `doctor` answers when the folder is not
/// set up (section 9, Rules). Sign-in happens only in a terminal.
pub const INIT_HINT: &str = "Run `npx @handoffmd/cli init` in a terminal";

/// What is said when the account key is found among the arguments.
const KEY_AS_ARGUMENT: &str = "the account key is never taken as an argument. It is read from a \
hidden prompt, or from HANDOFF_ACCOUNT_KEY for one command";

/// The `handoff` command line.
#[derive(Debug, Parser)]
#[command(
    name = "handoff",
    version,
    about = "handoff.md carries messages between people's agent sessions",
    color = clap::ColorChoice::Never,
    disable_help_subcommand = true
)]
pub struct Cli {
    /// What to do.
    #[command(subcommand)]
    pub command: Command,
}

/// The commands of section 9.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create an account or add this device to one, in an interactive terminal only
    Init(init::Args),
    /// Print a one-time invite link
    Invite,
    /// List, add and remove contacts
    Contacts(contacts::Args),
    /// Send a message, with the body from -m or standard input, to every
    /// session of the recipient or to the device and session named
    Send(send::Args),
    /// List waiting and claimed messages, and sent messages with their states
    Inbox,
    /// Approve and claim a message, in an interactive terminal only
    Accept(accept::Args),
    /// Print an accepted message in the framed layout
    Show(show::Args),
    /// Print the chronological history of a thread
    Thread(thread::Args),
    /// Reply in the thread
    Reply(reply::Args),
    /// Delete the folders of messages that are over from inbox/ and outbox/
    Clean,
    /// Give a claimed message back
    Release(release::Args),
    /// Show or set local trust settings
    Trust(trust::Args),
    /// List devices, or revoke one after asking for the account key
    Devices(devices::Args),
    /// Show identity, hub, the devices and live sessions of this account, and
    /// pending counts
    Status,
    /// Check hub reachability, clock skew, file permissions and each agent tool's registration
    Doctor,
    /// Hook helper that prints one line for each new message that waits, by the rules of the
    /// agent tool --for names
    Notify(notify::Args),
    /// Run the daemon in the foreground, for debugging
    Daemon,
    /// Run the MCP server on standard input and output. Agent tools start it
    Mcp,
    /// Run the web device's HTTP front, or manage its owner's code and its chats
    Web(web::Args),
}

/// Why a command ends without success: the exit status, and one line for
/// standard error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    status: u8,
    message: String,
}

impl Failure {
    /// A failure with status 1 and this message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            status: 1,
            message: message.into(),
        }
    }

    /// Status 1 with nothing more to say: the command has already printed
    /// what is wrong.
    pub fn already_said() -> Self {
        Self {
            status: 1,
            message: String::new(),
        }
    }

    /// The reader of standard output went away, as in `handoff inbox | head
    /// -1`. There is nobody left to tell, and nothing went wrong.
    fn reader_gone() -> Self {
        Self {
            status: 0,
            message: String::new(),
        }
    }

    /// The line for standard error. Empty when there is nothing to say.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The exit status.
    pub fn status(&self) -> u8 {
        self.status
    }
}

impl From<ClientError> for Failure {
    /// The daemon's own message is what the person sees, as it is.
    fn from(error: ClientError) -> Self {
        Self::new(error.to_string())
    }
}

/// Reads the command line. Wrong usage ends the process here, with clap's
/// message and status 2.
pub fn parse() -> Cli {
    // Section 11, requirement 2: the account key is never taken as a
    // command-line argument. One that is given anyway is refused before
    // anything looks at the arguments, so that no message repeats it.
    if std::env::args_os()
        .skip(1)
        .any(|argument| holds_account_key(&argument.to_string_lossy()))
    {
        complain(&format!("error: {KEY_AS_ARGUMENT}"));
        std::process::exit(2);
    }
    // Section 5: a message carries any number of files, so nothing about
    // the arguments is wrong that the parser cannot see.
    Cli::parse()
}

/// True for an argument that is an account key, or that gives one as the
/// value of an option (`--name=hkey_...`). Section 4: the key is `hkey_`
/// followed by 58 base32 characters. Anything that starts with `hkey_` and
/// goes on with 20 letters and digits counts, so that a key with a typing
/// mistake in it is caught too, and a sentence that mentions `hkey_` is
/// not.
fn holds_account_key(argument: &str) -> bool {
    let value = argument
        .split_once('=')
        .map_or(argument, |(_, value)| value)
        .trim();
    let (Some(prefix), Some(rest)) = (value.get(..5), value.get(5..)) else {
        return false;
    };
    prefix.eq_ignore_ascii_case("hkey_")
        && rest.bytes().take_while(u8::is_ascii_alphanumeric).count() >= 20
}

/// Runs one command and gives the exit status of the process.
pub async fn run(cli: Cli) -> ExitCode {
    match dispatch(cli.command).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            if !failure.message.is_empty() {
                complain(&failure.message);
            }
            ExitCode::from(failure.status)
        }
    }
}

async fn dispatch(command: Command) -> Result<(), Failure> {
    // Section 10, Notices: a hook runs `notify`, and a hook must never be
    // in the person's way. So it comes before every check below, finds out
    // for itself what is missing, and then prints nothing.
    if let Command::Notify(args) = &command {
        notify::run(args.tool());
        return Ok(());
    }
    // Section 10, Other rules: the MCP server starts whatever state the
    // folder is in, also when it is not signed in or cannot be used, and
    // its tools say what is wrong. It prints nothing itself, and ends the
    // process when its client is gone.
    if matches!(command, Command::Mcp) {
        crate::mcp::run().await
    }
    let home = Home::from_env().map_err(|error| Failure::new(error.to_string()))?;
    // Section 9, Daemon: a folder whose socket would have too long a path
    // cannot be used, and every command says so. This comes before anything
    // else, so that `init` does not create an account for such a folder.
    // `doctor` reports it as one of its findings.
    if !matches!(command, Command::Doctor) {
        check_socket_path(&home).map_err(|error| Failure::new(error.to_string()))?;
    }
    // Section 9, Rules: without sign-in, every command answers with the
    // hint. `init` is the sign-in, and `doctor` says what is missing.
    if !matches!(command, Command::Init(_) | Command::Doctor) {
        set_up(&home)?;
    }
    match command {
        Command::Init(args) => init::run(&home, args).await,
        Command::Invite => invite::run(&home).await,
        Command::Contacts(args) => contacts::run(&home, args).await,
        Command::Send(args) => send::run(&home, args).await,
        Command::Inbox => inbox::run(&home).await,
        Command::Accept(args) => accept::run(&home, args).await,
        Command::Show(args) => show::run(&home, args).await,
        Command::Thread(args) => thread::run(&home, args).await,
        Command::Reply(args) => reply::run(&home, args).await,
        Command::Clean => clean::run(&home).await,
        Command::Release(args) => release::run(&home, args).await,
        Command::Trust(args) => trust::run(&home, args).await,
        Command::Devices(args) => devices::run(&home, args).await,
        Command::Status => status::run(&home).await,
        Command::Doctor => doctor::run(&home).await,
        // Answered above, before anything was checked.
        Command::Notify(_) => Ok(()),
        Command::Daemon => daemon::run(home).await,
        // Answered above: the server never comes back.
        Command::Mcp => crate::mcp::run().await,
        Command::Web(args) => web::run(&home, args).await,
    }
}

/// The configuration of a folder that is set up, or the hint when it is
/// not. Reading it creates nothing.
pub(crate) fn set_up(home: &Home) -> Result<Config, Failure> {
    match Config::load(home) {
        Ok(Some(config)) => Ok(config),
        Ok(None) => Err(Failure::new(INIT_HINT)),
        // A file that is there and cannot be read is an error of its own,
        // never taken for a folder that is not signed in (section 9).
        Err(error) => Err(Failure::new(error.to_string())),
    }
}

/// The hub a command of a folder that is set up talks to: the one
/// `HANDOFF_HUB` names when that variable is set, and the one in
/// `config.json` otherwise. A variable that is set to something this client
/// refuses is an error, never a reason to use the saved one (section 9,
/// Rules; section 11, requirement 11).
pub(crate) fn hub_url(config: &Config) -> Result<HubUrl, Failure> {
    let (from, text) = match std::env::var_os(HUB_VAR) {
        Some(value) => match value.into_string() {
            Ok(text) => (HUB_VAR, text),
            Err(_) => {
                return Err(refused_hub(
                    HUB_VAR,
                    HubUrlError::Malformed("it is not Unicode text"),
                ));
            }
        },
        None => ("config.json", config.hub.clone()),
    };
    HubUrl::parse(&text).map_err(|source| refused_hub(from, source))
}

/// The same words the daemon has for a hub URL it refuses.
fn refused_hub(from: &'static str, source: HubUrlError) -> Failure {
    Failure::new(CoreError::HubUrl { from, source }.to_string())
}

/// Writes a result to standard output.
pub(crate) fn print(text: &str) -> Result<(), Failure> {
    let mut out = io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Err(Failure::reader_gone()),
        Err(error) => Err(Failure::new(format!(
            "could not write to standard output: {error}"
        ))),
    }
}

/// Writes one line to standard error. Whatever the text holds, it stays one
/// line. When standard error cannot be written to, there is nobody to tell.
pub(crate) fn complain(text: &str) {
    let _ = writeln!(io::stderr().lock(), "{}", one_line(text));
}

/// Text made fit for one line of a terminal: every control character and
/// line separator becomes a space. Nothing is cut.
pub(crate) fn one_line(text: &str) -> String {
    let line: String = text
        .chars()
        .map(|ch| if breaks_out(ch) { ' ' } else { ch })
        .collect();
    line.trim_end().to_owned()
}

/// Text that someone else may have written, such as the name of another
/// device, made fit for a line: control characters and line separators are
/// taken out and runs of white space become one space. Nothing is cut.
///
/// A subject is not shown through this. It goes through
/// `framing::notice_subject`, which also takes out the characters that show
/// nothing or show as blank (section 10, Notices).
pub(crate) fn plain(text: &str) -> String {
    text.split(|ch: char| breaks_out(ch) || ch.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// True for a character that could move the cursor or end the line.
fn breaks_out(ch: char) -> bool {
    ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}')
}

/// How long ago something was written, for a listing: `40s`, `3m`, `2h`,
/// `5d`. A time in the future, which a clock that is off produces, is `0s`.
pub(crate) fn age(created: Timestamp, now: i64) -> String {
    let seconds = now.saturating_sub(created.unix()).max(0);
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3_600 => format!("{}m", seconds / 60),
        3_600..86_400 => format!("{}h", seconds / 3_600),
        _ => format!("{}d", seconds / 86_400),
    }
}

/// `1 thing` or `3 things`.
pub(crate) fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_unix(seconds).unwrap()
    }

    #[test]
    fn an_age_is_a_number_and_one_letter() {
        let now = 1_800_000_000;
        for (seconds, text) in [
            (0, "0s"),
            (1, "1s"),
            (59, "59s"),
            (60, "1m"),
            (119, "1m"),
            (120, "2m"),
            (3_599, "59m"),
            (3_600, "1h"),
            (7_199, "1h"),
            (86_399, "23h"),
            (86_400, "1d"),
            (5 * 86_400 + 3_600, "5d"),
            (400 * 86_400, "400d"),
        ] {
            assert_eq!(age(at(now - seconds), now), text, "{seconds} seconds");
        }
    }

    #[test]
    fn something_written_in_the_future_is_no_seconds_old() {
        let now = 1_800_000_000;
        assert_eq!(age(at(now + 1), now), "0s");
        assert_eq!(age(at(now + 86_400), now), "0s");
        assert_eq!(age(at(Timestamp::MAX_UNIX), i64::MIN), "0s");
    }

    #[test]
    fn one_line_keeps_the_text_and_takes_out_what_breaks_a_line() {
        assert_eq!(one_line("all good"), "all good");
        assert_eq!(one_line("two\nlines\r\n"), "two lines");
        assert_eq!(one_line("esc\u{1b}[2Jbell\u{7}"), "esc [2Jbell");
        assert_eq!(one_line("sep\u{2028}ar\u{2029}ator\u{9b}"), "sep ar ator");
        assert_eq!(one_line("  kept  inside  "), "  kept  inside");
        assert_eq!(one_line(""), "");
        let long = "x".repeat(500);
        assert_eq!(one_line(&long), long, "nothing is cut");
    }

    #[test]
    fn plain_text_has_no_control_characters_and_single_spaces() {
        assert_eq!(plain("macbook"), "macbook");
        assert_eq!(plain("  build \t server\n"), "build server");
        assert_eq!(plain("a\u{1b}[31mb"), "a [31mb");
        assert_eq!(plain("a\u{0}b\u{2028}c\u{a0}d"), "a b c d");
        assert_eq!(plain("\u{7}\u{8}"), "");
        let long = "wörd ".repeat(100);
        assert_eq!(plain(&long).chars().count(), 100 * 5 - 1, "nothing is cut");
    }

    #[test]
    fn counts_agree_with_their_nouns() {
        assert_eq!(count(0, "open invite", "open invites"), "0 open invites");
        assert_eq!(count(1, "open invite", "open invites"), "1 open invite");
        assert_eq!(count(2, "open invite", "open invites"), "2 open invites");
    }

    #[test]
    fn req_02_an_account_key_among_the_arguments_is_recognised() {
        let key = handoff_core::keys::AccountKey::from_seed([7u8; 32])
            .to_display_string()
            .to_string();
        assert!(holds_account_key(&key));
        assert!(holds_account_key(&key.to_uppercase()));
        assert!(holds_account_key(&format!("  {key}\n")));
        assert!(holds_account_key(&format!("--account-key={key}")));
        assert!(holds_account_key(&format!("--key={}", key.to_uppercase())));
        // A key with a typing mistake in it is still most of a key.
        let mut mistyped = key.clone();
        mistyped.pop();
        mistyped.push('!');
        assert!(holds_account_key(&mistyped));

        for harmless in [
            "",
            "hkey_",
            "hkey_short",
            "finley",
            "--handle",
            "--handle=finley",
            "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
            "a body that mentions hkey_ and goes on for a good while after that",
            "hkey_ is how an account key starts, and one must never be sent to anyone",
            "hkey_short and then something else entirely",
            "hkey_ünïcödé-ünïcödé-ünïcödé-ünïcödé",
            "handoff:invite/0123456789abcdef0123456789abcdef#c2VjcmV0",
            "ünïcödé text that is longer than thirty-two bytes in all",
        ] {
            assert!(!holds_account_key(harmless), "{harmless:?}");
        }
    }

    #[test]
    fn the_command_line_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_commands_are_those_of_section_9() {
        let command = Cli::command();
        let names: Vec<&str> = command.get_subcommands().map(|c| c.get_name()).collect();
        assert_eq!(
            names,
            [
                "init", "invite", "contacts", "send", "inbox", "accept", "show", "thread", "reply",
                "clean", "release", "trust", "devices", "status", "doctor", "notify", "daemon",
                "mcp", "web",
            ]
        );
        // None is hidden, and every one explains itself.
        for subcommand in command.get_subcommands() {
            assert!(!subcommand.is_hide_set(), "{}", subcommand.get_name());
            assert!(
                subcommand.get_about().is_some(),
                "{}",
                subcommand.get_name()
            );
        }
    }

    /// Section 11, requirement 5: nothing on the command line of `accept`
    /// can answer the approval question.
    #[test]
    fn req_05_accept_takes_the_message_id_and_nothing_else() {
        let command = Cli::command();
        let accept = command
            .get_subcommands()
            .find(|c| c.get_name() == "accept")
            .unwrap();
        let arguments: Vec<&str> = accept
            .get_arguments()
            .map(|argument| argument.get_id().as_str())
            .filter(|id| *id != "help")
            .collect();
        assert_eq!(arguments, ["id"]);
        assert_eq!(accept.get_subcommands().count(), 0);

        for attempt in [
            &[
                "handoff",
                "accept",
                "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
                "--yes",
            ][..],
            &["handoff", "accept", "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV", "-y"],
            &[
                "handoff",
                "accept",
                "--yes",
                "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
            ],
            &["handoff", "accept", "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV", "y"],
            &[
                "handoff",
                "accept",
                "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
                "--force",
            ],
            &[
                "handoff",
                "accept",
                "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
                "--no-prompt",
            ],
            &[
                "handoff",
                "accept",
                "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
                "--approve=yes",
            ],
            &[
                "handoff",
                "--yes",
                "accept",
                "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
            ],
        ] {
            assert!(Cli::try_parse_from(attempt).is_err(), "{attempt:?}");
        }
        assert!(
            Cli::try_parse_from(["handoff", "accept", "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV"]).is_ok()
        );
    }

    /// Section 11, requirement 2: no command has an option or an argument
    /// that could carry the account key.
    #[test]
    fn req_02_no_argument_of_any_command_is_for_a_key() {
        fn check(command: &clap::Command) {
            for argument in command.get_arguments() {
                let id = argument.get_id().as_str().to_lowercase();
                assert!(!id.contains("key"), "{} has {id}", command.get_name());
                if let Some(long) = argument.get_long() {
                    assert!(!long.contains("key"), "{} has --{long}", command.get_name());
                }
            }
            for subcommand in command.get_subcommands() {
                check(subcommand);
            }
        }
        check(&Cli::command());
    }
}
