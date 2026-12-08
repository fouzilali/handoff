//! The Kimi Code hook that runs `handoff notify --for kimi` (section 10,
//! Notices, item 9).
//!
//! `init` offers to add one command hook to Kimi Code's `config.toml`, at
//! `UserPromptSubmit`. It runs `handoff notify --for kimi`, which prints one
//! line for each new message. This module adds it, takes it out again and
//! says whether it is there: [`add`], [`remove`] and [`verify`]. It asks the
//! person nothing: `init` does.
//!
//! # What Kimi Code's documentation and source say
//!
//! Read on 2 December 2026:
//! <https://moonshotai.github.io/kimi-code/en/customization/hooks.html> and
//! <https://moonshotai.github.io/kimi-code/en/configuration/config-files.html>,
//! and Kimi Code's source at version 2.8.1,
//! <https://github.com/MoonshotAI/kimi-code>, in
//! `packages/agent-core-v2/src/features/externalHooks`.
//!
//! - **The file.** "All hook rules are written in the `[[hooks]]` array in
//!   `~/.kimi-code/config.toml`, where each entry is one rule", with
//!   `event`, `matcher` ("if omitted, matches all"), `command` ("The shell
//!   command to run when triggered") and `timeout` ("defaults to 30
//!   seconds"). "`[[hooks]]` only allows these four fields; extra fields
//!   will cause the config file to fail to load." The file is
//!   `$KIMI_CODE_HOME/config.toml` when that variable is set.
//! - **The input.** "the CLI passes the following base information to the
//!   script via stdin": `hook_event_name`, `session_id`, `session_title`,
//!   `client_type` and `cwd`.
//! - **What the hook prints.** For `UserPromptSubmit`, "returned text is
//!   appended to context". In the source, the plain text a hook prints is
//!   put into the person's prompt as `<hook_result
//!   hook_event="UserPromptSubmit">` and the text, and shown in the
//!   transcript. What a `SessionStart` hook prints reaches the model only as
//!   the `additionalContext` of JSON, so no hook is added there.
//! - **The shell.** The source runs `command` with Node's `shell: true`:
//!   with `sh` on macOS and Linux, and with `cmd.exe` on Windows.
//! - **The exit status.** "`2` means block", and "other non-zero values
//!   default to allow". `handoff notify` always ends with status 0.
//!
//! # What is written
//!
//! One table at the end of the file, as section 10 shows it:
//!
//! ```toml
//! [[hooks]]
//! event = "UserPromptSubmit"
//! command = "/home/me/.handoff/bin/handoff notify --for kimi"
//! ```
//!
//! - **A path `sh` would not read as one word**, such as one with a space,
//!   is written in single quotes.
//! - **A handoff folder that is not the default one** stands in front of
//!   the command, as `sh` takes a variable: `HANDOFF_HOME=<folder> <path>
//!   notify --for kimi`.
//! - **On Windows** Kimi Code runs the command with `cmd.exe`, which reads
//!   quotes and variables in its own way. Nothing is written there, and the
//!   person gets the entry, written for `cmd.exe`.
//! - **Without the installed binary**, when `init` could only register `npx
//!   -y @handoffmd/cli mcp`, there is no path to write. Nothing is written
//!   then either.
//! - No `matcher` and no `timeout`: the hook is for every prompt, and
//!   `notify` ends within 200 ms of the 30 seconds Kimi Code gives it.
//!
//! # Which hooks count as this one
//!
//! A hook has no name. What takes its place is what it runs: **a table of
//! `[[hooks]]` whose `event` is `UserPromptSubmit` and whose `command` runs a
//! program whose file is named `handoff` (or `handoff.exe`) with the
//! arguments `notify --for kimi`**, whatever its folder and whatever else a
//! person added to the table (`matcher`, `timeout`). A command is read only
//! when it is nothing but words, as for the Claude Code hooks
//! ([`super::claude_hooks`]).
//!
//! - One that runs the launch's binary and carries the launch's
//!   `HANDOFF_HOME`, or none when the launch has none, is right, and [`add`]
//!   leaves it alone.
//! - One that runs another binary, or carries another folder, is replaced by
//!   [`add`]. When the record says `init` wrote it and it still runs what
//!   was written, that is [`Change::Replaced`]. Otherwise it is the
//!   person's: replaced only where the file's backup holds it
//!   ([`Change::ReplacedAfterBackup`]), and left otherwise ([`Change::Manual`]).
//! - Hooks at other events, and hooks that run anything else, are the
//!   person's and are never touched.
//!
//! # Changing the file
//!
//! [`toml_file::append_table`] puts the table after the last byte of the
//! file, and every other byte stays. The file is backed up to
//! `config.toml.handoff-backup` before `init` first changes it, written
//! atomically, and only while it is still what was read ([`Env::write_over`]),
//! [`ATTEMPTS`] times at most. A file that cannot be read as TOML is left
//! untouched, and the person gets the entry to paste.
//!
//! The record keeps, under [`NAME`]: `file`, the file; `UserPromptSubmit#inserted`,
//! the bytes that were put in; and `UserPromptSubmit#command`, the command
//! that was written. [`remove`] takes those bytes out again when they are
//! there in one piece, which gives back the file as it was, and otherwise
//! takes the table out by its lines ([`toml_file::remove_table`]). A hook the
//! person has made run something else since is theirs: it stays, [`remove`]
//! says so, and the record forgets it. Where there is no record, every hook
//! of this kind goes. A file that `init` created goes when nothing else is in
//! it.
//!
//! No command of Kimi Code is run, so nothing here starts anything.

