//! Gemini CLI (section 9, Agent tool adapters: the table's fourth row).
//!
//! # What Gemini CLI's documentation says
//!
//! Read on 26 November 2026:
//! <https://www.geminicli.com/docs/tools/mcp-server> ("Last updated: Oct 6,
//! 2026"), <https://www.geminicli.com/docs/reference/configuration> ("Last
//! updated: Oct 15, 2026") and
//! <https://www.geminicli.com/docs/get-started/installation>.
//!
//! - **Gemini CLI is still there, for fewer people.** The first page starts
//!   with "Unpaid tier and Google One users: Gemini CLI was replaced by
//!   Antigravity CLI on June 18th, 2026." Everything below is described for
//!   those who still have it.
//! - **The commands.** `gemini mcp add [options] <name> <commandOrUrl>
//!   [args...]` and `gemini mcp remove <name>`, each with "`-s, --scope`:
//!   Configuration scope (user or project). \[default: "project"\]". The
//!   user's file is `~/.gemini/settings.json`.
//! - **Listing.** `gemini mcp list` "displays each server's name,
//!   configuration details, and connection status": it connects to every
//!   server, which would start `handoff mcp`.
//! - **The entry.** A member of `mcpServers`, named after the server, with
//!   "`command` (string): Path to the executable for Stdio transport",
//!   "`args` (string\[\]): Command-line arguments for Stdio transport" and
//!   "`env` (object): Environment variables for the server process."
//! - **The folder.** `GEMINI_CLI_HOME` "Specifies the root directory for
//!   Gemini CLI's user-level configuration and storage." and "By default,
//!   this is the user's system home directory. The CLI will create a
//!   `.gemini` folder inside this directory."
//! - **Variables in the file.** "String values within your `settings.json`
//!   and `gemini-extension.json` files can reference environment variables
//!   using `$VAR_NAME`, `${VAR_NAME}`, or `${VAR_NAME:-DEFAULT_VALUE}`
//!   syntax. These variables will be automatically resolved when the
//!   settings are loaded." For the `env` of a server the first page adds
//!   "`%VAR_NAME%` (Windows only)".
//!
//! What the pages do not say was looked up in the source of Gemini CLI
//! (`packages/cli/src/commands/mcp/add.ts` and `remove.ts`,
//! `packages/cli/src/config/settings.ts` and
//! `packages/cli/src/utils/commentJson.ts`, at commit `60f8082` of 25
//! November 2026), read and never run: the file is read with its comments
//! taken out, and `gemini mcp add` and `remove` write the whole settings
//! file again in Gemini CLI's own layout, two spaces of indentation and no
//! final line feed. A file a person laid out by hand would come back in
//! that layout. So `init` runs no command of Gemini CLI (section 9: "Codex,
//! Grok Build and Gemini CLI. Each has an `mcp add` command, and `init`
//! does not use it"), and edits the file as it does Cursor's.
//!
//! # Detecting Gemini CLI, and not Antigravity
//!
//! Gemini CLI is found by its command on the `PATH`: "we recommend running
//! Gemini CLI with the `gemini` command". It is not found by its folder.
//! `~/.gemini` is also the folder of Antigravity, which is another tool
//! with another file (`~/.gemini/config/mcp_config.json`) and an adapter of
//! its own, and what Gemini CLI kept there stays when a person moves on to
//! Antigravity. Without the command nothing could be registered either.
//!
//! # What is changed
//!
//! The member `mcpServers.handoff` of `settings.json` in the folder
//! `.gemini` of the home directory, or of the directory `GEMINI_CLI_HOME`
//! names, through [`JsonEntry`]: backed up, every other byte and comment
//! kept, written atomically, and taken out again part by part. The file is
//! read as JSON with comments, as Gemini CLI reads it. The entry is
//! `{"command": <path>, "args": ["mcp"]}`, with `"env": {"HANDOFF_HOME":
//! <folder>}` for a handoff folder that is not the default one. `verify`
//! reads the file and runs nothing.
//!
//! An entry is right when it starts the launch command: its `command`,
//! `args` and `env`. What else a person set for the server (`timeout`,
//! `trust`, `description`, the lists of tools) says nothing about what is
//! started and is left alone. An entry with `url` or `httpUrl` is not
//! right. The page asks for one of `command`, `url` and `httpUrl`, and in
//! the source (`packages/core/src/tools/mcp-client.ts`) Gemini CLI connects
//! to a URL in place of starting the command.
//!
//! A file that cannot be parsed is left untouched, and the person gets the
//! entry to paste. The same is done for a launch that Gemini CLI would not
//! keep as it is: a `$` anywhere in it, or a `%` in a variable's value on
//! Windows, which Gemini CLI takes for a variable (section 9).
//!
//! A `GEMINI_CLI_HOME` that is not an absolute path is not followed. It
//! names a folder that depends on where a command happens to run, and the
//! documentation does not say how Gemini CLI reads one. Nothing is read or
//! written then, and the person gets the entry to paste
//! ([`Change::Manual`]).
//!
//! Antigravity's files are never read or written.

