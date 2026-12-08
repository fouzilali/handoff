//! Muse Code (section 9, Agent tool adapters: the table's tenth row).
//!
//! # What Muse Code's documentation says
//!
//! Read on 2 December 2026: <https://dev.meta.ai/docs/muse-code>,
//! <https://dev.meta.ai/docs/muse-code/extending>,
//! <https://dev.meta.ai/docs/muse-code/configuration> and the changelog up
//! to version 1.4.25, <https://dev.meta.ai/docs/muse-code/changelog>; and
//! the SDK the Muse Code page links to,
//! <https://github.com/meta-models/muse-code-sdk>. Muse Code's own source
//! is not public.
//!
//! - **The file.** "User settings live at `~/.config/muse/settings.json`."
//!   It holds, among other settings, "MCP servers". The changelog speaks of
//!   the settings "stored in `~/.config/muse`, `~/.config/tbh` or the same
//!   folders under `XDG_CONFIG_HOME`" (1.4.10), and a test of the SDK says
//!   "the host reads exactly this file (env XDG_CONFIG_HOME +
//!   /muse/settings.json)".
//! - **`schema_version`.** "`settings.json` must set `"schema_version": 1`.
//!   A file that omits that key fails every command at startup with
//!   `malformed settings file`. An unrecognized value fails with
//!   `unsupported settings schema version`. A missing file is fine, because
//!   Muse Code applies defaults. Create the file only when you have
//!   something to set, and always include `"schema_version": 1`."
//! - **The entry.** "Declare servers in the `mcp_servers` block of your
//!   settings file. Each server takes a `transport`: either `stdio` (with
//!   `command`, `args`, and `env`) or `streamable_http` (with `url` and
//!   `headers`). Every server also takes `enabled` and `mode`." The page's
//!   example is `{ "mcp_servers": { "my-tools": { "transport": "stdio",
//!   "command": "my-mcp-server", "args": [] } } }`.
//! - **A required server.** "A server's `mode` defaults to `required`. If a
//!   required server fails to start, the whole run aborts. Set `mode` to
//!   `optional` for a server that Muse Code should skip with a warning when
//!   it's unavailable." No `mode` is written here (section 9).
//! - **Variables.** "Server configs support `${VAR}` environment-variable
//!   interpolation", and the changelog of 1.4.4: "write `$$` for a literal
//!   `$`".
//! - **Muse Code's commands.** The changelog of 1.4.15: "`muse mcp add` and
//!   `muse mcp add-json` save MCP servers to user settings or the project
//!   file", and "`muse mcp remove` deletes MCP servers from user settings or
//!   the project file". Nothing says whether they leave the rest of the file
//!   as it was. So the file is edited, as for Amp (section 9).
//! - **The other key.** The changelog of 0.2.1: "Settings accept the
//!   standard `mcpServers` key, matching the common ecosystem format." Only
//!   `mcp_servers`, the key the documentation names, is read or written
//!   here.
//! - **Trust.** The changelog of 1.4.15: "Sessions in workspaces the user
//!   has not trusted no longer start any MCP servers."
//! - **Comments.** Nothing says whether the file may hold comments. It is
//!   read as JSONC here, as for Cursor: comments and a comma after a last
//!   member are kept, and none is ever written.
//!
//! # Detecting Muse Code
//!
//! By its command `muse` ("It puts a native `muse` binary on your path"),
//! or by its folder: `muse` in the folder `XDG_CONFIG_HOME` names, and
//! `~/.config/muse` otherwise. The command is never run, so another program
//! of that name does no harm: `init` lists what it found and asks before it
//! registers anything.
//!
//! An `XDG_CONFIG_HOME` that is not an absolute path is not followed
//! (section 9). Nothing is read or written then, such a folder does not
//! show Muse Code, and the person gets the entry to paste
//! ([`Change::Manual`]).
//!
//! # What is changed
//!
//! Only the member `mcp_servers.handoff` of `settings.json`, through
//! [`JsonEntry`]: the file is backed up to `settings.json.handoff-backup`
//! before its first change, every other byte stays, and the write is
//! atomic. The entry is `{"transport": "stdio", "command": <path>, "args":
//! ["mcp"]}`, with `"env": {"HANDOFF_HOME": <folder>}` for a handoff folder
//! that is not the default one.
//!
//! - **A file without `"schema_version": 1`** is one Muse Code cannot read.
//!   It is left untouched, and the person gets the entry to paste.
//! - **A file that is missing** is created holding `"schema_version": 1`
//!   beside the entry ([`JsonEntry::register_with_blank`]). `unregister`
//!   deletes it again when it holds nothing else.
//! - **A launch Muse Code would change**, because a `$` is in the path of
//!   the binary or of the handoff folder, is not written: the person gets
//!   the entry to paste and is told why.
//! - A file that cannot be parsed is left untouched, and the person gets the
//!   entry to paste.
//!
//! An entry is right when it is a stdio server that starts the launch
//! command: its `transport` is `stdio`, and its `command`, `args` and `env`
//! are the launch's ([`starts`]). What else a person set for it (`enabled`,
//! `mode`, `framing`) says nothing about what is started and is left alone.
//!
//! No command of Muse Code is ever run, so nothing here starts the server.

