//! The plugin that puts handoff's notices into an open OpenCode session
//! (section 10, Notices, item 7).
//!
//! `init` offers it after it registered OpenCode (section 9), as it offers
//! the hooks of Claude Code. This module installs it, takes it out again and
//! says whether it is there: [`add`], [`remove`] and [`verify`]. It asks the
//! person nothing: `init` does.
//!
//! # The plugin
//!
//! One small file, [`SOURCE`], kept beside this module in the repository and
//! carried in the binary. It imports nothing but Node's own modules. `init`
//! puts in the place of its one placeholder what the plugin needs to know,
//! as one line of JSON ([`text_for`]): the absolute path of the installed
//! binary, `HANDOFF_HOME` when the handoff folder is not the default one,
//! and the path of the folder's `state/notices/`. So the file differs from
//! one handoff folder to another, and is right when it is what `init` would
//! write for the launch it registers.
//!
//! In OpenCode 2 the plugin watches `state/notices/` and, after a change,
//! runs `<path> notify --for opencode` with `{"session_id": <the session>,
//! "cwd": <the folder>}` on its standard input, one run at a time. The
//! session is the one used last in the folder OpenCode has open: the newest
//! of the folder's sessions that are no subagent's and not archived. What
//! `notify` prints goes into that session as a synthetic message with
//! `delivery: "queue"`, which starts an idle session. All the rules stay in
//! `handoff notify`. OpenCode 1 calls the export's `server()`, which gives it
//! nothing to do.
//!
//! # What OpenCode's documentation and its source say
//!
//! Read on 2 December 2026: <https://opencode.ai/docs/plugins/>,
//! <https://opencode.ai/docs/build/plugins/>,
//! <https://opencode.ai/docs/build/plugins/server/>,
//! <https://opencode.ai/docs/build/plugins/migrate-v1/>,
//! <https://opencode.ai/docs/api/>, and the source of OpenCode 2.4.3
//! (<https://github.com/anomalyco/opencode>, tag `v2.4.3`).
//!
//! - **Where.** "Global plugins use the same discovery layout under the
//!   OpenCode config directory": `~/.config/opencode/plugins/`, from which
//!   "OpenCode also loads direct `.ts` and `.js` files". The source reads
//!   both `plugin/` and `plugins/` (`packages/core/src/plugin/source-directory.ts`).
//!   "Changes under watched config directories reload automatically."
//! - **What a file exports.** "A V2 plugin default-exports a definition with
//!   an `id` and `setup(ctx)`". The source accepts any default export with a
//!   string `id` and a function `setup` (`packages/core/src/plugin/module.ts`),
//!   so the file needs no package of OpenCode's. "`setup` runs when the
//!   plugin loads. It may return a cleanup function that runs when the plugin
//!   unloads." "`ctx.location` describes the location where this plugin
//!   instance is loaded. It includes `directory`".
//! - **OpenCode 1.** "V1 plugin implementations do not run in V2", and "A
//!   package can temporarily expose both implementations from one default
//!   export. V1 calls `server()` and V2 calls `setup()`", from OpenCode
//!   1.18.29. OpenCode 1.19.6 refuses an export with an `id` and no
//!   `server()` (`packages/opencode/src/plugin/shared.ts`).
//! - **The session.** `session.list`: "Use desc for newest first", "Use null
//!   to return only root sessions", "Use ... false to exclude them"
//!   (archived), "Only sessions whose directory is exactly this absolute
//!   path"; the source orders them by the time of their last change
//!   (`packages/core/src/session/store.ts`).
//! - **The message.** `session.synthetic`: "Add a message the model reads as
//!   user input but the user didn't type, such as a notification. Starts the
//!   agent unless resume is false or the session has a staged revert." Of
//!   `delivery`: "queue waits until the agent finishes its current work, then
//!   delivers one queued item at a time." The source gives it to the model as
//!   a message of the user (`packages/core/src/session/runner/to-llm-message.ts`),
//!   which is why `notify --for opencode` prints only the count line.
//!
//! # What is changed
//!
//! One file, `plugins/handoff.js` in OpenCode's folder
//! ([`super::opencode::config_dir`]), written through [`Env::write_over`]:
//! the folder `plugins` is created when it is missing, and a file that was
//! there is backed up to `handoff.js.handoff-backup` before `init` first
//! changes it. A file that is saved in the moment it is written is read
//! again and the write starts over, [`ATTEMPTS`] times at most.
//!
//! The record keeps, under [`NAME`], `plugin`, the path of the file that was
//! written, `plugin#text`, what was written there, and `plugin#replaced`,
//! the bytes of a plugin of the person's own named `handoff.js` that it
//! replaced, in hex. Section 9: "An entry, a skill or a plugin named
//! `handoff` that `init` did not write is replaced. `init` says so and names
//! the backup that holds it. The record keeps what was replaced, and `init
//! --remove` puts it back".
//!
//! - A file that holds what `init` would write is right, and is left as it
//!   is.
//! - A file the record says `init` wrote, that still holds what it wrote,
//!   is `init`'s: it is replaced ([`Change::Replaced`]), and the record goes
//!   on keeping what the first plugin of `init`'s replaced.
//! - Any other file is the person's: it is replaced when the backup can hold
//!   it ([`Change::ReplacedAfterBackup`]), and is left otherwise, with the
//!   plugin's text to paste ([`Change::Manual`]).
//! - A plugin `init` wrote in another folder, which a folder variable named
//!   then, is taken out there first.
//!
//! [`remove`] takes the file out when it still holds what the record says
//! was written: a plugin of the person's own that it replaced is put back
//! ([`Change::PutBack`]), and otherwise the file goes, with the folder
//! `plugins` when `init` made it and nothing else is in it. A file the
//! person changed since is theirs: it stays, the record forgets it, and the
//! answer says so. Without a record nothing tells the plugin apart, and
//! nothing is taken out.
//!
//! # When there is nothing to install
//!
//! - **No fixed path.** When `init` could only register `npx -y
//!   @handoffmd/cli mcp`, there is no binary to write into the plugin, and
//!   none that starts in a moment. Nothing is installed, and the person is
//!   told why (section 10, item 7).
//! - **No folder.** An `OPENCODE_CONFIG_DIR` or `XDG_CONFIG_HOME` that is not
//!   an absolute path is not followed (section 9): the person gets the
//!   plugin's text to put into OpenCode's `plugins` folder.
//!
//! No command of OpenCode is run, so nothing here starts anything.

