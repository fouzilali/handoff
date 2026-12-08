//! Kimi Code (section 9, Agent tool adapters: the table's ninth row).
//!
//! # What Kimi Code's documentation and source say
//!
//! Read on 2 December 2026:
//! <https://moonshotai.github.io/kimi-code/en/customization/mcp.html>,
//! <https://moonshotai.github.io/kimi-code/en/configuration/config-files.html>,
//! <https://moonshotai.github.io/kimi-code/en/configuration/data-locations.html>
//! and <https://moonshotai.github.io/kimi-code/en/reference/kimi-command.html>,
//! and Kimi Code's source at version 2.8.1,
//! <https://github.com/MoonshotAI/kimi-code>.
//!
//! - **The file.** "MCP server configuration is written in `mcp.json`, at
//!   two levels": the user's, "`~/.kimi-code/mcp.json` (or
//!   `$KIMI_CODE_HOME/mcp.json`), shared across projects", and a project's,
//!   "`.kimi-code/mcp.json` at the project root". "Entries with the same
//!   name: the project-level entry takes precedence and overrides the
//!   user-level entry."
//! - **The entry.** A member of `mcpServers`: "Entries with a `command`
//!   field are stdio servers", with `args`, and `env`, "Environment
//!   variables injected into the child process". The page's examples write
//!   no type. In the source (`packages/agent-core-v2/src/mcpCore/config-schema.ts`)
//!   an entry is a stdio server when its `transport` is `stdio`, or when it
//!   has none and its `command` is a text.
//! - **No command adds a server.** "Run `/mcp-config` in the TUI to
//!   interactively add, edit, or delete servers without manually editing
//!   the JSON file." The reference of the `kimi` command lists its
//!   subcommands, and none of them deals with servers. So the file is
//!   edited (section 9: "Edit the config file when there is no command").
//! - **Strict JSON.** The source reads the file with `JSON.parse`
//!   (`readMcpJson` in `packages/agent-core-v2/src/app/mcpConfig/configLoader.ts`),
//!   so a comment or a comma after a last member makes the whole file
//!   "Invalid JSON". The file is read as strict JSON here: one with a
//!   comment cannot be parsed, and is left untouched.
//! - **The folder.** "If you need to move the data directory elsewhere
//!   ..., set `KIMI_CODE_HOME`", and then "**all** Kimi Code data lands
//!   under the new path". The source takes `KIMI_CODE_HOME`, and
//!   `~/.kimi-code` when it is not set (`resolveKimiHome`).
//!
//! # Detecting Kimi Code
//!
//! By its command `kimi` on the `PATH` (the installer "places the `kimi`
//! executable on your `PATH`"), or by its folder: the one `KIMI_CODE_HOME`
//! names, and `~/.kimi-code` otherwise. The command is never run, so
//! another program of that name does no harm: `init` lists what it found
//! and asks before it registers anything.
//!
//! A `KIMI_CODE_HOME` that is not an absolute path is not followed (section
//! 9). Nothing is read or written then, such a folder does not show Kimi
//! Code, and the person gets the entry to paste ([`Change::Manual`]).
//!
//! # What is changed
//!
//! Only the member `mcpServers.handoff` of `mcp.json` in Kimi Code's folder,
//! through [`JsonEntry`]: the file is backed up to `mcp.json.handoff-backup`
//! before its first change, every other byte stays, and the write is
//! atomic. The entry is `{"command": <path>, "args": ["mcp"]}`, with
//! `"env": {"HANDOFF_HOME": <folder>}` for a handoff folder that is not the
//! default one. A file that cannot be parsed is left untouched, and the
//! person gets the entry to paste. A file that `register` created goes again
//! when nothing else is in it.
//!
//! An entry is right when it starts the launch command ([`starts`]) and is a
//! stdio server: it has no `transport`, or `stdio`. What else a person set
//! for it (`enabled`, `deferred`, `cwd`, the timeouts and the lists of
//! tools) says nothing about what is started and is left alone.
//!
//! The hook that runs `handoff notify --for kimi` is in another file of the
//! same folder, and is offered on its own: [`super::kimi_hooks`].
//!
//! # What this adapter cannot know
//!
//! - A project's `.kimi-code/mcp.json` with a server named `handoff`
//!   replaces this one in that project. No project is looked at.
//! - Kimi Code shares one server among the sessions of a project in one
//!   process, so they are one session for handoff, and its MCP client asks
//!   a server for nothing but its tools: no elicitation and no
//!   instructions (section 9). Nothing here can change that.
//!
//! No command of Kimi Code is ever run, so nothing here starts the server.

