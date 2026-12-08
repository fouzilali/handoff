//! Claude Code (section 9, Agent tool adapters: the table's first row).
//!
//! # What Claude Code's documentation says
//!
//! Read on 26 November 2026: <https://code.claude.com/docs/en/mcp>,
//! <https://code.claude.com/docs/en/mcp-quickstart>,
//! <https://code.claude.com/docs/en/errors>,
//! <https://code.claude.com/docs/en/settings>,
//! <https://code.claude.com/docs/en/claude-directory> and
//! <https://code.claude.com/docs/en/env-vars>.
//!
//! - **Adding.** "`claude mcp add [options] <name> -- <command> [args...]`".
//!   "For stdio servers, the `--` (double dash) separates Claude's own
//!   options, such as `--transport`, `--env`, and `--scope`, from the command
//!   and arguments that run the server. Everything after `--` is passed to
//!   the server untouched." "Pass `--scope user` to register it once for all
//!   your projects". Without that flag the server is added for the project
//!   the command happens to run in.
//! - **A name that is there.** "You've already added a server with that name
//!   at the same scope. Either remove the existing entry first or choose a
//!   different name": "running `claude mcp add` again with the same server
//!   name at the same scope fails with `MCP server sentry already exists in
//!   local config`". So `add` fails for a name that is there, and this
//!   adapter looks before it adds.
//! - **A failure that is not one, and a success that is not one.** An add
//!   that worked prints an `Added ...` line. Otherwise `claude` prints "a
//!   `was not saved` message" or "a `may not have been saved` message", and
//!   after the second "The change may or may not be on disk." And: "Before
//!   v2.1.283, `claude mcp add`, `claude mcp add-json`, and `claude mcp
//!   remove` reported success even when the change didn't reach the file."
//!   So this adapter does not believe a success: after the add it reads the
//!   file once more, and an entry that is not there is an error.
//! - **Removing.** "If the name exists at more than one scope, `remove`
//!   reports `exists in multiple scopes`. Pass `--scope` to choose which
//!   copy to delete, for example `claude mcp remove claude-code-docs --scope
//!   local`."
//! - **The file.** The user scope is "`~/.claude.json`, under the top-level
//!   `mcpServers` key", and "Every file in the scope table uses the same
//!   JSON format for server entries": for a local server `"type": "stdio"`,
//!   `"command"` and `"args"`, and `"env"` for its variables. Claude Code
//!   keeps that file as one "that it writes for itself; you don't need to
//!   edit it. It holds your account details, MCP server configurations,
//!   per-project state such as trust decisions". The servers of one project
//!   are in the same file, under `projects`, and are not looked at here.
//! - **Another folder.** "If you've set `CLAUDE_CONFIG_DIR`, Claude Code
//!   reads `.claude.json` from inside that directory instead", and "All
//!   settings, session history, and plugins are stored under this path."
//! - **Looking with `get` or `list` connects.** "To check that Claude Code
//!   connected, run `claude mcp get <name>`". "`claude mcp list` shows a
//!   health status next to each server it lists", and both "show the HTTP
//!   status or error code and any error text the server returned". A server
//!   that waits for an approval is shown by both "instead of being connected
//!   and health-checked". The documentation gives neither command a way to
//!   only print the entry, and does not say how their output is laid out.
//!
//! # Detecting Claude Code
//!
//! By its command `claude` on the `PATH`, or by its folder: `~/.claude`, or
//! the folder `CLAUDE_CONFIG_DIR` names. The desktop app and the editor
//! extensions read the same files, so the folder alone counts.
//!
//! # What is done
//!
//! Section 9 has `register` ask `claude mcp get handoff` first. That command
//! connects to the server it shows, which starts `handoff mcp`, or whatever
//! an older entry names, in the middle of `init`. An adapter never starts
//! the server. So this one looks at the file, which the documentation names
//! and whose format it gives: it reads the member `mcpServers.handoff` of
//! `~/.claude.json` and changes nothing there itself.
//!
//! - **`register`.** An entry that starts the launch command is left alone,
//!   and nothing is run. An entry named `handoff` that starts something else
//!   is removed with `claude mcp remove handoff --scope user`. Then the
//!   entry is added with `claude mcp add --scope user --transport stdio
//!   handoff -- <cmd>`.
//! - **`HANDOFF_HOME`.** When the handoff folder is not the default one, the
//!   variable goes before the transport, as `--env HANDOFF_HOME=<folder>`:
//!   "`--env` accepts multiple `KEY=value` pairs. If the server name comes
//!   directly after `--env`, the CLI reads the name as another pair and
//!   rejects it, so place at least one other option, such as `--transport
//!   stdio`, between `--env` and the server name."
//! - **`unregister`.** `claude mcp remove handoff --scope user`, when the
//!   file holds such an entry. Nothing is run when it does not. Where the
//!   record keeps a server of the person's own that `register` replaced,
//!   `claude mcp add-json handoff <json> --scope user` then puts it back:
//!   see "Putting the person's own server back" below.
//! - **`verify`.** The file only. No command is run.
//!
//! An entry starts the launch command when its `command`, its `args` and
//! its `env` are those of the launch, and its `type` is `stdio` or missing.
//! The documentation does not say whether `claude mcp add` writes an empty
//! `env`, so a missing `env` and an empty one are the same here. Other
//! members, which a person may add (`alwaysLoad` is one), do not count.
//!
//! When the file cannot be read as JSON, or `claude` is not on the `PATH`,
//! nothing is run and the person gets the command to run.
//!
//! When `claude` fails, the answer is an error with its own words. An old
//! entry that was removed before the add failed stays removed: it started
//! something else. After every add the file is read once more. An add that
//! reported success and left no entry that starts the launch command is an
//! error too, so that `init` never says "registered" for nothing. Either
//! way the record keeps Claude Code only when an entry named `handoff` is
//! there, which `claude` may have saved though it said it failed. It also
//! keeps it when the file can no longer be read, and so cannot say.
//!
//! A `CLAUDE_CONFIG_DIR` that is not an absolute path is not followed. It
//! names a folder that depends on where a command happens to run, and the
//! documentation does not say how Claude Code reads one. Nothing is read or
//! run then, the folder does not count for detecting, and the person gets
//! the command to run ([`Change::Manual`]). The hooks do the same, so that
//! `init` never writes settings under the directory it runs in.
//!
//! Claude Code writes the file, so in the plain case there is no backup of
//! ours beside it: Claude Code keeps "Earlier versions of `~/.claude.json`,
//! copied when Claude Code rewrites the file" in `~/.claude/backups/`. What
//! is left after `unregister` is what `claude mcp remove` leaves.
//!
//! Section 9 keeps the tool's own `mcp add` "when it leaves the rest of the
//! tool's file as it was". Claude Code 2.1.314 (`claude --version`) was run
//! on 27 November 2026 with `CLAUDE_CONFIG_DIR` set to a scratch folder:
//! on a `.claude.json` that `claude` had written itself, `claude mcp add
//! --scope user ... handoff` added the entry and changed no other byte, and
//! `claude mcp remove handoff --scope user` gave the file back byte for
//! byte. A file laid out by hand comes back in Claude Code's own layout,
//! but so it does after any `claude` command that starts the program, even
//! one that fails, such as removing a server that is not there: the file is
//! Claude Code's state, which it writes again whenever it runs.
//!
//! The record notes, for Claude Code, the file `claude` added the entry to
//! (`file`), the entry as `claude` saved it (`value`, one line of JSON),
//! and the person's own server that it took the place of (`replaced`).
//! An entry is `init`'s when the note names this file and the entry still
//! holds what was saved ([`still_inits`]). Anything else named `handoff`
//! is the person's: an entry `init` did not add, and one it added that the
//! person has since made start something else. Section 9: it "is replaced.
//! `init` says so and names the backup that holds it." So before `claude
//! mcp remove` takes it out, the file is copied to
//! `.claude.json.handoff-backup` beside it ([`Env::keep`]), and the answer
//! is [`Change::ReplacedAfterBackup`]. Where an older backup is in the way,
//! which is never replaced, nothing is run and the person gets the command.
//! `unregister` deletes that backup when the file is again what it holds
//! ([`Env::done_with`]).
//!
//! # Putting the person's own server back
//!
//! Section 9: "The record keeps what was replaced, and `init --remove` puts
//! it back in the place of what `init` wrote: the same bytes in a file
//! `init` edits, and for Claude Code the same member with `claude mcp
//! add-json`."
//!
//! So the note also keeps the member `register` had `claude` take out
//! (`replaced`, one line of JSON), when it was the person's own. A later
//! `register` that replaces an entry `init` added itself keeps that text as
//! it is, so that registering twice does not lose it. `unregister` then
//! runs `claude mcp remove handoff --scope user` and `claude mcp add-json
//! handoff <json> --scope user` with that line, and reads the file once
//! more. The answer is [`Change::PutBack`] only when the file then holds a
//! member that says the same as the one that was replaced. An entry the
//! person changed since `init` added it is left, as before, and nothing is
//! put back over it.
//!
//! What the documentation says of `add-json`
//! (<https://code.claude.com/docs/en/mcp>, read on 30 November 2026):
//!
//! - "`claude mcp add-json <name> '<json>'`", and "You can use `--scope
//!   user` to add the server to your user configuration instead of the
//!   project-specific one".
//! - "Pass `claude mcp add-json` the object inside `mcpServers`, not the
//!   wrapper."
//! - "The JSON must conform to the MCP server configuration schema".
//! - "Claude Code reads an entry with no `type` as a stdio server, so a
//!   `url` entry without a `type` fails."
//! - "To pipe the JSON in, pass `-` in its place: `cat server.json | claude
//!   mcp add-json <name> -`. Run the command outside a Claude Code session.
//!   Requires Claude Code v2.1.327 or later."
//!
//! It does not say whether `add-json` refuses a name that is there, where
//! in the file the member goes, or what becomes of a member the schema
//! does not have.
//!
//! What Claude Code 2.1.332 (`claude --version`) did on 30 November 2026,
//! run with `CLAUDE_CONFIG_DIR` set to a scratch folder:
//!
//! - `add-json` refused a name that was there at the scope, with `MCP
//!   server handoff already exists in user config` and status 1. So
//!   `init`'s entry is removed first.
//! - It saved the members it knows, in its own order, and left out the
//!   others: `{"command":"/x","args":["a"],"cwd":"/tmp","disabled":true}`
//!   was saved as `{"command":"/x","args":["a"]}`. It added `"args": []` to
//!   a stdio entry without `args`. It wrote no `type` where none was given.
//! - It refused `{"url":"..."}` without a `type`, and a value that is not
//!   an object, each with status 1 and nothing saved.
//! - The member it added became the last of `mcpServers`. So the file comes
//!   back byte for byte only where the person's server was the last one.
//!
//! So a member that Claude Code wrote itself comes back saying the same,
//! and one a person wrote by hand with members Claude Code does not know,
//! or without `args`, does not. This adapter never writes `.claude.json`
//! itself, so it cannot do better than `claude` does. When the member is
//! not back as it was, `unregister` says so in an error, with `claude`'s
//! own words when it refused: the entry `init` added is out by then, and
//! the backup still holds the file with the person's server, because the
//! file is not what the backup holds.
//!
//! The member goes to `claude` as an argument, the documentation's basic
//! syntax, which every `claude` that has `add-json` takes. What the person
//! kept in it, such as a token in its `env`, is in the list of processes
//! for as long as `claude` runs. The form that pipes it in would keep it
//! out of that list, needs v2.1.327, and is not used: [`Env::run`] gives a
//! command no input. An error never shows the member.
//!
//! `unregister` takes out only what `init` added (section 9: "`init
//! --remove` deletes exactly those parts, and a part a person had in place
//! stays"):
//!
//! - An entry `init` added that the person has changed since is left, the
//!   record forgets it, and the answer says so ([`Change::Manual`]).
//! - When the note names another file than the one `CLAUDE_CONFIG_DIR`
//!   names now, `claude mcp remove` would change that other file, so
//!   nothing is run, the record keeps the entry, and the person is told
//!   which file `init` added it to.

