//! What `init` registered, so that `init --remove` can take exactly that
//! away (section 9, Agent tool adapters).
//!
//! # The file
//!
//! `state/adapters.json` in the handoff folder, mode 0600, written
//! atomically:
//!
//! ```json
//! {"v":1,"tools":{"Cursor":{"mcpServers.handoff#file":"/Users/me/.cursor/mcp.json"}},"files":{"/Users/me/.cursor/mcp.json":{"created":true,"folders":["/Users/me/.cursor"]}}}
//! ```
//!
//! `tools` has one member for each tool `init` registered, under the name
//! the adapter gives itself ([`super::Adapter::name`]). A tool that is not
//! there was not registered by `init`: an entry a person wrote by hand is
//! never recorded.
//!
//! `files` has one member for each file of a tool that `init` has changed
//! and not yet taken its parts out of again, under the file's path. It is
//! left out when there is none.
//!
//! # Notes
//!
//! The value of a tool is its [`Note`]: a few named texts that the tool's
//! adapter writes when it registers and reads when it unregisters. An
//! adapter keeps there what it needs to undo exactly what it did, part by
//! part, and nothing else: which file it changed, the bytes it put in,
//! which of two parts it added, which objects it created around an entry,
//! and an entry or a skill of the person's own that it replaced (section 9:
//! "The record keeps what was replaced, and `init --remove` puts it back in
//! the place of what `init` wrote").
//! The names are the adapter's own. What `init` writes holds no key: an
//! entry is a path and `mcp`, with `HANDOFF_HOME` for a folder that is not
//! the default one. But the bytes a note keeps of a change (`#inserted`,
//! `#removed`) are the tool's file as it stood around the entry, and so may
//! hold what the person wrote there, such as a comment at the end of the
//! line before. And what a note keeps of the person's own (`#replaced`,
//! `replaced`) is the person's entry itself, which may hold a token. The
//! record is therefore kept as closed as the handoff folder: mode 0600.
//!
//! - **An entry of a JSON file** (Cursor, Gemini CLI, Antigravity, Amp, Pi's
//!   server, Kimi Code and Muse Code), named after the entry's path joined
//!   with dots, `mcpServers.handoff`, `mcp_servers.handoff` or
//!   `amp.mcpServers.handoff`: `#file`, the file; `#value`, the value that
//!   was written, as one line of JSON; `#inserted` and `#removed`, the bytes
//!   that were put in and the bytes they took the place of; `#created`, the
//!   path of the outermost object `register` created on the way to the
//!   entry, as one line of JSON (`["mcpServers"]`, or `[]` for the
//!   document), left out when there was none; `#replaced`, the bytes of the
//!   value of an entry of the person's own that the entry took the place
//!   of, left out when there was none.
//! - **The Claude Code hooks**, under `Claude Code hooks`: `file`, the
//!   settings file; and for each event `<event>#inserted`,
//!   `<event>#removed`, `<event>#value`, the group that was put in as one
//!   line of JSON, and `<event>#created`, the last one the path of the
//!   outermost container created for the hook (`["hooks","SessionStart"]`,
//!   `["hooks"]` or `[]`).
//! - **The Codex hooks**, under `Codex hooks`: the same members, with
//!   `file` the `hooks.json` in Codex's folder.
//! - **The Antigravity hooks**, under `Antigravity hooks`: those of an
//!   entry of a JSON file, for the member `handoff` of
//!   `~/.gemini/config/hooks.json`.
//! - **The Kimi Code hook**, under `Kimi Code hook`: `file`, the
//!   `config.toml` it is in; `UserPromptSubmit#inserted`, the bytes of the
//!   table of `[[hooks]]` that were put in; and `UserPromptSubmit#command`,
//!   the command that was written.
//! - **A table of a TOML file** (Codex, Grok Build), named after the
//!   table's path joined with dots, `mcp_servers.handoff`: `#file`, the
//!   file; `#inserted`, the bytes that were put in; and `#replaced`, the
//!   lines of an entry of the person's own that the table took the place
//!   of, as one line of JSON: each run of lines with its bytes, its place
//!   counted from the start and from the end of the text it was cut from,
//!   and the line above and the line below it there. It is left out when
//!   there was none.
//! - **Pi**: the texts of its server's JSON entry when `register` wrote it,
//!   and `skill`, the skill's file when `register` wrote it, with
//!   `skill#text`, the text of the skill it wrote there, and
//!   `skill#replaced`, the bytes of a skill of the person's own that it
//!   replaced there, in hex.
//! - **Pi's extension**, under `Pi extension`: `file`, the extension's file
//!   that was written, `text`, the text written there, and `replaced`, the
//!   bytes of a file of the person's own that it took the place of, in hex,
//!   left out when there was none.
//! - **Claude Code**: `file`, the `.claude.json` that `claude mcp add`
//!   changed, `value`, the entry as `claude` saved it there, as one line
//!   of JSON, and `replaced`, a server of the person's own that `claude`
//!   took out for it, as one line of JSON.
//!
//! # Files
//!
//! The value of a file is what [`super::Env`] did to it ([`Touched`]):
//! whether there was no such file before `init` wrote it (`created`), and
//! the folders above it that `init` made for it (`folders`, outermost
//! first, left out when there is none). With it a later run knows that a
//! file is one `init` created, which has no backup (section 9: "a file that
//! did not exist does not exist"), and that the backup of a file `init`
//! changed before is not to be written again (section 9: "never replaced").
//!
//! When the last tool and the last file are forgotten the record's file is
//! deleted, so a folder that `init --remove` cleaned holds no record at
//! all.