#![warn(missing_docs)]

use std::path::{Path, PathBuf};

use super::json_file::{self, Dialect, JsonEntry, Lookup};
use super::{
    Adapter, AdapterError, Change, Detection, Env, Json, Launch, Manual, SERVER_NAME, Verification,
    started_by,
};

/// The tool's name in section 9's table.
const NAME: &str = "Gemini CLI";

/// The command of Gemini CLI. It is looked for, never run.
const COMMAND: &str = "gemini";

/// The variable that names another directory than the home directory for
/// Gemini CLI's folder.
const ROOT_VARIABLE: &str = "GEMINI_CLI_HOME";

/// Gemini CLI's folder, which it shares with Antigravity.
const FOLDER: &str = ".gemini";

/// The file in it that holds the settings of the user, the servers among
/// them.
const FILE: &str = "settings.json";

/// Where the entry is in that file.
const PATH: [&str; 2] = ["mcpServers", SERVER_NAME];

/// The grammar the file is read with. Gemini CLI reads over comments, and
/// its documentation does not say so.
const DIALECT: Dialect = Dialect::Jsonc;

/// What is said when Gemini CLI's folder cannot be told.
const NO_ROOT: &str = "GEMINI_CLI_HOME is not an absolute path, so the folder Gemini CLI keeps \
its settings in cannot be told from here";

/// What stands for the settings file when its folder cannot be told.
const SOME_SETTINGS: &str = "settings.json in Gemini CLI's folder";

/// The adapter for Gemini CLI.
#[derive(Clone, Copy, Debug, Default)]
pub struct GeminiCli;

impl GeminiCli {
    /// The settings file of the user: `.gemini/settings.json` in the home
    /// directory, or in the directory `GEMINI_CLI_HOME` names, which Gemini
    /// CLI reads too.
    ///
    /// `None` when the variable is set to something that is not an absolute
    /// path: such a folder would be looked for under the directory this
    /// command runs in, and nothing of a tool is read or written there.
    fn file(env: &Env) -> Option<PathBuf> {
        let root = match env.var(ROOT_VARIABLE) {
            Some(named) => PathBuf::from(named),
            None => env.home().to_path_buf(),
        };
        root.is_absolute().then(|| root.join(FOLDER).join(FILE))
    }

    /// The entry `mcpServers.handoff` of that file.
    fn entry(file: PathBuf) -> JsonEntry<'static> {
        JsonEntry {
            tool: NAME,
            file,
            path: &PATH,
            dialect: DIALECT,
        }
    }

    /// The answer for a registration the person does by hand: the whole
    /// file with just the entry.
    fn paste(file: &Path, reason: String, launch: &Launch) -> Change {
        Change::Manual(Manual {
            place: file.display().to_string(),
            reason,
            entry: json_file::document(&PATH, &launch.entry()),
        })
    }
}

