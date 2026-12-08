//! The extension that puts notices into an open Pi session (section 10,
//! Notices, item 6; section 9, Agent tool adapters, the Pi note).
//!
//! `init` offers to install it after it registered with Pi, and this module
//! puts it in place, takes it out again and says whether it is there:
//! [`add`], [`remove`] and [`verify`]. It asks the person nothing: `init`
//! does. The extension itself is [`SOURCE`], one JavaScript file of the
//! repository carried in the binary. What it does in a Pi session is
//! written at its top.
//!
//! # What Pi's documentation says
//!
//! Read on 2 December 2026: <https://docs.pi.dev/latest/extensions> (the
//! same text as `docs/extensions.md` of the npm package of Pi 1.7.0),
//! <https://docs.pi.dev/latest/message-types>,
//! <https://docs.pi.dev/latest/rpc-commands> and
//! <https://docs.pi.dev/latest/settings>.
//!
//! - **Where an extension is.** "Extensions are auto-discovered" from
//!   "`~/.pi/agent/extensions/*.ts` or `*.js`", "Global (all projects)", in
//!   the agent directory that `PI_CODING_AGENT_DIR` names when it is set
//!   (section 9). "Discovery goes one level deep." An extension "exports a
//!   default factory function that receives `ExtensionAPI`", and Pi loads
//!   it "via jiti, so TypeScript works without compilation"; plain
//!   JavaScript needs nothing.
//! - **When it is loaded.** "Extensions in auto-discovered locations can be
//!   hot-reloaded with `/reload`." A session that is open when `init`
//!   installs the file gets it at its next start or at `/reload`.
//! - **What the model sees.** Of `pi.sendMessage`: "Custom messages
//!   participate in LLM context." Of a custom message: "Pi converts its
//!   content to a user message for model requests." That is why `notify
//!   --for pi` prints only the line that names no sender (section 10, "A
//!   tool that takes the text as the person's own").
//! - **Leaving it out.** "Resource arrays support glob exclusions with
//!   `!pattern`, exact inclusion with `+path`, and exact exclusion with
//!   `-path`", and `--no-extensions` turns extensions off for one run.
//!   Nothing here looks for those.
//!
//! What a run of Pi 0.85.1 showed, in a temporary agent directory and home
//! with a stand-in model, is in section 10.
//!
//! # What is written
//!
//! The file `extensions/handoff.js` in the agent directory: [`SOURCE`] with
//! the line `const HANDOFF = null;` replaced by one that names the
//! installed binary, the variables it is started with and the folder of
//! the notices, as one JSON object:
//!
//! ```text
//! const HANDOFF = {"command":"/Users/me/.handoff/bin/handoff","env":{},"notices":"/Users/me/.handoff/state/notices"};
//! ```
//!
//! `env` holds `HANDOFF_HOME` when the handoff folder is not the default
//! one, as an entry's `env` does ([`Launch::env`]). So the text depends on
//! the launch: [`text`].
//!
//! Without the installed binary, when `init` could only register `npx -y
//! @handoffmd/cli mcp`, there is no fixed path to write, and nothing is
//! written: the person is told why ([`Change::Manual`]).
//!
//! # Whose the file is
//!
//! As for the skill (section 9: "as it does the skill"). The record keeps,
//! under [`NAME`], the path of the file that was written (`file`), the text
//! written there (`text`), and the bytes of a file of the person's own that
//! it took the place of, in hex (`replaced`).
//!
//! - A file that holds the text [`text`] gives is right, and is left alone,
//!   byte for byte. When the record does not name it, it is not `init`'s,
//!   and stays when `init --remove` runs.
//! - A file the record names that still holds the text that was written is
//!   `init`'s, also when it is the text of another handoff or another
//!   folder: it is replaced ([`Change::Replaced`]), and what it took the
//!   place of stays in the record.
//! - Any other file of that name is the person's. It is replaced after a
//!   backup holds it (`handoff.js.handoff-backup`, section 9: "`init` says
//!   so and names the backup that holds it", [`Change::ReplacedAfterBackup`]),
//!   and `init --remove` puts it back ([`Change::PutBack`]). Where no
//!   backup can hold it, because an older backup is in the way or `init`
//!   wrote the file before and the person changed it since, it is left, and
//!   the person is told ([`Change::Manual`]).
//!
//! Every change goes through [`Env::write_over`] and [`Env::remove_over`]:
//! atomic, only while the file is still what was read, [`ATTEMPTS`] times
//! at most. A file that did not exist is created with mode 0600, with the
//! folder `extensions` when that is missing, and both go again with
//! `init --remove`.
//!
//! # Taking it out
//!
//! Section 9: the record "notes, for each part, the file it is in and what
//! was written there, so `init --remove` takes each part from the file the
//! record names, also when a folder variable names another folder now."
//! So [`remove`] reads the file the record names, whatever
//! `PI_CODING_AGENT_DIR` says now. A file that still holds what was
//! written goes, or gets back the person's own that it took the place of.
//! A file the person has changed since is theirs: it stays, the record
//! forgets it, and the person is told ([`Change::Manual`]).