#![warn(missing_docs)]

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths::{Home, create_private_dir, write_private};

/// The name of the record in `state/`.
const FILE_NAME: &str = "adapters.json";

/// The version of the record's layout that this code reads and writes.
const VERSION: u32 = 1;

/// Why the record could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    /// The file system refused.
    #[error("the record of registered tools {path:?}: {source}")]
    Io {
        /// The record's file.
        path: PathBuf,
        /// What the file system said.
        #[source]
        source: io::Error,
    },
    /// The file is there and is not a record. It is left as it is.
    #[error("the record of registered tools {path:?} cannot be read: {reason}")]
    Malformed {
        /// The record's file.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
}

/// What one adapter remembers about what it registered: a few named texts.
/// See the module's documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Note(BTreeMap<String, String>);

impl Note {
    /// A note that holds nothing yet. Recording it still says that the tool
    /// was registered.
    pub fn new() -> Self {
        Self::default()
    }

    /// The text kept under `name`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    /// Keeps `text` under `name`, in place of what was there.
    pub fn set(&mut self, name: &str, text: impl Into<String>) {
        self.0.insert(name.to_owned(), text.into());
    }

    /// Takes away what is kept under `name`, and returns it.
    pub fn remove(&mut self, name: &str) -> Option<String> {
        self.0.remove(name)
    }

    /// True when the note holds nothing.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// What `init` did to one file of a tool, beyond the parts a note names.
/// See the module's documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Touched {
    /// True when there was no such file before `init` wrote it.
    pub created: bool,
    /// The folders above the file that `init` created for it, the outermost
    /// first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
}

/// The file as it is stored.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    v: u32,
    tools: BTreeMap<String, Note>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    files: BTreeMap<String, Touched>,
}

/// The record of what `init` registered. It is only a path: making one
/// touches nothing on disk, and every call reads the file again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    file: PathBuf,
}

impl Record {
    /// The record of a handoff folder: `state/adapters.json` in it.
    pub fn of(home: &Home) -> Self {
        Self {
            file: home.state_dir().join(FILE_NAME),
        }
    }

    /// A record kept in this file, for a test.
    pub fn at(file: PathBuf) -> Self {
        Self { file }
    }

    /// The record's file.
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// The names of the tools `init` registered, sorted.
    pub fn tools(&self) -> Result<Vec<String>, RecordError> {
        Ok(self.load()?.tools.into_keys().collect())
    }

    /// The note of a tool, when `init` registered it.
    pub fn get(&self, tool: &str) -> Result<Option<Note>, RecordError> {
        Ok(self.load()?.tools.remove(tool))
    }

    /// Records that `tool` is registered, with this note in place of the one
    /// it had.
    pub fn put(&self, tool: &str, note: &Note) -> Result<(), RecordError> {
        let mut stored = self.load()?;
        stored.tools.insert(tool.to_owned(), note.clone());
        self.save(&stored)
    }