#![warn(missing_docs)]

use std::path::{Path, PathBuf};

use super::claude_hooks::{sh_command_line, sh_command_words};
use super::env::{ATTEMPTS, KEEPS_CHANGING, backup_of};
use super::toml_file::{self, TomlError};
use super::{AdapterError, Change, Env, Json, Launch, Manual, Note, Verification, kimi_code};
use crate::cli::plain;

/// The name the record keeps the hook under. It is not the name of an
/// adapter: the hook is offered on its own (section 10).
pub const NAME: &str = "Kimi Code hook";

/// The one event the hook is added to.
pub const EVENT: &str = "UserPromptSubmit";

/// The file in Kimi Code's folder that holds the hooks.
const FILE: &str = "config.toml";

/// The array of tables that holds the hooks.
const ARRAY: &str = "hooks";

/// The arguments the hook gives the binary (section 10, item 9).
const ARGUMENTS: [&str; 3] = ["notify", "--for", "kimi"];

/// The names the installed binary has (section 9: the binary is `handoff`).
const PROGRAMS: [&str; 2] = ["handoff", "handoff.exe"];

/// The most characters of what a hook runs that are shown.
const SHOWN_CHARS: usize = 300;

/// The names of the record's texts.
const NOTE_FILE: &str = "file";

/// What is said of a file that is not UTF-8.
const NOT_TEXT: &str = "it is not UTF-8 text";

/// What stands for the file when its folder cannot be told.
const SOME_FILE: &str = "config.toml in Kimi Code's folder";

/// `config.toml` in Kimi Code's folder. `None` when the folder cannot be
/// told: `KIMI_CODE_HOME` is not an absolute path.
pub fn config_file(env: &Env) -> Option<PathBuf> {
    kimi_code::folder(env).map(|folder| folder.join(FILE))
}

/// Adds the hook that runs the `notify --for kimi` of `launch`'s binary.
///
/// `launch` is the launch `init` registers: its `command` is the installed
/// binary, and its `env` carries the handoff folder when that is not the
/// default one.
///
/// The answer is [`Change::AlreadyRight`] when the hook is there, and then
/// nothing is written; [`Change::Added`] when it was added;
/// [`Change::Replaced`] when a hook that ran another `handoff notify --for
/// kimi` and that `init` wrote was replaced; [`Change::ReplacedAfterBackup`]
/// when one that `init` did not write was; and [`Change::Manual`], with
/// nothing written, when it cannot be done soundly: see the module's
/// documentation.
pub fn add(env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
    add_on(env, launch, cfg!(windows))
}