#![warn(missing_docs)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use handoff_core::encoding::{hex_decode, hex_encode};

use super::env::{ATTEMPTS, KEEPS_CHANGING, backup_of};
use super::pi::{NO_AGENT_DIR, Pi};
use super::{AdapterError, Change, Env, Launch, Manual, Note, Verification};
use crate::daemon::notices::notices_dir;
use crate::paths::{HOME_VAR, Home};

/// The name the record keeps the extension under. It is not the name of an
/// adapter: the extension is offered on its own (section 10).
pub const NAME: &str = "Pi extension";

/// The extension as the repository keeps it, with the line [`PLACEHOLDER`]
/// where `init` writes what the extension starts.
pub const SOURCE: &str = include_str!("pi_extension.js");

/// The line of [`SOURCE`] that `init` replaces.
const PLACEHOLDER: &str = "const HANDOFF = null;";

/// The folder of the agent directory that holds the person's extensions.
const FOLDER: &str = "extensions";

/// The extension's file in that folder.
const FILE: &str = "handoff.js";

/// The name, in the note, of the path of the file that was written.
const NOTE_FILE: &str = "file";

/// The name, in the note, of the text that was written there.
const NOTE_TEXT: &str = "text";

/// The name, in the note, of the bytes of a file of the person's own that
/// the extension took the place of, in hex (section 9: "The record keeps
/// what was replaced").
const NOTE_REPLACED: &str = "replaced";

/// Why nothing is written for a launch through npm.
const NOT_INSTALLED: &str = "handoff is not installed at a fixed path, which the extension needs \
to start `handoff notify`";

/// What the person does about that.
const INSTALL_FIRST: &str = "Run `handoff init` again once it could install handoff at its fixed \
path, and it adds the extension";

/// The extension's file in Pi's agent directory: `extensions/handoff.js`.
/// `None` when `PI_CODING_AGENT_DIR` is not an absolute path.
pub fn file(env: &Env) -> Option<PathBuf> {
    Pi::agent_dir(env).map(|agent_dir| agent_dir.join(FOLDER).join(FILE))
}

/// The text of the extension for `launch`: [`SOURCE`] with the binary, its
/// variables and the folder of the notices written in. `None` for a launch
/// through npm, which has no fixed path.
pub fn text(launch: &Launch) -> Option<String> {
    let folder = handoff_folder(launch)?;
    let notices = notices_dir(&folder);
    let env: serde_json::Map<String, serde_json::Value> = launch
        .env
        .iter()
        .map(|(name, value)| (name.clone(), serde_json::Value::String(value.clone())))
        .collect();
    let setup = format!(
        "const HANDOFF = {{\"command\":{},\"env\":{},\"notices\":{}}};",
        serde_json::Value::String(launch.command.clone()),
        serde_json::Value::Object(env),
        serde_json::Value::String(notices.to_string_lossy().into_owned()),
    );
    // JSON leaves the two separators of lines and paragraphs as they are,
    // and a JavaScript older than ES2019 ends a line at them. Escaped, they
    // read back the same in both.
    let setup = setup
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    Some(SOURCE.replacen(PLACEHOLDER, &setup, 1))
}