    /// Takes `tool` out of the record. Answers whether it was there.
    pub fn forget(&self, tool: &str) -> Result<bool, RecordError> {
        let mut stored = self.load()?;
        if stored.tools.remove(tool).is_none() {
            return Ok(false);
        }
        self.save(&stored)?;
        Ok(true)
    }

    /// Makes the note of `tool` what it was before a registration that did
    /// not happen: the note it had then, or none at all. An adapter writes
    /// the record before it changes anything, so that what is changed is
    /// always known. When the change then fails, this takes the record
    /// back, so that it never names a tool for which nothing was
    /// registered.
    pub fn restore(&self, tool: &str, before: Option<&Note>) -> Result<(), RecordError> {
        match before {
            Some(note) => self.put(tool, note),
            None => self.forget(tool).map(|_| ()),
        }
    }

    /// What `init` did to the file `path` of a tool, when it has changed it
    /// and not yet taken its parts out again.
    pub fn touched(&self, path: &Path) -> Result<Option<Touched>, RecordError> {
        Ok(self.load()?.files.remove(&*path.to_string_lossy()))
    }

    /// Records what `init` did to the file `path`, in place of what was
    /// recorded for it.
    pub fn touch(&self, path: &Path, touched: &Touched) -> Result<(), RecordError> {
        let mut stored = self.load()?;
        stored
            .files
            .insert(path.to_string_lossy().into_owned(), touched.clone());
        self.save(&stored)
    }

    /// Takes the file `path` out of the record. Answers whether it was
    /// there.
    pub fn untouch(&self, path: &Path) -> Result<bool, RecordError> {
        let mut stored = self.load()?;
        if stored.files.remove(&*path.to_string_lossy()).is_none() {
            return Ok(false);
        }
        self.save(&stored)?;
        Ok(true)
    }

    /// True when a part that the record names, other than `part` of
    /// `tool`, is in the file `path`: a note names the file under `file`
    /// or `<part>#file`. Then not everything of `init`'s is out of the file
    /// when that one part is: Hermes Agent's server and its plugin's two
    /// switches are parts of one `config.yaml`.
    pub fn names_file(&self, path: &Path, tool: &str, part: &str) -> Result<bool, RecordError> {
        let path = path.to_string_lossy();
        let own = format!("{part}#file");
        Ok(self.load()?.tools.iter().any(|(name, note)| {
            note.0.iter().any(|(key, value)| {
                let names_a_file = key == "file" || key.ends_with("#file");
                names_a_file && *value == path && !(name == tool && *key == own)
            })
        }))
    }

    /// Makes what is recorded for the file `path` what it was before a
    /// change that did not happen: see [`Record::restore`].
    pub fn restore_file(&self, path: &Path, before: Option<&Touched>) -> Result<(), RecordError> {
        match before {
            Some(touched) => self.touch(path, touched),
            None => self.untouch(path).map(|_| ()),
        }
    }

    fn failed(&self, source: io::Error) -> RecordError {
        RecordError::Io {
            path: self.file.clone(),
            source,
        }
    }

    fn malformed(&self, reason: impl Into<String>) -> RecordError {
        RecordError::Malformed {
            path: self.file.clone(),
            reason: reason.into(),
        }
    }

