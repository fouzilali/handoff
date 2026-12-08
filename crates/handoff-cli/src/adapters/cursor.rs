//! Cursor (section 9, Agent tool adapters: the table's third row).
//!
//! # What Cursor's documentation says
//!
//! Read on 26 November 2026: <https://cursor.com/docs/mcp>,
//! <https://cursor.com/docs/cli/mcp> and
//! <https://cursor.com/docs/cli/reference/configuration>.
//!
//! - **The file.** "Create `~/.cursor/mcp.json` in your home directory for
//!   tools in every project you open in the editor or CLI." The editor and
//!   the command line tool read the same file: "MCP in the CLI uses the same
//!   configuration as the editor."
//! - **The entry.** A member of `mcpServers`, named after the server. For a
//!   local server the page's table lists `type` ("Server connection type",
//!   `"stdio"`, required), `command` ("Command to start the server
//!   executable. Must be available on your system path or contain its full
//!   path.", required), `args` and `env` (both optional). The page's two
//!   examples of a local server leave `type` out. This adapter writes it, as
//!   the table and section 9 ask.
//! - **No command adds a server.** The command line tool has `agent mcp
//!   list`, `list-tools`, `login`, `enable` and `disable`, and nothing that
//!   adds or removes one. So the file is edited (section 9: "Edit the config
//!   file when there is no command").
//! - **Comments.** The pages do not say whether `mcp.json` may hold
//!   comments. This adapter reads the file as JSONC, so that a file with
//!   comments or a comma after a last member is edited with all of them kept
//!   and is not refused. It never writes a comment or such a comma itself.
//!
//! # Detecting Cursor
//!
//! Cursor is found by its folder `~/.cursor`, which the editor and the
//! command line tool both keep (`~/.cursor/cli-config.json` is the latter's
//! own configuration). It is not looked for on the `PATH`: the documentation
//! names the command `agent`, which any other program could be called too.
//!
//! # What is changed
//!
//! Only the member `mcpServers.handoff` of `~/.cursor/mcp.json`, through
//! [`JsonEntry`]: the file is backed up to `mcp.json.handoff-backup` before
//! its first change, every other byte stays, and the write is atomic. A file
//! that cannot be parsed is left untouched, and the person gets the entry to
//! paste. When the handoff folder is not the default one, the entry carries
//! it as `"env": { "HANDOFF_HOME": ... }`.
//!
//! An entry is right when it is a local server that starts the launch
//! command: its `type` is `stdio`, and its `command`, `args` and `env` are
//! the launch's. What else a person put into it says nothing about what is
//! started and is left alone, so that a later `init` does not take it away:
//! `envFile` is one such member ("Path to an environment file to load more
//! variables"; the file is the person's and is never read here). `verify`
//! calls such an entry registered.
//!
//! `unregister` puts a file that existed back byte for byte, and deletes
//! the backup when the file is again what it holds. A file that `register`
//! created goes when nothing else is in it, with the folder `~/.cursor`
//! when `register` made that too (section 9: "a file that did not exist
//! does not exist").
//!
//! No command of Cursor is ever run, so nothing here starts the server.

#![warn(missing_docs)]

use super::json_file::{Dialect, JsonEntry, Lookup};
use super::{
    Adapter, AdapterError, Change, Detection, Env, Json, Launch, SERVER_NAME, Verification,
    started_by, starts,
};

/// The tool's name in section 9's table.
const NAME: &str = "Cursor";

/// Cursor's folder in the home directory.
const FOLDER: &str = ".cursor";

/// The file in it that lists the MCP servers of every project.
const FILE: &str = "mcp.json";

/// Where the entry is in that file.
const PATH: [&str; 2] = ["mcpServers", SERVER_NAME];

/// The adapter for Cursor's editor and command line tool.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cursor;

impl Cursor {
    /// The entry `mcpServers.handoff` of `~/.cursor/mcp.json`.
    fn entry(env: &Env) -> JsonEntry<'static> {
        JsonEntry {
            tool: NAME,
            file: env.home().join(FOLDER).join(FILE),
            path: &PATH,
            dialect: Dialect::Jsonc,
        }
    }
}

/// True when `entry` is a local server that starts `launch`: see the
/// module's documentation.
fn is_right(entry: &Json, launch: &Launch) -> bool {
    entry.get("type").and_then(Json::as_str) == Some("stdio") && starts(entry, launch)
}

impl Adapter for Cursor {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        let folder = env.home().join(FOLDER);
        if env.is_dir(&folder) {
            Detection::Folder(folder)
        } else {
            Detection::Absent
        }
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        let entry = Self::entry(env);
        // An entry that starts the launch command is right, whatever else
        // the person put into it. It is not written again.
        if let Lookup::Entry(found) = entry.lookup(env)?
            && is_right(&found, launch)
        {
            return Ok(Change::AlreadyRight);
        }
        entry.register(env, &launch.stdio_entry())
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        Self::entry(env).unregister_where_written(env)
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        let entry = Self::entry(env);
        let file = entry.file.display();
        match entry.lookup(env) {
            Err(error) => Verification::Unknown(error.to_string()),
            Ok(Lookup::NoFile) => Verification::NotRegistered(format!("{file} is not there")),
            Ok(Lookup::Unreadable(reason)) => {
                Verification::Unknown(format!("{file} cannot be read: {reason}"))
            }
            Ok(Lookup::NoEntry) => {
                Verification::NotRegistered(format!("{file} has no server named {SERVER_NAME}"))
            }
            Ok(Lookup::Entry(found)) if is_right(&found, launch) => {
                Verification::Registered(format!("{file} starts {}", launch.command_line()))
            }
            Ok(Lookup::Entry(found)) => Verification::Different(format!(
                "the server named {SERVER_NAME} in {file} is not the one `handoff init` writes: \
                 it starts {}",
                started_by(&found)
            )),
        }
    }
}