impl Adapter for GeminiCli {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        env.find_command(COMMAND)
            .map_or(Detection::Absent, Detection::Command)
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        let Some(file) = Self::file(env) else {
            return Ok(Self::paste(
                Path::new(SOME_SETTINGS),
                NO_ROOT.to_owned(),
                launch,
            ));
        };
        let entry = Self::entry(file);
        match entry.lookup(env)? {
            Lookup::Unreadable(reason) => return Ok(Self::paste(&entry.file, reason, launch)),
            // An entry that starts the launch command is right, whatever
            // else the person set for the server. It is not written again.
            Lookup::Entry(found) if difference(&found, launch).is_none() => {
                return Ok(Change::AlreadyRight);
            }
            Lookup::Entry(_) | Lookup::NoFile | Lookup::NoEntry => {}
        }
        if let Some(reason) = not_kept_by_gemini(launch, cfg!(windows)) {
            return Ok(Self::paste(&entry.file, reason, launch));
        }
        entry.register(env, &launch.entry())
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        match Self::file(env) {
            Some(file) => Self::entry(file).unregister_where_written(env),
            None => match Self::entry(PathBuf::new()).written(env)? {
                Some(written) => Self::entry(written.file).unregister(env),
                None => Ok(Change::Manual(Manual {
                    place: SOME_SETTINGS.to_owned(),
                    reason: NO_ROOT.to_owned(),
                    entry: format!("the member {}", PATH.join(" > ")),
                })),
            },
        }
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        let Some(file) = Self::file(env) else {
            return Verification::Unknown(NO_ROOT.to_owned());
        };
        let shown = file.display();
        match Self::entry(file.clone()).lookup(env) {
            Err(error) => Verification::Unknown(error.to_string()),
            Ok(Lookup::NoFile) => Verification::NotRegistered(format!("{shown} is not there")),
            Ok(Lookup::Unreadable(reason)) => {
                Verification::Unknown(format!("{shown} cannot be read: {reason}"))
            }
            Ok(Lookup::NoEntry) => {
                Verification::NotRegistered(format!("{shown} has no server named {SERVER_NAME}"))
            }
            Ok(Lookup::Entry(entry)) => match difference(&entry, launch) {
                None => {
                    Verification::Registered(format!("{shown} starts {}", launch.command_line()))
                }
                Some(why) => Verification::Different(other_entry(&file, &why)),
            },
        }
    }
}

/// Why Gemini CLI would not keep `launch` as it is, when it would not.
/// `windows` says whether Gemini CLI runs on Windows.
fn not_kept_by_gemini(launch: &Launch, windows: bool) -> Option<String> {
    let values = launch.env.iter().map(|(_, value)| value.as_str());
    if launch
        .words()
        .into_iter()
        .chain(values)
        .any(|text| text.contains('$'))
    {
        return Some(
            "Gemini CLI replaces `$NAME` in its settings with an environment variable, and the \
             path of the handoff folder holds a `$`: Gemini CLI would change the entry when it \
             reads it, so use a handoff folder without one"
                .to_owned(),
        );
    }
    for (name, value) in &launch.env {
        if windows && value.contains('%') {
            return Some(format!(
                "on Windows Gemini CLI replaces `%NAME%` in a server's variables, and the value \
                 of {name} holds a `%`: Gemini CLI would change the entry when it reads it, so \
                 use a handoff folder without one"
            ));
        }
    }
    None
}