#![warn(missing_docs)]

use std::path::{Path, PathBuf};

use super::json_file::{self, Dialect, JsonEntry, Lookup};
use super::{
    Adapter, AdapterError, Change, Detection, Env, Json, Launch, Manual, SERVER_NAME, Verification,
    started_by, starts,
};

/// The tool's name in section 9's table.
const NAME: &str = "Muse Code";

/// Muse Code's command. It is looked for, never run.
const COMMAND: &str = "muse";

/// The variable that names the folder of the user's configuration, in
/// which Muse Code's folder is.
const CONFIG_VARIABLE: &str = "XDG_CONFIG_HOME";

/// The folder of the user's configuration in the home directory, when that
/// variable names none.
const CONFIG: &str = ".config";

/// Muse Code's folder in that folder.
const FOLDER: &str = "muse";

/// The file in it that holds the settings, the MCP servers among them.
const FILE: &str = "settings.json";

/// Where the entry is in that file.
const PATH: [&str; 2] = ["mcp_servers", SERVER_NAME];

/// The member that says which layout the settings have, and the one value
/// of it that Muse Code reads.
const SCHEMA: (&str, &str) = ("schema_version", "1");

/// What a settings file that `init` creates holds besides the entry.
const BLANK: &str = "{\n  \"schema_version\": 1\n}\n";

/// The grammar the file is read with.
const DIALECT: Dialect = Dialect::Jsonc;

/// What is said when Muse Code's folder cannot be told.
const NO_FOLDER: &str = "XDG_CONFIG_HOME is not an absolute path, so the folder Muse Code keeps its \
settings in cannot be told from here";

/// What stands for the file when its folder cannot be told.
const SOME_FILE: &str = "settings.json in Muse Code's folder";

/// The adapter for Muse Code.
#[derive(Clone, Copy, Debug, Default)]
pub struct MuseCode;

impl MuseCode {
    /// Muse Code's folder: `muse` in the folder `XDG_CONFIG_HOME` names, and
    /// `~/.config/muse` otherwise. `None` when the variable is set to
    /// something that is not an absolute path.
    fn folder(env: &Env) -> Option<PathBuf> {
        match env.var(CONFIG_VARIABLE) {
            Some(named) => Some(PathBuf::from(named))
                .filter(|config| config.is_absolute())
                .map(|config| config.join(FOLDER)),
            None => Some(env.home().join(CONFIG).join(FOLDER)),
        }
    }

    /// The entry `mcp_servers.handoff` of that file.
    fn entry(file: PathBuf) -> JsonEntry<'static> {
        JsonEntry {
            tool: NAME,
            file,
            path: &PATH,
            dialect: DIALECT,
        }
    }

    /// The answer for a registration the person does by hand: the whole
    /// file, with `"schema_version": 1` and the entry.
    fn paste(place: &Path, reason: String, launch: &Launch) -> Change {
        Change::Manual(Manual {
            place: place.display().to_string(),
            reason,
            entry: pasted(launch),
        })
    }
}

/// The entry `init` writes: a stdio server that starts `launch`.
fn value(launch: &Launch) -> Json {
    let mut members = vec![("transport".to_owned(), Json::string("stdio"))];
    if let Json::Object(rest) = launch.entry() {
        members.extend(rest);
    }
    Json::Object(members)
}

