//! The Codex hooks that run `handoff notify --for codex` (section 10,
//! Notices, item 4).
//!
//! After it registered with Codex, `init` offers to add two command hooks to
//! `hooks.json` in Codex's folder, at `SessionStart` and at
//! `UserPromptSubmit` (section 9). Both run `handoff notify --for codex`,
//! which prints one line for each new message, within what Codex gives the
//! model. This module adds them, takes them out again and says whether they
//! are there: [`add`], [`remove`] and [`verify`]. It asks the person
//! nothing: `init` does.
//!
//! # What Codex's documentation says
//!
//! Read on 2 December 2026: <https://learn.chatgpt.com/docs/hooks>, where
//! <https://developers.openai.com/codex/hooks> leads, and the input schemas
//! that page points to, `codex-rs/hooks/schema/generated/` in
//! <https://github.com/openai/codex>.
//!
//! - **The file.** The user's hooks are in "`$CODEX_HOME/hooks.json`", and
//!   "If `CODEX_HOME` is unset, the user file is `~/.codex/hooks.json` on
//!   macOS and Linux and `%USERPROFILE%\.codex\hooks.json` on Windows."
//! - **One format for each folder.** "In each directory, you can also
//!   declare hooks inline under `[hooks]` in `config.toml`." "When a layer
//!   declares hooks in both `hooks.json` and `config.toml`, Codex loads both
//!   and warns at startup. Prefer one format per layer."
//! - **The shape.** "Hooks are organized in three levels": "A hook event",
//!   "A matcher group that decides when that event matches", and "One or
//!   more hook handlers". A handler has `type` and `command`, "`timeout` is
//!   in seconds", and "If `timeout` is omitted, Codex uses `600` seconds for
//!   most hooks." For `UserPromptSubmit` "`matcher` isn't currently used",
//!   and for `SessionStart` it "is applied to `source`".
//! - **Trust.** "Before a non-managed hook can run, Codex requires you to
//!   review and trust the exact hook definition. Codex records trust against
//!   the hook's current hash, so new or changed hooks are marked for review
//!   and skipped until trusted." "Use `/hooks` in the CLI to inspect hook
//!   sources, review new or changed hooks, trust hooks".
//! - **The output.** For both events "Plain text on `stdout` is added as
//!   extra developer context", and "By default, Codex limits each
//!   model-visible hook-output message to roughly 2,500 tokens."
//! - **The shell.** "Commands run with the session `cwd` as their working
//!   directory." The page names no shell. Codex's source
//!   (`codex-rs/hooks/src/engine/command_runner.rs`, as it was on GitHub on
//!   2 December 2026) runs `command` with `$SHELL -lc`, or `/bin/sh -lc`
//!   without `SHELL`, and on Windows with `%COMSPEC% /C` unless the person
//!   sets another shell.
//!
//! # What is written
//!
//! The functions of [`super::claude_hooks`] do the work, with what
//! [`CODEX`] tells apart, so every rule written there holds here too: which
//! hooks count as these, the backup, a person's own hooks, a part the person
//! changed, the record, a file `init` created, and taking the hooks out of
//! the file the record names. One matcher group without a matcher at each of
//! the two events, with one handler, the shape section 10 shows:
//!
//! ```json
//! { "hooks": [ { "type": "command", "command": "/home/me/.handoff/bin/handoff notify --for codex", "timeout": 10 } ] }
//! ```
//!
//! - **A path a shell would not read as one word** is written in single
//!   quotes, and **a handoff folder that is not the default one** stands in
//!   front of the command, as for Claude Code: `HANDOFF_HOME=<folder> <path>
//!   notify --for codex` (section 10, item 4: "Codex runs `command` through
//!   a shell").
//! - **When `config.toml` in Codex's folder declares hooks**, with a `hooks`
//!   key in any form, `hooks.json` is not written, and the person gets the
//!   entry (section 10, item 4). So is a `config.toml` that cannot be read:
//!   whether it declares hooks cannot be told.
//! - **On Windows** nothing is written, and the person gets the entry.
//!   Codex has no form of a handler that starts a program without a shell,
//!   and which shell runs it there is the person's setting. Section 10 says
//!   what Claude Code's hooks do on Windows, and none of it applies.
//! - **Without the installed binary** nothing is written, as for Claude
//!   Code.
//!
//! A `CODEX_HOME` that is not an absolute path is not followed: nothing is
//! read or written, and the person gets the entry (section 9).
//!
//! No command of Codex is run. Nothing here can see whether the person has
//! trusted the hooks, so [`verify`] says what the file holds, not what runs.

