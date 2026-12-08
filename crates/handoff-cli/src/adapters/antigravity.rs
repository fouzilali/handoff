//! Antigravity IDE and CLI (section 9, Agent tool adapters: the table's
//! fifth row).
//!
//! # What Antigravity's documentation says
//!
//! Read on 26 November 2026: <https://antigravity.google/docs/mcp>,
//! <https://antigravity.google/docs/cli/gcli-migration>,
//! <https://antigravity.google/docs/getting-started> and
//! <https://antigravity.google/docs/install?tab=cli>.
//!
//! - **The file.** For the command line tool: "**Global configuration**:
//!   `~/.gemini/config/mcp_config.json`, which applies to all your
//!   projects." For the IDE: "The configuration file is located globally at
//!   `~/.gemini/config/mcp_config.json`". Both also read a file of the
//!   workspace, `.agents/mcp_config.json`, which is not touched here.
//! - **The entry.** A member of `mcpServers`, named after the server. For a
//!   local server: `command` ("Executable path or command name used to
//!   launch a local stdio MCP server process."), `args` ("Command-line
//!   arguments passed to the command executable (stdio transport only).")
//!   and `env` ("Key-value map of environment variables injected into the
//!   local stdio server process."). The page's example of one has exactly
//!   these three, and no `type`. This adapter writes `command`, `args` and,
//!   when there is a variable to carry, `env`.
//! - **No command adds a server.** In the command line tool a server is
//!   added in a dialog ("Type /mcp inside the prompt panel and press Enter
//!   to open the interactive MCP Manager Overlay."), or by hand: "You can
//!   also manually edit your global server setup or workspace-level
//!   mcp_config.json." In the IDE: "Click Manage MCP Servers.", "Click View
//!   raw config.", and then "Modify the `mcp_config.json` file with your
//!   custom MCP server configuration." The only command of `agy` the pages
//!   show for this is `agy plugin import gemini`, which converts Gemini
//!   CLI's settings. So the file is edited (section 9: "Edit the config file
//!   when there is no command").
//! - **Comments.** The page says only that "mcp_config.json follows a
//!   standardized JSON schema." This adapter reads the file as JSONC, so
//!   that a file with comments or a comma after a last member is edited
//!   with all of them kept and is not refused. It never writes a comment or
//!   such a comma itself.
//! - **The app.** "In the Antigravity App, you can manage your MCP servers
//!   in the MCP Servers section of the Customizations page." and "To find
//!   your configuration file, click Copy Config File Path in the section
//!   header." No path is given for the app, and the page does not say that
//!   the app reads the file of the IDE and the command line tool. So for
//!   the app nothing is written: [`Adapter::by_hand`] gives the entry to
//!   paste, as section 9 asks ("For the app, `init` prints the entry to
//!   paste").
//!
//! # Detecting Antigravity, and not Gemini CLI
//!
//! Antigravity keeps its files inside `~/.gemini`, the folder of Gemini
//! CLI, which is another tool with another file (`~/.gemini/settings.json`)
//! and an adapter of its own. So `~/.gemini` alone says nothing, and
//! neither does the command `gemini`. Antigravity is found by:
//!
//! - its command `agy` on the `PATH` ("Default binary location:
//!   `~/.local/bin/agy`", and "agy --version" to check an install); or
//! - one of the folders its documentation names inside `~/.gemini`:
//!   `config` (the file above, and the app's `~/.gemini/config/config.json`),
//!   `antigravity-cli` (the command line tool's
//!   `~/.gemini/antigravity-cli/settings.json`) and `antigravity` (the app
//!   and the IDE: `~/.gemini/antigravity/mcp_oauth_tokens.json`).
//!
//! The pages of Gemini CLI's documentation that were read for its adapter
//! name none of these three folders. Antigravity's pages name no command
//! that the IDE or the app installs, so those two are found by the folders
//! only.
//!
//! # What is changed
//!
//! Only the member `mcpServers.handoff` of
//! `~/.gemini/config/mcp_config.json`, through [`JsonEntry`]: the file is
//! backed up to `mcp_config.json.handoff-backup` before its first change,
//! every other byte stays, and the write is atomic. A file that cannot be
//! parsed is left untouched, and the person gets the entry to paste. When
//! the handoff folder is not the default one, the entry carries it as
//! `"env": { "HANDOFF_HOME": ... }`.
//!
//! An entry is right when it starts the launch command: its `command`,
//! `args` and `env`. What else a person set for the server says nothing
//! about what is started and is left alone, so that a later `init` does not
//! take it away: `disabled` ("When `true`, suspends the server connection
//! without removing its configuration from `mcp_config.json`."),
//! `timeoutSeconds`, `cwd` and the lists of tools. An entry that also has
//! `serverUrl` or `url` is not right: "Each server entry under `mcpServers`
//! must specify one transport property", and the page does not say which
//! Antigravity takes when there are two.
//!
//! `unregister` puts a file that existed back byte for byte, and deletes
//! the backup when the file is again what it holds. A file that `register`
//! created goes when nothing else is in it, and so does the folder `config`
//! when it was created with it and is empty (section 9: "a file that did
//! not exist does not exist").
//!
//! The folder `config` is created for the file when `~/.gemini` is there.
//! Where `~/.gemini` itself is missing, which is so when the command line
//! tool was installed and never started, nothing is created: a tool's
//! folder is the tool's to make, and the person gets the entry to paste.
//!
//! No command of Antigravity is ever run, so nothing here starts the
//! server. Gemini CLI's `~/.gemini/settings.json` is never read or written.

