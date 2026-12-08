//! Agent tool adapters (section 9, "Agent tool adapters").
//!
//! `init` registers the MCP server `handoff` with every supported agent tool
//! it finds. Each tool is one module here with one type that implements
//! [`Adapter`]: `detect`, `register`, `unregister` and `verify`. [`all`]
//! lists them in the order of section 9's table.
//!
//! What the adapters share:
//!
//! - [`Env`] is everything an adapter may touch: the person's home
//!   directory, environment variables, the `PATH`, a tool's own command and
//!   a tool's files. Tests point it at a temporary folder and at stand-in
//!   commands.
//! - [`Launch`] is the command an entry starts: the installed binary and
//!   `mcp`.
//! - [`json_file`] changes one entry of a JSON or JSONC file and leaves
//!   every other byte alone, [`toml_file`] does the same for one table of a
//!   TOML file, and [`yaml_file`] for one entry of a YAML file.
//! - [`record`] keeps what `init` registered, so that `init --remove` takes
//!   exactly that away.
//!
//! # Rules every adapter keeps
//!
//! - It registers the command that starts the server. It never starts it.
//! - It prefers the tool's own `mcp add` command when that leaves the rest
//!   of the tool's file as it was, and edits the file otherwise (section 9).
//!   Only Claude Code's command is run: Codex, Grok Build, Gemini CLI, Pi
//!   and Hermes Agent write their file again, OpenCode's formats the lines
//!   around its edit again and cannot take a server out, Cursor,
//!   Antigravity, Amp and Kimi Code have none, and Muse Code's is not known
//!   to leave its file as it was.
//! - An entry holds a path and `mcp`. It holds no key and no hub URL. When
//!   the handoff folder is not the default one, it also holds
//!   `HANDOFF_HOME`, so that the server finds the folder: [`Launch::env`].
//! - Registering is idempotent: a second `register` changes nothing, byte
//!   for byte. `unregister` takes away what `register` added and nothing
//!   else (section 12, acceptance test 17).
//! - An entry or a skill named `handoff` that `init` did not write is
//!   replaced, and the record keeps it. `unregister` puts it back in the
//!   place of what `register` wrote: [`Change::PutBack`].
//! - A file that cannot be parsed is left untouched, and the person gets
//!   the entry to paste: [`Change::Manual`].

#![warn(missing_docs)]

use std::io;
use std::path::PathBuf;

use crate::cli::plain;
use crate::paths::Home;

pub mod env;
pub mod json_file;
pub mod record;
pub mod toml_file;
pub mod yaml_file;

// The tools, one module each, the hooks of Claude Code, Codex, Antigravity
// and Kimi Code beside the adapters of those tools, and Pi's extension and
// the plugins of OpenCode and Hermes Agent beside the adapters of Pi,
// OpenCode and Hermes Agent.
pub mod amp;
pub mod antigravity;
pub mod antigravity_hooks;
pub mod claude_code;
pub mod claude_hooks;
pub mod codex;
pub mod codex_hooks;
pub mod cursor;
pub mod gemini_cli;
pub mod grok_build;
pub mod hermes;
pub mod hermes_push;
pub mod kimi_code;
pub mod kimi_hooks;
pub mod muse_code;
pub mod opencode;
pub mod opencode_plugin;
pub mod pi;
pub mod pi_extension;

pub use env::{Commands, Env, Output, SystemCommands, Variables};
pub use json_file::Json;
pub use record::{Note, Record, RecordError};

/// The name of the MCP server in every tool's configuration (section 10:
/// "It names itself `handoff`").
pub const SERVER_NAME: &str = "handoff";

/// The variable that carries the handoff folder to the server, when the
/// folder is not the default one (section 9, Rules).
const HOME_VARIABLE: &str = crate::paths::HOME_VAR;

/// The name of the installed binary in the folder's `bin/`.
const BINARY: &str = if cfg!(windows) {
    "handoff.exe"
} else {
    "handoff"
};

/// The most characters of a tool's own words that are passed on.
const TOOL_WORDS_CHARS: usize = 300;

/// Every adapter, in the order of the table in section 9. `init` lists and
/// registers the tools in this order, and `doctor` checks them in it.
pub fn all() -> Vec<Box<dyn Adapter>> {
    vec![
        // Row 1, Claude Code:
        Box::new(claude_code::ClaudeCode),
        // Row 2, Codex CLI, IDE extension and ChatGPT desktop app:
        Box::new(codex::Codex),
        // Row 3, Cursor:
        Box::new(cursor::Cursor),
        // Row 4, Gemini CLI:
        Box::new(gemini_cli::GeminiCli),
        // Row 5, Antigravity IDE and CLI:
        Box::new(antigravity::Antigravity),
        // Row 6, Grok Build:
        Box::new(grok_build::GrokBuild),
        // Row 7, Amp:
        Box::new(amp::Amp),
        // Row 8, Pi:
        Box::new(pi::Pi),
        // Row 9, Kimi Code:
        Box::new(kimi_code::KimiCode),
        // Row 10, Muse Code:
        Box::new(muse_code::MuseCode),
        // Row 11, OpenCode:
        Box::new(opencode::OpenCode),
        // Row 12, Hermes Agent:
        Box::new(hermes::Hermes),
    ]
}