#![warn(missing_docs)]

use std::path::{Path, PathBuf};

use super::claude_hooks::{self, Place, ToolHooks, Unknown};
use super::codex::{Codex, NO_FOLDER};
use super::{AdapterError, Change, Env, Launch, Verification};

/// The name the record keeps these hooks under. It is not the name of an
/// adapter: the hooks are offered on their own (section 10).
pub const NAME: &str = "Codex hooks";

/// Codex's hooks (section 10, Notices, item 4): `handoff notify --for
/// codex`, with a `timeout` of 10 seconds, and never written on Windows.
pub const CODEX: ToolHooks = ToolHooks {
    name: NAME,
    tool: "Codex",
    arguments: &["notify", "--for", "codex"],
    timeout: Some(10),
    exec_form: false,
    holding: "the hooks",
    all_off: None,
};

/// The hooks file in Codex's folder.
const FILE: &str = "hooks.json";

/// Codex's configuration, beside it.
const CONFIG: &str = "config.toml";

/// The key of `config.toml` under which hooks are declared there.
const HOOKS: &str = "hooks";

/// What stands for the hooks file when Codex's folder cannot be told.
const SOME_FILE: &str = "hooks.json in Codex's folder";

/// Codex's hooks file: `hooks.json` in `~/.codex`, or in the folder
/// `CODEX_HOME` names. `None` when `CODEX_HOME` is not an absolute path.
pub fn hooks_file(env: &Env) -> Option<PathBuf> {
    Codex::folder(env).map(|folder| folder.join(FILE))
}

/// [`hooks_file`], or what stands for it and why.
fn place(env: &Env) -> Place {
    hooks_file(env).ok_or(Unknown {
        place: SOME_FILE,
        reason: NO_FOLDER,
    })
}

/// Adds the two hooks that run `notify --for codex` of `launch`'s binary.
///
/// `launch` is the launch `init` registers with Codex. The answers are those
/// of [`claude_hooks::add`], and [`Change::Manual`], with nothing written,
/// also when `config.toml` declares hooks and on Windows: see the module's
/// documentation.
pub fn add(env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
    add_on(env, launch, cfg!(windows))
}

/// [`add`], for Windows or for anything else.
fn add_on(env: &Env, launch: &Launch, windows: bool) -> Result<Change, AdapterError> {
    // Section 10, item 4: "when `config.toml` there declares hooks, `init`
    // writes no `hooks.json` and prints the entry to paste."
    if let Some(folder) = Codex::folder(env)
        && let Some(reason) = declared_elsewhere(env, &folder.join(CONFIG))?
    {
        return Ok(claude_hooks::by_hand_for(
            &CODEX,
            launch,
            folder.join(FILE).display().to_string(),
            reason,
            windows,
        ));
    }
    claude_hooks::add_to(env, launch, &CODEX, place(env), windows)
}

/// Why no hooks are written to `hooks.json` beside `config`: `config`
/// declares hooks, or cannot be read. `None` when it declares none, also
/// when it is not there.
fn declared_elsewhere(env: &Env, config: &Path) -> Result<Option<String>, AdapterError> {
    let Some(bytes) = env.read(config)? else {
        return Ok(None);
    };
    let shown = config.display();
    let declares = String::from_utf8(bytes)
        .ok()
        .and_then(|text| toml_edit::Document::parse(text).ok())
        .map(|document| document.as_table().contains_key(HOOKS));
    Ok(match declares {
        Some(false) => None,
        Some(true) => Some(format!(
            "{shown} declares hooks, and Codex warns when one folder declares hooks both there and \
             in {FILE}; add these to the hooks of that folder in one of the two files"
        )),
        None => Some(format!(
            "{shown} cannot be read as TOML, so whether it declares hooks, which Codex warns \
             about beside {FILE}, cannot be told; add these to the hooks of that folder in one of \
             the two files"
        )),
    })
}