/// How the entry `found` differs from the one that starts `launch`, in
/// words that end a line for `handoff doctor`. `None` when it starts
/// `launch`.
///
/// The entry was written by someone else, so nothing of it is shown as it
/// is, and no value of a variable is shown at all.
fn difference(found: &Json, launch: &Launch) -> Option<String> {
    if found.get("httpUrl").is_some() || found.get("url").is_some() {
        return Some(
            "it names a URL, which Gemini CLI connects to in place of starting a command"
                .to_owned(),
        );
    }
    let command = found.get("command").and_then(Json::as_str);
    let args: Option<Vec<&str>> = match found.get("args") {
        None => Some(Vec::new()),
        Some(args) => args
            .as_array()
            .and_then(|args| args.iter().map(Json::as_str).collect()),
    };
    let wanted: Vec<&str> = launch.args.iter().map(String::as_str).collect();
    if command != Some(launch.command.as_str()) || args != Some(wanted) {
        return Some(format!("it starts {}", started_by(found)));
    }
    let variables = match found.get("env") {
        None => launch.env.is_empty(),
        Some(Json::Object(members)) => {
            members.len() == launch.env.len()
                && launch.env.iter().all(|(name, value)| {
                    members
                        .iter()
                        .any(|(key, found)| key == name && found.as_str() == Some(value.as_str()))
                })
        }
        Some(_) => false,
    };
    if !variables {
        return Some("it starts the same command with other environment variables".to_owned());
    }
    None
}

/// What is said of an entry named `handoff` that does not start the launch
/// command.
fn other_entry(file: &Path, why: &str) -> String {
    format!(
        "the server named {SERVER_NAME} in {} is not the one `handoff init` writes: {why}",
        file.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(command: &str, home: Option<&str>) -> Launch {
        Launch {
            command: command.to_owned(),
            args: vec!["mcp".to_owned()],
            env: home
                .map(|home| ("HANDOFF_HOME".to_owned(), home.to_owned()))
                .into_iter()
                .collect(),
        }
    }

    #[test]
    fn a_plain_launch_is_kept_by_gemini_on_every_system() {
        for windows in [false, true] {
            assert_eq!(
                not_kept_by_gemini(&launch("/Users/me/.handoff/bin/handoff", None), windows),
                None
            );
            assert_eq!(
                not_kept_by_gemini(
                    &launch("/srv/handoff/bin/handoff", Some("/srv/handoff")),
                    windows
                ),
                None
            );
            assert_eq!(
                not_kept_by_gemini(
                    &Launch {
                        command: "npx".to_owned(),
                        args: ["-y", "@handoffmd/cli", "mcp"].map(str::to_owned).to_vec(),
                        env: Vec::new(),
                    },
                    windows
                ),
                None
            );
        }
    }

    #[test]
    fn a_dollar_sign_anywhere_in_the_launch_is_not_kept() {
        for unkept in [
            launch("/Users/a$b/.handoff/bin/handoff", None),
            launch("/srv/handoff/bin/handoff", Some("/srv/${x}")),
            Launch {
                args: vec!["mcp".to_owned(), "$HOME".to_owned()],
                ..launch("/srv/handoff/bin/handoff", None)
            },
        ] {
            for windows in [false, true] {
                let reason = not_kept_by_gemini(&unkept, windows).expect("a reason");
                assert!(reason.contains("`$`"), "{reason}");
                assert!(!reason.contains('\n'), "one line: {reason:?}");
            }
        }
    }

    #[test]
    fn a_percent_sign_in_a_variable_is_not_kept_on_windows_only() {
        let percent = launch(
            "C:\\Users\\me\\100%\\bin\\handoff.exe",
            Some("C:\\Users\\me\\100%"),
        );
        assert_eq!(not_kept_by_gemini(&percent, false), None);
        let reason = not_kept_by_gemini(&percent, true).expect("a reason");
        assert!(
            reason.contains("`%`") && reason.contains("HANDOFF_HOME"),
            "{reason}"
        );
        // The program's own path is not a variable of the server.
        assert_eq!(
            not_kept_by_gemini(&launch("C:\\100%\\handoff.exe", None), true),
            None
        );
    }

    /// The file is edited, and no `gemini mcp add -e NAME=value` is run,
    /// so a `=` in a value is one character like any other.
    #[test]
    fn an_equals_sign_in_a_variable_is_kept() {
        let equals = launch("/srv/a=b/bin/handoff", Some("/srv/a=b"));
        for windows in [false, true] {
            assert_eq!(not_kept_by_gemini(&equals, windows), None);
        }
    }
}
