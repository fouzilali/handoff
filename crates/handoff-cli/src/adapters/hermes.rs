//! Hermes Agent, by Nous Research (section 9, Agent tool adapters: the
//! table's ninth row).
//!
//! # What Hermes's documentation and source say
//!
//! Read on 2 December 2026: <https://hermes-agent.nousresearch.com/docs/user-guide/features/mcp>,
//! <https://hermes-agent.nousresearch.com/docs/user-guide/profiles>, and
//! Hermes's source on GitHub (`NousResearch/hermes-agent`, commit
//! `d29f666` of that day; the latest release was `v0.23.5`).
//!
//! - **The file.** "Hermes reads MCP config from `~/.hermes/config.yaml`
//!   under `mcp_servers`." A stdio server: "`command` | string | Executable
//!   for a stdio MCP server", "`args` | list | Arguments for the stdio
//!   server", "`env` | mapping | Environment variables passed to the stdio
//!   server", and "`enabled` | bool | If `false`, Hermes skips the server
//!   entirely". The documentation's example writes `command: "npx"` and
//!   `args: ["-y", "@modelcontextprotocol/server-github"]`, and this adapter
//!   writes its entry the same way.
//! - **The folder.** `get_hermes_home()` in `hermes_constants.py`: "Hermes
//!   home: context-local override → `HERMES_HOME` env var → platform
//!   default", the default being `~/.hermes`, and `hermes` in
//!   `%LOCALAPPDATA%` on Windows. Of profiles: "Profiles use the
//!   `HERMES_HOME` environment variable. When you run `coder chat`, the
//!   wrapper script sets `HERMES_HOME=~/.hermes/profiles/coder`".
//! - **`hermes mcp add`** (`hermes_cli/mcp_config.py`, `cmd_mcp_add`)
//!   connects to the server ("Connecting to '{name}'...") and asks which of
//!   its tools to keep before it saves the entry, so it would start `handoff
//!   mcp`. It saves with `save_config`, which merges the whole configuration
//!   into the file and writes it again with ruamel (`utils/files.py`,
//!   `atomic_roundtrip_yaml_save`, with "2-space indents" and sequences
//!   indented by four): the person's indentation, spacing and lists come
//!   back in Hermes's layout. So `init` edits the file itself, through
//!   [`YamlEntry`], as it does Codex's (section 9).
//! - **Reading the file.** `hermes_yaml.py`: Hermes reads YAML 1.1 with
//!   ruamel, whose "native schema includes bare y/n booleans and rejects
//!   duplicate keys". So the entry never adds a key that is there already.
//! - **Variables.** Hermes replaces `${NAME}` in the strings of its
//!   configuration (`_expand_env_vars` in `hermes_cli/config.py`, and
//!   `_interpolate_env_vars` in `tools/mcp/config.py` for a server's
//!   `command`, `args` and `env`). A path that holds `${` would be read as
//!   another, so `init` does not write one: it says so and gives the entry
//!   to paste, as for Gemini CLI.
//! - **Elicitation.** "Hermes asks **form-mode** elicitations on the
//!   session's own clarify surface", so the approval of section 10 is asked
//!   in Hermes.
//!
//! # Detecting Hermes
//!
//! By its folder alone: the one `HERMES_HOME` names, and `~/.hermes`
//! otherwise. `hermes` is also the command of React Native's JavaScript
//! engine, so the command shows nothing. Hermes's installer seeds
//! `config.yaml` in the folder, so an installed Hermes has it.
//!
//! A `HERMES_HOME` that is not an absolute path is not followed: Hermes
//! expands `~` and variables in it, which this program does not do. Nothing
//! is read or written then, such a folder does not show Hermes, and the
//! person gets the entry to paste.
//!
//! # What is changed
//!
//! Only the key `mcp_servers.handoff` of `config.yaml` in Hermes's folder:
//!
//! ```yaml
//! mcp_servers:
//!   handoff:
//!     command: "<path of the binary>"
//!     args: ["mcp"]
//! ```
//!
//! For a handoff folder that is not the default one, `env:` follows with
//! `HANDOFF_HOME`. An entry is right when it starts the same command with
//! the same arguments and the same variables, and is not a server reached
//! by `url`. What else it holds is the person's, such as `timeout` or
//! `tools`, and an entry the person switched off with `enabled: false` stays
//! off: `verify` says so. A file that `init` created is deleted again when
//! the entry is taken out and it holds nothing else. `verify` reads the
//! file and runs nothing.
//!
//! The plugin that puts a notice into a session is a part of its own:
//! [`super::hermes_push`].

#![warn(missing_docs)]

use std::path::{Path, PathBuf};

use super::json_file::Lookup;
use super::yaml_file::{Shape, YamlEntry, document};
use super::{
    Adapter, AdapterError, Change, Detection, Env, Json, Launch, Manual, SERVER_NAME, Verification,
    started_by, starts,
};

/// The tool's name in section 9's table.
pub const NAME: &str = "Hermes Agent";

/// The variable that names Hermes's folder, when it is not `~/.hermes`.
const HOME_VARIABLE: &str = "HERMES_HOME";

/// Hermes's folder in the home directory.
const FOLDER: &str = ".hermes";

/// The file in it that holds the configuration, the MCP servers among it.
pub const FILE: &str = "config.yaml";

/// Where the entry is in that file.
const PATH: [&str; 2] = ["mcp_servers", SERVER_NAME];

/// The key of an entry that switches it off when it is `false`.
const ENABLED: &str = "enabled";

/// What is said when Hermes's folder cannot be told.
pub const NO_FOLDER: &str = "HERMES_HOME is not an absolute path, so the folder Hermes Agent keeps \
its configuration in cannot be told from here";