#![warn(missing_docs)]

use std::path::{Path, PathBuf};

use super::json_file::{Dialect, JsonEntry, Lookup, line_of, value_of_line};
use super::{
    Adapter, AdapterError, Change, Detection, Env, Json, Launch, Manual, Note, SERVER_NAME,
    Verification, started_by, still_inits,
};
use crate::cli::plain;

/// The tool's name in section 9's table.
const NAME: &str = "Claude Code";

/// Claude Code's command.
const COMMAND: &str = "claude";

/// Claude Code's folder in the home directory.
const FOLDER: &str = ".claude";

/// The variable that names another folder for it.
const CONFIG_DIR_VARIABLE: &str = "CLAUDE_CONFIG_DIR";

/// The file Claude Code writes for itself, with the servers of the user
/// scope in it.
const FILE: &str = ".claude.json";

/// Where the entry is in that file.
const PATH: [&str; 2] = ["mcpServers", SERVER_NAME];

/// `claude mcp remove handoff --scope user`.
const REMOVE: [&str; 5] = ["mcp", "remove", SERVER_NAME, "--scope", "user"];

/// The most names of variables that are shown of an entry.
const SHOWN_VARIABLES: usize = 5;

/// The name, in this adapter's note in the record, of the file `claude`
/// added the entry to.
const NOTE_FILE: &str = "file";

