//! The Claude Code hooks that run `handoff notify` (section 10, Notices,
//! item 2).
//!
//! `init` offers to add two command hooks to Claude Code's user settings, at
//! `SessionStart` and at `UserPromptSubmit`. Both run `handoff notify`, which
//! prints one line for each new message. This module adds them, takes them
//! out again and says whether they are there: [`add`], [`remove`] and
//! [`verify`]. It asks the person nothing: `init` does.
//!
//! # What Claude Code's documentation says
//!
//! Read on 26 November 2026: <https://code.claude.com/docs/en/hooks>,
//! <https://code.claude.com/docs/en/settings>,
//! <https://code.claude.com/docs/en/claude-directory> and
//! <https://code.claude.com/docs/en/env-vars>.
//!
//! - **The file.** Hooks in "`~/.claude/settings.json`" are for "All your
//!   projects". "If you set `CLAUDE_CONFIG_DIR`, every `~/.claude` path on
//!   this page lives under that directory instead."
//! - **Strict JSON.** "Settings files are strict JSON: a `//` comment or a
//!   trailing comma is a syntax error, and Claude Code reports the file as a
//!   Settings Error at the next start."
//! - **The shape.** "The configuration has three levels of nesting": the
//!   event, a matcher group, and the handlers in the group's `hooks` array.
//!   A handler that runs a command has `"type": "command"` and `"command"`.
//! - **No matcher.** A matcher that is "`"*"`, `""`, or omitted" is "Match
//!   all". `UserPromptSubmit` has "no matcher support" and "always fires on
//!   every occurrence". `SessionStart` takes "Only `type: "command"` and
//!   `type: "mcp_tool"` hooks".
//! - **Two forms of a command.** "Shell form runs when `args` is absent. The
//!   `command` string is passed to a shell: `sh -c` on macOS and Linux, Git
//!   Bash on Windows, or PowerShell when Git Bash isn't installed." "Exec
//!   form runs when `args` is present. Claude Code resolves `command` as an
//!   executable on `PATH` and spawns it directly with `args` as the argument
//!   vector. There is no shell". For a hook on Windows that "runs one
//!   `.exe`", the page says to "put the program in `command` and its
//!   arguments in `args` to use exec form". A handler has no member that
//!   sets an environment variable.
//! - **What the hook prints.** For "`UserPromptSubmit`,
//!   `UserPromptExpansion`, `SessionStart`, and `PostModelSwitch`", "Claude
//!   Code adds plain-text stdout as context that Claude can see and act on."
//! - **Edits are seen at once.** "Claude Code watches your settings files
//!   and reloads them when they change, so it applies most edits to the
//!   running session without a restart, including edits to `permissions`,
//!   `hooks`".
//! - **Taking a hook out.** "To remove a hook defined in a settings file,
//!   delete its entry from that file." And: "To temporarily disable all
//!   hooks without removing them, set `"disableAllHooks": true` in your
//!   settings file."
//! - **When a hook is held back.** "Claude Code holds back hooks from every
//!   settings file, including your own `~/.claude/settings.json`, until you
//!   accept the workspace trust dialog for the folder". Nothing here can
//!   see that, so [`verify`] says what the file holds, not what runs.
//!
//! # What is written
//!
//! One matcher group without a matcher, at each of the two events, with one
//! handler in it. On macOS and Linux the handler has the shape section 10
//! shows, with the absolute path of the installed binary:
//!
//! ```json
//! { "hooks": [ { "type": "command", "command": "/Users/me/.handoff/bin/handoff notify" } ] }
//! ```
//!
//! - **A path a shell would not read as one word**, such as one with a
//!   space, is written in single quotes: `sh` is the shell there.
//! - **On Windows** the handler is written in the exec form, `"command":
//!   "<path>", "args": ["notify"]`, because a command in the shell form goes
//!   to Git Bash or to PowerShell there, and the two do not read a path with
//!   `\` in it alike.
//! - **A handoff folder that is not the default one** is carried in front of
//!   the command, as a shell takes it: `HANDOFF_HOME=<folder> <path>
//!   notify`. On Windows there is no form that both shells read, and the
//!   exec form sets no variable. So there the hooks are not written, and the
//!   person gets the entry and is told to set the variable where Claude Code
//!   is started.
//! - **Without the installed binary**, when `init` could only register `npx
//!   -y @handoffmd/cli mcp`, there is no path to write and no hook that
//!   starts in a few milliseconds. Nothing is written then either.
//!
//! # Which hooks count as these
//!
//! A hook has no name. What takes its place is what the hook runs: **a
//! command handler that runs a program whose file is named `handoff` (or
//! `handoff.exe`) with the one argument `notify`**, in either form, whatever
//! its folder and whatever else a person added to the handler (`timeout`
//! is one such member) or to its group (`matcher`).
//!
//! - One that runs the launch's binary and carries the launch's
//!   `HANDOFF_HOME`, or none when the launch has none, is right, and [`add`]
//!   leaves it alone.
//! - One that runs another binary, or carries another folder, is replaced
//!   by [`add`]: there is one handoff folder behind one settings file.
//! - [`remove`] takes out the hooks the record says [`add`] put in: see
//!   "Taking the hooks out" below.
//!
//! A command in the shell form is read only when it is nothing but words:
//! plain characters, text in quotes, and assignments in front. Anything a
//! shell would expand makes it some other command, which is left alone.
//!
//! Only a whole group is added or taken out. When a person has put the
//! handler into a group beside other handlers, a right one is still found
//! right, but one that would have to be changed or taken out is left to the
//! person: [`Change::Manual`], and nothing is written.
//!
//! # Changing the file
//!
//! [`json_file`] finds the bytes of the one array element and changes
//! those. Every other hook and setting stays byte for byte. The file is
//! backed up to `settings.json.handoff-backup` before `init` first changes
//! it, and that backup is never replaced. It is written atomically, and
//! only while it is still what was read ([`Env::write_over`]): settings
//! that Claude Code saved in that moment are read again and the change
//! starts over from them, [`ATTEMPTS`] times at most. A file that cannot be
//! read as strict JSON is left untouched, and the person gets the entry to
//! paste.
//!
//! Hooks that run another `handoff notify` and that the record does not
//! say `init` wrote are the person's. Section 9: they are "replaced. `init`
//! says so and names the backup that holds it" ([`Change::ReplacedAfterBackup`]).
//! Where an older backup is in the way, nothing would hold them, and they
//! are left: the person gets the entry.
//!
//! What was put in is kept in the record (`state/adapters.json`) under
//! [`NAME`], which is not the name of the Claude Code adapter, so that
//! neither forgets what the other added. The note holds the path of the
//! settings file (`file`) and, for each event, the bytes that were put in
//! and the bytes they took the place of (`<event>#inserted` and
//! `<event>#removed`), the group that was put in as one line of JSON
//! (`<event>#value`), and which containers were created for the hook
//! (`<event>#created`: `["hooks","<event>"]` for the event's array,
//! `["hooks"]` when the `hooks` object was created too, and `[]` when the
//! file held no document). [`remove`] takes those bytes out again, which
//! gives back the file as it was. When they are no longer there in one
//! piece, because Claude Code wrote its settings again, the groups go by
//! their structure, and then the containers the note names go too when
//! they hold nothing else. A container the person had stays, also an empty
//! one. Where the note is about another file, nothing says what was
//! created, and nothing but the groups goes.
//!
//! A settings file that did not exist is created, with the folder above it
//! when that is missing. After [`remove`] it goes when nothing else is in
//! it, and so does the folder `init` made for it (section 9: "a file that
//! did not exist does not exist"). The backup goes when the file is again
//! what it holds ([`Env::done_with`]).
//!
//! # Taking the hooks out
//!
//! Section 9: "`handoff init --remove` deletes every entry it added." The
//! record is kept for each event, so [`remove`] takes out the hooks at the
//! events the note names, and those alone. A hook at the other event was
//! there before `init`, was found right and left alone, and is the person's:
//! it stays, byte for byte, also when it shares its group with other hooks.
//!
//! A hook `init` added that the person has since made run something else
//! is no longer `init`'s: it is not alone in its group any more, or runs
//! another program, variables or arguments than the note's group. A later
//! [`add`] treats it as the person's, which is replaced only where a backup
//! can hold it, and [`remove`] leaves it, takes out the hook at the other
//! event, says so, and the record forgets both.
//!
//! The hooks go from the settings file the note names, also when
//! `CLAUDE_CONFIG_DIR` names another folder now: the settings there are not
//! touched. Where there is no record, there is nothing to tell the hooks
//! apart by. [`remove`] then takes out every hook that runs `handoff
//! notify`, at both events. `init --remove` asks for that only when the
//! record names these hooks.
//!
//! A `CLAUDE_CONFIG_DIR` that is not an absolute path is not followed: it
//! would have the settings created under the directory `init` runs in. The
//! settings are then neither read nor written, and the person gets the
//! entry to add ([`Change::Manual`]).
//!
//! No command of Claude Code is run, so nothing here starts anything.
//!
//! # The hooks of another tool
//!
//! Codex keeps its hooks in a file of the same shape (section 10, Notices,
//! item 4), and the functions here add, take out and verify those too:
//! [`add_to`], [`remove_from`] and [`verify_in`], given what [`ToolHooks`]
//! tells apart. That is the name in the record, the arguments of `notify`,
//! a `timeout`, whether a handler can be written for Windows, and the
//! member that turns every hook off. Everything above holds for them as
//! well, each in its own file ([`super::codex_hooks`]).