/// What stands for the file when its folder cannot be told.
const SOME_FILE: &str = "config.yaml in Hermes Agent's folder";

/// What Hermes reads as a reference to a variable in a string of its
/// configuration.
const VARIABLE_REFERENCE: &str = "${";

/// The adapter for Hermes Agent.
#[derive(Clone, Copy, Debug, Default)]
pub struct Hermes;

impl Hermes {
    /// Hermes's folder: the one `HERMES_HOME` names, and otherwise
    /// `~/.hermes`, or `hermes` in `%LOCALAPPDATA%` on Windows. `None` when
    /// the variable is set to something that is not an absolute path.
    pub fn folder(env: &Env) -> Option<PathBuf> {
        match env.var(HOME_VARIABLE) {
            Some(named) => Some(PathBuf::from(named)).filter(|folder| folder.is_absolute()),
            None if cfg!(windows) => Some(
                env.var("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .filter(|folder| folder.is_absolute())
                    .unwrap_or_else(|| env.home().join("AppData").join("Local"))
                    .join("hermes"),
            ),
            None => Some(env.home().join(FOLDER)),
        }
    }

    /// The entry `mcp_servers.handoff` of `file`.
    fn entry_of(file: PathBuf) -> YamlEntry<'static> {
        YamlEntry {
            tool: NAME,
            file,
            path: &PATH,
        }
    }

    /// The entry `mcp_servers.handoff` of `config.yaml` in `folder`.
    fn entry(folder: &Path) -> YamlEntry<'static> {
        Self::entry_of(folder.join(FILE))
    }
}

/// The entry that starts `launch`: its `command`, its `args`, and its `env`
/// when there is a variable to carry.
pub fn server_entry(launch: &Launch) -> Shape {
    let mut members = vec![
        ("command".to_owned(), Shape::Text(launch.command.clone())),
        ("args".to_owned(), Shape::Texts(launch.args.clone())),
    ];
    if !launch.env.is_empty() {
        members.push((
            "env".to_owned(),
            Shape::Map(
                launch
                    .env
                    .iter()
                    .map(|(name, value)| (name.clone(), Shape::Text(value.clone())))
                    .collect(),
            ),
        ));
    }
    Shape::Map(members)
}

/// Why `launch` cannot be written for Hermes as it is: a word of it holds
/// `${`, which Hermes reads as a variable. `None` when it can.
pub fn unwritable(launch: &Launch) -> Option<String> {
    let mut words = std::iter::once(&launch.command)
        .chain(&launch.args)
        .chain(launch.env.iter().map(|(_, value)| value));
    words
        .any(|word| word.contains(VARIABLE_REFERENCE))
        .then(|| {
            "a path holds `${`, which Hermes Agent reads as a reference to a variable, so it would \
             start another program than the entry seems to say"
                .to_owned()
        })
}

/// Why an entry does not start `launch` as `register` writes it, in one
/// line. `None` when it does. See the module's documentation for what
/// counts.
fn difference(found: &Json, launch: &Launch) -> Option<String> {
    if found.get("url").is_some() {
        return Some("it is a server reached by `url`".to_owned());
    }
    if starts(found, launch) {
        return None;
    }
    if found.get("command").and_then(Json::as_str) == Some(launch.command.as_str())
        && found
            .get("args")
            .is_none_or(|args| args.same_as(&Json::strings(&launch.args)))
    {
        return Some(
            "it gives the server other environment variables than `handoff init` does".to_owned(),
        );
    }
    Some(format!("it starts {}", started_by(found)))
}

impl Adapter for Hermes {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        match Self::folder(env) {
            Some(folder) if env.is_dir(&folder) => Detection::Folder(folder),
            _ => Detection::Absent,
        }
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        let value = server_entry(launch);
        let Some(folder) = Self::folder(env) else {
            return Ok(Change::Manual(Manual {
                place: SOME_FILE.to_owned(),
                reason: NO_FOLDER.to_owned(),
                entry: document(&PATH, &value),
            }));
        };
        let entry = Self::entry(&folder);
        if let Some(reason) = unwritable(launch) {
            return Ok(Change::Manual(Manual {
                place: entry.file.display().to_string(),
                reason,
                entry: entry.snippet(&value),
            }));
        }
        entry.register(env, &value, &|found| difference(found, launch).is_none())
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        match Self::folder(env) {
            Some(folder) => Self::entry(&folder).unregister_where_written(env),
            None => match Self::entry_of(PathBuf::new()).written_to(env)? {
                Some(file) => Self::entry_of(file).unregister(env),
                None => Ok(Change::Manual(Manual {
                    place: SOME_FILE.to_owned(),
                    reason: NO_FOLDER.to_owned(),
                    entry: format!("the key {} and the lines below it", PATH.join(".")),
                })),
            },
        }
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        let Some(folder) = Self::folder(env) else {
            return Verification::Unknown(NO_FOLDER.to_owned());
        };
        let entry = Self::entry(&folder);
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
            Ok(Lookup::Entry(found)) => match difference(&found, launch) {
                None if found.get(ENABLED) == Some(&Json::Bool(false)) => {
                    Verification::Registered(format!(
                        "{file} starts {}, and has it switched off with `{ENABLED}: false`",
                        launch.command_line()
                    ))
                }
                None => {
                    Verification::Registered(format!("{file} starts {}", launch.command_line()))
                }
                Some(what) => Verification::Different(format!(
                    "the server named {SERVER_NAME} in {file} is not the one `handoff init` \
                     registers: {what}"
                )),
            },
        }
    }
}