/// [`add`], for Windows or for anything else.
fn add_on(env: &Env, launch: &Launch, windows: bool) -> Result<Change, AdapterError> {
    let place = config_file(env);
    let shown_place = |place: &Option<PathBuf>| {
        place
            .as_ref()
            .map_or_else(|| SOME_FILE.to_owned(), |file| file.display().to_string())
    };
    let Some(wanted) = Hook::of(launch) else {
        let bare = Hook {
            variables: launch.env.clone(),
            words: words(crate::adapters::SERVER_NAME),
        };
        return Ok(by_hand(
            shown_place(&place),
            "handoff is not installed at a fixed path, which a hook needs to start it at once; \
             this entry works when `handoff` is on the PATH"
                .to_owned(),
            &bare.sh_line(),
        ));
    };
    if windows {
        let reason = if wanted.variables.is_empty() {
            "on Windows Kimi Code runs a hook's command with cmd.exe, and `handoff init` writes \
             hooks for sh alone; this entry is written for cmd.exe"
                .to_owned()
        } else {
            format!(
                "on Windows Kimi Code runs a hook's command with cmd.exe, and `handoff init` \
                 writes hooks for sh alone; this entry is written for cmd.exe, and cannot carry \
                 {}: set it where Kimi Code is started",
                names_of(&wanted.variables)
            )
        };
        return Ok(by_hand(shown_place(&place), reason, &wanted.cmd_line()));
    }
    let command = wanted.sh_line();
    let Some(file) = place else {
        return Ok(by_hand(
            SOME_FILE.to_owned(),
            kimi_code::NO_FOLDER.to_owned(),
            &command,
        ));
    };
    let manual = |reason: String| by_hand(file.display().to_string(), reason, &command);

    for _ in 0..ATTEMPTS {
        let read = env.read(&file)?;
        let text = match read.clone().map(String::from_utf8) {
            // A file that is created holds the hook alone. When the hook is
            // taken out again and nothing else is in it, it goes (section 9:
            // "a file that did not exist does not exist").
            None => String::new(),
            Some(Ok(text)) => text,
            Some(Err(_)) => return Ok(manual(NOT_TEXT.to_owned())),
        };
        let mut note = note_for(env, &file)?;
        let (new, inserted, stale) = match with_hook(&text, &note, &wanted, &command) {
            Ok(None) => return Ok(Change::AlreadyRight),
            Ok(Some(planned)) => planned,
            Err(error) => return Ok(manual(error.to_string())),
        };
        let change = match stale {
            Stale::None => Change::Added,
            Stale::Inits => Change::Replaced,
            // Section 9: what `init` did not write is "replaced. `init` says
            // so and names the backup that holds it." Where no backup can
            // hold it, it is left.
            Stale::Persons | Stale::Changed => match env.keeps(&file, text.as_bytes())? {
                Some(backup) => Change::ReplacedAfterBackup(vec![backup]),
                None if stale == Stale::Changed => return Ok(manual(changed_since(&file))),
                None => return Ok(manual(not_kept(&file))),
            },
        };
        // The record first: what is written is then always known.
        let before = env.record().get(NAME)?;
        note.set(NOTE_FILE, file.to_string_lossy());
        note.set(&format!("{EVENT}#inserted"), inserted);
        note.set(&format!("{EVENT}#command"), command.clone());
        env.record().put(NAME, &note)?;
        match env.write_over(&file, read.as_deref(), new.as_bytes()) {
            Ok(true) => return Ok(change),
            // The file is no longer what was read: the record is made what
            // it was, and it starts over from what the file holds now.
            Ok(false) => env.record().restore(NAME, before.as_ref())?,
            Err(error) => {
                // Nothing was written, so the record is made what it was:
                // it never names a hook that is not there.
                if !super::json_file::holds(env, &file, new.as_bytes()) {
                    let _ = env.record().restore(NAME, before.as_ref());
                }
                return Err(error);
            }
        }
    }
    Ok(manual(KEEPS_CHANGING.to_owned()))
}

/// Whose hooks that ran another `handoff notify --for kimi` [`with_hook`]
/// took out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stale {
    /// There were none.
    None,
    /// Only the hook the record says `init` wrote, still as it was written.
    Inits,
    /// Hooks that `init` did not write.
    Persons,
    /// The hook `init` wrote, which the person changed since.
    Changed,
}

/// `text` with the hook that runs `wanted` as `command` at the end, the
/// bytes that were put in, and whose hooks that ran another `handoff notify
/// --for kimi` went for it. `None` when the right hook is there already.
fn with_hook(
    text: &str,
    note: &Note,
    wanted: &Hook,
    command: &str,
) -> Result<Option<(String, String, Stale)>, TomlError> {
    let found = notify_hooks(text)?;
    if found.iter().any(|(_, hook)| hook == wanted) {
        return Ok(None);
    }
    let stale = if found.is_empty() {
        Stale::None
    } else if inserted_in(note).is_none() {
        Stale::Persons
    } else if still_added(note, &found) {
        Stale::Inits
    } else {
        Stale::Changed
    };
    let left = without_notify(text, note)?;
    let (new, inserted) =
        toml_file::append_table(&left, ARRAY, &[("event", EVENT), ("command", command)])?;
    Ok(Some((new, inserted, stale)))
}

