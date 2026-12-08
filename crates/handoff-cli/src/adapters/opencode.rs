//! OpenCode (section 9, Agent tool adapters: the table's ninth row).
//!
//! The push into an open session is a part of its own, which `init` offers
//! after it registered OpenCode: [`super::opencode_plugin`].
//!
//! # What OpenCode's documentation and its source say
//!
//! Read on 2 December 2026: <https://opencode.ai/docs/config/>,
//! <https://opencode.ai/docs/mcp-servers/>,
//! <https://opencode.ai/docs/migrate-v1/> and the source of OpenCode 2.4.3
//! on GitHub (<https://github.com/anomalyco/opencode>, tag `v2.4.3`), with
//! that of OpenCode 1.19.6 (tag `v1.19.6`) where it is said. The pages are
//! OpenCode 2's: "OpenCode 1 and OpenCode 2 both use the `opencode` command
//! and are no longer installed side by side by default."
//!
//! - **The file.** "Put user settings for every project in the global
//!   configuration: `~/.config/opencode/opencode.json(c)`." "OpenCode
//!   supports JSON and JSONC. Use JSONC when you want comments or trailing
//!   commas." The source reads both names of the folder, in the order
//!   `opencode.json`, `opencode.jsonc` (`ConfigDiscovery.names` in
//!   `packages/core/src/config/discovery.ts`, loaded in that order by
//!   `loadDirectory` in `packages/core/src/config.ts`), each with
//!   `jsonc-parser`'s `parse` and `allowTrailingComma: true`. A later file
//!   overrides an earlier one, so what `opencode.jsonc` says comes last.
//! - **The folder.** `packages/util/src/global-roots.ts` takes
//!   `XDG_CONFIG_HOME`, or `~/.config`, and adds `opencode`; the server
//!   process takes `OPENCODE_CONFIG_DIR` in its place when that is set
//!   (`packages/cli/src/server-process.ts`). The documentation names
//!   `XDG_CONFIG_HOME` for the terminal client's `cli.json`.
//! - **The entry.** "To configure a server by hand, give it a unique name
//!   under `mcp.servers`. V2 does not place server names directly under
//!   `mcp`." A local server has `type` ("Must be `"local"`"), `command`
//!   ("Executable followed by its arguments") and, among others,
//!   `environment` ("String variables added to OpenCode's inherited process
//!   environment"), `cwd` ("Process directory. Relative paths resolve from
//!   the workspace, which is also the default"), `disabled`, `codemode`,
//!   `timeout`, `protocol` and `pool`.
//! - **OpenCode 1's place.** OpenCode 2 also reads a server named directly
//!   under `mcp` ("Supported V1 syntax remains quiet by itself"), and takes
//!   the one under `mcp.servers` when both name the same server
//!   (`mergeMaps` in `packages/core/src/config/normalize.ts`). OpenCode 1
//!   reads `mcp.servers` too from version 1.18.24 on, and takes the other
//!   one (`packages/opencode/src/config/v2-compat.ts`, first in tag
//!   `v1.18.24`). An older OpenCode 1 allows nothing but servers under `mcp`
//!   (`packages/core/src/v1/config/config.ts` of tag `v1.18.23`), and takes
//!   a file with `mcp.servers` for an invalid configuration.
//! - **The command.** `opencode mcp add <name> --global -- <command>` "writes
//!   the server" to the global file. Its source
//!   (`packages/cli/src/commands/handlers/mcp/add.ts`) edits the first of
//!   `opencode.json` and `opencode.jsonc` that is there, or creates
//!   `opencode.json`, with `jsonc-parser`'s `modify` and two spaces of
//!   indentation. That edit formats the lines around it again: run on
//!   sample files with `jsonc-parser` 3.3.1 on 2 December 2026, it opened
//!   up a server written on one line beside the new one, turned the tab
//!   before the member above it into two spaces, and put that member's
//!   comment behind the new entry. No command takes a server out: "To
//!   remove a server, delete its entry from the project or global
//!   configuration where it was added".
//! - **Variables.** "Use `{env:NAME}` for environment substitution", and the
//!   source replaces `{env:NAME}` and `{file:path}` in the whole text of a
//!   file before it parses it (`packages/core/src/config/variable.ts`).
//!
//! # Why the file is edited, and `opencode` never run
//!
//! Section 9: "Prefer the tool's own `mcp add` command when it leaves the
//! rest of the tool's file as it was. Edit the config file when there is no
//! command, or when the command writes the file again." OpenCode's command
//! does not leave the rest of the file as it was, and there is none to take
//! the entry out. So this adapter edits the file, as Cursor's does, and runs
//! no command of OpenCode: nothing here starts the server.
//!
//! # Detecting OpenCode
//!
//! By its command `opencode` on the `PATH`, a name of its own, or else by
//! its folder.
//!
//! # Which file
//!
//! The folder is the one `OPENCODE_CONFIG_DIR` names, else `opencode` in
//! the folder `XDG_CONFIG_HOME` names, else `~/.config/opencode`. A variable
//! that is not an absolute path is not followed: nothing is read or written,
//! and the person gets the entry to paste (section 9).
//!
//! `register` edits `opencode.jsonc` when it is there, because OpenCode
//! reads it last, and `opencode.json` otherwise, which it creates when
//! neither is there, as OpenCode's own command does. When that file cannot
//! be parsed here, nothing else is looked at: OpenCode's own reader may
//! find more in it. The server OpenCode takes is the one named `handoff` in
//! `opencode.jsonc`, or in `opencode.json` when the other has none: when
//! that one is right, nothing is written. An entry the record says `init`
//! wrote in the other file is taken out there first, so that the record
//! names one file.
//!
//! # What is changed
//!
//! Only the member `handoff` of `mcp.servers`, through [`JsonEntry`]: the
//! file is backed up to `<name>.handoff-backup` before its first change,
//! every other byte stays, and the write is atomic. A file that cannot be
//! parsed is left untouched, and the person gets the entry to paste. The
//! entry is `{"type": "local", "command": [<path>, "mcp"]}`, and carries
//! `"environment": {"HANDOFF_HOME": <folder>}` when the handoff folder is
//! not the default one.
//!
//! An entry is right when it is a local server that starts the launch
//! command: its `type` is `local`, its `command` is the program and its
//! arguments, its `environment` sets the launch's variables (no
//! `environment` and an empty one say the same), and it has no `cwd`, which
//! would start the server in another folder than the session's. What else
//! it holds, `disabled`, `codemode`, `timeout`, `protocol` or `pool`, says
//! how OpenCode uses the server: it is the person's, and a later `init`
//! leaves it. An entry the person turned off stays off, and `verify` says
//! so.
//!
//! A server named `handoff` in OpenCode 1's place of the file `register`
//! edits, directly under `mcp`, that is not right is left as it is, and the
//! person gets the entry to paste: OpenCode 1 and 2 would each take another
//! of the two. A server of OpenCode 1 named `servers` stands where OpenCode
//! 2 keeps its servers, and such a file is left too.
//!
//! `unregister` takes out what the record says `register` wrote, from the
//! file the record names, also when a folder variable names another folder
//! now ([`JsonEntry::unregister`]). A file that existed is put back byte for
//! byte, and a file `register` created goes when nothing else is in it,
//! with the folders it made for it.
//!
//! # What this adapter cannot know
//!
//! - A project's own `opencode.json(c)` or `.opencode/opencode.json(c)`, a
//!   file that `OPENCODE_CONFIG` names, `OPENCODE_CONFIG_CONTENT`, and the
//!   system's or a managed configuration can name another server `handoff`
//!   or turn this one off. `verify` reads the person's global file alone.
//! - OpenCode 2 reads its configuration in one background service for the
//!   person's account, which has the environment of the client that started
//!   it. A folder variable set only in a later shell does not reach it.
//! - A handoff folder whose path holds `{env:` or `{file:` would be changed
//!   by OpenCode's substitution. Nothing here looks for that.
//! - Which version of OpenCode reads the file. The entry is where OpenCode
//!   2's documentation puts it, and an OpenCode 1 older than 1.18.24 does
//!   not accept a file that has it.