/// The handoff folder of a launch through the installed binary: the folder
/// whose `bin/handoff` it starts (section 9: "The fixed path is
/// `bin/handoff` in the handoff folder"). `None` for any other launch.
fn handoff_folder(launch: &Launch) -> Option<Home> {
    let command = Path::new(&launch.command);
    if !command.is_absolute() {
        return None;
    }
    let root = command.parent()?.parent()?;
    let value = OsString::from(root.as_os_str());
    let folder = Home::resolve(move |name| (name == HOME_VAR).then(|| value.clone())).ok()?;
    (Launch::installed(&folder).command == launch.command).then_some(folder)
}

/// Puts the extension in place for `launch`.
///
/// The answer is [`Change::AlreadyRight`] when the file holds its text, and
/// then nothing is written; [`Change::Added`] when there was no file;
/// [`Change::Replaced`] when the file was `init`'s; and
/// [`Change::ReplacedAfterBackup`] when it was the person's and a backup
/// holds it. [`Change::Manual`], with nothing written, when it cannot be
/// done: see the module's documentation.
pub fn add(env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
    let Some(file) = file(env) else {
        return Ok(Change::Manual(Manual {
            place: "Pi's agent directory".to_owned(),
            reason: NO_AGENT_DIR.to_owned(),
            entry: text(launch).unwrap_or_else(|| INSTALL_FIRST.to_owned()),
        }));
    };
    let Some(wanted) = text(launch) else {
        return Ok(Change::Manual(Manual {
            place: file.display().to_string(),
            reason: NOT_INSTALLED.to_owned(),
            entry: INSTALL_FIRST.to_owned(),
        }));
    };
    let by_hand = |reason: String| {
        Change::Manual(Manual {
            place: file.display().to_string(),
            reason,
            entry: wanted.clone(),
        })
    };
    for _ in 0..ATTEMPTS {
        let read = env.read(&file)?;
        let before = env.record().get(NAME)?;
        let mut note = before.clone().unwrap_or_default();
        let change = match &read {
            Some(found) if found.as_slice() == wanted.as_bytes() => {
                return Ok(Change::AlreadyRight);
            }
            None => {
                note.remove(NOTE_REPLACED);
                Change::Added
            }
            Some(found) if is_inits(before.as_ref(), &file, found) => {
                // What the first of `init`'s took the place of stays in the
                // note, so that a second `init` does not lose it.
                if !is_noted(before.as_ref(), &file) {
                    note.remove(NOTE_REPLACED);
                }
                Change::Replaced
            }
            Some(found) => match env.keeps(&file, found)? {
                Some(backup) => {
                    note.set(NOTE_REPLACED, hex_encode(found));
                    Change::ReplacedAfterBackup(vec![backup])
                }
                None if is_noted(before.as_ref(), &file) => {
                    return Ok(by_hand(changed_since(&file)));
                }
                None => return Ok(by_hand(not_kept(&file))),
            },
        };
        // The record first: what is written is then always known.
        note.set(NOTE_FILE, file.to_string_lossy());
        note.set(NOTE_TEXT, wanted.as_str());
        env.record().put(NAME, &note)?;
        match env.write_over(&file, read.as_deref(), wanted.as_bytes()) {
            Ok(true) => return Ok(change),
            // The file is no longer what was read: the record is made what
            // it was, and it starts over from what the file holds now.
            Ok(false) => env.record().restore(NAME, before.as_ref())?,
            Err(error) => {
                if !matches!(env.read(&file), Ok(Some(now)) if now == wanted.as_bytes()) {
                    let _ = env.record().restore(NAME, before.as_ref());
                }
                return Err(error);
            }
        }
    }
    Ok(by_hand(KEEPS_CHANGING.to_owned()))
}