/// A whole settings file with just `"schema_version": 1` and the entry, for
/// the person to paste.
fn pasted(launch: &Launch) -> String {
    match json_file::set(BLANK, &PATH, &value(launch), DIALECT) {
        Ok(json_file::Set::Added { text, .. }) => text,
        // The blank is fixed text that holds no server, so this is not
        // reached. The entry alone is still what the person needs.
        _ => json_file::document(&PATH, &value(launch)),
    }
}

/// True when `entry` is a stdio server that starts `launch`: see the
/// module's documentation.
fn is_right(entry: &Json, launch: &Launch) -> bool {
    entry.get("transport").and_then(Json::as_str) == Some("stdio") && starts(entry, launch)
}

/// True when the settings say they are in the layout Muse Code reads:
/// `"schema_version": 1`.
fn readable_by_muse(text: &str) -> bool {
    matches!(
        json_file::get(text, &[SCHEMA.0], DIALECT),
        Ok(Some(Json::Number(number))) if number == SCHEMA.1
    )
}

/// Why `init` does not write the settings in `file`: they do not say
/// `"schema_version": 1`.
fn unreadable_by_muse(file: &Path) -> String {
    format!(
        "{} does not hold \"schema_version\": 1, without which every command of Muse Code \
         fails; add it, with this entry",
        file.display()
    )
}

/// Why Muse Code would not keep `launch` as it is, when it would not: a `$`
/// in it, which Muse Code reads as the start of a variable.
fn not_kept_by_muse(launch: &Launch) -> Option<String> {
    let values = launch.env.iter().map(|(_, value)| value.as_str());
    launch
        .words()
        .into_iter()
        .chain(values)
        .any(|text| text.contains('$'))
        .then(|| {
            "Muse Code replaces `${NAME}` in a server's configuration with an environment \
             variable and reads `$$` as one `$`, and the path of the handoff folder holds a `$`: \
             Muse Code would change the entry when it reads it, so use a handoff folder without \
             one"
            .to_owned()
        })
}