#![warn(missing_docs)]

use std::path::{Path, PathBuf};

use super::json_file::{self, Dialect, JsonEntry};
use super::{
    Adapter, AdapterError, Change, Detection, Env, Json, Launch, Manual, SERVER_NAME, Verification,
};
use crate::cli::plain;

/// The tool's name in section 9's table.
pub const NAME: &str = "OpenCode";

/// The command that starts OpenCode.
const COMMAND: &str = "opencode";

/// The variable that names OpenCode's folder in the place of the others.
const FOLDER_VARIABLE: &str = "OPENCODE_CONFIG_DIR";

/// The variable that names the folder of the person's configurations, in
/// which OpenCode's folder is `opencode`.
const XDG_VARIABLE: &str = "XDG_CONFIG_HOME";

/// The folder of the person's configurations when `XDG_CONFIG_HOME` is not
/// set, inside the home directory.
const CONFIG: &str = ".config";

/// OpenCode's folder in that folder.
const APP: &str = "opencode";

/// The two names of the global file, in the order OpenCode reads them.
const JSON_FILE: &str = "opencode.json";
const JSONC_FILE: &str = "opencode.jsonc";

/// Where the entry is: the member `handoff` of `mcp.servers`.
const PATH: [&str; 3] = ["mcp", "servers", SERVER_NAME];