#![warn(missing_docs)]

use std::path::{Path, PathBuf};

use super::env::{ATTEMPTS, KEEPS_CHANGING};
use super::json_file::{self, Dialect, JsonError, Set, Splice};
use super::{
    AdapterError, Change, Env, Json, Launch, Manual, Note, SERVER_NAME, Verification, claude_code,
};
use crate::cli::plain;

/// The name the record keeps these hooks under. It is not the name of an
/// adapter: the hooks are offered on their own (section 10).
pub const NAME: &str = "Claude Code hooks";

/// The events the hooks are added to, in the order they are written.
pub const EVENTS: [&str; 2] = ["SessionStart", "UserPromptSubmit"];

/// Claude Code's hooks (section 10, Notices, item 2): `handoff notify`,
/// written with no `timeout`, in the exec form on Windows.
pub const CLAUDE_CODE: ToolHooks = ToolHooks {
    name: NAME,
    tool: "Claude Code",
    arguments: &[NOTIFY],
    timeout: None,
    exec_form: true,
    holding: "the settings",
    all_off: Some("disableAllHooks"),
};

/// The settings file in Claude Code's folder.
const FILE: &str = "settings.json";

/// The member of the settings that holds the hooks, and the member of a
/// group that holds its handlers.
const HOOKS: &str = "hooks";

/// The command of the binary that every hook runs: `handoff notify`
/// (section 9).
const NOTIFY: &str = "notify";

/// The names the installed binary has (section 9: the binary is `handoff`).
const PROGRAMS: [&str; 2] = ["handoff", "handoff.exe"];

/// The most characters of what a hook runs that are shown.
const SHOWN_CHARS: usize = 300;

/// The name of the file's path in the note.
const NOTE_FILE: &str = "file";

/// What is said of a file that is not UTF-8.
const NOT_TEXT: &str = "it is not UTF-8 text";

/// What stands for the settings file when its folder cannot be told.
const SOME_SETTINGS: &str = "settings.json in Claude Code's folder";

/// One agent tool's hooks that run `handoff notify`, and what tells them
/// apart from another tool's.
///
/// Claude Code's are [`CLAUDE_CODE`]. A tool whose hooks file has the shape
/// of Claude Code's settings (`hooks`, then the event, then a matcher
/// group, then its handlers) is served by the same functions, each tool in
/// its own file and under its own name in the record: [`add_to`],
/// [`remove_from`] and [`verify_in`]. Codex's are in
/// [`super::codex_hooks`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolHooks {
    /// The name the record keeps the hooks under, and the name of their
    /// lines in `init` and `doctor`.
    pub name: &'static str,
    /// The tool, as a sentence names it.
    pub tool: &'static str,
    /// What the binary is given: `notify`, and for a tool other than Claude
    /// Code `--for` and the tool's name (section 10).
    pub arguments: &'static [&'static str],
    /// The `timeout` in seconds a handler is written with, for a tool whose
    /// entry has one.
    pub timeout: Option<u32>,
    /// True for a tool that starts a handler written as `command` and
    /// `args` without a shell. Only such a handler is written on Windows,
    /// where the shells do not read a command line alike.
    pub exec_form: bool,
    /// What the file holds, as a sentence names it.
    pub holding: &'static str,
    /// The member of the file that turns every hook off when it is `true`,
    /// for a tool that has one.
    pub all_off: Option<&'static str>,
}

impl ToolHooks {
    /// What a hook runs, in words: `handoff notify`, or `handoff notify
    /// --for codex`.
    pub fn runs(&self) -> String {
        format!("{SERVER_NAME} {}", self.arguments.join(" "))
    }

    /// `program` with the arguments of these hooks.
    fn words(&self, program: &str) -> Vec<String> {
        std::iter::once(program)
            .chain(self.arguments.iter().copied())
            .map(str::to_owned)
            .collect()
    }
}

/// Where a tool keeps its hooks: the file, or, when the folder it is in
/// cannot be told, what stands for it and why.
pub type Place = Result<PathBuf, Unknown>;

/// A hooks file whose folder cannot be told: a folder variable names one
/// that is not an absolute path (section 9). It is neither read nor
/// written then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unknown {
    /// What stands for the file in a line.
    pub place: &'static str,
    /// Why its folder cannot be told.
    pub reason: &'static str,
}

/// Claude Code's user settings: `settings.json` in `~/.claude`, or in the
/// folder `CLAUDE_CONFIG_DIR` names.
pub fn settings_file(env: &Env) -> PathBuf {
    claude_code::config_dir(env).join(FILE)
}

/// [`settings_file`], when its folder can be told.
fn place(env: &Env) -> Place {
    if claude_code::config_dir_is_known(env) {
        Ok(settings_file(env))
    } else {
        Err(Unknown {
            place: SOME_SETTINGS,
            reason: claude_code::NO_CONFIG_DIR,
        })
    }
}

/// Adds the two hooks that run the `notify` of `launch`'s binary.
///
/// `launch` is the launch `init` registers with Claude Code: its `command`
/// is the installed binary, and its `env` carries the handoff folder when
/// that is not the default one.
///
/// The answer is [`Change::AlreadyRight`] when both hooks are there, and
/// then nothing is written; [`Change::Added`] when one or both were added;
/// [`Change::Replaced`] when a hook that ran another `handoff notify` and
/// that `init` wrote was replaced; [`Change::ReplacedAfterBackup`] when one
/// that `init` did not write was; and [`Change::Manual`], with nothing
/// written, when it cannot be done soundly: see the module's documentation.
pub fn add(env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
    add_on(env, launch, cfg!(windows))
}

/// [`add`], for Windows or for anything else.
fn add_on(env: &Env, launch: &Launch, windows: bool) -> Result<Change, AdapterError> {
    add_to(env, launch, &CLAUDE_CODE, place(env), windows)
}