/// Takes the hooks that run `handoff notify --for codex` out of Codex's
/// `hooks.json` again, from the file the record names: see
/// [`claude_hooks::remove`].
pub fn remove(env: &Env) -> Result<Change, AdapterError> {
    claude_hooks::remove_from(env, &CODEX, place(env))
}

/// Says whether Codex's `hooks.json` runs `notify --for codex` of
/// `launch`'s binary at both events, for `handoff doctor`. It reads the
/// file, changes nothing and runs nothing. Whether the person trusted the
/// hooks in Codex cannot be seen, and is not said.
pub fn verify(env: &Env, launch: &Launch) -> Verification {
    claude_hooks::verify_in(env, launch, &CODEX, place(env))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::Json;
    use crate::adapters::env::testing::env_in;
    use crate::adapters::json_file::{self, Dialect};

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

    /// The handler written in the entry of `manual`, at each event.
    fn handlers_in(entry: &str) -> Vec<Json> {
        claude_hooks::EVENTS
            .iter()
            .map(|event| {
                let groups = json_file::get(entry, &["hooks", event], Dialect::Json)
                    .unwrap()
                    .unwrap();
                let [group] = groups.as_array().unwrap() else {
                    panic!("one group at {event}: {entry}");
                };
                let [handler] = group.get("hooks").unwrap().as_array().unwrap() else {
                    panic!("one handler at {event}: {entry}");
                };
                handler.clone()
            })
            .collect()
    }

    fn handler(text: &str) -> Json {
        json_file::get(&format!("{{\"h\": {text}}}"), &["h"], Dialect::Json)
            .unwrap()
            .unwrap()
    }

    /// Section 10, item 4, and the module's documentation: on Windows the
    /// hooks are not written. The person gets the entry, with the path as
    /// a Windows shell reads it, and without the folder, which they are
    /// told to set where Codex is started.
    #[test]
    fn on_windows_nothing_is_written_and_the_person_gets_the_entry() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let file = hooks_file(&env).unwrap();
        // An absolute path on this machine, with a space in it.
        let binary = if cfg!(windows) {
            "C:\\Users\\John Smith\\.handoff\\bin\\handoff.exe"
        } else {
            "/Users/John Smith/.handoff/bin/handoff"
        };

        let Change::Manual(manual) = add_on(&env, &launch(binary, &[]), true).unwrap() else {
            panic!("nothing is written on Windows");
        };
        assert_eq!(manual.place, file.display().to_string());
        assert_eq!(
            manual.reason,
            "on Windows Codex runs a hook's command with a shell that cannot be told from here; \
             check that this entry runs there, and add it"
        );
        let written = handler(&format!(
            r#"{{"type": "command", "command": {}, "timeout": 10}}"#,
            serde_json::Value::String(format!("\"{binary}\" notify --for codex"))
        ));
        assert_eq!(handlers_in(&manual.entry), [written.clone(), written]);

        let moved = launch(binary, &[("HANDOFF_HOME", "/srv/moved")]);
        let Change::Manual(manual) = add_on(&env, &moved, true).unwrap() else {
            panic!("nothing is written on Windows");
        };
        assert_eq!(
            manual.reason,
            "on Windows Codex runs a hook's command with a shell that cannot be told from here, \
             and this entry cannot carry HANDOFF_HOME; set it where Codex is started, check \
             that this entry runs there, and add it"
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
        let through_npm = launch("npx", &[]);
        let Change::Manual(manual) = add_on(&env, &through_npm, false).unwrap() else {
            panic!("no hook without a path");
        };
        assert_eq!(
            handlers_in(&manual.entry)[0],
            handler(
                r#"{"type": "command", "command": "handoff notify --for codex", "timeout": 10}"#
            )
        );
        assert!(!hooks_file(&env).unwrap().exists());
    }
}