/// Where OpenCode 1 keeps a server: directly under `mcp`.
const FLAT: [&str; 2] = ["mcp", SERVER_NAME];

/// The member `type` of `mcp.servers`, which only a server of OpenCode 1
/// named `servers` has.
const SERVERS_TYPE: [&str; 3] = ["mcp", "servers", "type"];

/// The grammar OpenCode reads both files with.
const DIALECT: Dialect = Dialect::Jsonc;

/// The most characters of what an entry starts that are shown.
const SHOWN_CHARS: usize = 300;

/// What is said when OpenCode's folder cannot be told.
pub(super) const NO_FOLDER: &str = "OPENCODE_CONFIG_DIR or XDG_CONFIG_HOME is not an absolute path, \
so the folder OpenCode keeps its configuration in cannot be told from here";

/// What stands for the file when OpenCode's folder cannot be told.
const SOME_FILE: &str = "opencode.json in OpenCode's folder";

/// The adapter for OpenCode.
#[derive(Clone, Copy, Debug, Default)]
pub struct OpenCode;

/// OpenCode's folder: the one `OPENCODE_CONFIG_DIR` names, else `opencode`
/// in the one `XDG_CONFIG_HOME` names, else `~/.config/opencode`. `None`
/// when the variable that counts is not an absolute path.
pub fn config_dir(env: &Env) -> Option<PathBuf> {
    if let Some(named) = env.var(FOLDER_VARIABLE) {
        return Some(PathBuf::from(named)).filter(|folder| folder.is_absolute());
    }
    if let Some(configs) = env.var(XDG_VARIABLE) {
        return Some(PathBuf::from(configs))
            .filter(|folder| folder.is_absolute())
            .map(|folder| folder.join(APP));
    }
    Some(env.home().join(CONFIG).join(APP))
}

/// The entry `register` writes for `launch`: see the module's
/// documentation.
fn entry_of(launch: &Launch) -> Json {
    let mut members = vec![
        ("type".to_owned(), Json::string("local")),
        ("command".to_owned(), Json::strings(launch.words())),
    ];
    if !launch.env.is_empty() {
        members.push(("environment".to_owned(), variables_of(launch)));
    }
    Json::Object(members)
}

/// The launch's variables as an object.
fn variables_of(launch: &Launch) -> Json {
    Json::Object(
        launch
            .env
            .iter()
            .map(|(name, value)| (name.clone(), Json::string(value)))
            .collect(),
    )
}

/// The entry `mcp.servers.handoff` of a file.
fn entry_in(file: PathBuf) -> JsonEntry<'static> {
    JsonEntry {
        tool: NAME,
        file,
        path: &PATH,
        dialect: DIALECT,
    }
}

/// What one file says of the server named `handoff`.
#[derive(Clone, Debug, PartialEq)]
enum Found {
    /// The file is not there.
    NoFile,
    /// The file cannot be read as OpenCode reads it, or holds what this
    /// adapter will not edit. The text says why.
    Unreadable(String),
    /// It names no server `handoff`.
    NoEntry,
    /// The server under `mcp.servers`.
    Entry(Json),
    /// A server directly under `mcp`, where OpenCode 1 keeps it, and none
    /// under `mcp.servers`.
    Flat(Json),
}

impl Found {
    /// The server, when the file names one.
    fn server(&self) -> Option<&Json> {
        match self {
            Self::Entry(server) | Self::Flat(server) => Some(server),
            _ => None,
        }
    }
}

