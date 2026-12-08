//! Grok Build (section 9, Agent tool adapters: the table's sixth row).
//!
//! # What Grok Build's documentation says
//!
//! Read on 26 November 2026: <https://docs.x.ai/build/features/mcp-servers>,
//! <https://docs.x.ai/build/settings/reference>, and the user guide in
//! xAI's repository, which says more about the commands:
//! <https://github.com/xai-org/grok-build/blob/main/crates/codegen/xai-grok-pager/docs/user-guide/07-mcp-servers.md>.
//!
//! - **The command that adds a server.** "The fastest way is the `grok mcp`
//!   command", with the example `grok mcp add filesystem -- npx -y
//!   @modelcontextprotocol/server-filesystem /path/to/dir` under the words
//!   "Local stdio server; everything after -- is the server command".
//! - **Where it writes.** The guide: "By default `grok mcp add` writes to
//!   `~/.grok/config.toml` (`--scope user`)." The other choice is "`--scope
//!   project` to `grok mcp add` (it writes `.grok/config.toml` in the
//!   current directory)", which this adapter never uses.
//! - **A variable of the server.** The guide's example is `grok mcp add
//!   postgres -e DATABASE_URL=postgres://localhost/mydb -- npx -y
//!   @modelcontextprotocol/server-postgres`, and "`--env` now takes one
//!   `KEY=value` per flag (use `-e A=1 -e B=2`, not `--env A=1 B=2`)".
//! - **The command that removes one.** "`grok mcp remove <name>` deletes
//!   one". The guide: "`grok mcp remove` searches both scopes and exits 0
//!   after removing the server. It exits 1 when the name is not found, or
//!   when the name is defined in both user and project scope — pass
//!   `--scope` to say which one to remove."
//! - **The entry.** "Servers can also be declared directly in
//!   `~/.grok/config.toml`", as a table `[mcp_servers.<name>]` with
//!   `command`, `args` and `env`. The example writes the variables inline:
//!   `env = { API_KEY = "${MY_API_KEY}" }`.
//! - **The folder.** The settings reference has the variable `GROK_HOME`,
//!   default `~/.grok`: "Home for config, auth, sessions, skills, plugins,
//!   and logs." The user's file is "`~/.grok/config.toml` or
//!   `$GROK_HOME/config.toml`".
//! - **Other tools' servers.** "Grok also loads MCP configurations from
//!   `~/.claude.json`, `.cursor/mcp.json`, and project `.mcp.json` files,
//!   merged below `config.toml` in priority. Disable a vendor with
//!   `[compat.claude] mcps = false` or `[compat.cursor] mcps = false`."
//!
//! The page on docs.x.ai has neither `-e` nor `--scope user` nor the exit
//! statuses of `grok mcp remove`: those are in the user guide alone.
//!
//! Neither says whether `grok mcp add` leaves the rest of the file as it
//! was. Grok Build's source, as it was on GitHub on that day
//! (<https://github.com/xai-org/grok-build/blob/main/crates/codegen/xai-grok-shell/src/util/config/mcp.rs>,
//! `save_mcp_server_config_at`), reads the user's whole file into values
//! and writes them out again whenever a server is added or removed: every
//! comment of the file is lost. So `init` does not run `grok mcp add`
//! (section 9: "Codex, Grok Build and Gemini CLI. Each has an `mcp add`
//! command, and `init` does not use it"), and edits the file. No command of
//! Grok Build is ever run: `grok mcp list` and `grok mcp doctor` are not
//! either, and the second "diagnoses configuration and connectivity", which
//! means reaching for the server.
//!
//! # Detecting Grok Build
//!
//! By the `grok` command on the `PATH`, or by its folder: the one
//! `GROK_HOME` names, and `~/.grok` otherwise. Another program can carry
//! the name `grok`, and since it is never run, that does no harm: `init`
//! then writes a file for a Grok Build that is not there, and `init
//! --remove` takes it out again.
//!
//! A `GROK_HOME` that is not an absolute path is not followed. It names a
//! folder that depends on where a command happens to run. Nothing is read
//! or written then, such a folder does not show Grok Build, and the person
//! gets the table to paste ([`Change::Manual`]).
//!
//! # What is changed
//!
//! Only the table `[mcp_servers.handoff]` of the user's own `config.toml`,
//! through [`TomlEntry`], which keeps every other byte of the file. The
//! table is written as the user guide's example writes one, with the
//! variables inline:
//!
//! ```toml
//! [mcp_servers.handoff]
//! command = "<path of the binary>"
//! args = ["mcp"]
//! env = { HANDOFF_HOME = "<folder>" }
//! ```
//!
//! The last line is for a handoff folder that is not the default one. No
//! other variable, no key and no hub URL is ever written, and no `enabled =
//! true`: the guide gives "(default: true)". A project's
//! `.grok/config.toml` is never read or written: `init` never put anything
//! there. A file that `init` created is deleted again when the entry is
//! taken out and it holds nothing else.
//!
//! # What this adapter can and cannot promise
//!
//! It looks at one file: the user's `config.toml`.
//!
//! - `verify` says "registered" when that file holds the entry. That file
//!   comes first among everything Grok Build loads for the user, so this
//!   is the server Grok Build starts. A project can still replace it:
//!   "a project server with the same name as a user one replaces it
//!   entirely", and no project is looked at here.
//! - `verify` says "not registered" when that file has no such entry.
//!   Grok Build may then still have a server named `handoff`: the one in
//!   Claude Code's `~/.claude.json` or in Cursor's `~/.cursor/mcp.json`,
//!   which it loads unless the person turned that off. Those files belong
//!   to the adapters of those tools and are not read here. The line of
//!   `verify` says so.
//! - `unregister` takes the entry out of that file. For the same reason
//!   the server is gone from Grok Build only once it is also gone from
//!   Claude Code and from Cursor, which `init --remove` does through their
//!   adapters when `init` registered them (section 9: "removing Grok's own
//!   entry may not remove the server from Grok"). The answer of
//!   `unregister`, [`Change::Removed`], has no words of its own: the line
//!   that `verify` gives afterwards is where this is said.