/// The name, in the note, of the entry `claude` saved, as one line of JSON.
const NOTE_VALUE: &str = "value";

/// The name, in the note, of a server of the person's own that `register`
/// had `claude` take out, as one line of JSON (section 9: "The record keeps
/// what was replaced").
const NOTE_REPLACED: &str = "replaced";

/// What stands for that server where a command is shown: the server itself
/// may hold a token, and is never shown.
const REPLACED_SHOWN: &str = "<the server that was there>";

/// What is said when Claude Code's folder cannot be told.
pub(super) const NO_CONFIG_DIR: &str = "CLAUDE_CONFIG_DIR is not an absolute path, so the folder \
Claude Code keeps its files in cannot be told from here";

/// What stands for the file of the servers when its folder cannot be told.
const SOME_USER_CONFIG: &str = "Claude Code's user configuration";

/// The adapter for Claude Code.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClaudeCode;

/// True when the folder Claude Code keeps its files in can be told:
/// `CLAUDE_CONFIG_DIR` is not set, or names an absolute path. A relative
/// one would be looked for under the directory this command runs in, and
/// nothing of a tool is ever read or written there.
pub(super) fn config_dir_is_known(env: &Env) -> bool {
    env.var(CONFIG_DIR_VARIABLE)
        .is_none_or(|folder| Path::new(&folder).is_absolute())
}