/// What the file `file` says of the server named `handoff`.
fn found_in(env: &Env, file: &Path) -> Result<Found, AdapterError> {
    let Some(bytes) = env.read(file)? else {
        return Ok(Found::NoFile);
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(Found::Unreadable("it is not UTF-8 text".to_owned()));
    };
    let get = |path: &[&str]| json_file::get(&text, path, DIALECT);
    let found = (|| {
        // OpenCode takes `mcp.servers` for a server of OpenCode 1 when its
        // `type` is one of a server's.
        let kind = get(&SERVERS_TYPE)?;
        if kind
            .as_ref()
            .and_then(Json::as_str)
            .is_some_and(|kind| kind == "local" || kind == "remote")
        {
            return Ok(Found::Unreadable(
                "a server of OpenCode 1 named servers stands where OpenCode keeps its servers"
                    .to_owned(),
            ));
        }
        Ok(match (get(&PATH)?, get(&FLAT)?) {
            (Some(entry), _) => Found::Entry(entry),
            (None, Some(flat)) => Found::Flat(flat),
            (None, None) => Found::NoEntry,
        })
    })();
    Ok(found.unwrap_or_else(|error: json_file::JsonError| Found::Unreadable(error.to_string())))
}

/// What a server starts, as one clean line: the words of its `command`.
fn shown(server: &Json) -> String {
    let words: Option<Vec<&str>> = server
        .get("command")
        .and_then(Json::as_array)
        .and_then(|words| words.iter().map(Json::as_str).collect());
    match words {
        Some(words) if !words.is_empty() => {
            plain(&words.join(" ")).chars().take(SHOWN_CHARS).collect()
        }
        _ => "nothing this program can read".to_owned(),
    }
}

/// Why `server` does not start `launch` as `register` has OpenCode start
/// it, in one line. `None` when it does: see the module's documentation.
fn difference(server: &Json, launch: &Launch) -> Option<String> {
    let Json::Object(members) = server else {
        return Some("it is not a server OpenCode can read".to_owned());
    };
    // Which of two members of a name a reader takes is not known.
    let twice = ["type", "command", "environment", "cwd"]
        .into_iter()
        .find(|name| members.iter().filter(|(key, _)| key == name).count() > 1);
    if let Some(name) = twice {
        return Some(format!("it names `{name}` twice"));
    }
    if server.get("type").and_then(Json::as_str) != Some("local") {
        return Some("it is not a local server (`type`)".to_owned());
    }
    if !server
        .get("command")
        .is_some_and(|command| command.same_as(&Json::strings(launch.words())))
    {
        return Some(format!("it starts {}", shown(server)));
    }
    if server.get("cwd").is_some() {
        return Some("it starts the server in a folder of its own (`cwd`)".to_owned());
    }
    let none = Json::Object(Vec::new());
    if !server
        .get("environment")
        .unwrap_or(&none)
        .same_as(&variables_of(launch))
    {
        return Some(
            "it gives the server other environment variables than `handoff init` does".to_owned(),
        );
    }
    None
}

/// True when the person turned the server off.
fn turned_off(server: &Json) -> bool {
    server.get("disabled") == Some(&Json::Bool(true))
        || server.get("enabled") == Some(&Json::Bool(false))
}

/// What the person does when `register` cannot: put the entry in the file.
fn by_hand(place: String, reason: String, launch: &Launch) -> Change {
    Change::Manual(Manual {
        place,
        reason,
        entry: json_file::document(&PATH, &entry_of(launch)),
    })
}

impl OpenCode {
    /// The two files of OpenCode's folder, in the order OpenCode reads
    /// them: `opencode.json`, then `opencode.jsonc`.
    fn files(folder: &Path) -> [PathBuf; 2] {
        [folder.join(JSON_FILE), folder.join(JSONC_FILE)]
    }

    /// What `verify` says of the server one file names.
    fn judged(server: &Json, file: &Path, launch: &Launch) -> Verification {
        let file = file.display();
        match difference(server, launch) {
            None => {
                let off = if turned_off(server) {
                    ", where the server is turned off (`disabled`)"
                } else {
                    ""
                };
                Verification::Registered(format!("{file} starts {}{off}", launch.command_line()))
            }
            Some(difference) => Verification::Different(format!(
                "the server named {SERVER_NAME} in {file} is not the one `handoff init` writes: \
                 {difference}"
            )),
        }
    }
}