#![warn(missing_docs)]

use std::path::PathBuf;

use super::toml_file::{self, Form, TomlEntry};
use super::{
    Adapter, AdapterError, Change, Detection, Env, Launch, Manual, SERVER_NAME, Verification,
};

/// The tool's name in section 9's table.
const NAME: &str = "Grok Build";

/// Grok Build's command. It is looked for, never run.
const COMMAND: &str = "grok";

/// The variable that names Grok Build's folder, when it is not `~/.grok`.
const HOME_VARIABLE: &str = "GROK_HOME";

/// Grok Build's folder in the home directory.
const FOLDER: &str = ".grok";

/// The file in it that holds the user's configuration, the MCP servers
/// among it.
const FILE: &str = "config.toml";

/// Where the entry is in that file: the table `[mcp_servers.handoff]`.
const PATH: [&str; 2] = ["mcp_servers", SERVER_NAME];

/// What is said when Grok Build's folder cannot be told.
const NO_FOLDER: &str = "GROK_HOME is not an absolute path, so the folder Grok Build keeps its \
configuration in cannot be told from here";

/// What stands for the file when its folder cannot be told.
const SOME_FILE: &str = "config.toml in Grok Build's folder";

/// What is added to the line of `verify` when the user's file has no
/// entry: Grok Build has more sources than that file.
const OTHER_SOURCES: &str = "Grok Build also loads the servers of Claude Code (~/.claude.json) \
                             and of Cursor (~/.cursor/mcp.json), which are not looked at here";

/// The adapter for Grok Build.
#[derive(Clone, Copy, Debug, Default)]
pub struct GrokBuild;

impl GrokBuild {
    /// Grok Build's folder: the one `GROK_HOME` names, and `~/.grok`
    /// otherwise. `None` when the variable is set to something that is not
    /// an absolute path.
    fn folder(env: &Env) -> Option<PathBuf> {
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
            form: Form::EnvInline,
        }
    }

    /// The table `[mcp_servers.handoff]` of the user's `config.toml`.
    fn entry(folder: PathBuf) -> TomlEntry<'static> {
        Self::entry_of(folder.join(FILE))
    }
}

impl Adapter for GrokBuild {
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
                entry: toml_file::document(&PATH, launch, Form::EnvInline),
            })),
        }
    }

    /// Takes the entry out of the user's `config.toml`. A server named
    /// `handoff` that Grok Build loads from another tool's file is not
    /// touched: see the module's documentation.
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

    /// Says whether the user's `config.toml` holds the entry. When it
    /// holds none, the line says that Grok Build has other sources.
    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        let Some(folder) = Self::folder(env) else {
            return Verification::Unknown(NO_FOLDER.to_owned());
        };
        match Self::entry(folder).verify(env, launch) {
            Verification::NotRegistered(detail) => {
                Verification::NotRegistered(format!("{detail}. {OTHER_SOURCES}"))
            }
            found => found,
        }
    }
}