/// Takes the extension out of the file the record names, and puts back
/// what it took the place of. See the module's documentation.
///
/// The answer is [`Change::Removed`], [`Change::PutBack`] when a file of the
/// person's own is back, [`Change::NothingToRemove`] when the record names
/// no extension or its file is gone, and [`Change::Manual`] when the file
/// is the person's now and stays.
pub fn remove(env: &Env) -> Result<Change, AdapterError> {
    let Some(note) = env.record().get(NAME)? else {
        return Ok(Change::NothingToRemove);
    };
    let Some(file) = note.get(NOTE_FILE).map(PathBuf::from) else {
        env.record().forget(NAME)?;
        return Ok(Change::NothingToRemove);
    };
    let written = note.get(NOTE_TEXT).unwrap_or_default();
    let replaced = note
        .get(NOTE_REPLACED)
        .and_then(|bytes| hex_decode("the extension that was replaced", bytes).ok());
    for _ in 0..ATTEMPTS {
        let Some(read) = env.read(&file)? else {
            // Gone already.
            env.done_with(&file)?;
            env.record().forget(NAME)?;
            return Ok(Change::NothingToRemove);
        };
        if read != written.as_bytes() {
            // Section 9: "A part the person has changed otherwise is
            // theirs", and "`init --remove` leaves it, says so, and forgets
            // it".
            env.done_with(&file)?;
            env.record().forget(NAME)?;
            return Ok(Change::Manual(Manual {
                place: file.display().to_string(),
                reason: format!(
                    "{}: delete it yourself if it is not yours",
                    changed_since(&file)
                ),
                entry: format!("the file {}", file.display()),
            }));
        }
        let done = match &replaced {
            Some(original) => env.write_over(&file, Some(&read), original)?,
            None => env.remove_over(&file, &read)?,
        };
        if done {
            env.done_with(&file)?;
            env.record().forget(NAME)?;
            return Ok(if replaced.is_some() {
                Change::PutBack
            } else {
                Change::Removed
            });
        }
    }
    Ok(Change::Manual(Manual {
        place: file.display().to_string(),
        reason: KEEPS_CHANGING.to_owned(),
        entry: format!("the file {}", file.display()),
    }))
}

/// Says whether the extension that runs `launch`'s binary is in place, for
/// `handoff doctor`. It changes nothing and runs nothing.
pub fn verify(env: &Env, launch: &Launch) -> Verification {
    let Some(file) = file(env) else {
        return Verification::Unknown(NO_AGENT_DIR.to_owned());
    };
    let shown = file.display();
    let found = match env.read(&file) {
        Err(error) => return Verification::Unknown(format!("{shown} cannot be read: {error}")),
        Ok(None) => return Verification::NotRegistered(format!("{shown} is not there")),
        Ok(Some(found)) => found,
    };
    match text(launch) {
        Some(wanted) if found == wanted.as_bytes() => {
            Verification::Registered(format!("{shown} runs {} notify --for pi", launch.command))
        }
        Some(_) => Verification::Different(format!(
            "{shown} is not the extension `handoff init` installs for this handoff"
        )),
        None => Verification::Different(format!("{shown} is there, but {NOT_INSTALLED}")),
    }
}

/// True when the record's note names `file`, whatever it holds now.
fn is_noted(note: Option<&Note>, file: &Path) -> bool {
    note.is_some_and(|note| note.get(NOTE_FILE) == Some(&*file.to_string_lossy()))
}

/// True when the record's note says that `init` wrote `file` and it still
/// holds the text that was written then, `found`.
fn is_inits(note: Option<&Note>, file: &Path, found: &[u8]) -> bool {
    is_noted(note, file)
        && note
            .and_then(|note| note.get(NOTE_TEXT))
            .is_some_and(|text| text.as_bytes() == found)
}

/// Why a file `init` wrote and the person changed since is left.
fn changed_since(file: &Path) -> String {
    format!(
        "the extension at {} was changed since `handoff init` installed it, and no backup can \
         hold what it holds now, so it is left as it is",
        file.display()
    )
}