    /// What the file holds. A file that is not there holds nothing.
    fn load(&self) -> Result<Stored, RecordError> {
        let bytes = match fs::read(&self.file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Stored {
                    v: VERSION,
                    tools: BTreeMap::new(),
                    files: BTreeMap::new(),
                });
            }
            Err(error) => return Err(self.failed(error)),
        };
        let stored: Stored =
            serde_json::from_slice(&bytes).map_err(|error| self.malformed(error.to_string()))?;
        if stored.v != VERSION {
            return Err(self.malformed(format!(
                "it has version {}, and this handoff reads version {VERSION}",
                stored.v
            )));
        }
        Ok(stored)
    }

    /// Writes the file, or deletes it when no tool and no file is left in
    /// it.
    fn save(&self, stored: &Stored) -> Result<(), RecordError> {
        if stored.tools.is_empty() && stored.files.is_empty() {
            return match fs::remove_file(&self.file) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(self.failed(error)),
            };
        }
        if let Some(folder) = self.file.parent() {
            create_private_dir(folder).map_err(|error| self.failed(error))?;
        }
        let mut bytes =
            serde_json::to_vec(stored).map_err(|error| self.malformed(error.to_string()))?;
        bytes.push(b'\n');
        write_private(&self.file, &bytes).map_err(|error| self.failed(error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testing::home_in;

    fn note(pairs: &[(&str, &str)]) -> Note {
        let mut note = Note::new();
        for (name, text) in pairs {
            note.set(name, *text);
        }
        note
    }

    /// Hermes Agent's server and its plugin's switches are parts of one
    /// file: one part going does not take the file out of the record while
    /// another part is still in it.
    #[test]
    fn a_file_is_named_by_the_parts_of_every_tool_but_the_one_asked_about() {
        let dir = tempfile::tempdir().unwrap();
        let record = Record::of(&home_in(dir.path()));
        let config = Path::new("/home/me/.hermes/config.yaml");
        assert!(
            !record
                .names_file(config, "Hermes Agent", "mcp_servers.handoff")
                .unwrap()
        );
        record
            .put(
                "Hermes Agent",
                &note(&[("mcp_servers.handoff#file", "/home/me/.hermes/config.yaml")]),
            )
            .unwrap();
        assert!(
            !record
                .names_file(config, "Hermes Agent", "mcp_servers.handoff")
                .unwrap()
        );
        assert!(
            record
                .names_file(config, "Hermes Agent plugin", "plugins.enabled")
                .unwrap()
        );
        record
            .put(
                "Hermes Agent plugin",
                &note(&[
                    ("plugins.enabled#file", "/home/me/.hermes/config.yaml"),
                    (
                        "plugins.entries.handoff#file",
                        "/home/me/.hermes/config.yaml",
                    ),
                    ("plugin#__init__.py", "/home/me/.hermes/config.yaml"),
                ]),
            )
            .unwrap();
        assert!(
            record
                .names_file(config, "Hermes Agent plugin", "plugins.enabled")
                .unwrap()
        );
        record.forget("Hermes Agent").unwrap();
        assert!(
            record
                .names_file(config, "Hermes Agent plugin", "plugins.enabled")
                .unwrap()
        );
        record
            .put(
                "Hermes Agent plugin",
                &note(&[("plugins.enabled#file", "/home/me/.hermes/config.yaml")]),
            )
            .unwrap();
        assert!(
            !record
                .names_file(config, "Hermes Agent plugin", "plugins.enabled")
                .unwrap()
        );
        // A note that names the file without a part, as the Claude Code
        // hooks do, names it too.
        record
            .put(
                "Claude Code hooks",
                &note(&[("file", "/home/me/.hermes/config.yaml")]),
            )
            .unwrap();
        assert!(
            record
                .names_file(config, "Hermes Agent plugin", "plugins.enabled")
                .unwrap()
        );
        assert!(
            !record
                .names_file(Path::new("/elsewhere"), "x", "y")
                .unwrap()
        );
    }

    #[test]
    fn the_record_of_a_folder_is_adapters_json_in_its_state_folder() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let record = Record::of(&home);
        assert_eq!(record.file(), home.state_dir().join("adapters.json"));
        // Making one touches nothing.
        assert!(!home.root().exists());
    }

    #[test]
    fn a_folder_without_a_record_has_no_tool_registered_and_reading_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let record = Record::of(&home);
        assert_eq!(record.tools().unwrap(), Vec::<String>::new());
        assert_eq!(record.get("Cursor").unwrap(), None);
        assert!(!record.forget("Cursor").unwrap());
        assert!(!home.root().exists(), "nothing was created");
    }

    #[test]
    fn a_note_that_is_put_is_read_back_and_replaces_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        let record = Record::of(&home_in(dir.path()));
        let first = note(&[("file", "/home/me/.cursor/mcp.json"), ("inserted", "a\nb")]);
        record.put("Cursor", &first).unwrap();
        record.put("Amp", &Note::new()).unwrap();
        assert_eq!(record.get("Cursor").unwrap(), Some(first));
        assert_eq!(record.get("Amp").unwrap(), Some(Note::new()));
        assert_eq!(record.get("Pi").unwrap(), None);
        assert_eq!(record.tools().unwrap(), ["Amp", "Cursor"]);

        let second = note(&[("file", "/elsewhere")]);
        record.put("Cursor", &second).unwrap();
        assert_eq!(record.get("Cursor").unwrap(), Some(second));
        assert_eq!(record.tools().unwrap(), ["Amp", "Cursor"]);
    }

    #[test]
    fn the_file_is_one_json_object_with_a_version_and_the_tools() {
        let dir = tempfile::tempdir().unwrap();
        let record = Record::of(&home_in(dir.path()));
        record
            .put("Cursor", &note(&[("file", "/home/me/.cursor/mcp.json")]))
            .unwrap();
        assert_eq!(
            fs::read_to_string(record.file()).unwrap(),
            "{\"v\":1,\"tools\":{\"Cursor\":{\"file\":\"/home/me/.cursor/mcp.json\"}}}\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_file_and_its_folder_are_closed_to_other_users() {
        use crate::paths::testing::mode_of;
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let record = Record::of(&home);
        record.put("Cursor", &Note::new()).unwrap();
        assert_eq!(mode_of(record.file()), 0o600);
        assert_eq!(mode_of(&home.state_dir()), 0o700);
        assert_eq!(mode_of(home.root()), 0o700);
    }

    #[test]
    fn forgetting_takes_one_tool_out_and_the_last_one_takes_the_file_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let record = Record::of(&home_in(dir.path()));
        record.put("Cursor", &note(&[("a", "1")])).unwrap();
        record.put("Amp", &note(&[("b", "2")])).unwrap();

        assert!(record.forget("Cursor").unwrap());
        assert!(!record.forget("Cursor").unwrap(), "it is gone already");
        assert_eq!(record.tools().unwrap(), ["Amp"]);
        assert_eq!(record.get("Amp").unwrap(), Some(note(&[("b", "2")])));

        assert!(record.forget("Amp").unwrap());
        assert!(!record.file().exists(), "no record is left behind");
        assert_eq!(record.tools().unwrap(), Vec::<String>::new());
    }

    #[test]
    fn what_init_did_to_a_file_is_kept_under_the_files_path() {
        let dir = tempfile::tempdir().unwrap();
        let record = Record::of(&home_in(dir.path()));
        let file = Path::new("/home/me/.cursor/mcp.json");
        assert_eq!(record.touched(file).unwrap(), None);
        assert!(!record.untouch(file).unwrap());
        assert!(!record.file().exists(), "looking creates nothing");

        // A file that was there: nothing but that `init` changed it.
        record.touch(file, &Touched::default()).unwrap();
        assert_eq!(record.touched(file).unwrap(), Some(Touched::default()));
        assert_eq!(
            fs::read_to_string(record.file()).unwrap(),
            "{\"v\":1,\"tools\":{},\"files\":{\"/home/me/.cursor/mcp.json\":{\"created\":false}}}\n"
        );
        assert_eq!(
            record.tools().unwrap(),
            Vec::<String>::new(),
            "a file is not a tool"
        );

        // A file `init` created, with the folders it made for it.
        let created = Touched {
            created: true,
            folders: vec!["/home/me/.cursor".to_owned()],
        };
        record.touch(file, &created).unwrap();
        record.put("Cursor", &note(&[("a", "1")])).unwrap();
        assert_eq!(record.touched(file).unwrap(), Some(created.clone()));
        assert_eq!(
            fs::read_to_string(record.file()).unwrap(),
            "{\"v\":1,\"tools\":{\"Cursor\":{\"a\":\"1\"}},\"files\":{\"/home/me/.cursor/mcp.json\":\
             {\"created\":true,\"folders\":[\"/home/me/.cursor\"]}}}\n"
        );
        assert_eq!(
            record
                .touched(Path::new("/home/me/.cursor/other.json"))
                .unwrap(),
            None
        );

        // What was recorded before a change that did not happen comes back.
        record
            .restore_file(file, Some(&Touched::default()))
            .unwrap();
        assert_eq!(record.touched(file).unwrap(), Some(Touched::default()));
        record.restore_file(file, None).unwrap();
        assert_eq!(record.touched(file).unwrap(), None);
        assert_eq!(record.get("Cursor").unwrap(), Some(note(&[("a", "1")])));
    }

    #[test]
    fn the_record_stays_while_a_tool_or_a_file_is_in_it_and_goes_with_the_last() {
        let dir = tempfile::tempdir().unwrap();
        let record = Record::of(&home_in(dir.path()));
        let file = Path::new("/home/me/.cursor/mcp.json");
        record.put("Cursor", &Note::new()).unwrap();
        record.touch(file, &Touched::default()).unwrap();

        assert!(record.forget("Cursor").unwrap());
        assert!(record.file().exists(), "a file is still in it");
        assert!(record.untouch(file).unwrap());
        assert!(!record.file().exists(), "no record is left behind");

        record.touch(file, &Touched::default()).unwrap();
        record.put("Cursor", &Note::new()).unwrap();
        assert!(record.untouch(file).unwrap());
        assert!(record.file().exists(), "a tool is still in it");
        assert!(record.forget("Cursor").unwrap());
        assert!(!record.file().exists());
    }

    #[test]
    fn a_note_is_made_what_it_was_before_a_registration_that_did_not_happen() {
        let dir = tempfile::tempdir().unwrap();
        let record = Record::of(&home_in(dir.path()));
        // There was none: the tool goes, and with the last one the file.
        record.put("Cursor", &note(&[("file", "/a")])).unwrap();
        record.restore("Cursor", None).unwrap();
        assert_eq!(record.tools().unwrap(), Vec::<String>::new());
        assert!(!record.file().exists());
        record.restore("Cursor", None).unwrap();

        // There was one: it is there again, and other tools are untouched.
        let before = note(&[("skill", "/home/me/.pi/agent/skills/handoff/SKILL.md")]);
        record.put("Amp", &Note::new()).unwrap();
        record
            .put("Pi", &note(&[("server", "/x"), ("skill", "/y")]))
            .unwrap();
        record.restore("Pi", Some(&before)).unwrap();
        assert_eq!(record.get("Pi").unwrap(), Some(before));
        assert_eq!(record.tools().unwrap(), ["Amp", "Pi"]);
    }

    #[test]
    fn a_file_that_is_not_a_record_is_an_error_and_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let record = Record::of(&home_in(dir.path()));
        fs::create_dir_all(record.file().parent().unwrap()).unwrap();
        for bad in [
            "",
            "not json",
            "[]",
            "{\"v\":1}",
            "{\"v\":2,\"tools\":{}}",
            "{\"v\":1,\"tools\":{\"Cursor\":{\"file\":7}}}",
            "{\"v\":1,\"tools\":{},\"more\":true}",
            "{\"v\":1,\"tools\":{},\"files\":{\"/a\":{}}}",
            "{\"v\":1,\"tools\":{},\"files\":{\"/a\":{\"created\":true,\"more\":1}}}",
        ] {
            fs::write(record.file(), bad).unwrap();
            assert!(
                matches!(record.tools(), Err(RecordError::Malformed { .. })),
                "{bad:?}"
            );
            assert!(
                matches!(record.get("Cursor"), Err(RecordError::Malformed { .. })),
                "{bad:?}"
            );
            // Neither writing nor forgetting replaces what cannot be read.
            assert!(record.put("Cursor", &Note::new()).is_err(), "{bad:?}");
            assert!(record.forget("Cursor").is_err(), "{bad:?}");
            assert!(record.touched(Path::new("/a")).is_err(), "{bad:?}");
            assert!(
                record.touch(Path::new("/a"), &Touched::default()).is_err(),
                "{bad:?}"
            );
            assert!(record.untouch(Path::new("/a")).is_err(), "{bad:?}");
            assert_eq!(fs::read_to_string(record.file()).unwrap(), bad);
        }
    }

    #[test]
    fn a_note_keeps_named_texts() {
        let mut note = Note::new();
        assert!(note.is_empty());
        assert_eq!(note.get("file"), None);
        note.set("file", "/a");
        note.set("file", String::from("/b"));
        note.set("inserted", "x");
        assert_eq!(note.get("file"), Some("/b"));
        assert!(!note.is_empty());
        assert_eq!(note.remove("file"), Some("/b".to_owned()));
        assert_eq!(note.remove("file"), None);
        assert_eq!(note.remove("inserted"), Some("x".to_owned()));
        assert!(note.is_empty());
    }
}