/// Takes the hook that runs `handoff notify --for kimi` out of Kimi Code's
/// `config.toml`: the bytes [`add`] put in when they are still there, and
/// the table by its lines otherwise. The file is the one the record names,
/// also when `KIMI_CODE_HOME` names another folder now (section 9).
///
/// The answer is [`Change::Removed`], [`Change::NothingToRemove`] when there
/// was none, or [`Change::Manual`], with nothing written, when the file
/// cannot be read, or the hook `init` added was changed since: see the
/// module's documentation.
pub fn remove(env: &Env) -> Result<Change, AdapterError> {
    let recorded = env
        .record()
        .get(NAME)?
        .and_then(|note| note.get(NOTE_FILE).map(PathBuf::from));
    let removal = |place: String, reason: String| {
        Change::Manual(Manual {
            place,
            reason,
            entry: format!(
                "the table of [[{ARRAY}]] with event = \"{EVENT}\" that runs {}",
                words(crate::adapters::SERVER_NAME).join(" ")
            ),
        })
    };
    let file = match recorded.or_else(|| config_file(env)) {
        Some(file) => file,
        None => {
            return Ok(removal(
                SOME_FILE.to_owned(),
                kimi_code::NO_FOLDER.to_owned(),
            ));
        }
    };
    let place = file.display().to_string();
    for _ in 0..ATTEMPTS {
        let Some(bytes) = env.read(&file)? else {
            env.done_with(&file)?;
            env.record().forget(NAME)?;
            return Ok(Change::NothingToRemove);
        };
        let Ok(original) = String::from_utf8(bytes.clone()) else {
            return Ok(removal(place, NOT_TEXT.to_owned()));
        };
        let note = note_for(env, &file)?;
        let found = match notify_hooks(&original) {
            Ok(found) => found,
            Err(error) => return Ok(removal(place, error.to_string())),
        };
        // Section 9: "a part a person had in place stays". A hook `init`
        // added that the person has changed since is theirs: it stays, and
        // the record no longer says it is `init`'s.
        if inserted_in(&note).is_some() && !found.is_empty() && !still_added(&note, &found) {
            env.done_with(&file)?;
            env.record().forget(NAME)?;
            return Ok(removal(
                place,
                format!(
                    "the hook that `handoff init` added at {EVENT} was changed since to run \
                     something else, so it is left as it is: delete it yourself if it is not yours"
                ),
            ));
        }
        let left = match without_notify(&original, &note) {
            Ok(left) => left,
            Err(error) => return Ok(removal(place, error.to_string())),
        };
        if left == original {
            env.done_with(&file)?;
            env.record().forget(NAME)?;
            return Ok(Change::NothingToRemove);
        }
        // Section 9: a file that `init` created and that holds nothing else
        // afterwards goes too.
        let done = if env.created(&file)? && toml_file::is_empty_document(&left) {
            env.remove_over(&file, &bytes)?
        } else {
            env.write_over(&file, Some(&bytes), left.as_bytes())?
        };
        if done {
            env.done_with(&file)?;
            env.record().forget(NAME)?;
            return Ok(Change::Removed);
        }
    }
    Ok(removal(place, KEEPS_CHANGING.to_owned()))
}

/// Says whether Kimi Code's `config.toml` runs the `notify --for kimi` of
/// `launch`'s binary at `UserPromptSubmit`, for `handoff doctor`. It reads
/// the file, changes nothing and runs nothing.
pub fn verify(env: &Env, launch: &Launch) -> Verification {
    let Some(file) = config_file(env) else {
        return Verification::Unknown(kimi_code::NO_FOLDER.to_owned());
    };
    let shown = file.display();
    let text = match env.read(&file) {
        Err(error) => return Verification::Unknown(error.to_string()),
        Ok(None) => return Verification::NotRegistered(format!("{shown} is not there")),
        Ok(Some(bytes)) => match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => return Verification::Unknown(format!("{shown} cannot be read: {NOT_TEXT}")),
        },
    };
    let found = match notify_hooks(&text) {
        Ok(found) => found,
        Err(error) => return Verification::Unknown(format!("{shown} cannot be read: {error}")),
    };
    let wanted = Hook::of(launch);
    if let Some(wanted) = wanted.as_ref()
        && found.iter().any(|(_, hook)| hook == wanted)
    {
        return Verification::Registered(format!("{shown} runs {} at {EVENT}", wanted.shown()));
    }
    match found.first() {
        Some((_, other)) => Verification::Different(format!(
            "{shown}: at {EVENT} it runs {}, which is not what `handoff init` writes",
            other.shown()
        )),
        None => Verification::NotRegistered(format!(
            "{shown} has no hook that runs {} at {EVENT}",
            words(crate::adapters::SERVER_NAME).join(" ")
        )),
    }
}