/// The folder Claude Code keeps its settings in: the one `CLAUDE_CONFIG_DIR`
/// names, and `~/.claude` otherwise. A caller that reads or writes there
/// asks [`config_dir_is_known`] first.
pub(super) fn config_dir(env: &Env) -> PathBuf {
    match env.var(CONFIG_DIR_VARIABLE) {
        Some(folder) => PathBuf::from(folder),
        None => env.home().join(FOLDER),
    }
}

/// The file with the servers of the user scope: `.claude.json` in the
/// folder `CLAUDE_CONFIG_DIR` names, and `~/.claude.json` otherwise.
fn user_config(env: &Env) -> PathBuf {
    match env.var(CONFIG_DIR_VARIABLE) {
        Some(folder) => PathBuf::from(folder).join(FILE),
        None => env.home().join(FILE),
    }
}

impl ClaudeCode {
    /// The entry `mcpServers.handoff` of the user scope. It is only read:
    /// Claude Code writes it.
    fn entry(env: &Env) -> JsonEntry<'static> {
        JsonEntry {
            tool: NAME,
            file: user_config(env),
            path: &PATH,
            dialect: Dialect::Json,
        }
    }

    /// The arguments of `claude mcp add` for `launch`.
    fn add(launch: &Launch) -> Vec<String> {
        let mut args: Vec<String> = ["mcp", "add", "--scope", "user"].map(str::to_owned).into();
        for (name, value) in &launch.env {
            args.push("--env".to_owned());
            args.push(format!("{name}={value}"));
        }
        // The transport stands between the variables and the name: see the
        // module's documentation.
        args.extend(["--transport", "stdio", SERVER_NAME, "--"].map(str::to_owned));
        args.extend(launch.words().into_iter().map(str::to_owned));
        args
    }

    /// Runs `claude` with these arguments. A failure it reports is an error
    /// with its own words.
    fn run(env: &Env, args: &[&str]) -> Result<(), AdapterError> {
        let output = env.run(COMMAND, args)?;
        if output.succeeded() {
            Ok(())
        } else {
            Err(AdapterError::failed(COMMAND, args, &output))
        }
    }

    /// The error for a `claude` that reported no failure and did not do
    /// what it was run for.
    fn not_done(args: &[&str], found: &str) -> AdapterError {
        let mut command = COMMAND.to_owned();
        for arg in args {
            command.push(' ');
            command.push_str(arg);
        }
        AdapterError::Failed {
            command,
            status: Some(0),
            message: format!("it reported no failure, and {found}"),
        }
    }

    /// Puts a server of the person's own back after `claude mcp remove`
    /// took out the entry `init` added: `claude mcp add-json handoff <json>
    /// --scope user`, with `line`, the server as the record keeps it.
    ///
    /// A success is not believed: the file is read once more, and the
    /// server is back only when the member there says the same as
    /// `original`. Anything else is an error, which says that the entry
    /// `init` added is out and names the backup that still holds the file
    /// with the person's server. The error shows nothing of the server.
    fn put_back(env: &Env, file: &Path, line: &str, original: &Json) -> Result<(), AdapterError> {
        let args = ["mcp", "add-json", SERVER_NAME, line, "--scope", "user"];
        // The arguments hold the server, so what is shown of them does not.
        let shown = [
            "mcp",
            "add-json",
            SERVER_NAME,
            REPLACED_SHOWN,
            "--scope",
            "user",
        ];
        let output = env.run(COMMAND, &args)?;
        let backup = super::env::backup_of(file);
        let left = if env.is_file(&backup) {
            format!(
                "The server `handoff init` added is out, and {} holds the file with the server \
                 that was there before it",
                backup.display()
            )
        } else {
            "The server `handoff init` added is out".to_owned()
        };
        if !output.succeeded() {
            return Err(match AdapterError::failed(COMMAND, &shown, &output) {
                AdapterError::Failed {
                    command,
                    status,
                    message,
                } => AdapterError::Failed {
                    command,
                    status,
                    message: format!("{message}. {left}"),
                },
                other => other,
            });
        }
        let file = file.display();
        let found = match Self::entry(env).lookup(env)? {
            Lookup::Entry(found) if found.same_as(original) => return Ok(()),
            Lookup::Entry(_) => format!(
                "the server named {SERVER_NAME} in {file} is not as it was before `handoff init`: \
                 Claude Code saved it with other members than it had"
            ),
            Lookup::NoFile => format!("{file} is not there"),
            Lookup::NoEntry => format!("{file} has no server named {SERVER_NAME}"),
            Lookup::Unreadable(reason) => format!("{file} cannot be read: {reason}"),
        };
        Err(Self::not_done(&shown, &format!("{found}. {left}")))
    }

    /// What the person does when this adapter cannot: run a command.
    fn by_command(env: &Env, reason: String, args: &[&str]) -> Change {
        let command = Launch {
            command: COMMAND.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            env: Vec::new(),
        };
        let place = if config_dir_is_known(env) {
            user_config(env).display().to_string()
        } else {
            SOME_USER_CONFIG.to_owned()
        };
        Change::Manual(Manual {
            place,
            reason,
            entry: command.command_line(),
        })
    }

    /// The reason when `claude` is not there to be run.
    fn no_command() -> String {
        format!("the command `{COMMAND}` is not on the PATH")
    }

    /// The reason when the file does not say whether the entry is there.
    fn unreadable(env: &Env, reason: &str) -> String {
        format!("{} cannot be read: {reason}", user_config(env).display())
    }
}