#![warn(missing_docs)]

use super::json_file::{Dialect, JsonEntry, Lookup};
use super::{
    Adapter, AdapterError, Change, Detection, Env, Json, Launch, Manual, SERVER_NAME, Verification,
    started_by,
};

/// The tool's name in section 9's table.
const NAME: &str = "Antigravity IDE and CLI";

/// The command of Antigravity's command line tool.
const COMMAND: &str = "agy";

/// The folder Antigravity shares with Gemini CLI, in the home directory.
const SHARED_FOLDER: &str = ".gemini";

/// The folder in it that holds the file of the servers.
const CONFIG_FOLDER: &str = "config";

/// The folders inside the shared one that are Antigravity's own, the one
/// with the file first. Any of them shows that Antigravity is there.
const OWN_FOLDERS: [&str; 3] = [CONFIG_FOLDER, "antigravity-cli", "antigravity"];

/// The file that lists the MCP servers of every workspace.
const FILE: &str = "mcp_config.json";

/// Where the entry is in that file.
const PATH: [&str; 2] = ["mcpServers", SERVER_NAME];

/// The members of an entry that name a remote server.
const URL_MEMBERS: [&str; 2] = ["serverUrl", "url"];

/// Where the person finds the app's file: the page of the app that
/// Antigravity's documentation names, and the button on it.
const APP_PLACE: &str = "the Antigravity app: on the Customizations page, in the MCP Servers \
                         section, click Copy Config File Path and open that file";

/// Why `init` does not write the app's file.
const APP_REASON: &str = "Antigravity's documentation names no file for the app, only for the \
                          IDE and the command line tool";

/// The adapter for Antigravity's IDE and command line tool. For the
/// Antigravity app it gives the entry to paste.
#[derive(Clone, Copy, Debug, Default)]
pub struct Antigravity;

impl Antigravity {
    /// The entry `mcpServers.handoff` of `~/.gemini/config/mcp_config.json`.
    fn entry(env: &Env) -> JsonEntry<'static> {
        JsonEntry {
            tool: NAME,
            file: env
                .home()
                .join(SHARED_FOLDER)
                .join(CONFIG_FOLDER)
                .join(FILE),
            path: &PATH,
            dialect: Dialect::Jsonc,
        }
    }
}

impl Adapter for Antigravity {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        if let Some(command) = env.find_command(COMMAND) {
            return Detection::Command(command);
        }
        let shared = env.home().join(SHARED_FOLDER);
        OWN_FOLDERS
            .iter()
            .map(|own| shared.join(own))
            .find(|folder| env.is_dir(folder))
            .map_or(Detection::Absent, Detection::Folder)
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        let entry = Self::entry(env);
        // An entry that starts the launch command is right, whatever else
        // the person set for the server. It is not written again.
        if let Lookup::Entry(found) = entry.lookup(env)?
            && difference(&found, launch).is_none()
        {
            return Ok(Change::AlreadyRight);
        }
        // A tool's folder is the tool's to make. Where even `~/.gemini` is
        // missing, Antigravity was installed and never started.
        let shared = env.home().join(SHARED_FOLDER);
        if !env.is_dir(&shared) {
            return Ok(Change::Manual(Manual {
                place: entry.file.display().to_string(),
                reason: format!(
                    "Antigravity has not made its folder {} yet: start Antigravity once and run \
                     `handoff init` again, or make the file yourself",
                    shared.display()
                ),
                entry: entry.snippet(&launch.entry()),
            }));
        }
        entry.register(env, &launch.entry())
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
            Ok(Lookup::Entry(found)) => match difference(&found, launch) {
                None => {
                    Verification::Registered(format!("{file} starts {}", launch.command_line()))
                }
                Some(why) => Verification::Different(format!(
                    "the server named {SERVER_NAME} in {file} is not the one `handoff init` \
                     writes: {why}"
                )),
            },
        }
    }

    /// The Antigravity app, which no file of the documentation reaches: the
    /// entry to paste into the file the app itself names.
    fn by_hand(&self, env: &Env, launch: &Launch) -> Option<Manual> {
        Some(Manual {
            place: APP_PLACE.to_owned(),
            reason: APP_REASON.to_owned(),
            entry: Self::entry(env).snippet(&launch.entry()),
        })
    }
}

/// How the entry `found` differs from the one that starts `launch`, in
/// words that end a line for `handoff doctor`. `None` when it starts
/// `launch`.
///
/// The entry was written by someone else, so nothing of it is shown as it
/// is, and no value of a variable is shown at all.
fn difference(found: &Json, launch: &Launch) -> Option<String> {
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
    if URL_MEMBERS.iter().any(|member| found.get(member).is_some()) {
        return Some(
            "it names a URL as well, and Antigravity's documentation does not say which of the \
             two is used"
                .to_owned(),
        );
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