#![warn(missing_docs)]

use std::path::{Path, PathBuf};

use handoff_core::encoding::{hex_decode, hex_encode};

use super::env::{ATTEMPTS, KEEPS_CHANGING};
use super::opencode::{self, NO_FOLDER};
use super::{AdapterError, Change, Env, Json, Launch, Manual, Note, Verification, json_file};
use crate::paths::HOME_VAR;

/// The name the record keeps the plugin under. It is not the name of an
/// adapter: the plugin is offered on its own (section 10, item 7).
pub const NAME: &str = "OpenCode plugin";

/// The plugin's source as the repository keeps it, with its placeholder.
pub const SOURCE: &str = include_str!("opencode_plugin.js");

/// What `init` puts what the plugin needs to know in the place of.
const PLACEHOLDER: &str = "/*handoff-init*/ null";

/// The folder of OpenCode's folder that holds the person's plugins.
const FOLDER: &str = "plugins";

/// The plugin's file in it.
const FILE: &str = "handoff.js";

/// The handoff folder's notices, inside it (section 9, Rules).
const NOTICES: [&str; 2] = ["state", "notices"];

/// The name, in the record's note, of the path of the file `add` wrote.
const NOTE_FILE: &str = "plugin";

/// The name, in the note, of the text `add` wrote there.
const NOTE_TEXT: &str = "plugin#text";

/// The name, in the note, of the bytes of a plugin of the person's own that
/// `add` replaced, in hex.
const NOTE_REPLACED: &str = "plugin#replaced";

/// What stands for the file when OpenCode's folder cannot be told.
const SOME_FILE: &str = "plugins/handoff.js in OpenCode's folder";