/// The note of an entry `claude` saved in `file`: the file, the entry as it
/// is there when it is known, and the person's own server that it took the
/// place of, as one line of JSON, when there was one.
fn note_of(file: &Path, saved: Option<&Json>, replaced: Option<&str>) -> Note {
    let mut note = Note::new();
    note.set(NOTE_FILE, file.to_string_lossy());
    if let Some(saved) = saved {
        note.set(NOTE_VALUE, line_of(saved));
    }
    if let Some(replaced) = replaced {
        note.set(NOTE_REPLACED, replaced);
    }
    note
}

/// The person's own server that the record's note says `register` replaced
/// in `file`: the line of JSON as it is kept, and its value. `None` when it
/// replaced none there, or the note does not hold one value.
fn replaced_in(note: Option<&Note>, file: &Path) -> Option<(String, Json)> {
    let note = note.filter(|note| note.get(NOTE_FILE) == Some(&*file.to_string_lossy()))?;
    let line = note.get(NOTE_REPLACED)?;
    Some((line.to_owned(), value_of_line(line)?))
}

/// True when the record's note says that `init` added `found`, the entry
/// in `file` now: the note names this file, and the entry still holds what
/// `claude` saved then ([`still_inits`]). An entry the person has changed
/// since is theirs (section 9: "a part a person had in place stays").
fn added_by_init(note: Option<&Note>, file: &Path, found: &Json) -> bool {
    note.is_some_and(|note| {
        note.get(NOTE_FILE) == Some(&*file.to_string_lossy())
            && note
                .get(NOTE_VALUE)
                .and_then(value_of_line)
                .is_some_and(|saved| still_inits(found, &saved))
    })
}

/// The file the record's note says `claude` added the entry to, when it is
/// another than `file`: `CLAUDE_CONFIG_DIR` named another folder then.
fn written_elsewhere(note: Option<&Note>, file: &Path) -> Option<PathBuf> {
    note.and_then(|note| note.get(NOTE_FILE))
        .map(PathBuf::from)
        .filter(|written| written != file)
}

/// Why a server of the person's own under the name `handoff` is not
/// replaced: nothing would hold it.
fn not_kept(file: &Path) -> String {
    format!(
        "a server named {SERVER_NAME} is in {} that `handoff init` did not add, and no backup can \
         hold it: {} is from an earlier change, and a backup is never replaced. Move that backup \
         away and run `handoff init` again, or run this command after `claude mcp remove \
         {SERVER_NAME} --scope user`",
        file.display(),
        super::env::backup_of(file).display()
    )
}

