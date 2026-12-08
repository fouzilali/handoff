//! The Antigravity hooks that run `handoff notify --for antigravity`
//! (section 10, Notices, item 5).
//!
//! After it registered with Antigravity, `init` offers to add a hook named
//! `handoff` to `hooks.json` in `~/.gemini/config`, with a `SessionStart`
//! and a `PreInvocation` handler that run `handoff notify --for
//! antigravity` (section 9). That command prints the notice lines as the
//! system message of a step Antigravity injects into the conversation. This
//! module adds the hook, takes it out again and says whether it is there:
//! [`add`], [`remove`] and [`verify`]. It asks the person nothing: `init`
//! does.
//!
//! # What Antigravity's documentation says
//!
//! Read on 2 December 2026: <https://antigravity.google/docs/hooks.md>, the
//! page that <https://antigravity.google/docs/hooks> shows, with the tabs of
//! the app, the command line tool and the IDE.
//!
//! - **The file.** Each of the three reads hooks at the "**Global level**:
//!   `~/.gemini/config/hooks.json`", and at the "**Workspace level**:
//!   `.agents/hooks.json`", which is not touched here. For the command line
//!   tool, "Hooks in `~/.gemini/antigravity-cli/settings.json` aren't
//!   loaded."
//! - **The shape.** "The `hooks.json` file maps hook names to their event
//!   configurations". For `SessionStart` and `PreInvocation` "the structure
//!   is simpler (a list of handlers directly under the event key) and the
//!   matcher is ignored." A handler has `type`, "Optional. Currently only
//!   `"command"` is supported", `command`, "Required. The shell command to
//!   execute", and `timeout`, "Optional. Timeout in seconds. Defaults to
//!   `30`." A hook may have `enabled`: "Set to `false` to disable the hook
//!   without removing it."
//! - **The events.** `SessionStart` "Fires once when a new conversation
//!   session starts, before the first model invocation." `PreInvocation`
//!   "Fires before the model is called."
//! - **The input and the output.** "Hooks receive input through **stdin**
//!   as JSON and return output through **stdout** as JSON." Item 5 of
//!   section 10 says what `notify` makes of them.
//! - **What is not said**: which shell runs `command`, what the exit status
//!   of a hook does, and whether a hook must be trusted before it runs.
//!   "You can inspect all loaded and active hooks interactively inside the
//!   TUI by typing: `/hooks`".
//!
//! # What is written
//!
//! The member `handoff` of `~/.gemini/config/hooks.json`, the shape item 5
//! shows:
//!
//! ```json
//! { "handoff": { "SessionStart": [ { "type": "command", "command": "/home/me/.handoff/bin/handoff notify --for antigravity", "timeout": 10 } ], "PreInvocation": [ { "type": "command", "command": "/home/me/.handoff/bin/handoff notify --for antigravity", "timeout": 10 } ] } }
//! ```
//!
//! It is an entry named `handoff` of a JSON file, and is written through
//! [`JsonEntry`], as Antigravity's server is in `mcp_config.json` beside it,
//! with every rule of section 9 for such an entry: the backup, every other
//! byte kept, a hook named `handoff` of the person's own replaced after a
//! backup holds it and put back by `init --remove`, a part the person
//! changed, the record, and a file `init` created. The file is read as
//! JSONC, as `mcp_config.json` is, so that comments are kept.
//!
//! - **The command** is written in the form `sh` reads (item 5's choice),
//!   with a handoff folder that is not the default one in front of it:
//!   `HANDOFF_HOME=<folder> <path> notify --for antigravity`.
//! - **A hook that is right** runs that command at both events, whatever
//!   else the person set for it, such as `enabled` or another `timeout`.
//!   It is not written again.
//! - **On Windows** nothing is written, and the person gets the entry (item
//!   5's choice): which shell runs the command there cannot be told.
//! - **Without the installed binary**, or where Antigravity has not made
//!   `~/.gemini` yet, nothing is written either, and the person gets the
//!   entry.
//!
//! No command of Antigravity is run.

