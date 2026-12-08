//! Codex: the CLI, the IDE extension and the ChatGPT desktop app (section
//! 9, Agent tool adapters: the table's second row).
//!
//! # What Codex's documentation says
//!
//! Read on 26 November 2026: <https://developers.openai.com/codex/mcp>
//! (which now redirects to <https://learn.chatgpt.com/docs/extend/mcp>),
//! the command reference
//! <https://learn.chatgpt.com/docs/developer-commands> and
//! <https://learn.chatgpt.com/docs/config-file/config-advanced>.
//!
//! - **One configuration for all three.** "Codex stores MCP configuration
//!   in `config.toml` alongside other Codex configuration settings. By
//!   default this is `~/.codex/config.toml`", and "The ChatGPT desktop app,
//!   Codex CLI, and IDE extension share this configuration."
//! - **The command that adds a server.** `codex mcp add <server-name> --env
//!   VAR1=VALUE1 --env VAR2=VALUE2 -- <stdio server-command>`. The command
//!   reference: "Register a server using a stdio launcher command or a
//!   streamable HTTP URL. Supports `--env KEY=VALUE` for stdio transports."
//!   `--env` is "repeatable", and the command is the "Executable plus
//!   arguments to launch the MCP server. Provide after `--`."
//! - **The command that removes one.** `codex mcp remove <name>`: "Delete a
//!   stored MCP server definition."
//! - **The entry.** "Configure each MCP server with a
//!   `[mcp_servers.<server-name>]` table in the configuration file", with
//!   "`command` (required): The command that starts the server", "`args`
//!   (optional): Arguments to pass to the server" and "`env` (optional):
//!   Environment variables to set for the server". The page's example
//!   writes the variables as a table of their own,
//!   `[mcp_servers.context7.env]`.
//! - **The folder.** "Codex stores its local state under `CODEX_HOME`
//!   (defaults to `~/.codex`)", and `config.toml` is the first of the
//!   "Common files you may see there".
//!
//! The pages do not say whether `codex mcp add` leaves the rest of the file
//! as it was. Codex's source, as it was on GitHub on that day
//! (<https://github.com/openai/codex/blob/main/codex-rs/core/src/config/edit.rs>,
//! `replace_mcp_servers`), writes the table of every server anew whenever
//! one is added or removed, and the comments in and above those tables are
//! lost. So `init` does not run `codex mcp add` (section 9: "Codex, Grok
//! Build and Gemini CLI. Each has an `mcp add` command, and `init` does not
//! use it"), and edits the file.
//!
//! # Detecting Codex
//!
//! By the `codex` command on the `PATH`, or by Codex's folder: the one
//! `CODEX_HOME` names, and `~/.codex` otherwise. The IDE extension and the
//! desktop app keep that folder too, and can be there without the command.
//! The command is never run, so another program of that name does no harm.
//!
//! A `CODEX_HOME` that is not an absolute path is not followed. It names a
//! folder that depends on where a command happens to run, and the
//! documentation does not say how Codex reads one. Nothing is read or
//! written then, such a folder does not show Codex, and the person gets the
//! table to paste ([`Change::Manual`]).
//!
//! # What is changed
//!
//! Only the table `[mcp_servers.handoff]` of `config.toml` in Codex's
//! folder, through [`TomlEntry`], which keeps every other byte of the file:
//!
//! ```toml
//! [mcp_servers.handoff]
//! command = "<path of the binary>"
//! args = ["mcp"]
//! ```
//!
//! For a handoff folder that is not the default one, the variable follows
//! as a table of its own, as the documentation's example writes it:
//!
//! ```toml
//! [mcp_servers.handoff.env]
//! HANDOFF_HOME = "<folder>"
//! ```
//!
//! No other variable, no key and no hub URL is ever written, and no
//! `enabled = true`: the documentation calls `enabled` "optional". A file
//! that `init` created is deleted again when the entry is taken out and it
//! holds nothing else. `verify` reads the file and runs nothing.