/// Why no plugin is installed when there is no fixed path.
const NO_FIXED_PATH: &str = "handoff is not installed at a fixed path, which the plugin needs to \
run `handoff notify` at once; run `handoff init` again once it is";

/// The plugin's file: `plugins/handoff.js` in OpenCode's folder. `None`
/// when that folder cannot be told.
pub fn plugin_file(env: &Env) -> Option<PathBuf> {
    opencode::config_dir(env).map(|folder| folder.join(FOLDER).join(FILE))
}

/// The handoff folder of `launch`: the folder its `HANDOFF_HOME` names, or
/// the folder whose `bin/` holds its binary (section 9, Local files).
/// `None` for a launch through npm, which has no fixed path.
fn folder_of(launch: &Launch) -> Option<PathBuf> {
    let command = Path::new(&launch.command);
    if !command.is_absolute() {
        return None;
    }
    if let Some((_, folder)) = launch.env.iter().find(|(name, _)| name == HOME_VAR) {
        return Some(PathBuf::from(folder));
    }
    command.parent()?.parent().map(Path::to_path_buf)
}

/// The plugin `add` writes for `launch`: [`SOURCE`] with what the plugin
/// needs to know in the place of its placeholder. `None` for a launch
/// through npm.
pub fn text_for(launch: &Launch) -> Option<String> {
    let folder = folder_of(launch)?;
    let notices = NOTICES.iter().fold(folder, |path, name| path.join(name));
    let settings = Json::Object(vec![
        ("command".to_owned(), Json::string(&launch.command)),
        (
            "environment".to_owned(),
            Json::Object(
                launch
                    .env
                    .iter()
                    .map(|(name, value)| (name.clone(), Json::string(value)))
                    .collect(),
            ),
        ),
        (
            "notices".to_owned(),
            Json::string(notices.to_string_lossy()),
        ),
    ]);
    Some(SOURCE.replacen(PLACEHOLDER, &json_file::line_of(&settings), 1))
}

/// True when the record's note says that `add` wrote `file` and it still
/// holds what was written then (`read`).
fn is_inits(note: Option<&Note>, file: &Path, read: Option<&[u8]>) -> bool {
    note.is_some_and(|note| {
        note.get(NOTE_FILE) == Some(&*file.to_string_lossy())
            && note
                .get(NOTE_TEXT)
                .is_some_and(|text| read == Some(text.as_bytes()))
    })
}

/// True when the record's note names `file`, whatever it holds now.
fn is_noted(note: Option<&Note>, file: &Path) -> bool {
    note.is_some_and(|note| note.get(NOTE_FILE) == Some(&*file.to_string_lossy()))
}

/// What the person does when the plugin cannot be installed: put `text` in
/// the file.
fn by_hand(place: String, reason: String, text: Option<String>) -> Change {
    Change::Manual(Manual {
        place,
        reason,
        entry: text.unwrap_or_default(),
    })
}

/// Why a plugin `init` installed and the person changed since is left.
fn changed_since(file: &Path) -> String {
    format!(
        "the handoff plugin at {} was changed since `handoff init` installed it, and no backup \
         can hold what it holds now, so it is left as it is",
        file.display()
    )
}

/// Why a plugin of the person's own named `handoff.js` is not replaced.
fn not_kept(file: &Path) -> String {
    format!(
        "a plugin named {FILE} is in {} that `handoff init` did not write, and no backup can \
         hold it: {} is from an earlier change, and a backup is never replaced. Move that backup \
         away and run `handoff init` again, or put this plugin in its place yourself",
        file.parent().unwrap_or(file).display(),
        super::env::backup_of(file).display()
    )
}