/// [`add`] for any tool's `hooks`, in the file `place` names, for Windows
/// or for anything else.
pub fn add_to(
    env: &Env,
    launch: &Launch,
    hooks: &ToolHooks,
    place: Place,
    windows: bool,
) -> Result<Change, AdapterError> {
    let shown = match &place {
        Ok(file) => file.display().to_string(),
        Err(unknown) => unknown.place.to_owned(),
    };
    let Some(wanted) = Invocation::of(hooks, launch) else {
        let bare = Invocation {
            variables: launch.env.clone(),
            words: hooks.words(SERVER_NAME),
        };
        return Ok(by_hand_at(
            shown,
            "handoff is not installed at a fixed path, which a hook needs to start it at once; \
             this entry works when `handoff` is on the PATH"
                .to_owned(),
            &group_of(bare.pasted_handler(hooks, windows)),
        ));
    };
    let Some(handler) = wanted.handler(hooks, windows) else {
        return Ok(by_hand_at(
            shown,
            on_windows(hooks, &wanted),
            &group_of(wanted.pasted_handler(hooks, windows)),
        ));
    };
    let group = group_of(handler);
    let file = match place {
        Ok(file) => file,
        // The file would be read and created under the directory this
        // command runs in. It is not looked at.
        Err(unknown) => {
            return Ok(by_hand_at(
                unknown.place.to_owned(),
                unknown.reason.to_owned(),
                &group,
            ));
        }
    };

    for _ in 0..ATTEMPTS {
        let read = env.read(&file)?;
        let text = match read.clone().map(String::from_utf8) {
            // A file that is created starts as a document with nothing in
            // it. When the hooks are taken out again and nothing else is in
            // it, it goes (section 9: "a file that did not exist does not
            // exist").
            None => "{}\n".to_owned(),
            Some(Ok(text)) => text,
            Some(Err(_)) => return Ok(by_hand(&file, NOT_TEXT.to_owned(), &group)),
        };
        let mut note = note_for(env, hooks, &file)?;
        let (new, stale) = match with_hooks(&text, &mut note, hooks, &wanted, &group) {
            Ok(None) => return Ok(Change::AlreadyRight),
            Ok(Some(planned)) => planned,
            Err(refusal) => return Ok(by_hand(&file, refusal.reason(hooks), &group)),
        };
        let change = match stale {
            Stale::None => Change::Added,
            Stale::Inits => Change::Replaced,
            // Section 9: hooks that `init` did not write are "replaced.
            // `init` says so and names the backup that holds it." Where no
            // backup can hold them, they are left.
            Stale::Persons | Stale::Changed => match env.keeps(&file, text.as_bytes())? {
                Some(backup) => Change::ReplacedAfterBackup(vec![backup]),
                None if stale == Stale::Changed => {
                    return Ok(by_hand(&file, changed_since(hooks, &file), &group));
                }
                None => return Ok(by_hand(&file, not_kept(&file), &group)),
            },
        };
        // The record first: what is written is then always known.
        let before = env.record().get(hooks.name)?;
        note.set(NOTE_FILE, file.to_string_lossy());
        env.record().put(hooks.name, &note)?;
        match env.write_over(&file, read.as_deref(), new.as_bytes()) {
            Ok(true) => return Ok(change),
            // The file is no longer what was read: the record is made what
            // it was, and it starts over from what the file holds now.
            Ok(false) => env.record().restore(hooks.name, before.as_ref())?,
            Err(error) => {
                // Nothing was written, so the record is made what it was:
                // it never names hooks that are not there. What went wrong
                // with the file is what is reported.
                if !json_file::holds(env, &file, new.as_bytes()) {
                    let _ = env.record().restore(hooks.name, before.as_ref());
                }
                return Err(error);
            }
        }
    }
    Ok(by_hand(&file, KEEPS_CHANGING.to_owned(), &group))
}

/// The entry `hooks` would be added with for `launch`, left to the person
/// at `place` for `reason`: what a tool's own rule leaves to the person
/// before the file is looked at.
pub fn by_hand_for(
    hooks: &ToolHooks,
    launch: &Launch,
    place: String,
    reason: String,
    windows: bool,
) -> Change {
    let runs = Invocation::of(hooks, launch).unwrap_or_else(|| Invocation {
        variables: launch.env.clone(),
        words: hooks.words(SERVER_NAME),
    });
    by_hand_at(
        place,
        reason,
        &group_of(runs.pasted_handler(hooks, windows)),
    )
}

/// Why no hook is written on Windows.
fn on_windows(hooks: &ToolHooks, wanted: &Invocation) -> String {
    let tool = hooks.tool;
    if hooks.exec_form {
        format!(
            "a hook on Windows cannot carry {}; set it where {tool} is started, and add this \
             entry",
            names_of(&wanted.variables)
        )
    } else if wanted.variables.is_empty() {
        format!(
            "on Windows {tool} runs a hook's command with a shell that cannot be told from here; \
             check that this entry runs there, and add it"
        )
    } else {
        format!(
            "on Windows {tool} runs a hook's command with a shell that cannot be told from here, \
             and this entry cannot carry {}; set it where {tool} is started, check that this \
             entry runs there, and add it",
            names_of(&wanted.variables)
        )
    }
}

/// Whose hooks that ran another `handoff notify` [`with_hooks`] took out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stale {
    /// There were none.
    None,
    /// Only hooks that the record says `init` wrote.
    Inits,
    /// Hooks that `init` did not write, at one event or both.
    Persons,
    /// Hooks that `init` wrote and the person changed since, and no hooks
    /// that `init` did not write.
    Changed,
}

/// Why hooks `init` added and the person changed since are left: nothing
/// would hold what the person put there.
fn changed_since(hooks: &ToolHooks, file: &Path) -> String {
    format!(
        "a hook that `handoff init` added to {} was changed since to run something else, and no \
         backup can hold it: {} holds {} as they were before `handoff init`, and a backup is \
         never replaced. It is left as it is: put these hooks in its place yourself, or delete \
         it and run `handoff init` again",
        file.display(),
        super::env::backup_of(file).display(),
        hooks.holding
    )
}

/// Why hooks of the person's own are not replaced: nothing would hold them.
fn not_kept(file: &Path) -> String {
    format!(
        "hooks that run another handoff are in {} that `handoff init` did not write, and no \
         backup can hold them: {} is from an earlier change, and a backup is never replaced. \
         Move that backup away and run `handoff init` again, or put these hooks in the place of \
         the others yourself",
        file.display(),
        super::env::backup_of(file).display()
    )
}

/// `text` with a group that runs `wanted` at each event that has none, and
/// whose hooks that ran another `handoff notify` went for it. `None` when
/// both events have one already. What is put in is kept in `note`: the
/// bytes, and which containers were created for them (`<event>#created`,
/// the path of the outermost one as [`json_file::path_line`] writes it).
fn with_hooks(
    text: &str,
    note: &mut Note,
    hooks: &ToolHooks,
    wanted: &Invocation,
    group: &Json,
) -> Result<Option<(String, Stale)>, Refusal> {
    // What is there, before anything is changed.
    let mut missing = Vec::new();
    for event in EVENTS {
        let found = notify_groups(text, hooks, event, Some(wanted))?;
        if found.iter().any(|group| group.right) {
            continue;
        }
        if found.iter().any(|group| !group.alone) {
            return Err(Refusal::Shared(event));
        }
        missing.push((event, !found.is_empty()));
    }
    if missing.is_empty() {
        return Ok(None);
    }
    // A hook that ran another `handoff notify` at an event is `init`'s when
    // the record says `init` put one in there, and it still runs what was
    // put in.
    let mut stale = Stale::None;
    for (event, found) in &missing {
        if *found {
            let groups = notify_groups(text, hooks, event, None)?;
            if splice_in(note, event).is_none() {
                stale = Stale::Persons;
            } else if !still_added(note, hooks, event, &groups) {
                if stale != Stale::Persons {
                    stale = Stale::Changed;
                }
            } else if stale == Stale::None {
                stale = Stale::Inits;
            }
        }
    }
    let mut text = text.to_owned();
    // Hooks that run another `handoff notify` go first, the last event
    // first, which is the order in which what was put in comes out.
    for (event, found) in missing.iter().rev() {
        if *found {
            text = without_notify(&text, hooks, event, splice_in(note, event).as_ref())?;
        }
    }
    for (event, _) in &missing {
        let path = [HOOKS, *event];
        // What is missing now is created now. What `init` created in an
        // earlier run and is still there is still `init`'s.
        let now = json_file::first_missing(&text, &path, Dialect::Json)?;
        let earlier = created_in(note, event);
        let created = match (now, earlier) {
            (Some(now), Some(then)) => Some(now.min(then)),
            (now, then) => now.or(then),
        };
        match json_file::append(&text, &path, group, Dialect::Json)? {
            Set::Added { text: new, splice } => {
                text = new;
                note.set(&format!("{event}#inserted"), splice.inserted);
                note.set(&format!("{event}#removed"), splice.removed);
                note.set(&format!("{event}#value"), json_file::line_of(group));
                match created {
                    Some(depth) => note.set(
                        &format!("{event}#created"),
                        json_file::path_line(&path[..depth]),
                    ),
                    None => {
                        note.remove(&format!("{event}#created"));
                    }
                }
            }
            Set::Unchanged | Set::Replaced { .. } => return Err(JsonError::Layout.into()),
        }
    }
    Ok(Some((text, stale)))
}