/// Why a file of the person's own is not replaced: nothing would hold it.
fn not_kept(file: &Path) -> String {
    format!(
        "a file {} is there that `handoff init` did not write, and no backup can hold it: {} is \
         from an earlier change, and a backup is never replaced. Move that backup away and run \
         `handoff init` again, or put this text in the file yourself",
        file.display(),
        backup_of(file).display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testing::{default_home_in, home_in};

    /// The repository's copy names nothing: it is the one line `init`
    /// replaces, once.
    #[test]
    fn the_source_has_the_one_line_init_replaces() {
        assert_eq!(SOURCE.matches(PLACEHOLDER).count(), 1);
        assert_eq!(
            SOURCE.lines().filter(|line| *line == PLACEHOLDER).count(),
            1,
            "it is a line of its own"
        );
    }

    /// Section 10, item 6: the extension adds no rule, keeps no secret,
    /// reads no message and calls no handoff tool. What it may reach is
    /// Node's own `child_process` and `fs`, and of `fs` only the two
    /// functions that look at a folder's status.
    #[test]
    fn the_extension_imports_nothing_but_what_it_needs_of_node() {
        let imports: Vec<&str> = SOURCE
            .lines()
            .filter(|line| line.starts_with("import "))
            .collect();
        assert_eq!(
            imports,
            [
                "import { spawn } from \"node:child_process\";",
                "import { unwatchFile, watchFile } from \"node:fs\";",
            ]
        );
        for never in [
            "require(",
            "import(",
            "readFile",
            "readdir",
            "writeFile",
            "handoff_",
            "sendUserMessage",
            "eval(",
            "Function(",
        ] {
            assert!(!SOURCE.contains(never), "the extension holds {never:?}");
        }
        // It runs `notify --for pi`, and nothing else.
        assert_eq!(SOURCE.matches("spawn(").count(), 1);
        assert!(SOURCE.contains("[\"notify\", \"--for\", \"pi\"]"));
    }

    #[test]
    fn the_text_names_the_installed_binary_and_the_folder_of_the_notices() {
        let dir = tempfile::tempdir().unwrap();
        let home = default_home_in(dir.path());
        let launch = Launch::installed(&home);
        let text = text(&launch).unwrap();
        let root = home.root().to_str().unwrap();
        let line = format!(
            "const HANDOFF = {{\"command\":{},\"env\":{{}},\"notices\":{}}};",
            serde_json::Value::String(format!("{root}/bin/handoff")),
            serde_json::Value::String(format!("{root}/state/notices")),
        );
        assert_eq!(text, SOURCE.replace(PLACEHOLDER, &line));
        assert!(!text.contains(PLACEHOLDER));
    }

    #[test]
    fn a_folder_that_is_not_the_default_one_is_carried_in_handoff_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let launch = Launch::installed(&home);
        let text = text(&launch).unwrap();
        let root = home.root().to_str().unwrap();
        let line = text
            .lines()
            .find(|line| line.starts_with("const HANDOFF = "))
            .unwrap();
        let setup: serde_json::Value = serde_json::from_str(
            line.strip_prefix("const HANDOFF = ")
                .unwrap()
                .strip_suffix(';')
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            setup,
            serde_json::json!({
                "command": format!("{root}/bin/handoff"),
                "env": { "HANDOFF_HOME": root },
                "notices": format!("{root}/state/notices"),
            })
        );
    }

    /// Section 9: "When `init` could only register `npx -y @handoffmd/cli
    /// mcp`, there is no fixed path to write into it". Nor for a command
    /// that is not the installed binary of a handoff folder.
    #[test]
    fn a_launch_without_the_installed_binary_has_no_text() {
        let dir = tempfile::tempdir().unwrap();
        let home = default_home_in(dir.path());
        assert_eq!(text(&Launch::npx(&home)), None);
        for command in [
            "handoff",
            "/usr/local/handoff",
            "/",
            "/handoff",
            "bin/handoff",
        ] {
            let launch = Launch {
                command: command.to_owned(),
                args: vec!["mcp".to_owned()],
                env: Vec::new(),
            };
            assert_eq!(text(&launch), None, "{command}");
        }
    }

    /// A path a JavaScript string could not hold as it is, written as JSON
    /// writes it: the text stays one line, and the path reads back whole.
    #[test]
    fn a_path_with_quotes_and_backslashes_stays_a_string_of_one_line() {
        let dir = tempfile::tempdir().unwrap();
        let odd = dir.path().join("it's \"odd\" \\ here\u{2028}too\u{2029}\n");
        let home = Home::resolve(|name| (name == HOME_VAR).then(|| odd.clone().into())).unwrap();
        let text = text(&Launch::installed(&home)).unwrap();
        assert_eq!(text.lines().count(), SOURCE.lines().count());
        assert!(!text.contains(['\u{2028}', '\u{2029}']));
        let line = text
            .lines()
            .find(|line| line.starts_with("const HANDOFF = "))
            .unwrap();
        let setup: serde_json::Value = serde_json::from_str(
            line.strip_prefix("const HANDOFF = ")
                .unwrap()
                .strip_suffix(';')
                .unwrap(),
        )
        .unwrap();
        assert_eq!(setup["env"]["HANDOFF_HOME"], odd.to_str().unwrap());
    }
}