impl Adapter for MuseCode {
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
        let Some(folder) = Self::folder(env) else {
            return Ok(Self::paste(
                Path::new(SOME_FILE),
                NO_FOLDER.to_owned(),
                launch,
            ));
        };
        let entry = Self::entry(folder.join(FILE));
        if let Some(bytes) = env.read(&entry.file)? {
            let readable = std::str::from_utf8(&bytes).is_ok_and(readable_by_muse);
            if !readable {
                // Not Muse Code's layout, or not JSON at all: left untouched.
                let reason = match entry.lookup(env)? {
                    Lookup::Unreadable(reason) => reason,
                    _ => unreadable_by_muse(&entry.file),
                };
                return Ok(Self::paste(&entry.file, reason, launch));
            }
        }
        // An entry that starts the launch command is right, whatever else
        // the person set for the server. It is not written again.
        if let Lookup::Entry(found) = entry.lookup(env)?
            && is_right(&found, launch)
        {
            return Ok(Change::AlreadyRight);
        }
        if let Some(reason) = not_kept_by_muse(launch) {
            return Ok(Self::paste(&entry.file, reason, launch));
        }
        entry.register_with_blank(env, &value(launch), BLANK)
    }

    /// Takes the entry out of the file the record says `register` wrote it
    /// to (section 9: "`init --remove` takes each part from the file the
    /// record names, also when a folder variable names another folder
    /// now"), and the file with it when `register` created it and nothing
    /// but `"schema_version": 1` is left.
    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        match Self::folder(env) {
            Some(folder) => {
                Self::entry(folder.join(FILE)).unregister_where_written_with_blank(env, BLANK)
            }
            None => match Self::entry(PathBuf::new()).written(env)? {
                Some(written) => Self::entry(written.file).unregister_with_blank(env, BLANK),
                None => Ok(Change::Manual(Manual {
                    place: SOME_FILE.to_owned(),
                    reason: NO_FOLDER.to_owned(),
                    entry: format!("the member {}", PATH.join(" > ")),
                })),
            },
        }
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        let Some(folder) = Self::folder(env) else {
            return Verification::Unknown(NO_FOLDER.to_owned());
        };
        let entry = Self::entry(folder.join(FILE));
        let file = entry.file.display();
        let found = match entry.lookup(env) {
            Err(error) => return Verification::Unknown(error.to_string()),
            Ok(Lookup::NoFile) => {
                return Verification::NotRegistered(format!("{file} is not there"));
            }
            Ok(Lookup::Unreadable(reason)) => {
                return Verification::Unknown(format!("{file} cannot be read: {reason}"));
            }
            Ok(found) => found,
        };
        // Muse Code reads nothing of a file without `"schema_version": 1`.
        let readable = matches!(env.read(&entry.file), Ok(Some(bytes))
            if std::str::from_utf8(&bytes).is_ok_and(readable_by_muse));
        if !readable {
            return Verification::Unknown(format!(
                "{file} does not hold \"schema_version\": 1, so Muse Code reads none of it"
            ));
        }
        match found {
            Lookup::Entry(found) if is_right(&found, launch) => {
                Verification::Registered(format!("{file} starts {}", launch.command_line()))
            }
            Lookup::Entry(found) => Verification::Different(format!(
                "the server named {SERVER_NAME} in {file} is not the one `handoff init` writes: \
                 {}",
                match found.get("transport").and_then(Json::as_str) {
                    Some("stdio") => format!("it starts {}", started_by(&found)),
                    _ => "it is not a stdio server".to_owned(),
                }
            )),
            _ => Verification::NotRegistered(format!("{file} has no server named {SERVER_NAME}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(command: &str, folder: Option<&str>) -> Launch {
        Launch {
            command: command.to_owned(),
            args: vec!["mcp".to_owned()],
            env: folder
                .map(|folder| vec![("HANDOFF_HOME".to_owned(), folder.to_owned())])
                .unwrap_or_default(),
        }
    }

    #[test]
    fn the_entry_is_a_stdio_server_with_the_launch_command_and_nothing_else() {
        let plain = launch("/Users/me/.handoff/bin/handoff", None);
        assert_eq!(
            value(&plain),
            Json::Object(vec![
                ("transport".to_owned(), Json::string("stdio")),
                (
                    "command".to_owned(),
                    Json::string("/Users/me/.handoff/bin/handoff")
                ),
                ("args".to_owned(), Json::strings(["mcp"])),
            ])
        );
        assert!(is_right(&value(&plain), &plain));
        let moved = launch("/srv/handoff/bin/handoff", Some("/srv/handoff"));
        assert_eq!(
            value(&moved).get("env"),
            Some(&Json::Object(vec![(
                "HANDOFF_HOME".to_owned(),
                Json::string("/srv/handoff")
            )]))
        );
        assert!(is_right(&value(&moved), &moved));
        assert!(!is_right(&value(&moved), &plain));
    }

    #[test]
    fn what_the_person_pastes_is_a_whole_file_that_muse_code_reads() {
        let text = pasted(&launch("/Users/me/.handoff/bin/handoff", None));
        assert_eq!(
            text,
            "{\n  \"schema_version\": 1,\n  \"mcp_servers\": {\n    \"handoff\": {\n      \
             \"transport\": \"stdio\",\n      \"command\": \"/Users/me/.handoff/bin/handoff\",\n      \
             \"args\": [\"mcp\"]\n    }\n  }\n}\n"
        );
        assert!(readable_by_muse(&text));
    }

    #[test]
    fn only_schema_version_1_is_the_layout_muse_code_reads() {
        for (text, readable) in [
            (BLANK, true),
            ("{\"schema_version\":1,\"tui\":{}}", true),
            ("// mine\n{\"schema_version\": 1,}", true),
            ("{}", false),
            ("", false),
            ("{\"schema_version\": 2}", false),
            ("{\"schema_version\": \"1\"}", false),
            ("{\"schema_version\": 1.0}", false),
            ("{\"settings\": {\"schema_version\": 1}}", false),
            ("not json", false),
        ] {
            assert_eq!(readable_by_muse(text), readable, "{text:?}");
        }
    }

    #[test]
    fn a_dollar_sign_anywhere_in_the_launch_is_not_kept() {
        assert_eq!(
            not_kept_by_muse(&launch("/Users/me/.handoff/bin/handoff", None)),
            None
        );
        assert_eq!(
            not_kept_by_muse(&launch("/srv/hand-off/bin/handoff", Some("/srv/hand-off"))),
            None
        );
        for unkept in [
            launch("/Users/a$b/.handoff/bin/handoff", None),
            launch("/srv/handoff/bin/handoff", Some("/srv/${x}")),
            launch("/srv/$$/bin/handoff", Some("/srv/$$")),
        ] {
            let reason = not_kept_by_muse(&unkept).expect("a reason");
            assert!(reason.contains("`$`"), "{reason}");
        }
    }
}