/// The tables of `[[hooks]]` at [`EVENT`] that run `handoff notify --for
/// kimi`, with their places in the array, in their order.
fn notify_hooks(text: &str) -> Result<Vec<(usize, Hook)>, TomlError> {
    let tables = match toml_file::get(text, &[ARRAY])? {
        None => return Ok(Vec::new()),
        Some(Json::Array(tables)) => tables,
        Some(_) => {
            return Err(TomlError::NotATable {
                what: ARRAY.to_owned(),
            });
        }
    };
    Ok(tables
        .iter()
        .enumerate()
        .filter(|(_, table)| table.get("event").and_then(Json::as_str) == Some(EVENT))
        .filter_map(|(index, table)| Hook::read(table).map(|hook| (index, hook)))
        .filter(|(_, hook)| hook.is_notify())
        .collect())
}

/// `text` without the hooks at [`EVENT`] that run `handoff notify --for
/// kimi`: what an earlier [`add`] put in by its bytes, which gives back the
/// text as it was, and whatever is left by its lines.
fn without_notify(text: &str, note: &Note) -> Result<String, TomlError> {
    let mut text = text.to_owned();
    if let Some(inserted) = inserted_in(note)
        && let Some(undone) = toml_file::undo_append_table(&text, ARRAY, inserted)?
    {
        text = undone;
    }
    // The last first, so that the places of the others stay what they are.
    for (index, _) in notify_hooks(&text)?.iter().rev() {
        text = toml_file::remove_table(&text, ARRAY, *index)?.ok_or(TomlError::Layout)?;
    }
    Ok(text)
}

/// The bytes the note says [`add`] put in.
fn inserted_in(note: &Note) -> Option<&str> {
    note.get(&format!("{EVENT}#inserted"))
}

/// True when the hooks that run `handoff notify --for kimi` are still the
/// one the note says [`add`] put in: each runs what was written. What else
/// a person put into the table, such as a `timeout`, does not count.
fn still_added(note: &Note, found: &[(usize, Hook)]) -> bool {
    note.get(&format!("{EVENT}#command"))
        .and_then(Hook::of_command)
        .is_some_and(|written| found.iter().all(|(_, hook)| *hook == written))
}

/// The note of the hook in this file. A note about another file, which
/// `KIMI_CODE_HOME` may have named at the time, says nothing about this
/// one.
fn note_for(env: &Env, file: &Path) -> Result<Note, AdapterError> {
    Ok(env
        .record()
        .get(NAME)?
        .filter(|note| note.get(NOTE_FILE) == Some(&*file.to_string_lossy()))
        .unwrap_or_default())
}

/// Why a hook `init` added and the person changed since is left: nothing
/// would hold what the person put there.
fn changed_since(file: &Path) -> String {
    format!(
        "the hook that `handoff init` added to {} was changed since to run something else, and \
         no backup can hold it: {} holds the file as it was before `handoff init`, and a backup \
         is never replaced. It is left as it is: put this hook in its place yourself, or delete \
         it and run `handoff init` again",
        file.display(),
        backup_of(file).display()
    )
}

/// Why a hook of the person's own is not replaced: nothing would hold it.
fn not_kept(file: &Path) -> String {
    format!(
        "a hook that runs another handoff is in {} that `handoff init` did not write, and no \
         backup can hold it: {} is from an earlier change, and a backup is never replaced. Move \
         that backup away and run `handoff init` again, or put this hook in the place of the \
         other one yourself",
        file.display(),
        backup_of(file).display()
    )
}

/// What the person does when the hook cannot be added: the place, the
/// reason, and the table to put at the end of the file.
fn by_hand(place: String, reason: String, command: &str) -> Change {
    Change::Manual(Manual {
        place,
        reason,
        entry: toml_file::table_document(ARRAY, &[("event", EVENT), ("command", command)]),
    })
}