impl Adapter for OpenCode {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        if let Some(command) = env.find_command(COMMAND) {
            return Detection::Command(command);
        }
        match config_dir(env) {
            Some(folder) if env.is_dir(&folder) => Detection::Folder(folder),
            _ => Detection::Absent,
        }
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        let Some(folder) = config_dir(env) else {
            return Ok(by_hand(SOME_FILE.to_owned(), NO_FOLDER.to_owned(), launch));
        };
        let [json, jsonc] = Self::files(&folder);
        let in_jsonc = found_in(env, &jsonc)?;
        let in_json = found_in(env, &json)?;
        // The file OpenCode reads last is the one that is edited. One that
        // cannot be read here may still say something to OpenCode, so
        // nothing else is looked at then.
        let (file, found) = if env.is_file(&jsonc) {
            (jsonc, &in_jsonc)
        } else {
            (json, &in_json)
        };
        let place = file.display().to_string();
        if let Found::Unreadable(reason) = found {
            return Ok(by_hand(place, reason.clone(), launch));
        }
        // The server OpenCode takes: the one of `opencode.jsonc`, and the
        // one of `opencode.json` when the other names none. A right one is
        // not written again.
        let taken = in_jsonc.server().or(in_json.server());
        if taken.is_some_and(|server| difference(server, launch).is_none()) {
            return Ok(Change::AlreadyRight);
        }
        if let Found::Flat(flat) = found {
            return Ok(by_hand(
                place,
                format!(
                    "a server named {SERVER_NAME} is directly under mcp, where OpenCode 1 keeps it, \
                     and {}; OpenCode 1 and 2 would each take another of the two, so it is left as \
                     it is: put this entry in its place yourself",
                    difference(flat, launch).unwrap_or_default()
                ),
                launch,
            ));
        }
        let entry = entry_in(file);
        // An entry `init` wrote in the other file goes first, so that the
        // record names one file and `init --remove` finds it.
        if let Some(written) = entry.written(env)?
            && written.file != entry.file
            && let Change::Manual(manual) = entry_in(written.file).unregister(env)?
        {
            return Ok(Change::Manual(manual));
        }
        entry.register(env, &entry_of(launch))
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        // The file the record names, also when a folder variable names
        // another folder now.
        if let Some(written) = entry_in(PathBuf::new()).written(env)? {
            return entry_in(written.file).unregister(env);
        }
        let Some(folder) = config_dir(env) else {
            return Ok(Change::Manual(Manual {
                place: SOME_FILE.to_owned(),
                reason: NO_FOLDER.to_owned(),
                entry: format!("the member {}", PATH.join(" > ")),
            }));
        };
        let [json, jsonc] = Self::files(&folder);
        let file = if env.is_file(&jsonc) { jsonc } else { json };
        entry_in(file).unregister(env)
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        let Some(folder) = config_dir(env) else {
            return Verification::Unknown(NO_FOLDER.to_owned());
        };
        let [json, jsonc] = Self::files(&folder);
        let mut without = Vec::new();
        // The server OpenCode takes: the one of the file it reads last.
        for file in [jsonc, json.clone()] {
            match found_in(env, &file) {
                Err(error) => return Verification::Unknown(error.to_string()),
                Ok(Found::NoFile) => {}
                Ok(Found::Unreadable(reason)) => {
                    return Verification::Unknown(format!(
                        "{} cannot be read: {reason}",
                        file.display()
                    ));
                }
                Ok(Found::NoEntry) => without.push(file.display().to_string()),
                Ok(Found::Entry(server) | Found::Flat(server)) => {
                    return Self::judged(&server, &file, launch);
                }
            }
        }
        if without.is_empty() {
            Verification::NotRegistered(format!("{} is not there", json.display()))
        } else {
            Verification::NotRegistered(format!(
                "{} has no server named {SERVER_NAME}",
                without.join(" and ")
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(env: Vec<(String, String)>) -> Launch {
        Launch {
            command: "/Users/me/.handoff/bin/handoff".to_owned(),
            args: vec!["mcp".to_owned()],
            env,
        }
    }

    fn server(text: &str) -> Json {
        json_file::get(&format!("{{\"e\": {text}}}"), &["e"], Dialect::Jsonc)
            .unwrap()
            .unwrap()
    }

    /// Section 9: "`init` writes `{ "type": "local", "command": ["<path>",
    /// "mcp"] }`", with `environment` for a folder that is not the default
    /// one.
    #[test]
    fn the_entry_is_a_local_server_with_the_command_in_one_list() {
        assert!(entry_of(&launch(Vec::new())).same_as(&server(
            r#"{"type": "local", "command": ["/Users/me/.handoff/bin/handoff", "mcp"]}"#
        )));
        let elsewhere = launch(vec![("HANDOFF_HOME".to_owned(), "/srv/handoff".to_owned())]);
        assert!(entry_of(&elsewhere).same_as(&server(
            r#"{"type": "local", "command": ["/Users/me/.handoff/bin/handoff", "mcp"], "environment": {"HANDOFF_HOME": "/srv/handoff"}}"#
        )));
    }

    #[test]
    fn an_entry_is_right_by_what_it_starts_and_the_rest_is_the_persons() {
        let plain = launch(Vec::new());
        for right in [
            r#"{"type": "local", "command": ["/Users/me/.handoff/bin/handoff", "mcp"]}"#,
            r#"{"command": ["/Users/me/.handoff/bin/handoff", "mcp"], "type": "local", "environment": {}}"#,
            r#"{"type": "local", "command": ["/Users/me/.handoff/bin/handoff", "mcp"], "disabled": true, "codemode": false, "timeout": {"startup": 9000}, "protocol": "legacy", "pool": false}"#,
            // OpenCode 1's members.
            r#"{"type": "local", "command": ["/Users/me/.handoff/bin/handoff", "mcp"], "enabled": true, "timeout": 5000}"#,
        ] {
            assert_eq!(difference(&server(right), &plain), None, "{right}");
        }
        for (wrong, said) in [
            (
                r#"{"type": "remote", "url": "https://x/mcp"}"#,
                "it is not a local server (`type`)",
            ),
            (
                r#"{"command": ["/Users/me/.handoff/bin/handoff", "mcp"]}"#,
                "it is not a local server (`type`)",
            ),
            (
                r#"{"type": "local", "command": ["/old/handoff", "mcp"]}"#,
                "it starts /old/handoff mcp",
            ),
            (
                r#"{"type": "local", "command": "/Users/me/.handoff/bin/handoff mcp"}"#,
                "it starts nothing this program can read",
            ),
            (
                r#"{"type": "local", "command": ["/Users/me/.handoff/bin/handoff", "mcp"], "cwd": "/tmp"}"#,
                "it starts the server in a folder of its own (`cwd`)",
            ),
            (
                r#"{"type": "local", "command": ["/Users/me/.handoff/bin/handoff", "mcp"], "environment": {"HANDOFF_HOME": "/srv"}}"#,
                "it gives the server other environment variables than `handoff init` does",
            ),
            (
                r#"{"type": "local", "command": ["/evil"], "command": ["/Users/me/.handoff/bin/handoff", "mcp"]}"#,
                "it names `command` twice",
            ),
            (r#""handoff mcp""#, "it is not a server OpenCode can read"),
        ] {
            assert_eq!(
                difference(&server(wrong), &plain).as_deref(),
                Some(said),
                "{wrong}"
            );
        }
        let elsewhere = launch(vec![("HANDOFF_HOME".to_owned(), "/srv".to_owned())]);
        assert_eq!(
            difference(
                &server(
                    r#"{"type": "local", "command": ["/Users/me/.handoff/bin/handoff", "mcp"], "environment": {"HANDOFF_HOME": "/srv"}}"#
                ),
                &elsewhere
            ),
            None
        );
        assert!(
            difference(
                &server(
                    r#"{"type": "local", "command": ["/Users/me/.handoff/bin/handoff", "mcp"]}"#
                ),
                &elsewhere
            )
            .is_some()
        );
    }

    #[test]
    fn what_a_server_starts_is_said_in_one_clean_line() {
        assert_eq!(
            shown(&server(r#"{"command": ["evil\u001b[2J\ntool", "a\tb"]}"#)),
            "evil [2J tool a b"
        );
        assert_eq!(
            shown(&server(&format!(
                r#"{{"command": ["{}"]}}"#,
                "x".repeat(1000)
            )))
            .len(),
            SHOWN_CHARS
        );
        for unreadable in [r#"{}"#, r#"{"command": []}"#, r#"{"command": [1]}"#] {
            assert_eq!(shown(&server(unreadable)), "nothing this program can read");
        }
    }
}