/// Takes the hooks that run `handoff notify` out of Claude Code's user
/// settings: the bytes [`add`] put in when they are still there, and the
/// groups by their structure otherwise. Only the events the record names
/// are touched: see the module's documentation.
///
/// The answer is [`Change::Removed`], [`Change::NothingToRemove`] when there
/// was none, or [`Change::Manual`], with nothing written, when the file
/// cannot be read or a hook shares its group with others.
pub fn remove(env: &Env) -> Result<Change, AdapterError> {
    remove_from(env, &CLAUDE_CODE, place(env))
}

/// [`remove`] for any tool's `hooks`. `place` is where the hooks would be
/// added now.
pub fn remove_from(env: &Env, hooks: &ToolHooks, place: Place) -> Result<Change, AdapterError> {
    // Section 9: "`init --remove` deletes exactly those parts". The hooks
    // go from the file the record says `add` put them in, which a folder
    // variable may have named at the time: the file it names now is not
    // touched then.
    let recorded = env
        .record()
        .get(hooks.name)?
        .and_then(|note| note.get(NOTE_FILE).map(PathBuf::from));
    let by_hand = |place: String, reason: String| {
        Change::Manual(Manual {
            place,
            reason,
            entry: format!(
                "the hooks that run `{}`, under {HOOKS} > {} and {HOOKS} > {}",
                hooks.runs(),
                EVENTS[0],
                EVENTS[1]
            ),
        })
    };
    let file = match (recorded, place) {
        (Some(file), _) | (None, Ok(file)) => file,
        (None, Err(unknown)) => {
            return Ok(by_hand(unknown.place.to_owned(), unknown.reason.to_owned()));
        }
    };
    let file = file.as_path();
    let shown = || file.display().to_string();
    for _ in 0..ATTEMPTS {
        let Some(bytes) = env.read(file)? else {
            env.done_with(file)?;
            env.record().forget(hooks.name)?;
            return Ok(Change::NothingToRemove);
        };
        let Ok(original) = String::from_utf8(bytes.clone()) else {
            return Ok(by_hand(shown(), NOT_TEXT.to_owned()));
        };
        let note = note_for(env, hooks, file)?;
        let (left, changed) = match without_hooks(&original, hooks, &note) {
            Ok(left) => left,
            Err(refusal) => return Ok(by_hand(shown(), refusal.reason(hooks))),
        };
        // Section 9: "a part a person had in place stays". A hook `init`
        // added that the person has changed since is theirs: it stays, and
        // the record no longer says it is `init`'s.
        let outcome = if changed.is_empty() {
            Change::Removed
        } else {
            by_hand(
                shown(),
                format!(
                    "the hook that `handoff init` added at {} was changed since to run something \
                     else, so it is left as it is: delete it yourself if it is not yours",
                    changed.join(" and ")
                ),
            )
        };
        let done = match left {
            Left::Text(text) if text == original => {
                env.done_with(file)?;
                env.record().forget(hooks.name)?;
                return Ok(if changed.is_empty() {
                    Change::NothingToRemove
                } else {
                    outcome
                });
            }
            // Section 9: a file that `init` created and that holds nothing
            // else afterwards goes too.
            Left::Text(text)
                if env.created(file)? && json_file::is_empty_document(&text, Dialect::Json) =>
            {
                env.remove_over(file, &bytes)?
            }
            Left::Nothing if env.created(file)? => env.remove_over(file, &bytes)?,
            Left::Text(text) => env.write_over(file, Some(&bytes), text.as_bytes())?,
            Left::Nothing => env.write_over(file, Some(&bytes), b"")?,
        };
        if done {
            env.done_with(file)?;
            env.record().forget(hooks.name)?;
            return Ok(outcome);
        }
    }
    Ok(by_hand(shown(), KEEPS_CHANGING.to_owned()))
}

/// What [`without_hooks`] left of the file.
enum Left {
    /// The file's text without the hooks.
    Text(String),
    /// Nothing: the file held no document before `add`, and holds nothing
    /// else now.
    Nothing,
}

/// `text` without the hooks that run `handoff notify`, at the events
/// `note` says [`add`] put one in, and without the containers the note says
/// were created for them when they hold nothing else. A note that names no
/// event says nothing about this file, and then it is both events, and no
/// container is taken out.
///
/// An event at which the hook [`add`] put in was changed since to run
/// something else is left as it is ([`still_added`]). Those events are
/// answered beside what is left of the text.
fn without_hooks(
    text: &str,
    hooks: &ToolHooks,
    note: &Note,
) -> Result<(Left, Vec<&'static str>), Refusal> {
    // Section 9: `init --remove` "deletes every entry it added". A hook at
    // an event the note does not name was there before, and is not looked
    // at: not even to see whether it shares its group.
    let added: Vec<&'static str> = EVENTS
        .into_iter()
        .filter(|event| splice_in(note, event).is_some())
        .collect();
    let mut changed = Vec::new();
    let events = if added.is_empty() {
        EVENTS.to_vec()
    } else {
        let mut events = Vec::new();
        for event in added {
            let found = notify_groups(text, hooks, event, None)?;
            if found.is_empty() || still_added(note, hooks, event, &found) {
                events.push(event);
            } else {
                changed.push(event);
            }
        }
        events
    };
    let left = without_hooks_at(text, hooks, note, &events)?;
    Ok((left, changed))
}