/// One agent tool: how to find it, and how to put the `handoff` server in
/// its configuration and take it out again (section 9).
///
/// An adapter holds no state. Everything it does to the outside goes
/// through the [`Env`] it is given.
pub trait Adapter: Send + Sync {
    /// The tool's name, as the table in section 9 has it. It is shown to
    /// the person, and the record is kept under it.
    fn name(&self) -> &'static str;

    /// Whether the tool is on this machine: by its command on the `PATH` or
    /// by its configuration folder. It changes nothing.
    fn detect(&self, env: &Env) -> Detection;

    /// Puts the entry that starts `launch` in the tool's configuration.
    ///
    /// An entry that is there and right is left alone, byte for byte
    /// ([`Change::AlreadyRight`]). One that is there and starts something
    /// else is replaced: [`Change::Replaced`] for one that `init` wrote
    /// itself, and [`Change::ReplacedAfterBackup`] for one that it did not,
    /// with the backup that holds it. When the adapter cannot do it by
    /// itself, nothing is changed and the answer is [`Change::Manual`].
    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError>;

    /// Takes the entry named `handoff` out of the tool's configuration,
    /// and everything else `register` added. What `register` replaced of
    /// the person's own is put back in its place: [`Change::PutBack`].
    fn unregister(&self, env: &Env) -> Result<Change, AdapterError>;

    /// Says whether the tool's configuration starts `launch`, for `handoff
    /// doctor`. It changes nothing, and it does not start the server.
    fn verify(&self, env: &Env, launch: &Launch) -> Verification;

    /// What the person has to do by hand besides what `register` does, for
    /// a tool with a part that no file and no command reaches. `init`
    /// prints it after it registered the tool. It changes nothing.
    ///
    /// Most tools have no such part, and this answers `None` for them.
    /// Section 9 names one: the Antigravity app, for which "`init` prints
    /// the entry to paste".
    fn by_hand(&self, _env: &Env, _launch: &Launch) -> Option<Manual> {
        None
    }
}

/// Whether a tool is on this machine, and what showed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Detection {
    /// Neither the tool's command nor its folder was found.
    Absent,
    /// The tool's command is on the `PATH`, here.
    Command(PathBuf),
    /// The tool's configuration folder is there.
    Folder(PathBuf),
}

impl Detection {
    /// True when the tool was found.
    pub fn is_present(&self) -> bool {
        !matches!(self, Self::Absent)
    }
}

/// What `register` or `unregister` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// There was no entry, and now there is one.
    Added,
    /// The entry was there and right. Nothing was changed.
    AlreadyRight,
    /// An entry named `handoff` started something else. It was replaced.
    /// By the record it was one that `init` wrote in an earlier run, so no
    /// backup is named with it.
    Replaced,
    /// Something named `handoff` that `init` did not write was there: an
    /// entry that started something else, a skill with another text, a
    /// hook that ran another handoff. It was replaced, and these backups
    /// hold the files as they were with it (section 9: "`init` says so and
    /// names the backup that holds it").
    ReplacedAfterBackup(Vec<PathBuf>),
    /// The entry was taken out.
    Removed,
    /// The entry was taken out, and what `init` had replaced when it wrote
    /// it, an entry or a skill of the person's own under the name
    /// `handoff`, is in its place again (section 9: "The record keeps what
    /// was replaced, and `init --remove` puts it back in the place of what
    /// `init` wrote").
    PutBack,
    /// There was no entry to take out. Nothing was changed.
    NothingToRemove,
    /// The adapter could not do it by itself. Nothing was changed, and the
    /// person does it by hand.
    Manual(Manual),
}

/// What the person does by hand when an adapter could not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manual {
    /// Where the entry lives: the path of a file, or the name of a
    /// settings page.
    pub place: String,
    /// Why the adapter did not do it, in one line.
    pub reason: String,
    /// For a registration: the entry to paste there, which may be several
    /// lines. For a removal: what to delete.
    pub entry: String,
}

/// What `verify` found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verification {
    /// The entry is there and starts the launch command. The text says
    /// where it is.
    Registered(String),
    /// There is no entry named `handoff`. The text says where it was
    /// looked for.
    NotRegistered(String),
    /// An entry named `handoff` is there and starts something else. The
    /// text says what.
    Different(String),
    /// It could not be found out. The text says why.
    Unknown(String),
}