/// The program `program` and the hook's arguments, as words.
fn words(program: &str) -> Vec<String> {
    std::iter::once(program)
        .chain(ARGUMENTS)
        .map(str::to_owned)
        .collect()
}

/// The names of variables, for a line.
fn names_of(variables: &[(String, String)]) -> String {
    variables
        .iter()
        .map(|(name, _)| plain(name))
        .collect::<Vec<_>>()
        .join(" and ")
}

/// What a hook's command runs: the variables set in front of it, and its
/// words.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Hook {
    /// The variables set in front of the command, in their order.
    variables: Vec<(String, String)>,
    /// The program and its arguments.
    words: Vec<String>,
}

impl Hook {
    /// What the hook of `launch` runs: its binary with `notify --for kimi`,
    /// and its variables. `None` when the launch is not through a file at a
    /// fixed path, as the one through `npx` is not.
    fn of(launch: &Launch) -> Option<Self> {
        Path::new(&launch.command).is_absolute().then(|| Self {
            variables: launch.env.clone(),
            words: words(&launch.command),
        })
    }

    /// What a command line runs. `None` for one that is more than words.
    fn of_command(command: &str) -> Option<Self> {
        sh_command_words(command).map(|(variables, words)| Self { variables, words })
    }

    /// What a table of `[[hooks]]` runs. `None` for a table without a
    /// `command` that is text, and for a command that is more than words.
    fn read(table: &Json) -> Option<Self> {
        Self::of_command(table.get("command")?.as_str()?)
    }

    /// True for a program named `handoff` with the arguments `notify --for
    /// kimi`.
    fn is_notify(&self) -> bool {
        let Some((program, arguments)) = self.words.split_first() else {
            return false;
        };
        let file = program.rsplit(['/', '\\']).next().unwrap_or(program);
        PROGRAMS.contains(&file) && arguments.iter().map(String::as_str).eq(ARGUMENTS)
    }

    /// The command line for `sh`, as it is written: section 10, item 9.
    fn sh_line(&self) -> String {
        sh_command_line(&self.variables, &self.words)
    }