/// Installs the plugin for `launch`: see the module's documentation.
///
/// The answer is [`Change::AlreadyRight`] when the file holds the plugin
/// already, and then nothing is written; [`Change::Added`] when there was no
/// file; [`Change::Replaced`] when a plugin `init` wrote was replaced;
/// [`Change::ReplacedAfterBackup`] when one of the person's own was; and
/// [`Change::Manual`], with nothing written, when it cannot be done soundly.
pub fn add(env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
    let Some(file) = plugin_file(env) else {
        return Ok(by_hand(
            SOME_FILE.to_owned(),
            NO_FOLDER.to_owned(),
            text_for(launch),
        ));
    };
    let Some(text) = text_for(launch) else {
        return Ok(by_hand(
            file.display().to_string(),
            NO_FIXED_PATH.to_owned(),
            None,
        ));
    };
    // A plugin `init` wrote in another folder goes first, so that the
    // record names one file.
    let noted = env.record().get(NAME)?;
    if noted
        .as_ref()
        .and_then(|note| note.get(NOTE_FILE))
        .is_some_and(|other| Path::new(other) != file)
        && let Change::Manual(manual) = remove(env)?
    {
        return Ok(Change::Manual(manual));
    }
    for _ in 0..ATTEMPTS {
        let read = env.read(&file)?;
        if read.as_deref() == Some(text.as_bytes()) {
            return Ok(Change::AlreadyRight);
        }
        let before = env.record().get(NAME)?;
        let mut note = Note::new();
        note.set(NOTE_FILE, file.to_string_lossy());
        note.set(NOTE_TEXT, &text);
        let change = match read.as_deref() {
            None => Change::Added,
            Some(_) if is_inits(before.as_ref(), &file, read.as_deref()) => {
                // The plugin of the person's own that the first of `init`'s
                // took the place of is still kept.
                if let Some(replaced) = before.as_ref().and_then(|note| note.get(NOTE_REPLACED)) {
                    note.set(NOTE_REPLACED, replaced);
                }
                Change::Replaced
            }
            Some(own) => match env.keeps(&file, own)? {
                Some(backup) => {
                    note.set(NOTE_REPLACED, hex_encode(own));
                    Change::ReplacedAfterBackup(vec![backup])
                }
                None => {
                    let reason = if is_noted(before.as_ref(), &file) {
                        changed_since(&file)
                    } else {
                        not_kept(&file)
                    };
                    return Ok(by_hand(file.display().to_string(), reason, Some(text)));
                }
            },
        };
        // The record first: what is written is then always known.
        env.record().put(NAME, &note)?;
        match env.write_over(&file, read.as_deref(), text.as_bytes()) {
            Ok(true) => return Ok(change),
            // The file is no longer what was read: once more, from what it
            // holds now.
            Ok(false) => env.record().restore(NAME, before.as_ref())?,
            Err(error) => {
                if !json_file::holds(env, &file, text.as_bytes()) {
                    let _ = env.record().restore(NAME, before.as_ref());
                }
                return Err(error);
            }
        }
    }
    Ok(by_hand(
        file.display().to_string(),
        KEEPS_CHANGING.to_owned(),
        Some(text),
    ))
}