#![warn(missing_docs)]

use std::path::PathBuf;

use super::json_file::{self, Dialect, JsonEntry, Lookup};
use super::{
    Adapter, AdapterError, Change, Detection, Env, Json, Launch, Manual, SERVER_NAME, Verification,
    started_by, starts,
};

/// The tool's name in section 9's table.
const NAME: &str = "Kimi Code";

/// Kimi Code's command. It is looked for, never run.
const COMMAND: &str = "kimi";

/// The variable that names Kimi Code's folder, when it is not
/// `~/.kimi-code`.
const HOME_VARIABLE: &str = "KIMI_CODE_HOME";

/// Kimi Code's folder in the home directory.
const FOLDER: &str = ".kimi-code";

/// The file in it that lists the user's MCP servers.
const FILE: &str = "mcp.json";

/// Where the entry is in that file.
const PATH: [&str; 2] = ["mcpServers", SERVER_NAME];

/// What is said when Kimi Code's folder cannot be told.
pub const NO_FOLDER: &str = "KIMI_CODE_HOME is not an absolute path, so the folder Kimi Code keeps \
its configuration in cannot be told from here";

/// What stands for the file when its folder cannot be told.
const SOME_FILE: &str = "mcp.json in Kimi Code's folder";

/// The adapter for Kimi Code.
#[derive(Clone, Copy, Debug, Default)]
pub struct KimiCode;

/// Kimi Code's folder: the one `KIMI_CODE_HOME` names, and `~/.kimi-code`
/// otherwise. `None` when the variable is set to something that is not an
/// absolute path. The hooks are in `config.toml` there
/// ([`super::kimi_hooks`]).
pub fn folder(env: &Env) -> Option<PathBuf> {
    match env.var(HOME_VARIABLE) {
        Some(named) => Some(PathBuf::from(named)).filter(|folder| folder.is_absolute()),
        None => Some(env.home().join(FOLDER)),
    }
}

impl KimiCode {
    /// The entry `mcpServers.handoff` of `mcp.json` in that folder.
    fn entry(folder: PathBuf) -> JsonEntry<'static> {
        Self::entry_of(folder.join(FILE))
    }

    /// The entry `mcpServers.handoff` of this file.
    fn entry_of(file: PathBuf) -> JsonEntry<'static> {
        JsonEntry {
            tool: NAME,
            file,
            path: &PATH,
            dialect: Dialect::Json,
        }
    }
}

/// True when `entry` is a stdio server that starts `launch`: see the
/// module's documentation.
fn is_right(entry: &Json, launch: &Launch) -> bool {
    let stdio = match entry.get("transport") {
        None => true,
        Some(transport) => transport.as_str() == Some("stdio"),
    };
    stdio && starts(entry, launch)
}

impl Adapter for KimiCode {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        if let Some(command) = env.find_command(COMMAND) {
            return Detection::Command(command);
        }
        match folder(env) {
            Some(folder) if env.is_dir(&folder) => Detection::Folder(folder),
            _ => Detection::Absent,
        }
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        let Some(folder) = folder(env) else {
            return Ok(Change::Manual(Manual {
                place: SOME_FILE.to_owned(),
                reason: NO_FOLDER.to_owned(),
                entry: json_file::document(&PATH, &launch.entry()),
            }));
        };
        let entry = Self::entry(folder);
        // An entry that starts the launch command is right, whatever else
        // the person set for the server. It is not written again.
        if let Lookup::Entry(found) = entry.lookup(env)?
            && is_right(&found, launch)
        {
            return Ok(Change::AlreadyRight);
        }
        entry.register(env, &launch.entry())
    }

    /// Takes the entry out of the file the record says `register` wrote it
    /// to (section 9: "`init --remove` takes each part from the file the
    /// record names, also when a folder variable names another folder
    /// now"). Without a record, out of the file in Kimi Code's folder.
    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        match folder(env) {
            Some(folder) => Self::entry(folder).unregister_where_written(env),
            None => match Self::entry_of(PathBuf::new()).written(env)? {
                Some(written) => Self::entry_of(written.file).unregister(env),
                None => Ok(Change::Manual(Manual {
                    place: SOME_FILE.to_owned(),
                    reason: NO_FOLDER.to_owned(),
                    entry: format!("the member {}", PATH.join(" > ")),
                })),
            },
        }
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        let Some(folder) = folder(env) else {
            return Verification::Unknown(NO_FOLDER.to_owned());
        };
        let entry = Self::entry(folder);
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