#![warn(missing_docs)]

use std::path::PathBuf;

use super::toml_file::{self, Form, TomlEntry};
use super::{
    Adapter, AdapterError, Change, Detection, Env, Launch, Manual, SERVER_NAME, Verification,
};

/// The tool's name in section 9's table.
const NAME: &str = "Codex CLI, IDE extension and ChatGPT desktop app";

/// Codex's command. It is looked for, never run.
const COMMAND: &str = "codex";

/// The variable that names Codex's folder, when it is not `~/.codex`.
const HOME_VARIABLE: &str = "CODEX_HOME";

/// Codex's folder in the home directory.
const FOLDER: &str = ".codex";

/// The file in it that holds the configuration, the MCP servers among it.
const FILE: &str = "config.toml";

/// Where the entry is in that file: the table `[mcp_servers.handoff]`.
const PATH: [&str; 2] = ["mcp_servers", SERVER_NAME];

/// What is said when Codex's folder cannot be told.
pub(super) const NO_FOLDER: &str = "CODEX_HOME is not an absolute path, so the folder Codex keeps its \
configuration in cannot be told from here";

/// What stands for the file when its folder cannot be told.
const SOME_FILE: &str = "config.toml in Codex's folder";

/// The adapter for Codex: its command line tool, its IDE extension and the
/// ChatGPT desktop app, which share one configuration.
#[derive(Clone, Copy, Debug, Default)]
pub struct Codex;

impl Codex {
    /// Codex's folder: the one `CODEX_HOME` names, and `~/.codex`
    /// otherwise. `None` when the variable is set to something that is not
    /// an absolute path. Codex's hooks are in it too
    /// ([`super::codex_hooks`]).
    pub(super) fn folder(env: &Env) -> Option<PathBuf> {
        match env.var(HOME_VARIABLE) {
            Some(named) => Some(PathBuf::from(named)).filter(|folder| folder.is_absolute()),
            None => Some(env.home().join(FOLDER)),
        }
    }

    /// The table `[mcp_servers.handoff]` of `file`.
    fn entry_of(file: PathBuf) -> TomlEntry<'static> {
        TomlEntry {
            tool: NAME,
            file,
            path: &PATH,
            form: Form::EnvTable,
        }
    }

    /// The table `[mcp_servers.handoff]` of Codex's `config.toml`.
    fn entry(folder: PathBuf) -> TomlEntry<'static> {
        Self::entry_of(folder.join(FILE))
    }
}

impl Adapter for Codex {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        if let Some(command) = env.find_command(COMMAND) {
            return Detection::Command(command);
        }
        match Self::folder(env) {
            Some(folder) if env.is_dir(&folder) => Detection::Folder(folder),
            _ => Detection::Absent,
        }
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        match Self::folder(env) {
            Some(folder) => Self::entry(folder).register(env, launch),
            None => Ok(Change::Manual(Manual {
                place: SOME_FILE.to_owned(),
                reason: NO_FOLDER.to_owned(),
                entry: toml_file::document(&PATH, launch, Form::EnvTable),
            })),
        }
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        match Self::folder(env) {
            Some(folder) => Self::entry(folder).unregister_where_written(env),
            None => {
                let recorded = env.record().get(NAME)?.and_then(|note| {
                    note.get(&format!("{}#file", PATH.join(".")))
                        .map(PathBuf::from)
                });
                match recorded {
                    Some(file) => Self::entry_of(file).unregister(env),
                    None => Ok(Change::Manual(Manual {
                        place: SOME_FILE.to_owned(),
                        reason: NO_FOLDER.to_owned(),
                        entry: format!("the table [{}] and the tables under it", PATH.join(".")),
                    })),
                }
            }
        }
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        match Self::folder(env) {
            Some(folder) => Self::entry(folder).verify(env, launch),
            None => Verification::Unknown(NO_FOLDER.to_owned()),
        }
    }
}