#![warn(missing_docs)]

use std::path::{Path, PathBuf};

use super::claude_hooks::{sh_line, windows_line};
use super::json_file::{Dialect, JsonEntry, Lookup};
use super::{AdapterError, Change, Env, Json, Launch, Manual, SERVER_NAME, Verification};
use crate::cli::plain;

/// The name the record keeps the hook under. It is not the name of an
/// adapter: the hooks are offered on their own (section 10).
pub const NAME: &str = "Antigravity hooks";

/// The events the hook has a handler for, in the order they are written.
pub const EVENTS: [&str; 2] = ["SessionStart", "PreInvocation"];

/// What the binary is given (section 10, Notices, item 5).
pub const ARGUMENTS: [&str; 3] = ["notify", "--for", "antigravity"];

/// The `timeout` of a handler, in seconds.
const TIMEOUT: u32 = 10;

/// The folder Antigravity shares with Gemini CLI, in the home directory.
const SHARED_FOLDER: &str = ".gemini";

/// Antigravity's folder in it, beside `mcp_config.json`.
const CONFIG_FOLDER: &str = "config";

/// The hooks file in it.
const FILE: &str = "hooks.json";

/// Where the hook is in that file: the member named `handoff`.
const PATH: [&str; 1] = [SERVER_NAME];

/// The most characters of what a hook runs that are shown.
const SHOWN_CHARS: usize = 300;

/// Antigravity's global hooks file, `~/.gemini/config/hooks.json`.
pub fn hooks_file(env: &Env) -> PathBuf {
    env.home()
        .join(SHARED_FOLDER)
        .join(CONFIG_FOLDER)
        .join(FILE)
}

/// The member `handoff` of [`hooks_file`].
fn entry(env: &Env) -> JsonEntry<'static> {
    JsonEntry {
        tool: NAME,
        file: hooks_file(env),
        path: &PATH,
        dialect: Dialect::Jsonc,
    }
}

/// The program and the arguments the hook of `launch` runs.
fn words(program: &str) -> Vec<String> {
    std::iter::once(program)
        .chain(ARGUMENTS)
        .map(str::to_owned)
        .collect()
}

/// The hook that runs `command` at both events.
fn hook_running(command: &str) -> Json {
    let handler = Json::Object(vec![
        ("type".to_owned(), Json::string("command")),
        ("command".to_owned(), Json::string(command)),
        ("timeout".to_owned(), Json::Number(TIMEOUT.to_string())),
    ]);
    Json::Object(
        EVENTS
            .iter()
            .map(|event| ((*event).to_owned(), Json::Array(vec![handler.clone()])))
            .collect(),
    )
}

/// The command the handlers of `launch`'s hook run, as `sh` reads it.
/// `None` when the launch is not through a file at a fixed path, as the one
/// through `npx` is not.
fn command_of(launch: &Launch) -> Option<String> {
    Path::new(&launch.command)
        .is_absolute()
        .then(|| sh_line(&launch.env, &words(&launch.command)))
}

/// Adds the hook named `handoff` that runs `notify --for antigravity` of
/// `launch`'s binary at `SessionStart` and at `PreInvocation`.
///
/// The answers are those of [`JsonEntry::register`], and
/// [`Change::AlreadyRight`] for a hook that runs that command at both
/// events already, whatever else is set for it. Nothing is written on
/// Windows, without the installed binary, or where `~/.gemini` is missing:
/// [`Change::Manual`], with the entry.
pub fn add(env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
    add_on(env, launch, cfg!(windows))
}