    /// The command line for `cmd.exe`, for the person to put in on
    /// Windows: each word in double quotes when it holds anything but plain
    /// characters. It carries no variable.
    fn cmd_line(&self) -> String {
        self.words
            .iter()
            .map(|word| {
                let plain = !word.is_empty()
                    && word
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || "_./\\:-".contains(ch));
                if plain {
                    word.clone()
                } else {
                    format!("\"{word}\"")
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// What it runs, as one clean line for `handoff doctor`: the words, and
    /// the names of the variables. Their values are not shown: a person may
    /// have put anything there.
    fn shown(&self) -> String {
        let mut line: String = plain(&self.words.join(" "))
            .chars()
            .take(SHOWN_CHARS)
            .collect();
        if !self.variables.is_empty() {
            line.push_str(&format!(", with {} set", names_of(&self.variables)));
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::env::testing::env_in;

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

    fn hook(variables: &[(&str, &str)], words: &[&str]) -> Hook {
        Hook {
            variables: variables
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            words: words.iter().map(|word| (*word).to_owned()).collect(),
        }
    }

    #[test]
    fn the_hook_of_a_launch_runs_its_binary_with_notify_for_kimi_and_its_folder() {
        let plain_launch = launch("/home/me/.handoff/bin/handoff", &[]);
        let wanted = Hook::of(&plain_launch).unwrap();
        assert_eq!(
            wanted,
            hook(
                &[],
                &["/home/me/.handoff/bin/handoff", "notify", "--for", "kimi"]
            )
        );
        assert_eq!(
            wanted.sh_line(),
            "/home/me/.handoff/bin/handoff notify --for kimi"
        );
        let moved = Hook::of(&launch(
            "/srv/hand off/bin/handoff",
            &[("HANDOFF_HOME", "/srv/hand off")],
        ))
        .unwrap();
        assert_eq!(
            moved.sh_line(),
            "HANDOFF_HOME='/srv/hand off' '/srv/hand off/bin/handoff' notify --for kimi"
        );
        assert_eq!(Hook::of_command(&moved.sh_line()), Some(moved));
        // The launch through npm names no file.
        assert_eq!(Hook::of(&launch("npx", &[])), None);
    }

    #[test]
    fn only_a_program_named_handoff_with_notify_for_kimi_is_the_hook() {
        for notify in [
            &["handoff", "notify", "--for", "kimi"][..],
            &["/a b/handoff", "notify", "--for", "kimi"],
            &[
                "C:\\Users\\me\\.handoff\\bin\\handoff.exe",
                "notify",
                "--for",
                "kimi",
            ],
        ] {
            assert!(hook(&[], notify).is_notify(), "{notify:?}");
        }
        for other in [
            &["handoff", "notify"][..],
            &["handoff", "notify", "--for", "codex"],
            &["handoff", "notify", "--for", "kimi", "-v"],
            &["handoff", "notify", "--for=kimi"],
            &["/a/my-handoff", "notify", "--for", "kimi"],
            &["echo", "notify", "--for", "kimi"],
            &[],
        ] {
            assert!(!hook(&[], other).is_notify(), "{other:?}");
        }
    }

    #[test]
    fn a_hook_is_read_from_its_table_when_its_command_is_nothing_but_words() {
        let read = |command: &str| {
            Hook::read(&Json::Object(vec![
                ("event".to_owned(), Json::string(EVENT)),
                ("command".to_owned(), Json::string(command)),
            ]))
        };
        assert_eq!(
            read("HANDOFF_HOME=/srv/h '/srv/h/bin/handoff' notify --for kimi"),
            Some(hook(
                &[("HANDOFF_HOME", "/srv/h")],
                &["/srv/h/bin/handoff", "notify", "--for", "kimi"]
            ))
        );
        for other in [
            "handoff notify --for kimi | cat",
            "$HOME/.handoff/bin/handoff notify --for kimi",
            "handoff notify --for kimi; rm x",
        ] {
            assert_eq!(read(other), None, "{other}");
        }
        assert_eq!(Hook::read(&Json::Object(Vec::new())), None);
    }

    /// The path of a binary that is absolute on this machine and has a
    /// space in it.
    fn binary() -> &'static str {
        if cfg!(windows) {
            "C:\\Users\\John Smith\\.handoff\\bin\\handoff.exe"
        } else {
            "/Users/John Smith/.handoff/bin/handoff"
        }
    }

    #[test]
    fn on_windows_nothing_is_written_and_the_entry_is_written_for_cmd() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let file = config_file(&env).unwrap();
        let Change::Manual(manual) = add_on(&env, &launch(binary(), &[]), true).unwrap() else {
            panic!("nothing is written on Windows");
        };
        assert_eq!(manual.place, file.display().to_string());
        assert!(manual.reason.contains("cmd.exe"), "{}", manual.reason);
        let command = format!("\"{}\" notify --for kimi", binary());
        assert_eq!(
            manual.entry,
            toml_file::table_document(ARRAY, &[("event", EVENT), ("command", &command)])
        );
        let moved = launch(binary(), &[("HANDOFF_HOME", "/srv/h")]);
        let Change::Manual(manual) = add_on(&env, &moved, true).unwrap() else {
            panic!("nothing is written on Windows");
        };
        assert!(manual.reason.contains("HANDOFF_HOME"), "{}", manual.reason);
        assert!(!manual.entry.contains("/srv/h"), "{}", manual.entry);
        assert!(!file.exists());
        assert!(env.record().tools().unwrap().is_empty());

        // Elsewhere it is written, for `sh`.
        assert_eq!(add_on(&env, &moved, false).unwrap(), Change::Added);
        assert!(verify(&env, &moved).is_registered());
    }

    #[test]
    fn without_a_path_the_entry_to_paste_names_the_command_alone() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        for windows in [false, true] {
            let Change::Manual(manual) = add_on(&env, &launch("npx", &[]), windows).unwrap() else {
                panic!("a hook needs a path");
            };
            assert_eq!(
                manual.entry,
                "[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"handoff notify --for kimi\"\n"
            );
        }
        assert!(!config_file(&env).unwrap().exists(), "nothing is created");
    }

    #[test]
    fn what_a_hook_runs_is_shown_in_one_clean_line_without_the_values_of_its_variables() {
        assert_eq!(
            hook(
                &[("HANDOFF_HOME", "/srv/secret")],
                &["/a/hand\u{1b}[2Joff\n", "notify", "--for", "kimi"]
            )
            .shown(),
            "/a/hand [2Joff notify --for kimi, with HANDOFF_HOME set"
        );
    }
}