/// Takes out the plugin the record says [`add`] installed: see the
/// module's documentation.
pub fn remove(env: &Env) -> Result<Change, AdapterError> {
    let Some(note) = env.record().get(NAME)? else {
        return Ok(Change::NothingToRemove);
    };
    let Some(file) = note.get(NOTE_FILE).map(PathBuf::from) else {
        env.record().forget(NAME)?;
        return Ok(Change::NothingToRemove);
    };
    let text = note.get(NOTE_TEXT).unwrap_or_default().to_owned();
    let replaced = note
        .get(NOTE_REPLACED)
        .and_then(|bytes| hex_decode("the plugin that was replaced", bytes).ok());
    let forget = |env: &Env| -> Result<(), AdapterError> {
        env.done_with(&file)?;
        env.record().forget(NAME)?;
        Ok(())
    };
    for _ in 0..ATTEMPTS {
        let Some(read) = env.read(&file)? else {
            forget(env)?;
            return Ok(Change::NothingToRemove);
        };
        if read != text.as_bytes() {
            // Section 9: "a part a person had in place stays".
            forget(env)?;
            return Ok(Change::Manual(Manual {
                place: file.display().to_string(),
                reason: format!(
                    "the handoff plugin at {} was changed since `handoff init` installed it, so it \
                     is left as it is: delete it yourself if it is not yours",
                    file.display()
                ),
                entry: format!("the file {}", file.display()),
            }));
        }
        let done = match &replaced {
            Some(original) => env.write_over(&file, Some(&read), original)?,
            None => env.remove_over(&file, &read)?,
        };
        if done {
            forget(env)?;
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

/// Says whether the plugin [`add`] installs for `launch` is in its place.
/// It reads the file and changes nothing.
pub fn verify(env: &Env, launch: &Launch) -> Verification {
    let Some(file) = plugin_file(env) else {
        return Verification::Unknown(NO_FOLDER.to_owned());
    };
    let shown = file.display();
    match env.read(&file) {
        Err(error) => Verification::Unknown(error.to_string()),
        Ok(None) => Verification::NotRegistered(format!("{shown} is not there")),
        Ok(Some(read)) if text_for(launch).is_some_and(|text| read == text.as_bytes()) => {
            let variable = if launch.env.is_empty() {
                ""
            } else {
                ", with HANDOFF_HOME set"
            };
            Verification::Registered(format!(
                "{shown} runs {} notify --for opencode{variable}",
                launch.command
            ))
        }
        Ok(Some(_)) => Verification::Different(format!(
            "{shown} is not the plugin `handoff init` installs for this handoff"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(command: &str, env: &[(&str, &str)]) -> Launch {
        Launch {
            command: command.to_owned(),
            args: vec!["mcp".to_owned()],
            env: env
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        }
    }

    #[test]
    fn the_source_has_its_placeholder_once_and_no_other_place_for_a_value() {
        assert_eq!(SOURCE.matches(PLACEHOLDER).count(), 1);
        assert_eq!(SOURCE.matches("handoff-init").count(), 1);
        // Section 10: the plugin imports nothing but Node's own modules.
        let imports: Vec<&str> = SOURCE
            .lines()
            .filter(|line| line.starts_with("import "))
            .collect();
        assert_eq!(
            imports,
            [
                "import { spawn } from \"node:child_process\"",
                "import { readdirSync, statSync, watch } from \"node:fs\""
            ]
        );
        assert!(!SOURCE.contains("require("), "nothing is loaded otherwise");
    }

    /// Section 10, item 7: `init` writes the binary, `HANDOFF_HOME` for a
    /// folder that is not the default one, and the path of
    /// `state/notices/`.
    #[test]
    fn the_plugin_holds_the_binary_the_folders_variable_and_the_notices() {
        let default = text_for(&launch("/Users/me/.handoff/bin/handoff", &[])).unwrap();
        assert!(default.contains(
            "const HANDOFF = {\"command\": \"/Users/me/.handoff/bin/handoff\", \"environment\": {}, \
             \"notices\": \"/Users/me/.handoff/state/notices\"}\n"
        ));
        assert_eq!(
            default.replace(
                "{\"command\": \"/Users/me/.handoff/bin/handoff\", \"environment\": {}, \
                 \"notices\": \"/Users/me/.handoff/state/notices\"}",
                PLACEHOLDER
            ),
            SOURCE,
            "nothing else is changed"
        );
        let elsewhere = text_for(&launch(
            "/srv/handoff/bin/handoff",
            &[("HANDOFF_HOME", "/srv/handoff")],
        ))
        .unwrap();
        assert!(elsewhere.contains(
            "{\"command\": \"/srv/handoff/bin/handoff\", \"environment\": {\"HANDOFF_HOME\": \
             \"/srv/handoff\"}, \"notices\": \"/srv/handoff/state/notices\"}"
        ));
        // A path is written as JSON writes a string, which is how a script
        // reads it.
        let odd = text_for(&launch("/Users/O'Brien \"x\"/.handoff/bin/handoff", &[])).unwrap();
        assert!(odd.contains("\"command\": \"/Users/O'Brien \\\"x\\\"/.handoff/bin/handoff\""));
    }

    #[test]
    fn a_launch_through_npm_has_no_plugin() {
        assert_eq!(
            text_for(&launch("npx", &[("HANDOFF_HOME", "/srv/handoff")])),
            None
        );
    }
}