/// [`add`], for Windows or for anything else.
fn add_on(env: &Env, launch: &Launch, windows: bool) -> Result<Change, AdapterError> {
    let entry = entry(env);
    let by_hand = |reason: String, command: &str| {
        Ok(Change::Manual(Manual {
            place: entry.file.display().to_string(),
            reason,
            entry: entry.snippet(&hook_running(command)),
        }))
    };
    let Some(command) = command_of(launch) else {
        return by_hand(
            "handoff is not installed at a fixed path, which a hook needs to start it at once; \
             this entry works when `handoff` is on the PATH"
                .to_owned(),
            &sh_line(&launch.env, &words(SERVER_NAME)),
        );
    };
    if windows {
        let mut reason = "on Windows Antigravity runs a hook's command with a shell that cannot \
                          be told from here"
            .to_owned();
        if !launch.env.is_empty() {
            reason.push_str(&format!(
                ", and this entry cannot carry {}; set it where Antigravity is started",
                names_of(&launch.env)
            ));
        }
        reason.push_str("; check that this entry runs there, and add it");
        return by_hand(reason, &windows_line(&words(&launch.command)));
    }
    // A hook that runs the command is right, whatever else the person set
    // for it. It is not written again.
    if let Lookup::Entry(found) = entry.lookup(env)?
        && runs_at_every_event(&found, &command)
    {
        return Ok(Change::AlreadyRight);
    }
    // A tool's folder is the tool's to make, as for Antigravity's server.
    let shared = env.home().join(SHARED_FOLDER);
    if !env.is_dir(&shared) {
        return by_hand(
            format!(
                "Antigravity has not made its folder {} yet: start Antigravity once and run \
                 `handoff init` again, or make the file yourself",
                shared.display()
            ),
            &command,
        );
    }
    entry.register(env, &hook_running(&command))
}

/// Takes the hook named `handoff` out of the hooks file it was written to,
/// and puts back a hook of that name of the person's own that it replaced:
/// see [`JsonEntry::unregister`].
pub fn remove(env: &Env) -> Result<Change, AdapterError> {
    entry(env).unregister_where_written(env)
}

/// Says whether Antigravity's hooks file has a hook named `handoff` that
/// runs `notify --for antigravity` of `launch`'s binary at both events, for
/// `handoff doctor`. It reads the file, changes nothing and runs nothing.
/// Whether Antigravity loaded the hook cannot be seen in a file.
pub fn verify(env: &Env, launch: &Launch) -> Verification {
    let entry = entry(env);
    let file = entry.file.display();
    let runs = format!("{SERVER_NAME} {}", ARGUMENTS.join(" "));
    match entry.lookup(env) {
        Err(error) => Verification::Unknown(error.to_string()),
        Ok(Lookup::NoFile) => Verification::NotRegistered(format!("{file} is not there")),
        Ok(Lookup::Unreadable(reason)) => {
            Verification::Unknown(format!("{file} cannot be read: {reason}"))
        }
        Ok(Lookup::NoEntry) => {
            Verification::NotRegistered(format!("{file} has no hook named {SERVER_NAME}"))
        }
        Ok(Lookup::Entry(found)) => match command_of(launch) {
            Some(command) if runs_at_every_event(&found, &command) => {
                let mut detail = format!(
                    "{file} runs {} at {} and {}",
                    shown(launch),
                    EVENTS[0],
                    EVENTS[1]
                );
                if found.get("enabled") == Some(&Json::Bool(false)) {
                    detail.push_str(", but the hook sets enabled to false, which turns it off");
                }
                Verification::Registered(detail)
            }
            _ => Verification::Different(format!(
                "the hook named {SERVER_NAME} in {file} does not run {runs} of this handoff at {} \
                 and {}",
                EVENTS[0], EVENTS[1]
            )),
        },
    }
}

/// True when the hook `found` runs `command` at each of the two events: a
/// handler of the event's list is a command handler (`type` is `command` or
/// left out, its default) whose `command` is that line.
fn runs_at_every_event(found: &Json, command: &str) -> bool {
    EVENTS.iter().all(|event| {
        found
            .get(event)
            .and_then(Json::as_array)
            .is_some_and(|handlers| {
                handlers.iter().any(|handler| {
                    handler
                        .get("type")
                        .is_none_or(|kind| kind.as_str() == Some("command"))
                        && handler.get("command").and_then(Json::as_str) == Some(command)
                })
            })
    })
}