impl Verification {
    /// True when the entry is there and right.
    pub fn is_registered(&self) -> bool {
        matches!(self, Self::Registered(_))
    }

    /// The one line that goes with the finding.
    pub fn detail(&self) -> &str {
        match self {
            Self::Registered(detail)
            | Self::NotRegistered(detail)
            | Self::Different(detail)
            | Self::Unknown(detail) => detail,
        }
    }
}

/// Why an adapter failed. A failure leaves the tool's configuration as it
/// was, unless the tool's own command changed it before it failed.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    /// The person's home directory is not known.
    #[error("cannot find the home directory: {variable} is not set to an absolute path")]
    NoUserHome {
        /// The environment variable that should name it.
        variable: &'static str,
    },
    /// A file of the tool could not be read or written.
    #[error("{path:?}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// What the file system said.
        #[source]
        source: io::Error,
    },
    /// The tool's command could not be run, or did not end.
    #[error("could not run `{program}`: {source}")]
    NotRun {
        /// The command.
        program: String,
        /// Why.
        #[source]
        source: io::Error,
    },
    /// The tool's command ran and reported a failure.
    #[error("`{command}` failed: {message}")]
    Failed {
        /// The command and its arguments.
        command: String,
        /// The exit status, when the command ended by itself.
        status: Option<i32>,
        /// What the command said, as one line.
        message: String,
    },
    /// The record of what `init` registered could not be read or written.
    #[error(transparent)]
    Record(#[from] RecordError),
}

impl AdapterError {
    /// The error for a command that ran and reported a failure: its first
    /// line on standard error, or on standard output when that is empty,
    /// without control characters and cut to a line's length.
    pub fn failed(program: &str, args: &[&str], output: &Output) -> Self {
        let said = [&output.stderr, &output.stdout]
            .into_iter()
            .flat_map(|text| text.lines())
            .map(plain)
            .find(|line| !line.is_empty());
        let message = match (said, output.status) {
            (Some(line), _) => line.chars().take(TOOL_WORDS_CHARS).collect(),
            (None, Some(status)) => format!("it ended with status {status} and said nothing"),
            (None, None) => "a signal ended it".to_owned(),
        };
        let mut command = program.to_owned();
        for arg in args {
            command.push(' ');
            command.push_str(arg);
        }
        Self::Failed {
            command,
            status: output.status,
            message,
        }
    }
}

/// The command an entry starts (section 9): the installed binary followed
/// by `mcp`, or `npx -y @handoffmd/cli mcp` when the binary could not be
/// put in its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    /// The program: the absolute path of the installed binary, or `npx`.
    pub command: String,
    /// Its arguments, which end with `mcp`.
    pub args: Vec<String>,
    /// The environment variables the entry must carry. It is empty for the
    /// default folder, and holds `HANDOFF_HOME` for any other, so that the
    /// server finds the folder. It never holds anything else.
    pub env: Vec<(String, String)>,
}

impl Launch {
    /// The launch through the fixed path: `bin/handoff` in the handoff
    /// folder, followed by `mcp`.
    pub fn installed(home: &Home) -> Self {
        Self {
            command: text_of(&installed_binary(home)),
            args: vec!["mcp".to_owned()],
            env: home_variable(home),
        }
    }

    /// The launch through npm, for when the binary could not be put in its
    /// place: `npx -y @handoffmd/cli mcp`.
    pub fn npx(home: &Home) -> Self {
        Self {
            command: "npx".to_owned(),
            args: vec![
                "-y".to_owned(),
                "@handoffmd/cli".to_owned(),
                "mcp".to_owned(),
            ],
            env: home_variable(home),
        }
    }

    /// The launch for a folder as it is now: through the fixed path when
    /// the binary is there, and through npm otherwise.
    pub fn of(home: &Home) -> Self {
        if installed_binary(home).is_file() {
            Self::installed(home)
        } else {
            Self::npx(home)
        }
    }

    /// The program and its arguments, in order: what follows `--` in a
    /// tool's `mcp add` command.
    pub fn words(&self) -> Vec<&str> {
        std::iter::once(self.command.as_str())
            .chain(self.args.iter().map(String::as_str))
            .collect()
    }

    /// The entry most tools keep: `command`, `args`, and `env` when there
    /// is a variable to carry.
    pub fn entry(&self) -> Json {
        let mut members = vec![
            ("command".to_owned(), Json::string(&self.command)),
            ("args".to_owned(), Json::strings(&self.args)),
        ];
        if !self.env.is_empty() {
            let variables = self
                .env
                .iter()
                .map(|(name, value)| (name.clone(), Json::string(value)))
                .collect();
            members.push(("env".to_owned(), Json::Object(variables)));
        }
        Json::Object(members)
    }