/// True when `entry` starts `launch`: see the module's documentation.
fn starts(entry: &Json, launch: &Launch) -> bool {
    let stdio = match entry.get("type") {
        Some(kind) => kind.as_str() == Some("stdio"),
        None => true,
    };
    stdio && super::starts(entry, launch)
}

/// What an entry starts, for `handoff doctor`: its command and arguments,
/// and the names of the variables it sets. Their values are not shown: a
/// person may have put anything there.
fn described(entry: &Json) -> String {
    let mut line = started_by(entry);
    if let Some(Json::Object(variables)) = entry.get("env")
        && !variables.is_empty()
    {
        let names: Vec<String> = variables
            .iter()
            .take(SHOWN_VARIABLES)
            .map(|(name, _)| plain(name))
            .collect();
        line.push_str(&format!(", with {} set", names.join(" and ")));
    }
    line
}

impl Adapter for ClaudeCode {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        if let Some(command) = env.find_command(COMMAND) {
            return Detection::Command(command);
        }
        let folder = config_dir(env);
        if config_dir_is_known(env) && env.is_dir(&folder) {
            Detection::Folder(folder)
        } else {
            Detection::Absent
        }
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        let add = Self::add(launch);
        let add: Vec<&str> = add.iter().map(String::as_str).collect();
        if !config_dir_is_known(env) {
            return Ok(Self::by_command(env, NO_CONFIG_DIR.to_owned(), &add));
        }
        let found = match Self::entry(env).lookup(env)? {
            Lookup::Entry(found) if starts(&found, launch) => return Ok(Change::AlreadyRight),
            Lookup::Entry(found) => Some(found),
            Lookup::NoFile | Lookup::NoEntry => None,
            Lookup::Unreadable(reason) => {
                return Ok(Self::by_command(env, Self::unreadable(env, &reason), &add));
            }
        };
        if env.find_command(COMMAND).is_none() {
            return Ok(Self::by_command(env, Self::no_command(), &add));
        }
        let recorded = env.record().get(NAME)?;
        let file = user_config(env);
        let replaces = found.is_some();
        // Section 9: an entry named `handoff` that `init` did not write "is
        // replaced. `init` says so and names the backup that holds it."
        // `claude` is about to take it out of the file, so the backup has
        // to hold it first. By the record, `init` wrote the entry when the
        // record says it added it to this file and the entry still holds
        // what `claude` saved then: one the person changed since is theirs.
        //
        // Section 9 goes on: "The record keeps what was replaced". The
        // person's own entry is kept as one line of JSON. An entry `init`
        // added itself is not: the record goes on keeping what the first of
        // `init`'s took the place of, so that a second `init` does not lose
        // it.
        let mut backups = Vec::new();
        let mut replaced = None;
        if let Some(found) = &found {
            if added_by_init(recorded.as_ref(), &file, found) {
                replaced = replaced_in(recorded.as_ref(), &file).map(|(line, _)| line);
            } else {
                match env.keep(&file)? {
                    Some(backup) => backups.push(backup),
                    None => return Ok(Self::by_command(env, not_kept(&file), &add)),
                }
                replaced = Some(line_of(found));
            }
        }
        if replaces && let Err(error) = Self::run(env, &REMOVE) {
            // `add` refuses a name that is there. When this fails, nothing
            // was changed, and the record and the files are made what they
            // were: a backup that holds what the file still holds goes.
            if !backups.is_empty() {
                let _ = env.done_with(&file);
            }
            return Err(error);
        }
        // The record first: what is added is then always known. What
        // `claude` saved is noted once it is there.
        env.record()
            .put(NAME, &note_of(&file, None, replaced.as_deref()))?;
        // A success is not believed, and neither is a failure: older
        // versions of `claude` reported the one for the other. What the
        // file holds afterwards is what counts.
        let ran = Self::run(env, &add);
        let now = Self::entry(env).lookup(env);
        match &now {
            // The record keeps the tool only when an entry is there now.
            // Where that cannot be found out, it stays. What went wrong is
            // the error, whatever becomes of the record.
            Ok(Lookup::NoFile | Lookup::NoEntry) => {
                let _ = env.record().forget(NAME);
            }
            Ok(Lookup::Entry(saved)) => {
                let _ = env
                    .record()
                    .put(NAME, &note_of(&file, Some(saved), replaced.as_deref()));
            }
            Ok(Lookup::Unreadable(_)) | Err(_) => {}
        }
        ran?;
        let file = file.display();
        let missing = match now? {
            Lookup::Entry(found) if starts(&found, launch) => None,
            Lookup::Entry(found) => Some(format!(
                "the server named {SERVER_NAME} in {file} is not the one it was asked to add: it \
                 starts {}",
                described(&found)
            )),
            Lookup::NoFile => Some(format!("{file} is not there")),
            Lookup::NoEntry => Some(format!("{file} has no server named {SERVER_NAME}")),
            Lookup::Unreadable(reason) => Some(format!("{file} cannot be read: {reason}")),
        };
        if let Some(missing) = missing {
            return Err(Self::not_done(&add, &missing));
        }
        Ok(if !backups.is_empty() {
            Change::ReplacedAfterBackup(backups)
        } else if replaces {
            Change::Replaced
        } else {
            Change::Added
        })
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        if !config_dir_is_known(env) {
            return Ok(Self::by_command(env, NO_CONFIG_DIR.to_owned(), &REMOVE));
        }
        let note = env.record().get(NAME)?;
        let file = user_config(env);
        // Section 9: "`init --remove` deletes exactly those parts". The
        // entry `init` added is in another file than the one `claude` would
        // take it out of now, so nothing is run, and the record keeps it.
        if let Some(written) = written_elsewhere(note.as_ref(), &file) {
            return Ok(Self::by_command(
                env,
                format!(
                    "`handoff init` added the server to {}, and CLAUDE_CONFIG_DIR names another \
                     folder now, whose file `claude` would change instead. Run `handoff init \
                     --remove` again with CLAUDE_CONFIG_DIR as it was then, or run this where \
                     Claude Code uses that file",
                    written.display()
                ),
                &REMOVE,
            ));
        }
        let change = match Self::entry(env).lookup(env)? {
            // Section 9: "a part a person had in place stays". An entry
            // `init` added that the person has changed since is theirs: it
            // stays, and the record no longer says it is `init`'s. A note
            // that names no file says nothing either way.
            Lookup::Entry(found)
                if note
                    .as_ref()
                    .is_some_and(|note| note.get(NOTE_FILE).is_some())
                    && !added_by_init(note.as_ref(), &file, &found) =>
            {
                if env.record().touched(&file)?.is_some() {
                    env.done_with(&file)?;
                }
                env.record().forget(NAME)?;
                return Ok(Change::Manual(Manual {
                    place: file.display().to_string(),
                    reason: format!(
                        "the server named {SERVER_NAME} was changed since `handoff init` added \
                         it, so it is left as it is: remove it yourself if it is not yours"
                    ),
                    entry: Launch {
                        command: COMMAND.to_owned(),
                        args: REMOVE.iter().map(|arg| (*arg).to_owned()).collect(),
                        env: Vec::new(),
                    }
                    .command_line(),
                }));
            }
            Lookup::Entry(_) => {
                if env.find_command(COMMAND).is_none() {
                    return Ok(Self::by_command(env, Self::no_command(), &REMOVE));
                }
                Self::run(env, &REMOVE)?;
                // Section 9: the person's own server that `register`
                // replaced is put back "with `claude mcp add-json`".
                let put_back = replaced_in(note.as_ref(), &file)
                    .map(|(line, original)| Self::put_back(env, &file, &line, &original));
                // A backup that `register` wrote before `claude` replaced
                // the person's own entry goes when the file is again what
                // it holds.
                if env.record().touched(&file)?.is_some() {
                    env.done_with(&file)?;
                }
                match put_back {
                    Some(Ok(())) => Change::PutBack,
                    Some(Err(error)) => {
                        // The entry `init` added is out, so the record no
                        // longer names it. What went wrong is the error,
                        // whatever becomes of the record.
                        let _ = env.record().forget(NAME);
                        return Err(error);
                    }
                    None => Change::Removed,
                }
            }
            Lookup::NoFile | Lookup::NoEntry => Change::NothingToRemove,
            Lookup::Unreadable(reason) => {
                return Ok(Self::by_command(
                    env,
                    Self::unreadable(env, &reason),
                    &REMOVE,
                ));
            }
        };
        env.record().forget(NAME)?;
        Ok(change)
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        if !config_dir_is_known(env) {
            return Verification::Unknown(NO_CONFIG_DIR.to_owned());
        }
        let entry = Self::entry(env);
        let file = entry.file.display();
        match entry.lookup(env) {
            Err(error) => Verification::Unknown(error.to_string()),
            Ok(Lookup::NoFile) => Verification::NotRegistered(format!("{file} is not there")),
            Ok(Lookup::Unreadable(reason)) => {
                Verification::Unknown(format!("{file} cannot be read: {reason}"))
            }
            Ok(Lookup::NoEntry) => Verification::NotRegistered(format!(
                "{file} has no server named {SERVER_NAME} under mcpServers"
            )),
            Ok(Lookup::Entry(found)) if starts(&found, launch) => {
                Verification::Registered(format!("{file} starts {}", launch.command_line()))
            }
            Ok(Lookup::Entry(found)) => Verification::Different(format!(
                "the server named {SERVER_NAME} in {file} is not the one `handoff init` \
                 registers: it starts {}",
                described(&found)
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(env: &[(&str, &str)]) -> Launch {
        Launch {
            command: "/Users/me/.handoff/bin/handoff".to_owned(),
            args: vec!["mcp".to_owned()],
            env: env
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        }
    }

    fn entry(text: &str) -> Json {
        crate::adapters::json_file::get(&format!("{{\"e\": {text}}}"), &["e"], Dialect::Json)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn the_arguments_of_add_are_those_of_section_9_with_the_folder_before_the_transport() {
        assert_eq!(
            ClaudeCode::add(&launch(&[])),
            [
                "mcp",
                "add",
                "--scope",
                "user",
                "--transport",
                "stdio",
                "handoff",
                "--",
                "/Users/me/.handoff/bin/handoff",
                "mcp"
            ]
        );
        assert_eq!(
            ClaudeCode::add(&launch(&[("HANDOFF_HOME", "/srv/hand off")])),
            [
                "mcp",
                "add",
                "--scope",
                "user",
                "--env",
                "HANDOFF_HOME=/srv/hand off",
                "--transport",
                "stdio",
                "handoff",
                "--",
                "/Users/me/.handoff/bin/handoff",
                "mcp"
            ]
        );
    }

    #[test]
    fn an_entry_starts_the_launch_when_its_command_arguments_and_variables_are_the_launchs() {
        let plain = launch(&[]);
        for right in [
            r#"{"type": "stdio", "command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"]}"#,
            // Claude Code may write an empty `env`, and a person may leave
            // the type out or add a member of their own.
            r#"{"type": "stdio", "command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "env": {}}"#,
            r#"{"args": ["mcp"], "command": "/Users/me/.handoff/bin/handoff"}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "alwaysLoad": true}"#,
        ] {
            assert!(starts(&entry(right), &plain), "{right}");
        }
        for wrong in [
            r#"{"type": "stdio", "command": "/old/handoff", "args": ["mcp"]}"#,
            r#"{"type": "stdio", "command": "/Users/me/.handoff/bin/handoff", "args": []}"#,
            r#"{"type": "stdio", "command": "/Users/me/.handoff/bin/handoff"}"#,
            r#"{"type": "stdio", "command": "/Users/me/.handoff/bin/handoff", "args": ["mcp", "-v"]}"#,
            r#"{"type": "stdio", "command": "/Users/me/.handoff/bin/handoff", "args": "mcp"}"#,
            r#"{"type": "http", "command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"]}"#,
            r#"{"type": 1, "command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"]}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "env": {"HANDOFF_HOME": "/srv"}}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "env": []}"#,
            r#"{"type": "http", "url": "https://example.com/mcp"}"#,
            r#""/Users/me/.handoff/bin/handoff mcp""#,
            "null",
        ] {
            assert!(!starts(&entry(wrong), &plain), "{wrong}");
        }

        let moved = launch(&[("HANDOFF_HOME", "/srv")]);
        assert!(starts(
            &entry(
                r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "env": {"HANDOFF_HOME": "/srv"}}"#
            ),
            &moved
        ));
        for wrong in [
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"]}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "env": {}}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "env": {"HANDOFF_HOME": "/other"}}"#,
            r#"{"command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"], "env": {"HANDOFF_HOME": "/srv", "MORE": "1"}}"#,
        ] {
            assert!(!starts(&entry(wrong), &moved), "{wrong}");
        }
    }

    #[test]
    fn what_an_entry_starts_is_shown_without_the_values_of_its_variables() {
        assert_eq!(
            described(&entry(
                r#"{"command": "/old/handoff", "args": ["mcp"], "env": {}}"#
            )),
            "/old/handoff mcp"
        );
        assert_eq!(
            described(&entry(
                r#"{"command": "/old/handoff", "args": ["mcp"], "env": {"HANDOFF_HOME": "/srv", "TOKEN\u001b[2J": "secret"}}"#
            )),
            "/old/handoff mcp, with HANDOFF_HOME and TOKEN [2J set"
        );
        assert_eq!(
            described(&entry(r#"{"type": "http", "url": "https://x"}"#)),
            "nothing this program can read"
        );
    }
}