/// What the hook of `launch` runs, as one clean line for `handoff doctor`:
/// the words, and the names of the variables, without their values.
fn shown(launch: &Launch) -> String {
    let mut line: String = plain(&words(&launch.command).join(" "))
        .chars()
        .take(SHOWN_CHARS)
        .collect();
    if !launch.env.is_empty() {
        line.push_str(&format!(", with {} set", names_of(&launch.env)));
    }
    line
}

/// The names of variables, for a line.
fn names_of(variables: &[(String, String)]) -> String {
    variables
        .iter()
        .map(|(name, _)| plain(name))
        .collect::<Vec<_>>()
        .join(" and ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::env::testing::env_in;
    use crate::adapters::json_file;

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

    /// The command of the handlers of the entry in `manual`, at each event.
    fn commands_in(entry: &str) -> Vec<String> {
        EVENTS
            .iter()
            .map(|event| {
                let handlers = json_file::get(entry, &["handoff", event], Dialect::Json)
                    .unwrap()
                    .unwrap();
                let [handler] = handlers.as_array().unwrap() else {
                    panic!("one handler at {event}: {entry}");
                };
                assert_eq!(handler.get("timeout"), Some(&Json::Number("10".to_owned())));
                handler.get("command").unwrap().as_str().unwrap().to_owned()
            })
            .collect()
    }

    /// Item 5's choice: on Windows the hook is not written, and the person
    /// gets the entry, without the folder, which they are told to set where
    /// Antigravity is started.
    #[test]
    fn on_windows_nothing_is_written_and_the_person_gets_the_entry() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        std::fs::create_dir_all(dir.path().join("user").join(".gemini")).unwrap();
        // An absolute path on this machine, with a space in it.
        let binary = if cfg!(windows) {
            "C:\\Users\\John Smith\\.handoff\\bin\\handoff.exe"
        } else {
            "/Users/John Smith/.handoff/bin/handoff"
        };
        let file = hooks_file(&env);

        let Change::Manual(manual) = add_on(&env, &launch(binary, &[]), true).unwrap() else {
            panic!("nothing is written on Windows");
        };
        assert_eq!(manual.place, file.display().to_string());
        assert_eq!(
            manual.reason,
            "on Windows Antigravity runs a hook's command with a shell that cannot be told from \
             here; check that this entry runs there, and add it"
        );
        let shown = format!("\"{binary}\" notify --for antigravity");
        assert_eq!(commands_in(&manual.entry), [shown.clone(), shown]);

        let moved = launch(binary, &[("HANDOFF_HOME", "/srv/moved")]);
        let Change::Manual(manual) = add_on(&env, &moved, true).unwrap() else {
            panic!("nothing is written on Windows");
        };
        assert_eq!(
            manual.reason,
            "on Windows Antigravity runs a hook's command with a shell that cannot be told from \
             here, and this entry cannot carry HANDOFF_HOME; set it where Antigravity is \
             started; check that this entry runs there, and add it"
        );
        assert!(!manual.entry.contains("/srv/moved"), "{}", manual.entry);
        assert!(!file.exists(), "nothing was written");
        assert!(env.record().tools().unwrap().is_empty());

        // Elsewhere the same launch is written.
        let here = launch("/home/me/.handoff/bin/handoff", &[]);
        assert_eq!(add_on(&env, &here, false).unwrap(), Change::Added);
        assert!(verify(&env, &here).is_registered());
    }

    /// Without the installed binary there is no path to write: the person
    /// gets the entry that runs `handoff` from the `PATH`.
    #[test]
    fn without_a_path_the_entry_to_paste_names_the_command_alone() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let Change::Manual(manual) = add_on(&env, &launch("npx", &[]), false).unwrap() else {
            panic!("no hook without a path");
        };
        assert_eq!(
            commands_in(&manual.entry),
            [
                "handoff notify --for antigravity",
                "handoff notify --for antigravity"
            ]
        );
        assert!(!hooks_file(&env).exists());
    }
}