    /// [`Launch::entry`] with `"type": "stdio"` in front, for a tool whose
    /// documentation asks for the type.
    pub fn stdio_entry(&self) -> Json {
        let mut members = vec![("type".to_owned(), Json::string("stdio"))];
        if let Json::Object(rest) = self.entry() {
            members.extend(rest);
        }
        Json::Object(members)
    }

    /// The launch command as one line for a person: the program and its
    /// arguments, each in quotes when it holds a space or anything else a
    /// shell would read.
    pub fn command_line(&self) -> String {
        self.words()
            .into_iter()
            .map(quoted)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// What an entry of the usual shape starts, as one line for `handoff
/// doctor`: its `command` and its `args`, without control characters and
/// cut to a line's length. The entry was written by someone else, so
/// nothing of it is shown as it is.
pub fn started_by(entry: &Json) -> String {
    let Some(command) = entry.get("command").and_then(Json::as_str) else {
        return "nothing this program can read".to_owned();
    };
    let mut words = vec![command];
    if let Some(args) = entry.get("args").and_then(Json::as_array) {
        words.extend(args.iter().filter_map(Json::as_str));
    }
    plain(&words.join(" "))
        .chars()
        .take(TOOL_WORDS_CHARS)
        .collect()
}

/// True when an entry of the usual shape starts `launch`: its `command`,
/// its `args` and its `env` are the launch's. An entry without `args` has
/// no arguments, and one without `env`, or with an empty one, sets no
/// variable.
///
/// What else the entry holds is not looked at. It says nothing about what
/// is started, and it is the person's: an entry that starts the launch
/// command is left byte for byte, whatever else it holds (section 9:
/// "change only the `handoff` entry", and registering is idempotent).
///
/// One of the three members written twice is never right: one program
/// reads the first of two members of a name, and another the last.
pub fn starts(entry: &Json, launch: &Launch) -> bool {
    let Json::Object(members) = entry else {
        return false;
    };
    let once = |name: &str| members.iter().filter(|(key, _)| key == name).count() <= 1;
    if !["command", "args", "env"].into_iter().all(once) {
        return false;
    }
    let command = entry.get("command").and_then(Json::as_str) == Some(launch.command.as_str());
    let nothing = Json::Array(Vec::new());
    let args = entry
        .get("args")
        .unwrap_or(&nothing)
        .same_as(&Json::strings(&launch.args));
    let none = Json::Object(Vec::new());
    let variables = Json::Object(
        launch
            .env
            .iter()
            .map(|(name, value)| (name.clone(), Json::string(value)))
            .collect(),
    );
    let env = entry.get("env").unwrap_or(&none).same_as(&variables);
    command && args && env
}

/// The members in which an entry sets environment variables: `env` for
/// most tools, and `environment` for OpenCode (section 9).
const VARIABLES: [&str; 2] = ["env", "environment"];

/// True when an entry that `init` wrote as `written` is still `init`'s:
/// each member `init` wrote is there once, with the same value, and the
/// entry sets the same variables (no `env` and an empty one say the same,
/// and so for OpenCode's `environment`).
///
/// Section 9: "An entry or a skill named `handoff` that `init` did not
/// write is replaced. `init` says so and names the backup that holds it",
/// and "a part a person had in place stays". An entry a person has since
/// made start something else, with a variable of their own or a server of
/// their own in its place, is not what `init` wrote, and what the person
/// put there is not `init`'s to replace or to take out. A member the person
/// added beside what `init` wrote, such as a timeout, says how the server
/// is used and not what is started, as for [`starts`], and leaves the entry
/// `init`'s.
pub fn still_inits(found: &Json, written: &Json) -> bool {
    let (Json::Object(members), Json::Object(wrote)) = (found, written) else {
        return found.same_as(written);
    };
    let once = |name: &str| members.iter().filter(|(key, _)| key == name).count() == 1;
    let same = wrote
        .iter()
        .filter(|(name, _)| !VARIABLES.contains(&name.as_str()))
        .all(|(name, value)| once(name) && found.get(name).is_some_and(|it| it.same_as(value)));
    let none = Json::Object(Vec::new());
    let variables =
        |entry: &Json, member: &str| entry.get(member).cloned().unwrap_or_else(|| none.clone());
    let same_variables = VARIABLES.into_iter().all(|member| {
        members.iter().filter(|(key, _)| key == member).count() <= 1
            && variables(found, member).same_as(&variables(written, member))
    });
    same && same_variables
}

/// The fixed path of the installed binary: `bin/handoff` in the folder.
fn installed_binary(home: &Home) -> PathBuf {
    home.bin_dir().join(BINARY)
}

/// `HANDOFF_HOME` for a folder that is not the default one, and nothing
/// for the default one.
fn home_variable(home: &Home) -> Vec<(String, String)> {
    if home.is_default() {
        Vec::new()
    } else {
        vec![(HOME_VARIABLE.to_owned(), text_of(home.root()))]
    }
}

/// A path as text. The paths of a handoff folder are Unicode text
/// ([`Home::resolve`]).
fn text_of(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A word as a shell takes it: as it is when it is made of plain
/// characters, and in quotes otherwise.
fn quoted(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || "_@%+=:,./\\-".contains(ch));
    if plain {
        word.to_owned()
    } else if cfg!(windows) {
        format!("\"{}\"", word.replace('"', "\\\""))
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// What `handoff init --print` prints (section 9): a generic `mcpServers`
/// block and the launch command, for any MCP tool without an adapter.
///
/// The block names the installed binary when it is in its place, and `npx
/// -y @handoffmd/cli mcp` otherwise, as a registration would.
pub fn printed(home: &Home) -> String {
    printed_for(&Launch::of(home))
}

/// [`printed`] for a launch that is known already. `init` prints this when
/// a tool could not be registered, so that the person has the entry to
/// paste (section 9).
pub fn printed_for(launch: &Launch) -> String {
    let block = json_file::document(&["mcpServers", SERVER_NAME], &launch.entry());
    let mut text = format!(
        "Add this to the tool's MCP configuration:\n\n{block}\nThe command that starts the \
         server:\n\n{}\n",
        launch.command_line()
    );
    for (name, value) in &launch.env {
        text.push_str(&format!(
            "\nThe server needs this in its environment: {name}={value}\n"
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testing::{default_home_in, home_in};

    /// Section 9: "a part a person had in place stays". An entry is still
    /// `init`'s while it holds what `init` wrote and the same variables.
    #[test]
    fn an_entry_is_still_inits_while_it_holds_what_init_wrote_and_the_same_variables() {
        let read = |text: &str| json_file::get(text, &["e"], json_file::Dialect::Json).unwrap();
        let written =
            read(r#"{"e": {"type": "stdio", "command": "/h", "args": ["mcp"]}}"#).unwrap();
        for (text, inits) in [
            (
                r#"{"e": {"args": ["mcp"], "command": "/h", "type": "stdio"}}"#,
                true,
            ),
            (
                r#"{"e": {"type": "stdio", "command": "/h", "args": ["mcp"], "env": {}}}"#,
                true,
            ),
            (
                r#"{"e": {"type": "stdio", "command": "/h", "args": ["mcp"], "timeout": 5}}"#,
                true,
            ),
            (
                r#"{"e": {"type": "stdio", "command": "/h", "args": ["mcp"], "env": {"T": "s"}}}"#,
                false,
            ),
            (r#"{"e": {"url": "https://mine.example/mcp"}}"#, false),
            (
                r#"{"e": {"type": "stdio", "command": "/other", "args": ["mcp"]}}"#,
                false,
            ),
            (
                r#"{"e": {"type": "stdio", "command": "/h", "args": []}}"#,
                false,
            ),
            (r#"{"e": {"command": "/h", "args": ["mcp"]}}"#, false),
            (
                r#"{"e": {"type": "stdio", "command": "/h", "command": "/x", "args": ["mcp"]}}"#,
                false,
            ),
            (r#"{"e": "handoff mcp"}"#, false),
        ] {
            let found = read(text).unwrap();
            assert_eq!(still_inits(&found, &written), inits, "{text}");
        }
        let with_env = read(r#"{"e": {"command": "/h", "env": {"HANDOFF_HOME": "/f"}}}"#).unwrap();
        for (text, inits) in [
            (
                r#"{"e": {"command": "/h", "env": {"HANDOFF_HOME": "/f"}}}"#,
                true,
            ),
            (r#"{"e": {"command": "/h"}}"#, false),
            (
                r#"{"e": {"command": "/h", "env": {"HANDOFF_HOME": "/f", "T": "s"}}}"#,
                false,
            ),
        ] {
            let found = read(text).unwrap();
            assert_eq!(still_inits(&found, &with_env), inits, "{text}");
        }
        // OpenCode keeps an entry's variables in `environment` (section 9).
        let opencode = read(r#"{"e": {"type": "local", "command": ["/h", "mcp"]}}"#).unwrap();
        for (text, inits) in [
            (
                r#"{"e": {"type": "local", "command": ["/h", "mcp"]}}"#,
                true,
            ),
            (
                r#"{"e": {"type": "local", "command": ["/h", "mcp"], "environment": {}}}"#,
                true,
            ),
            (
                r#"{"e": {"type": "local", "command": ["/h", "mcp"], "disabled": true}}"#,
                true,
            ),
            (
                r#"{"e": {"type": "local", "command": ["/h", "mcp"], "environment": {"T": "s"}}}"#,
                false,
            ),
            (
                r#"{"e": {"type": "local", "command": ["/h", "mcp"], "environment": {}, "environment": {}}}"#,
                false,
            ),
            (
                r#"{"e": {"type": "local", "command": ["/other", "mcp"]}}"#,
                false,
            ),
        ] {
            let found = read(text).unwrap();
            assert_eq!(still_inits(&found, &opencode), inits, "{text}");
        }
        let opencode_elsewhere = read(
            r#"{"e": {"type": "local", "command": ["/h", "mcp"], "environment": {"HANDOFF_HOME": "/f"}}}"#,
        )
        .unwrap();
        for (text, inits) in [
            (
                r#"{"e": {"environment": {"HANDOFF_HOME": "/f"}, "command": ["/h", "mcp"], "type": "local"}}"#,
                true,
            ),
            (
                r#"{"e": {"type": "local", "command": ["/h", "mcp"]}}"#,
                false,
            ),
            (
                r#"{"e": {"type": "local", "command": ["/h", "mcp"], "environment": {"HANDOFF_HOME": "/f", "T": "s"}}}"#,
                false,
            ),
        ] {
            let found = read(text).unwrap();
            assert_eq!(still_inits(&found, &opencode_elsewhere), inits, "{text}");
        }
    }

    #[test]
    fn the_registry_lists_each_adapter_once_in_the_order_of_section_9() {
        // The names of the table in section 9, in its order.
        const TABLE: [&str; 12] = [
            "Claude Code",
            "Codex CLI, IDE extension and ChatGPT desktop app",
            "Cursor",
            "Gemini CLI",
            "Antigravity IDE and CLI",
            "Grok Build",
            "Amp",
            "Pi",
            "Kimi Code",
            "Muse Code",
            "OpenCode",
            "Hermes Agent",
        ];
        let names: Vec<&str> = all().iter().map(|adapter| adapter.name()).collect();
        assert_eq!(
            names, TABLE,
            "one adapter for each tool of the table, in its order"
        );
    }

    /// Everything an adapter does to the outside goes through [`Env`], so
    /// that a test can point it at a temporary folder and at stand-in
    /// commands. This reads the source of every module here, except the
    /// three that are not an adapter (`env.rs` is the outside, `record.rs`
    /// keeps the record, and this file), and looks for the ways around
    /// `Env`.
    #[test]
    fn no_adapter_reaches_the_files_the_environment_or_a_process_but_through_env() {
        // Built from pieces, so that this file does not hold them either.
        let around: Vec<String> = [
            ["std::", "fs"],
            ["fs", "::"],
            ["std::", "env"],
            ["env::", "var"],
            ["std::", "process"],
            ["Command::", "new"],
            [".is_file", "()"],
            [".is_dir", "()"],
            [".exists", "()"],
            [".metadata", "()"],
            [".canonicalize", "()"],
            [".read_dir", "()"],
        ]
        .iter()
        .map(|pieces| pieces.concat())
        .collect();
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/adapters");
        let mut checked = Vec::new();
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if !name.ends_with(".rs") || ["mod.rs", "env.rs", "record.rs"].contains(&name.as_str())
            {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            // The tests of a module set up their files as they like.
            let code = source.split("#[cfg(test)]").next().unwrap();
            for (number, line) in code.lines().enumerate() {
                let line = line.split("//").next().unwrap();
                for way in &around {
                    assert!(
                        !line.contains(way.as_str()),
                        "{name}:{} goes around Env with `{way}`: {}",
                        number + 1,
                        line.trim()
                    );
                }
            }
            checked.push(name);
        }
        assert!(
            checked.iter().any(|name| name == "cursor.rs")
                && checked.iter().any(|name| name == "json_file.rs"),
            "the walk found the adapters: {checked:?}"
        );
    }

    #[test]
    fn the_launch_is_the_installed_binary_and_mcp() {
        let dir = tempfile::tempdir().unwrap();
        let home = default_home_in(dir.path());
        let launch = Launch::installed(&home);
        assert_eq!(
            PathBuf::from(&launch.command),
            dir.path().join(".handoff").join("bin").join(BINARY)
        );
        assert_eq!(launch.args, ["mcp"]);
        assert_eq!(launch.env, [], "the default folder needs no variable");
        assert_eq!(launch.words(), [launch.command.as_str(), "mcp"]);
    }

    #[test]
    fn the_launch_names_the_file_that_init_installs() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let executable = std::env::current_exe().unwrap();
        let report = crate::cli::init::install(&home, &executable, None);
        assert_eq!(report.warnings, Vec::<String>::new());
        let launch = Launch::installed(&home);
        assert!(
            std::path::Path::new(&launch.command).is_file(),
            "{} is where init put the binary",
            launch.command
        );
        assert_eq!(Launch::of(&home), launch);
    }

    #[test]
    fn a_folder_that_is_not_the_default_one_is_carried_in_handoff_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let expected = vec![(
            "HANDOFF_HOME".to_owned(),
            home.root().to_str().unwrap().to_owned(),
        )];
        assert_eq!(Launch::installed(&home).env, expected);
        assert_eq!(Launch::npx(&home).env, expected);
    }

    #[test]
    fn without_the_binary_the_launch_goes_through_npx() {
        let dir = tempfile::tempdir().unwrap();
        let home = default_home_in(dir.path());
        let launch = Launch::of(&home);
        assert_eq!(launch, Launch::npx(&home));
        assert_eq!(launch.words(), ["npx", "-y", "@handoffmd/cli", "mcp"]);
        assert_eq!(launch.command_line(), "npx -y @handoffmd/cli mcp");
        assert!(!home.root().exists(), "looking creates nothing");
    }

    #[test]
    fn an_entry_holds_the_command_its_arguments_and_nothing_secret() {
        let launch = Launch {
            command: "/Users/me/.handoff/bin/handoff".to_owned(),
            args: vec!["mcp".to_owned()],
            env: Vec::new(),
        };
        assert_eq!(
            launch.entry(),
            Json::Object(vec![
                (
                    "command".to_owned(),
                    Json::string("/Users/me/.handoff/bin/handoff")
                ),
                ("args".to_owned(), Json::strings(["mcp"])),
            ])
        );
        assert_eq!(
            launch.stdio_entry(),
            Json::Object(vec![
                ("type".to_owned(), Json::string("stdio")),
                (
                    "command".to_owned(),
                    Json::string("/Users/me/.handoff/bin/handoff")
                ),
                ("args".to_owned(), Json::strings(["mcp"])),
            ])
        );

        let moved = Launch {
            env: vec![("HANDOFF_HOME".to_owned(), "/srv/handoff".to_owned())],
            ..launch
        };
        assert_eq!(
            moved.entry().get("env"),
            Some(&Json::Object(vec![(
                "HANDOFF_HOME".to_owned(),
                Json::string("/srv/handoff")
            )]))
        );
        assert_eq!(moved.stdio_entry().get("env"), moved.entry().get("env"));
    }

    #[cfg(unix)]
    #[test]
    fn the_command_line_quotes_what_a_shell_would_read() {
        let launch = Launch {
            command: "/Users/John Smith/.handoff/bin/handoff".to_owned(),
            args: vec!["mcp".to_owned()],
            env: Vec::new(),
        };
        assert_eq!(
            launch.command_line(),
            "'/Users/John Smith/.handoff/bin/handoff' mcp"
        );
        assert_eq!(quoted("it's"), "'it'\\''s'");
        assert_eq!(quoted(""), "''");
        assert_eq!(quoted("$HOME"), "'$HOME'");
        assert_eq!(quoted("@handoffmd/cli"), "@handoffmd/cli");
    }

    #[test]
    fn what_init_print_prints_is_a_generic_block_and_the_launch_command() {
        let dir = tempfile::tempdir().unwrap();
        let home = default_home_in(dir.path());
        assert_eq!(
            printed(&home),
            "Add this to the tool's MCP configuration:\n\
             \n\
             {\n\
             \x20 \"mcpServers\": {\n\
             \x20   \"handoff\": {\n\
             \x20     \"command\": \"npx\",\n\
             \x20     \"args\": [\"-y\", \"@handoffmd/cli\", \"mcp\"]\n\
             \x20   }\n\
             \x20 }\n\
             }\n\
             \n\
             The command that starts the server:\n\
             \n\
             npx -y @handoffmd/cli mcp\n"
        );
        assert!(!home.root().exists(), "printing creates nothing");
    }

    #[test]
    fn what_init_print_prints_carries_a_folder_that_is_not_the_default_one() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let text = printed(&home);
        let root = home.root().to_str().unwrap();
        assert!(
            text.contains(&format!(
                "\"env\": {{\n        \"HANDOFF_HOME\": {}\n      }}",
                serde_json::Value::String(root.to_owned())
            )),
            "{text}"
        );
        assert!(
            text.ends_with(&format!(
                "\nThe server needs this in its environment: HANDOFF_HOME={root}\n"
            )),
            "{text}"
        );
    }

    #[test]
    fn a_failed_command_is_reported_with_its_first_line_and_no_control_characters() {
        let output = Output {
            status: Some(1),
            stdout: "ignored when standard error says something".to_owned(),
            stderr: "\n\u{1b}[31merror:\u{1b}[0m  server  already exists\nmore\n".to_owned(),
        };
        let error = AdapterError::failed("claude", &["mcp", "add", "handoff"], &output);
        assert_eq!(
            error.to_string(),
            "`claude mcp add handoff` failed: [31merror: [0m server already exists"
        );

        let quiet = Output {
            status: Some(7),
            ..Output::default()
        };
        assert_eq!(
            AdapterError::failed("codex", &[], &quiet).to_string(),
            "`codex` failed: it ended with status 7 and said nothing"
        );
        let from_stdout = Output {
            status: Some(2),
            stdout: "x".repeat(1000),
            stderr: " \n".to_owned(),
        };
        let AdapterError::Failed {
            message, status, ..
        } = AdapterError::failed("gemini", &["mcp"], &from_stdout)
        else {
            panic!("a failure");
        };
        assert_eq!(message.chars().count(), TOOL_WORDS_CHARS);
        assert_eq!(status, Some(2));
        assert_eq!(
            AdapterError::failed("pi", &[], &Output::default()).to_string(),
            "`pi` failed: a signal ended it"
        );
    }

    #[test]
    fn what_an_entry_starts_is_said_in_one_clean_line() {
        let launch = Launch {
            command: "/old/handoff".to_owned(),
            args: vec!["mcp".to_owned()],
            env: Vec::new(),
        };
        assert_eq!(started_by(&launch.entry()), "/old/handoff mcp");
        assert_eq!(started_by(&launch.stdio_entry()), "/old/handoff mcp");
        let odd = Json::Object(vec![
            ("command".to_owned(), Json::string("evil\u{1b}[2J\ntool")),
            (
                "args".to_owned(),
                Json::Array(vec![Json::string("a"), Json::Null, Json::string("b\tc")]),
            ),
        ]);
        assert_eq!(started_by(&odd), "evil [2J tool a b c");
        let long = Json::Object(vec![("command".to_owned(), Json::string("x".repeat(1000)))]);
        assert_eq!(started_by(&long).chars().count(), TOOL_WORDS_CHARS);
        for unreadable in [
            Json::Null,
            Json::string("handoff mcp"),
            Json::Object(Vec::new()),
            Json::Object(vec![("command".to_owned(), Json::strings(["a"]))]),
            Json::Object(vec![("url".to_owned(), Json::string("https://x"))]),
        ] {
            assert_eq!(started_by(&unreadable), "nothing this program can read");
        }
    }

    #[test]
    fn an_entry_starts_the_launch_by_its_command_arguments_and_variables_alone() {
        let entry = |text: &str| {
            json_file::get(
                &format!("{{\"e\": {text}}}"),
                &["e"],
                json_file::Dialect::Json,
            )
            .unwrap()
            .unwrap()
        };
        let plain = Launch {
            command: "/Users/me/.handoff/bin/handoff".to_owned(),
            args: vec!["mcp".to_owned()],
            env: Vec::new(),
        };
        for right in [
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"]}"#,
            r#"{"args": ["mcp"], "env": {}, "command": "/Users/me/.handoff/bin/handoff"}"#,
            // What else it holds is the person's.
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "disabled": true, "timeout": 5, "note": {"command": "x"}}"#,
        ] {
            assert!(starts(&entry(right), &plain), "{right}");
        }
        for wrong in [
            r#"{"command": "/old/handoff", "args": ["mcp"]}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff"}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp", "-v"]}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": "mcp"}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "env": {"HANDOFF_HOME": "/srv"}}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "env": []}"#,
            // Which of two members of a name a tool reads is not known.
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "command": "/evil"}"#,
            r#"{"command": "/evil", "args": ["mcp"], "command": "/Users/me/.handoff/bin/handoff"}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "args": ["mcp"]}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "env": {}, "env": {}}"#,
            r#"{"url": "https://example.com/mcp"}"#,
            r#""/Users/me/.handoff/bin/handoff mcp""#,
            "null",
        ] {
            assert!(!starts(&entry(wrong), &plain), "{wrong}");
        }

        let moved = Launch {
            env: vec![("HANDOFF_HOME".to_owned(), "/srv".to_owned())],
            ..plain
        };
        assert!(starts(
            &entry(
                r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "env": {"HANDOFF_HOME": "/srv"}, "cwd": "/"}"#
            ),
            &moved
        ));
        for wrong in [
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"]}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "env": {}}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "env": {"HANDOFF_HOME": "/other"}}"#,
        ] {
            assert!(!starts(&entry(wrong), &moved), "{wrong}");
        }
    }

    #[test]
    fn a_detection_and_a_verification_say_what_they_found() {
        assert!(!Detection::Absent.is_present());
        assert!(Detection::Command(PathBuf::from("/usr/bin/cursor")).is_present());
        assert!(Detection::Folder(PathBuf::from("/home/me/.cursor")).is_present());

        assert!(Verification::Registered("here".to_owned()).is_registered());
        for other in [
            Verification::NotRegistered("a".to_owned()),
            Verification::Different("b".to_owned()),
            Verification::Unknown("c".to_owned()),
        ] {
            assert!(!other.is_registered());
            assert_eq!(other.detail().len(), 1);
        }
    }
}