/// [`without_hooks`] at these events.
fn without_hooks_at(
    text: &str,
    hooks: &ToolHooks,
    note: &Note,
    events: &[&'static str],
) -> Result<Left, Refusal> {
    for event in events {
        if notify_groups(text, hooks, event, None)?
            .iter()
            .any(|group| !group.alone)
        {
            return Err(Refusal::Shared(event));
        }
    }
    let mut text = text.to_owned();
    // The last event first: the order in which what was put in comes out.
    for event in events.iter().rev() {
        text = without_notify(&text, hooks, event, splice_in(note, event).as_ref())?;
    }
    // Section 9: "A file or a container that `init` created and that holds
    // nothing else afterwards goes with them." The arrays first, then the
    // `hooks` object, which either event may have created, and then the
    // document, when the file held none.
    let mut outermost: Option<usize> = None;
    for event in events {
        let Some(depth) = created_in(note, event) else {
            continue;
        };
        outermost = Some(outermost.map_or(depth, |was| was.min(depth)));
        if let json_file::Pruned::Text(pruned) =
            json_file::prune(&text, &[HOOKS, event], depth.max(2), Dialect::Json)?
        {
            text = pruned;
        }
    }
    if let Some(depth) = outermost.filter(|depth| *depth < 2) {
        match json_file::prune(&text, &[HOOKS], depth, Dialect::Json)? {
            json_file::Pruned::Text(pruned) => text = pruned,
            json_file::Pruned::Nothing => {
                // What the file held before `add`: no document at all,
                // which the bytes `add` took the place of still show.
                return Ok(events
                    .iter()
                    .filter_map(|event| splice_in(note, event))
                    .map(|splice| splice.removed)
                    .find(|removed| removed.trim().is_empty())
                    .map_or(Left::Nothing, Left::Text));
            }
        }
    }
    Ok(Left::Text(text))
}

/// How far out the containers on the way to the hooks at `event` were
/// created, as [`json_file::first_missing`] counts: `Some(2)` for the
/// event's array alone, `Some(1)` with the `hooks` object, `Some(0)` for
/// the document too. `None` when the note says none was.
fn created_in(note: &Note, event: &str) -> Option<usize> {
    note.get(&format!("{event}#created"))
        .and_then(|line| json_file::path_depth(line, &[HOOKS, event]))
        .filter(|depth| *depth <= 2)
}

/// Says whether Claude Code's user settings run the `notify` of `launch`'s
/// binary at both events, for `handoff doctor`. It reads the file, changes
/// nothing and runs nothing.
pub fn verify(env: &Env, launch: &Launch) -> Verification {
    verify_in(env, launch, &CLAUDE_CODE, place(env))
}

/// [`verify`] for any tool's `hooks`, in the file `place` names.
pub fn verify_in(env: &Env, launch: &Launch, hooks: &ToolHooks, place: Place) -> Verification {
    let file = match place {
        Ok(file) => file,
        Err(unknown) => return Verification::Unknown(unknown.reason.to_owned()),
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
    let wanted = Invocation::of(hooks, launch);
    let runs = hooks.runs();
    let mut right = 0;
    let mut there = 0;
    let mut wrong = Vec::new();
    for event in EVENTS {
        let found = match notify_groups(&text, hooks, event, wanted.as_ref()) {
            Ok(found) => found,
            Err(error) => return Verification::Unknown(format!("{shown} cannot be read: {error}")),
        };
        if found.iter().any(|group| group.right) {
            right += 1;
            there += 1;
        } else if let Some(other) = found.first() {
            there += 1;
            wrong.push(format!(
                "at {event} it runs {}, which is not what `handoff init` writes",
                other.runs
            ));
        } else {
            wrong.push(format!("at {event} it has no hook that runs {runs}"));
        }
    }
    if there == 0 {
        return Verification::NotRegistered(format!("{shown} has no hook that runs {runs}"));
    }
    if right < EVENTS.len() {
        return Verification::Different(format!("{shown}: {}", wrong.join("; ")));
    }
    let mut detail = format!(
        "{shown} runs {} at {} and {}",
        wanted.map(|wanted| wanted.shown()).unwrap_or_default(),
        EVENTS[0],
        EVENTS[1]
    );
    // Claude Code runs no hook while this is set, unless the settings of a
    // project set it back.
    if let Some(member) = hooks.all_off
        && matches!(
            json_file::get(&text, &[member], Dialect::Json),
            Ok(Some(Json::Bool(true)))
        )
    {
        detail.push_str(&format!(
            ", but the file sets {member}, which turns hooks off"
        ));
    }
    Verification::Registered(detail)
}

/// Why the hooks cannot be changed by this program.
enum Refusal {
    /// The file is not strict JSON, or is laid out in a way that is not
    /// edited.
    Json(JsonError),
    /// A hook that runs `handoff notify` at this event shares its group
    /// with other hooks.
    Shared(&'static str),
}

impl From<JsonError> for Refusal {
    fn from(error: JsonError) -> Self {
        Self::Json(error)
    }
}

impl Refusal {
    fn reason(&self, hooks: &ToolHooks) -> String {
        match self {
            Self::Json(error) => error.to_string(),
            Self::Shared(event) => format!(
                "the hook that runs {} at {event} shares its group with other hooks, and only a \
                 whole group is changed",
                hooks.runs()
            ),
        }
    }
}

/// What the person does when the hooks cannot be added: the place, the
/// reason, and a whole document with just the two hooks.
fn by_hand(file: &Path, reason: String, group: &Json) -> Change {
    by_hand_at(file.display().to_string(), reason, group)
}

/// [`by_hand`] for a place that is said in words.
fn by_hand_at(place: String, reason: String, group: &Json) -> Change {
    let events = EVENTS
        .iter()
        .map(|event| ((*event).to_owned(), Json::Array(vec![group.clone()])))
        .collect();
    Change::Manual(Manual {
        place,
        reason,
        entry: json_file::document(&[HOOKS], &Json::Object(events)),
    })
}

/// A matcher group that matches everything and holds one handler.
fn group_of(handler: Json) -> Json {
    Json::Object(vec![(HOOKS.to_owned(), Json::Array(vec![handler]))])
}

/// The note of the hooks in this file. A note about another file, which a
/// folder variable may have named at the time, says nothing about this
/// one.
fn note_for(env: &Env, hooks: &ToolHooks, file: &Path) -> Result<Note, AdapterError> {
    Ok(env
        .record()
        .get(hooks.name)?
        .filter(|note| note.get(NOTE_FILE) == Some(&*file.to_string_lossy()))
        .unwrap_or_default())
}

/// What the note says was put in at `event`.
fn splice_in(note: &Note, event: &str) -> Option<Splice> {
    let text = |what: &str| note.get(&format!("{event}#{what}")).map(str::to_owned);
    text("inserted")
        .zip(text("removed"))
        .map(|(inserted, removed)| Splice { inserted, removed })
}

/// What the hook [`add`] put in at `event` runs, by the note. `None` when
/// the note does not say.
fn added_runs(note: &Note, hooks: &ToolHooks, event: &str) -> Option<Invocation> {
    let group = json_file::value_of_line(note.get(&format!("{event}#value"))?)?;
    match group.get(HOOKS)?.as_array()? {
        [handler] => Invocation::read(hooks, handler),
        _ => None,
    }
}

/// True when the groups at `event` that run `handoff notify` are still the
/// one the note says [`add`] put in: each is alone in its group and runs
/// what was written. What else a person put into the handler or the group,
/// such as a `timeout` or a `matcher`, does not count. A hook the person
/// has made run something else is theirs (section 9: "a part a person had
/// in place stays").
fn still_added(note: &Note, hooks: &ToolHooks, event: &str, found: &[Found]) -> bool {
    added_runs(note, hooks, event).is_some_and(|runs| {
        found
            .iter()
            .all(|group| group.alone && group.notifies == [runs.clone()])
    })
}

/// A group at an event that holds a handler that runs `handoff notify`.
struct Found {
    /// The place of the group in the event's array.
    index: usize,
    /// The handler is the only one in its group.
    alone: bool,
    /// The handler runs what is wanted.
    right: bool,
    /// What the handler runs, as one clean line.
    runs: String,
    /// What each handler of the group that runs `handoff notify` runs.
    notifies: Vec<Invocation>,
}

/// The groups at `event` in `text` that hold a handler that runs `handoff
/// notify` with the arguments of `hooks`, in their order. `wanted` is what
/// a right one runs.
fn notify_groups(
    text: &str,
    hooks: &ToolHooks,
    event: &str,
    wanted: Option<&Invocation>,
) -> Result<Vec<Found>, JsonError> {
    let groups = json_file::get(text, &[HOOKS, event], Dialect::Json)?;
    let Some(groups) = groups.as_ref().and_then(Json::as_array) else {
        return Ok(Vec::new());
    };
    Ok(groups
        .iter()
        .enumerate()
        .filter_map(|(index, group)| {
            let handlers = group.get(HOOKS)?.as_array()?;
            let notifies: Vec<Invocation> = handlers
                .iter()
                .filter_map(|handler| Invocation::read(hooks, handler))
                .filter(|runs| runs.is_notify(hooks))
                .collect();
            let first = notifies.first()?;
            Some(Found {
                index,
                alone: handlers.len() == 1,
                right: wanted.is_some_and(|wanted| notifies.contains(wanted)),
                runs: first.shown(),
                notifies: notifies.clone(),
            })
        })
        .collect())
}

/// `text` without the groups at `event` that run `handoff notify`. The
/// caller has seen that each holds nothing else.
///
/// What an earlier [`add`] put in goes by its bytes, which gives back the
/// text as it was. Whatever is left goes by its structure.
fn without_notify(
    text: &str,
    hooks: &ToolHooks,
    event: &str,
    splice: Option<&Splice>,
) -> Result<String, JsonError> {
    let path = [HOOKS, event];
    let mut text = text.to_owned();
    if let Some(splice) = splice
        && let Some(undone) = json_file::undo_append(&text, &path, splice, Dialect::Json)?
    {
        text = undone;
    }
    // The last first, so that the places of the others stay what they are.
    for group in notify_groups(&text, hooks, event, None)?.iter().rev() {
        text = json_file::remove_element(&text, &path, group.index, Dialect::Json)?
            .ok_or(JsonError::Layout)?;
    }
    Ok(text)
}

/// What a command handler runs, whichever form it is written in: the
/// variables set for the command, and its words.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Invocation {
    /// The variables set in front of the command, in their order.
    variables: Vec<(String, String)>,
    /// The program and its arguments.
    words: Vec<String>,
}

impl Invocation {
    /// What the hook of `launch` runs: its binary with the arguments of
    /// `hooks`, and its variables. `None` when the launch is not through a
    /// file at a fixed path, as the one through `npx` is not.
    fn of(hooks: &ToolHooks, launch: &Launch) -> Option<Self> {
        Path::new(&launch.command).is_absolute().then(|| Self {
            variables: launch.env.clone(),
            words: hooks.words(&launch.command),
        })
    }

    /// What a handler runs. `None` for a handler that is not a command, for
    /// a command in the shell form that is more than words, and for one in
    /// the exec form where the tool has none.
    fn read(hooks: &ToolHooks, handler: &Json) -> Option<Self> {
        if handler.get("type")?.as_str()? != "command" {
            return None;
        }
        let command = handler.get("command")?.as_str()?;
        match handler.get("args") {
            Some(args) if hooks.exec_form => {
                let mut words = vec![command.to_owned()];
                for arg in args.as_array()? {
                    words.push(arg.as_str()?.to_owned());
                }
                Some(Self {
                    variables: Vec::new(),
                    words,
                })
            }
            // A tool without the exec form starts no `args`: what such a
            // handler runs cannot be told.
            Some(_) => None,
            None => {
                // A command written for PowerShell is not read as one
                // written for `sh`.
                if handler
                    .get("shell")
                    .is_some_and(|shell| shell.as_str() != Some("bash"))
                {
                    return None;
                }
                shell_words(command)
            }
        }
    }

    /// True for a program named `handoff` with the arguments of `hooks`,
    /// and no others.
    fn is_notify(&self, hooks: &ToolHooks) -> bool {
        let Some((program, arguments)) = self.words.split_first() else {
            return false;
        };
        let file = program.rsplit(['/', '\\']).next().unwrap_or(program);
        PROGRAMS.contains(&file)
            && arguments
                .iter()
                .map(String::as_str)
                .eq(hooks.arguments.iter().copied())
    }

    /// The handler that is written for it. `None` when there is no sound
    /// one: on Windows, for a tool without the exec form, and with a
    /// variable to carry.
    fn handler(&self, hooks: &ToolHooks, windows: bool) -> Option<Json> {
        match (windows, hooks.exec_form, self.variables.is_empty()) {
            (false, _, _) => Some(self.shell_handler(hooks)),
            (true, true, true) => Some(self.exec_handler(hooks)),
            (true, _, _) => None,
        }
    }

    /// The handler that is shown to the person when none is written: the
    /// one that would be written, and otherwise the nearest there is,
    /// without the variables.
    fn pasted_handler(&self, hooks: &ToolHooks, windows: bool) -> Json {
        match self.handler(hooks, windows) {
            Some(handler) => handler,
            None if hooks.exec_form => self.exec_handler(hooks),
            None => self.windows_handler(hooks),
        }
    }

    /// The handler in the shell form, as section 10 shows it: one command
    /// line, with the variables in front, written for `sh`.
    fn shell_handler(&self, hooks: &ToolHooks) -> Json {
        command_handler(
            hooks,
            Json::string(sh_line(&self.variables, &self.words)),
            None,
        )
    }

    /// The handler in the exec form: the program, and its arguments as they
    /// are. It carries no variable.
    fn exec_handler(&self, hooks: &ToolHooks) -> Json {
        let (program, args) = match self.words.split_first() {
            Some((program, args)) => (program.as_str(), args),
            None => ("", &[][..]),
        };
        command_handler(hooks, Json::string(program), Some(Json::strings(args)))
    }

    /// The handler shown for Windows where the tool has no exec form: one
    /// command line, with a word that holds a space in double quotes. It
    /// carries no variable.
    fn windows_handler(&self, hooks: &ToolHooks) -> Json {
        command_handler(hooks, Json::string(windows_line(&self.words)), None)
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

/// A command line as `sh` reads it: the variables in front, then the words,
/// each as it is when it is made of plain characters and in single quotes
/// otherwise.
pub(super) fn sh_line(variables: &[(String, String)], words: &[String]) -> String {
    let mut line = Vec::new();
    for (name, value) in variables {
        line.push(format!("{name}={}", sh_word(value)));
    }
    line.extend(words.iter().map(|word| sh_word(word)));
    line.join(" ")
}

/// A command line shown for Windows, where the shell is not known: the
/// words, with one that holds a space, or is empty, in double quotes. It
/// carries no variable.
pub(super) fn windows_line(words: &[String]) -> String {
    let line: Vec<String> = words
        .iter()
        .map(|word| {
            if word.is_empty() || word.contains(' ') {
                format!("\"{word}\"")
            } else {
                word.clone()
            }
        })
        .collect();
    line.join(" ")
}

/// A command handler of `hooks`: `type`, `command`, `args` when there are
/// any, and the tool's `timeout`.
fn command_handler(hooks: &ToolHooks, command: Json, args: Option<Json>) -> Json {
    let mut members = vec![
        ("type".to_owned(), Json::string("command")),
        ("command".to_owned(), command),
    ];
    if let Some(args) = args {
        members.push(("args".to_owned(), args));
    }
    if let Some(seconds) = hooks.timeout {
        members.push(("timeout".to_owned(), Json::Number(seconds.to_string())));
    }
    Json::Object(members)
}

/// The names of variables, for a line.
fn names_of(variables: &[(String, String)]) -> String {
    variables
        .iter()
        .map(|(name, _)| plain(name))
        .collect::<Vec<_>>()
        .join(" and ")
}

/// True for a character `sh` reads as itself wherever it stands in a word.
fn is_sh_plain(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || "_./-+:,@%".contains(ch)
}

/// True for a letter or a digit that is not ASCII. `sh` reads one as
/// itself. It is still written in quotes.
fn is_letter(ch: char) -> bool {
    !ch.is_ascii() && ch.is_alphanumeric()
}

/// A word as `sh` takes it: as it is when it is made of plain characters,
/// and in single quotes otherwise.
fn sh_word(word: &str) -> String {
    if !word.is_empty() && word.chars().all(is_sh_plain) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// True for the name of a shell variable.
fn is_variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Reads a command line that is nothing but words, as `sh` would: the
/// assignments in front of it, and its words.
///
/// A word is made of plain characters, of text in single quotes, of text in
/// double quotes that holds nothing to expand, and of `\'`. Words are
/// separated by spaces and tabs. Anything else, such as `$`, a pipe or a
/// line break, makes it a command this does not read: `None`.
fn shell_words(command: &str) -> Option<Invocation> {
    let mut variables = Vec::new();
    let mut words = Vec::new();
    let mut chars = command.chars().peekable();
    loop {
        while chars.next_if(|ch| matches!(*ch, ' ' | '\t')).is_some() {}
        if chars.peek().is_none() {
            break;
        }
        let mut word = String::new();
        // How much of the word was written without quotes from its start:
        // the name of an assignment and its `=` must be.
        let mut bare = 0;
        let mut quoted = false;
        while let Some(ch) = chars.next_if(|ch| !matches!(*ch, ' ' | '\t')) {
            match ch {
                '\'' => {
                    quoted = true;
                    loop {
                        match chars.next()? {
                            '\'' => break,
                            inside => word.push(inside),
                        }
                    }
                }
                '"' => {
                    quoted = true;
                    loop {
                        match chars.next()? {
                            '"' => break,
                            '$' | '`' | '\\' => return None,
                            inside => word.push(inside),
                        }
                    }
                }
                '\\' => {
                    quoted = true;
                    match chars.next()? {
                        '\'' => word.push('\''),
                        _ => return None,
                    }
                }
                plain if is_sh_plain(plain) || plain == '=' || is_letter(plain) => {
                    word.push(plain);
                    if !quoted {
                        bare = word.len();
                    }
                }
                _ => return None,
            }
        }
        let assignment = word[..bare]
            .find('=')
            .filter(|at| words.is_empty() && is_variable_name(&word[..*at]));
        match assignment {
            Some(at) => variables.push((word[..at].to_owned(), word[at + 1..].to_owned())),
            None => words.push(word),
        }
    }
    (!words.is_empty()).then_some(Invocation { variables, words })
}

/// The variables set in front of a command line, in their order, and its
/// words: the program and its arguments.
pub(super) type CommandWords = (Vec<(String, String)>, Vec<String>);

/// What a command line runs, read as [`shell_words`] reads one for `sh`:
/// the variables set in front of it, and its words. `None` for a command
/// line that is more than words. Kimi Code runs a hook's command with `sh`
/// too (section 10, Notices, item 9).
pub(super) fn sh_command_words(command: &str) -> Option<CommandWords> {
    shell_words(command).map(|found| (found.variables, found.words))
}

/// The command line for `sh` that sets `variables` and runs `words`, as
/// [`Invocation::shell_handler`] writes it, with [`sh_line`]: each value and
/// word as it is when it is made of plain characters, and in single quotes
/// otherwise. [`sh_command_words`] reads it back as it was.
pub(super) fn sh_command_line(variables: &[(String, String)], words: &[String]) -> String {
    sh_line(variables, words)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::env::testing::env_in;

    /// The path of a binary that is absolute on this machine and has a
    /// space in it.
    fn binary() -> &'static str {
        if cfg!(windows) {
            "C:\\Users\\John Smith\\.handoff\\bin\\handoff.exe"
        } else {
            "/Users/John Smith/.handoff/bin/handoff"
        }
    }

    /// An `Env` in `dir` whose settings hold `content`.
    fn env_with(dir: &Path, content: &str) -> (Env, PathBuf) {
        let env = env_in(dir);
        let file = settings_file(&env);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, content).unwrap();
        (env, file)
    }

    #[test]
    fn on_windows_the_hooks_are_added_in_the_exec_form_found_right_and_taken_out_again() {
        let dir = tempfile::tempdir().unwrap();
        let before = "{\n  \"model\": \"opus\"\n}\n";
        let (env, file) = env_with(dir.path(), before);
        let launch = launch(binary(), &[]);
        assert_eq!(add_on(&env, &launch, true).unwrap(), Change::Added);

        let text = std::fs::read_to_string(&file).unwrap();
        let written = handler(&format!(
            r#"{{"type": "command", "command": {}, "args": ["notify"]}}"#,
            serde_json::Value::String(binary().to_owned())
        ));
        for event in EVENTS {
            assert_eq!(
                json_file::get(&text, &[HOOKS, event], Dialect::Json).unwrap(),
                Some(Json::Array(vec![group_of(written.clone())])),
                "{text}"
            );
        }
        assert!(verify(&env, &launch).is_registered());
        assert_eq!(add_on(&env, &launch, true).unwrap(), Change::AlreadyRight);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        assert_eq!(env.record().tools().unwrap(), [NAME]);

        assert_eq!(remove(&env).unwrap(), Change::Removed);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        assert!(env.record().tools().unwrap().is_empty());
    }

    #[test]
    fn on_windows_a_folder_that_is_not_the_default_one_is_left_to_the_person() {
        let dir = tempfile::tempdir().unwrap();
        let before = "{\"model\": \"opus\"}\n";
        let (env, file) = env_with(dir.path(), before);
        let launch = launch(binary(), &[("HANDOFF_HOME", "/srv/handoff")]);
        let change = add_on(&env, &launch, true).unwrap();
        let Change::Manual(manual) = change else {
            panic!("no form carries the folder there: {change:?}");
        };
        assert_eq!(manual.place, file.display().to_string());
        assert_eq!(
            manual.reason,
            "a hook on Windows cannot carry HANDOFF_HOME; set it where Claude Code is started, \
             and add this entry"
        );
        // The entry is the hooks without the folder, in the exec form.
        let written = handler(&format!(
            r#"{{"type": "command", "command": {}, "args": ["notify"]}}"#,
            serde_json::Value::String(binary().to_owned())
        ));
        for event in EVENTS {
            assert_eq!(
                json_file::get(&manual.entry, &[HOOKS, event], Dialect::Json).unwrap(),
                Some(Json::Array(vec![group_of(written.clone())]))
            );
        }
        assert!(!manual.entry.contains("/srv/handoff"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before, "untouched");
        assert!(env.record().tools().unwrap().is_empty());

        // Elsewhere the folder goes in front of the command.
        assert_eq!(add_on(&env, &launch, false).unwrap(), Change::Added);
        assert!(verify(&env, &launch).is_registered());
    }

    #[test]
    fn without_a_path_the_entry_to_paste_names_the_command_alone() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let through_npm = launch("npx", &[]);
        for (windows, written) in [
            (false, r#"{"type": "command", "command": "handoff notify"}"#),
            (
                true,
                r#"{"type": "command", "command": "handoff", "args": ["notify"]}"#,
            ),
        ] {
            let Change::Manual(manual) = add_on(&env, &through_npm, windows).unwrap() else {
                panic!("a hook needs a path");
            };
            for event in EVENTS {
                assert_eq!(
                    json_file::get(&manual.entry, &[HOOKS, event], Dialect::Json).unwrap(),
                    Some(Json::Array(vec![group_of(handler(written))])),
                    "{}",
                    manual.entry
                );
            }
        }
        assert!(!dir.path().join("user").exists(), "nothing is created");
    }

    fn invocation(variables: &[(&str, &str)], words: &[&str]) -> Invocation {
        Invocation {
            variables: variables
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            words: words.iter().map(|word| (*word).to_owned()).collect(),
        }
    }

    fn handler(text: &str) -> Json {
        json_file::get(&format!("{{\"h\": {text}}}"), &["h"], Dialect::Json)
            .unwrap()
            .unwrap()
    }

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
    fn the_hook_of_a_launch_runs_its_binary_with_notify_and_its_folder() {
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        let binary = format!("{root}Users{}me", std::path::MAIN_SEPARATOR);
        assert_eq!(
            Invocation::of(&CLAUDE_CODE, &launch(&binary, &[])),
            Some(invocation(&[], &[&binary, "notify"]))
        );
        assert_eq!(
            Invocation::of(
                &CLAUDE_CODE,
                &launch(&binary, &[("HANDOFF_HOME", "/srv/h")])
            ),
            Some(invocation(
                &[("HANDOFF_HOME", "/srv/h")],
                &[&binary, "notify"]
            ))
        );
        // The launch through npm names no file.
        assert_eq!(Invocation::of(&CLAUDE_CODE, &launch("npx", &[])), None);
        assert_eq!(
            Invocation::of(&CLAUDE_CODE, &launch("bin/handoff", &[])),
            None
        );
    }

    #[test]
    fn on_macos_and_linux_the_handler_has_the_shape_of_section_10() {
        let plain = invocation(&[], &["/Users/me/.handoff/bin/handoff", "notify"]);
        assert_eq!(
            plain.handler(&CLAUDE_CODE, false),
            Some(handler(
                r#"{"type": "command", "command": "/Users/me/.handoff/bin/handoff notify"}"#
            ))
        );
        // A path a shell would not read as one word is in single quotes.
        let spaced = invocation(&[], &["/Users/John Smith/.handoff/bin/handoff", "notify"]);
        assert_eq!(
            spaced.handler(&CLAUDE_CODE, false),
            Some(handler(
                r#"{"type": "command", "command": "'/Users/John Smith/.handoff/bin/handoff' notify"}"#
            ))
        );
        // The folder goes in front, as a shell takes a variable.
        let moved = invocation(
            &[("HANDOFF_HOME", "/srv/hand off")],
            &["/srv/hand off/bin/handoff", "notify"],
        );
        assert_eq!(
            moved.handler(&CLAUDE_CODE, false),
            Some(handler(
                r#"{"type": "command", "command": "HANDOFF_HOME='/srv/hand off' '/srv/hand off/bin/handoff' notify"}"#
            ))
        );
    }

    #[test]
    fn on_windows_the_handler_is_in_the_exec_form_and_carries_no_variable() {
        let plain = invocation(
            &[],
            &[
                "C:\\Users\\John Smith\\.handoff\\bin\\handoff.exe",
                "notify",
            ],
        );
        assert_eq!(
            plain.handler(&CLAUDE_CODE, true),
            Some(handler(
                r#"{"type": "command", "command": "C:\\Users\\John Smith\\.handoff\\bin\\handoff.exe", "args": ["notify"]}"#
            ))
        );
        let moved = invocation(
            &[("HANDOFF_HOME", "D:\\h")],
            &["D:\\h\\bin\\handoff.exe", "notify"],
        );
        assert_eq!(
            moved.handler(&CLAUDE_CODE, true),
            None,
            "no form carries the folder"
        );
    }

    #[test]
    fn what_is_written_is_read_back_as_what_it_runs() {
        for words in [
            ["/Users/me/.handoff/bin/handoff", "notify"],
            ["/Users/John Smith/.handoff/bin/handoff", "notify"],
            ["/Users/it's me/.handoff/bin/handoff", "notify"],
            [
                "/Users/a$b/c`d/\"e\"/f\\g/h=i/~j/.handoff/bin/handoff",
                "notify",
            ],
            ["/Users/josé/.handoff/bin/handoff", "notify"],
            ["C:\\Users\\me\\.handoff\\bin\\handoff.exe", "notify"],
        ] {
            for variables in [
                &[][..],
                &[("HANDOFF_HOME", "/srv/handoff")][..],
                &[("HANDOFF_HOME", "/srv/it's a $HOME\\ \"folder\"")][..],
            ] {
                let wanted = invocation(variables, &words);
                assert!(wanted.is_notify(&CLAUDE_CODE));
                assert_eq!(
                    Invocation::read(&CLAUDE_CODE, &wanted.shell_handler(&CLAUDE_CODE)),
                    Some(wanted.clone()),
                    "{:?}",
                    wanted.shell_handler(&CLAUDE_CODE)
                );
            }
            let wanted = invocation(&[], &words);
            assert_eq!(
                Invocation::read(&CLAUDE_CODE, &wanted.exec_handler(&CLAUDE_CODE)),
                Some(wanted)
            );
        }
    }

    #[test]
    fn a_command_is_read_as_sh_reads_one_that_is_nothing_but_words() {
        for (command, variables, words) in [
            ("handoff notify", &[][..], &["handoff", "notify"][..]),
            ("  /a/handoff \t notify  ", &[], &["/a/handoff", "notify"]),
            ("'/a b/handoff' notify", &[], &["/a b/handoff", "notify"]),
            ("\"/a b/handoff\" notify", &[], &["/a b/handoff", "notify"]),
            (
                "/a' 'b/hand\"off\" notify",
                &[],
                &["/a b/handoff", "notify"],
            ),
            ("'it'\\''s' x", &[], &["it's", "x"]),
            ("A=1 B='2 3' c d", &[("A", "1"), ("B", "2 3")], &["c", "d"]),
            ("A= c", &[("A", "")], &["c"]),
            ("_a1=x=y c", &[("_a1", "x=y")], &["c"]),
            // An assignment after the program is an argument.
            ("c A=1", &[], &["c", "A=1"]),
            // A name in quotes, or one that is no name, is no assignment.
            ("'A'=1 c", &[], &["A=1", "c"]),
            ("A'='1 c", &[], &["A=1", "c"]),
            ("1A=1 c", &[], &["1A=1", "c"]),
            ("/a=b/c d", &[], &["/a=b/c", "d"]),
            ("'' x", &[], &["", "x"]),
        ] {
            assert_eq!(
                shell_words(command),
                Some(invocation(variables, words)),
                "{command:?}"
            );
        }
        for other in [
            "",
            "   ",
            "A=1",
            "handoff notify | cat",
            "handoff notify; rm x",
            "handoff notify && true",
            "handoff notify > /dev/null",
            "handoff notify &",
            "$HOME/.handoff/bin/handoff notify",
            "\"$HOME/.handoff/bin/handoff\" notify",
            "~/.handoff/bin/handoff notify",
            "`which handoff` notify",
            "\"`which handoff`\" notify",
            "$(which handoff) notify",
            "handoff notify\nrm x",
            "handoff\\ notify",
            "\"a\\\"b\" notify",
            "'unclosed notify",
            "\"unclosed notify",
            "handoff notify\\",
            "handoff *",
            "handoff notify # no",
            "{handoff,notify}",
            "(handoff notify)",
            "! handoff notify",
        ] {
            assert_eq!(shell_words(other), None, "{other:?}");
        }
    }

    #[test]
    fn a_handler_is_read_in_both_forms_and_nothing_else_is_a_command() {
        let wanted = invocation(&[], &["/a/handoff", "notify"]);
        for same in [
            r#"{"type": "command", "command": "/a/handoff notify"}"#,
            r#"{"type": "command", "command": "'/a/handoff' notify", "timeout": 5}"#,
            r#"{"type": "command", "command": "/a/handoff notify", "shell": "bash"}"#,
            r#"{"type": "command", "command": "/a/handoff", "args": ["notify"]}"#,
            r#"{"command": "/a/handoff", "args": ["notify"], "type": "command", "async": true}"#,
        ] {
            assert_eq!(
                Invocation::read(&CLAUDE_CODE, &handler(same)),
                Some(wanted.clone()),
                "{same}"
            );
        }
        // In the exec form nothing is a quote or a variable.
        assert_eq!(
            Invocation::read(
                &CLAUDE_CODE,
                &handler(
                    r#"{"type": "command", "command": "/a b/$x", "args": ["'notify'", "A=1"]}"#
                )
            ),
            Some(invocation(&[], &["/a b/$x", "'notify'", "A=1"]))
        );
        assert_eq!(
            Invocation::read(
                &CLAUDE_CODE,
                &handler(r#"{"type": "command", "command": "x", "args": []}"#)
            ),
            Some(invocation(&[], &["x"]))
        );
        for other in [
            r#"{"type": "http", "url": "https://example.com/hook"}"#,
            r#"{"type": "prompt", "prompt": "handoff notify"}"#,
            r#"{"type": "mcp_tool", "server": "handoff", "tool": "handoff_inbox"}"#,
            r#"{"command": "/a/handoff notify"}"#,
            r#"{"type": "command"}"#,
            r#"{"type": "command", "command": 7}"#,
            r#"{"type": "command", "command": "/a/handoff", "args": "notify"}"#,
            r#"{"type": "command", "command": "/a/handoff", "args": ["notify", 1]}"#,
            r#"{"type": "command", "command": "/a/handoff notify | cat"}"#,
            r#"{"type": "command", "command": "& '/a/handoff' notify", "shell": "powershell"}"#,
            r#"{"type": "command", "command": "/a/handoff notify", "shell": "powershell"}"#,
            r#""/a/handoff notify""#,
            "null",
            "[]",
        ] {
            assert_eq!(
                Invocation::read(&CLAUDE_CODE, &handler(other)),
                None,
                "{other}"
            );
        }
    }

    #[test]
    fn a_program_named_handoff_with_the_one_argument_notify_is_the_hook() {
        for notify in [
            &["handoff", "notify"][..],
            &["/Users/me/.handoff/bin/handoff", "notify"],
            &["/old place/handoff", "notify"],
            &["C:\\Users\\me\\.handoff\\bin\\handoff.exe", "notify"],
            &["C:/Users/me/.handoff/bin/handoff.exe", "notify"],
        ] {
            assert!(
                invocation(&[], notify).is_notify(&CLAUDE_CODE),
                "{notify:?}"
            );
            assert!(invocation(&[("HANDOFF_HOME", "/x")], notify).is_notify(&CLAUDE_CODE));
        }
        for other in [
            &["handoff"][..],
            &["handoff", "inbox"],
            &["handoff", "notify", "--quiet"],
            &["/a/handoff-dev", "notify"],
            &["/a/my-handoff", "notify"],
            &["/a/Handoff", "notify"],
            &["/a/handoff/", "notify"],
            &["/a/handoff/run", "notify"],
            &["npx", "-y", "@handoffmd/cli", "notify"],
            &["notify-send", "handoff"],
            &["echo", "notify"],
            &[],
        ] {
            assert!(!invocation(&[], other).is_notify(&CLAUDE_CODE), "{other:?}");
        }
    }

    #[test]
    fn what_a_hook_runs_is_shown_in_one_clean_line_without_the_values_of_its_variables() {
        assert_eq!(
            invocation(&[], &["/a b/handoff", "notify"]).shown(),
            "/a b/handoff notify"
        );
        assert_eq!(
            invocation(
                &[("HANDOFF_HOME", "/srv/secret"), ("TOKEN", "abc")],
                &["/a/hand\u{1b}[2Joff\n", "notify"]
            )
            .shown(),
            "/a/hand [2Joff notify, with HANDOFF_HOME and TOKEN set"
        );
        let long = invocation(&[], &[&"x".repeat(1000), "notify"]);
        assert_eq!(long.shown().chars().count(), SHOWN_CHARS);
    }
}
