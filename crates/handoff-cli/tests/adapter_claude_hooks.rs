//! The Claude Code hooks on sample settings files (section 10, Notices,
//! item 2; section 12, stage 5 and acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.claude/settings.json` in it. No real Claude Code is run
//! and no real settings are read. The hooks are added by editing the file,
//! so there is no command to stand in for: a `claude` that is on the
//! sandbox's `PATH` is there only to show that it is never run.
//!
//! The samples are written as the documentation of 26 November 2026 shapes
//! a settings file (<https://code.claude.com/docs/en/hooks>,
//! <https://code.claude.com/docs/en/settings>): strict JSON, with the hooks
//! under `hooks`, then the event, then a matcher group, then the handlers.
//!
//! The tests that compare the handler with section 10's shape are for macOS
//! and Linux. What is written on Windows is tested in the module itself,
//! which this machine can run without being Windows.

#[path = "support/adapters.rs"]
mod support;

use std::path::Path;

use handoff_cli::adapters::claude_code::ClaudeCode;
use handoff_cli::adapters::claude_hooks::{self, EVENTS, NAME};
use handoff_cli::adapters::{
    Adapter, AdapterError, Change, Detection, Env, Launch, Note, Verification,
};
use serde_json::{Value, json};
use support::{
    Sandbox, acceptance_17, acceptance_17_in_later_runs,
    acceptance_17_over_what_is_left_in_the_backup, fail,
};

/// Claude Code's user settings, inside the home directory.
const FILE: &str = ".claude/settings.json";

/// The backup that is made beside them.
const BACKUP: &str = ".claude/settings.json.handoff-backup";

/// The hooks as an adapter, so that the check of acceptance test 17 runs on
/// them as it runs on a tool.
struct Hooks;

impl Adapter for Hooks {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        ClaudeCode.detect(env)
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        claude_hooks::add(env, launch)
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        claude_hooks::remove(env)
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        claude_hooks::verify(env, launch)
    }
}

/// Settings as a person keeps them: other settings before and after the
/// hooks, a hook of their own at one of the two events, and a hook at
/// another event.
const SETTINGS: &str = r#"{
  "permissions": {
    "allow": ["Bash(npm run lint)", "Bash(npm run test *)"],
    "deny": ["Read(./.env)"]
  },
  "env": { "EDITOR": "vim" },
  "hooks": {
    "SessionStart": [
      {
        "matcher": "startup",
        "hooks": [
          { "type": "command", "command": "echo \"branch: $(git branch --show-current)\"" }
        ]
      }
    ],
    "PostToolUse": [
      {
        "matcher": "Edit|Write",
        "hooks": [
          {
            "type": "command",
            "command": "/path/to/lint-check.sh"
          }
        ]
      }
    ]
  },
  "model": "opus"
}
"#;

/// [`SETTINGS`] with the two hooks for the binary `BIN`, as they are
/// written on macOS and Linux.
const SETTINGS_WITH_HOOKS: &str = r#"{
  "permissions": {
    "allow": ["Bash(npm run lint)", "Bash(npm run test *)"],
    "deny": ["Read(./.env)"]
  },
  "env": { "EDITOR": "vim" },
  "hooks": {
    "SessionStart": [
      {
        "matcher": "startup",
        "hooks": [
          { "type": "command", "command": "echo \"branch: $(git branch --show-current)\"" }
        ]
      },
      {
        "hooks": [
          {
            "type": "command",
            "command": "BIN notify"
          }
        ]
      }
    ],
    "PostToolUse": [
      {
        "matcher": "Edit|Write",
        "hooks": [
          {
            "type": "command",
            "command": "/path/to/lint-check.sh"
          }
        ]
      }
    ],
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "BIN notify"
          }
        ]
      }
    ]
  },
  "model": "opus"
}
"#;

/// A settings file that held nothing, with the two hooks for `BIN`.
const ONLY_HOOKS: &str = r#"{
  "hooks": {
    "SessionStart": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "BIN notify"
          }
        ]
      }
    ],
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "BIN notify"
          }
        ]
      }
    ]
  }
}
"#;

/// The texts of [`SETTINGS`] that must be there as often after any change.
const KEPT: [&str; 6] = [
    "\"allow\": [\"Bash(npm run lint)\", \"Bash(npm run test *)\"]",
    "\"env\": { \"EDITOR\": \"vim\" }",
    "{ \"type\": \"command\", \"command\": \"echo \\\"branch: $(git branch --show-current)\\\"\" }",
    "\"matcher\": \"Edit|Write\"",
    "\"command\": \"/path/to/lint-check.sh\"",
    "\"model\": \"opus\"",
];

/// A binary at a path that needs no quotes, whatever the sandbox's own path
/// is. No hook is ever run here, so the file need not be there.
const BIN: &str = "/Users/me/.handoff/bin/handoff";

/// The launch of [`BIN`] for the default folder.
fn launch() -> Launch {
    Launch {
        command: BIN.to_owned(),
        args: vec!["mcp".to_owned()],
        env: Vec::new(),
    }
}

/// The launch of a binary in a folder that is not the default one.
fn launch_in(folder: &str) -> Launch {
    Launch {
        command: format!("{folder}/bin/handoff"),
        args: vec!["mcp".to_owned()],
        env: vec![("HANDOFF_HOME".to_owned(), folder.to_owned())],
    }
}

/// A sandbox with Claude Code's folder, these settings, and a `claude`
/// command that must never be run.
fn sandbox_with(settings: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, settings);
    sandbox.command("claude", |_| {
        fail(1, "the hooks are added without claude\n")
    });
    sandbox
}

/// What Claude Code would read from the settings.
fn parsed(sandbox: &Sandbox) -> Value {
    serde_json::from_str(&sandbox.read(FILE).unwrap()).unwrap()
}

/// The matcher group that is written for a command in the shell form.
fn group_of(command: &str) -> Value {
    json!({ "hooks": [ { "type": "command", "command": command } ] })
}

/// Nothing is in the record, and nothing was put beside the settings.
fn nothing_was_done(sandbox: &Sandbox) {
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    assert_eq!(sandbox.read(BACKUP), None, "no change, so no backup");
    assert!(sandbox.all_runs().is_empty(), "no command is ever run");
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_claude_hooks_settings_with_other_hooks_and_settings() {
    let sandbox = sandbox_with(SETTINGS);
    let created = acceptance_17(&sandbox, &Hooks, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS));
    // Section 9: "`init --remove` deletes the backup when the file is again
    // what the backup holds".
    assert_eq!(sandbox.read(BACKUP), None);
    assert_eq!(sandbox.files().len(), 1, "the settings, and no backup");
    assert!(sandbox.all_runs().is_empty(), "no command is ever run");
}

/// Acceptance test 17 as a person lives it: `init`, `init` again and `init
/// --remove` are runs of their own.
#[test]
fn e2e_17_claude_hooks_in_later_runs() {
    let sandbox = sandbox_with(SETTINGS);
    let created = acceptance_17_in_later_runs(&sandbox, &Hooks, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS));
    assert!(sandbox.all_runs().is_empty(), "no command is ever run");
}

/// The same, starting from hooks of the person's own that run another
/// handoff. They are replaced, and `init` says so and names the backup that
/// holds them. Section 9 has `init --remove` put back "an entry or a skill
/// named `handoff`". A hook is neither and has no name, so the hooks stay
/// as they were built: `init --remove` does not put them back, and the
/// backup still holds them.
#[cfg(not(windows))]
#[test]
fn e2e_17_claude_hooks_over_hooks_of_the_persons_own_that_run_another_handoff() {
    let own = SETTINGS_WITH_HOOKS.replace("BIN notify", "/opt/mine/bin/handoff notify");
    let sandbox = sandbox_with(&own);
    let seen = acceptance_17_over_what_is_left_in_the_backup(&sandbox, &Hooks, &KEPT);
    assert_eq!(seen.backups, [Path::new(BACKUP)]);
    assert_eq!(seen.registered[Path::new(BACKUP)], own.as_bytes());
    assert_eq!(
        seen.removed[Path::new(BACKUP)],
        own.as_bytes(),
        "the person's hooks are still in a file"
    );
    assert!(
        !String::from_utf8_lossy(&seen.removed[Path::new(FILE)]).contains("notify"),
        "neither `init`'s hooks nor the person's are in the settings"
    );
    assert!(sandbox.all_runs().is_empty(), "no command is ever run");
}

#[test]
fn e2e_17_claude_hooks_settings_in_every_layout() {
    let own_hook = "{\"hooks\": [{\"type\": \"command\", \"command\": \"date\"}]}";
    let layouts: Vec<(String, Vec<&str>)> = vec![
        ("{}".to_owned(), vec![]),
        ("{}\n".to_owned(), vec![]),
        ("{ }\n".to_owned(), vec![]),
        ("{\n}\n".to_owned(), vec![]),
        ("\u{feff}{}\n".to_owned(), vec![]),
        // Other settings, on one line and on several.
        (
            "{\"model\": \"opus\"}".to_owned(),
            vec!["\"model\": \"opus\""],
        ),
        (
            "{\n  \"model\": \"opus\",\n  \"permissions\": {\"deny\": [\"Read(./.env)\"]}\n}\n"
                .to_owned(),
            vec!["\"model\": \"opus\"", "{\"deny\": [\"Read(./.env)\"]}"],
        ),
        // The hooks are there, and hold nothing or something else.
        (
            "{\"model\": \"opus\", \"hooks\": {}}\n".to_owned(),
            vec!["\"model\": \"opus\""],
        ),
        (
            "{\n  \"hooks\": {\n  },\n  \"model\": \"opus\"\n}\n".to_owned(),
            vec!["\"model\": \"opus\""],
        ),
        (
            "{\"hooks\": {\"SessionStart\": [], \"UserPromptSubmit\": []}}\n".to_owned(),
            vec![],
        ),
        (
            "{\n  \"hooks\": {\n    \"SessionStart\": [\n    ],\n    \"UserPromptSubmit\": [ ]\n  \
             }\n}\n"
                .to_owned(),
            vec![],
        ),
        (
            format!("{{\"hooks\": {{\"Stop\": [{own_hook}]}}, \"model\": \"opus\"}}\n"),
            vec![own_hook, "\"model\": \"opus\""],
        ),
        // A hook of the person at each of the two events, on one line.
        (
            format!(
                "{{\"hooks\": {{\"UserPromptSubmit\": [{own_hook}], \"SessionStart\": \
                 [{own_hook}]}}}}"
            ),
            vec![own_hook],
        ),
        // Four spaces, and a hook of the person at one of the two events.
        (
            "{\n    \"model\": \"opus\",\n    \"hooks\": {\n        \"UserPromptSubmit\": [\n            \
             {\n                \"hooks\": [\n                    {\n                        \
             \"type\": \"command\",\n                        \"command\": \"date\"\n                    \
             }\n                ]\n            }\n        ]\n    }\n}\n"
                .to_owned(),
            vec!["\"command\": \"date\"", "\"model\": \"opus\""],
        ),
        // Tabs, Windows line endings and no line ending at the end.
        (
            "{\r\n\t\"hooks\": {\r\n\t\t\"SessionStart\": [\r\n\t\t\t{ \"matcher\": \"resume\", \
             \"hooks\": [] }\r\n\t\t]\r\n\t},\r\n\t\"model\": \"opus\"\r\n}"
                .to_owned(),
            vec![
                "{ \"matcher\": \"resume\", \"hooks\": [] }",
                "\"model\": \"opus\"",
            ],
        ),
        // A hook that only looks like the one that is added.
        (
            "{\"hooks\": {\"SessionStart\": [{\"hooks\": [{\"type\": \"command\", \"command\": \
             \"handoff inbox\"}]}]}}\n"
                .to_owned(),
            vec!["\"command\": \"handoff inbox\""],
        ),
    ];
    for (settings, kept) in layouts {
        let sandbox = sandbox_with(&settings);
        let created = acceptance_17(&sandbox, &Hooks, &kept);
        assert!(created.is_empty(), "{settings:?}: {created:?}");
        assert_eq!(sandbox.read(FILE).as_deref(), Some(settings.as_str()));
        assert_eq!(sandbox.read(BACKUP), None, "{settings:?}");
        assert!(sandbox.all_runs().is_empty());
    }
}

#[test]
fn e2e_17_claude_hooks_an_empty_settings_file() {
    for blank in ["", "\n", "  \r\n"] {
        let sandbox = sandbox_with(blank);
        let created = acceptance_17(&sandbox, &Hooks, &[]);
        assert!(created.is_empty(), "{blank:?}: {created:?}");
        assert_eq!(sandbox.read(FILE).as_deref(), Some(blank));
    }
}

/// Section 9: "a file that did not exist does not exist."
#[test]
fn e2e_17_claude_hooks_missing_settings_are_created_and_do_not_exist_afterwards() {
    for folder_is_there in [true, false] {
        for check in [acceptance_17, acceptance_17_in_later_runs] {
            let sandbox = Sandbox::new();
            if folder_is_there {
                sandbox.folder(".claude");
            }
            let created = check(&sandbox, &Hooks, &[]);
            assert!(created.is_empty(), "{created:?}");
            assert!(sandbox.files().is_empty(), "no settings and no backup");
            assert_eq!(
                sandbox.path(".claude").is_dir(),
                folder_is_there,
                "the folder goes when `init` made it, and stays when it was there"
            );
            assert!(!sandbox.env().record().file().exists(), "no record is left");
        }
    }
}

/// What Claude Code does whenever a setting is saved: it writes its
/// settings again, in its own layout. The bytes `init` put in are then not
/// found, and the hooks go by their structure.
fn written_anew(sandbox: &Sandbox) {
    let text = serde_json::to_string_pretty(&parsed(sandbox)).unwrap();
    sandbox.place(FILE, text);
}

/// The reviewer's probe: section 9, "A file or a container that `init`
/// created and that holds nothing else afterwards goes with them." After
/// Claude Code wrote its settings anew, no empty array and no empty `hooks`
/// object is left that was not there before, and one the person had stays.
#[cfg(not(windows))]
#[test]
fn after_claude_code_wrote_its_settings_anew_what_init_created_goes_and_what_was_there_stays() {
    for (before, after) in [
        // `hooks` and both arrays were created for the hooks.
        ("{\"model\": \"opus\"}\n", json!({"model": "opus"})),
        ("{}\n", json!({})),
        // `hooks` was there, empty: it stays.
        (
            "{\"hooks\": {}, \"model\": \"opus\"}\n",
            json!({"hooks": {}, "model": "opus"}),
        ),
        // One array was there, empty: it stays, and the other goes.
        (
            "{\"hooks\": {\"SessionStart\": []}}\n",
            json!({"hooks": {"SessionStart": []}}),
        ),
        // Other hooks at another event: `hooks` stays for them.
        (
            "{\"hooks\": {\"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"date\"}]}]}}\n",
            json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "date"}]}]}}),
        ),
    ] {
        let sandbox = sandbox_with(before);
        assert_eq!(
            claude_hooks::add(sandbox.env(), &launch()).unwrap(),
            Change::Added,
            "{before}"
        );
        written_anew(&sandbox);
        assert_eq!(
            claude_hooks::remove(&sandbox.later()).unwrap(),
            Change::Removed,
            "{before}"
        );
        assert_eq!(parsed(&sandbox), after, "{before}");
        // The file is not what the backup holds, which is the person's file
        // as it was before `init`: it stays.
        assert_eq!(sandbox.read(BACKUP).as_deref(), Some(before));
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }

    // Settings that `init` created go, with the folder it made for them.
    let sandbox = Sandbox::new();
    assert_eq!(
        claude_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    written_anew(&sandbox);
    assert_eq!(
        claude_hooks::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert!(sandbox.files().is_empty());
    assert!(!sandbox.path(".claude").exists());
    assert!(!sandbox.env().record().file().exists());
}

/// Settings that `init` created stay with what the person put into them.
#[cfg(not(windows))]
#[test]
fn settings_init_created_stay_with_what_the_person_put_into_them() {
    let sandbox = Sandbox::new();
    claude_hooks::add(sandbox.env(), &launch()).unwrap();
    let mut settings = parsed(&sandbox);
    settings["model"] = json!("opus");
    sandbox.place(FILE, serde_json::to_string_pretty(&settings).unwrap());
    assert_eq!(
        claude_hooks::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(parsed(&sandbox), json!({"model": "opus"}));
    assert_eq!(sandbox.read(BACKUP), None, "there was no file to back up");
}

/// Before the settings are replaced they are read again. What Claude Code
/// saved in that moment is kept, and the hooks are put into it.
#[cfg(not(windows))]
#[test]
fn what_claude_code_saves_while_init_edits_the_settings_is_kept() {
    let sandbox = sandbox_with(SETTINGS);
    let saved = SETTINGS.replace("\"model\": \"opus\"", "\"model\": \"sonnet\"");
    let once = std::sync::atomic::AtomicBool::new(false);
    let env = {
        let saved = saved.clone();
        sandbox.pausing(move |path| {
            if !once.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::fs::write(path, &saved).unwrap();
            }
        })
    };
    assert_eq!(claude_hooks::add(&env, &launch()).unwrap(), Change::Added);
    assert_eq!(parsed(&sandbox)["model"], json!("sonnet"));
    assert!(claude_hooks::verify(&env, &launch()).is_registered());
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some(saved.as_str()));

    // And while they are taken out again.
    let once = std::sync::atomic::AtomicBool::new(false);
    let env = sandbox.pausing(move |path| {
        if !once.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let text = std::fs::read_to_string(path).unwrap();
            std::fs::write(path, text.replace("\"sonnet\"", "\"haiku\"")).unwrap();
        }
    });
    assert_eq!(claude_hooks::remove(&env).unwrap(), Change::Removed);
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        saved.replace("\"sonnet\"", "\"haiku\"")
    );
}

/// Settings that are changed every time are left to the person.
#[cfg(not(windows))]
#[test]
fn settings_that_keep_changing_under_init_are_left_to_the_person() {
    let sandbox = sandbox_with(SETTINGS);
    let saves = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let env = {
        let saves = std::sync::Arc::clone(&saves);
        sandbox.pausing(move |path| {
            let number = saves.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::fs::write(path, SETTINGS.replace("opus", &format!("model-{number}"))).unwrap();
        })
    };
    let change = claude_hooks::add(&env, &launch()).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert!(manual.reason.contains("kept changing"), "{}", manual.reason);
    assert_eq!(saves.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        SETTINGS.replace("opus", "model-2")
    );
    assert_eq!(sandbox.read(BACKUP), None);
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

/// The backup is never replaced. Where one from an earlier change is in
/// the way, nothing would hold hooks of the person's own, so they are not
/// replaced.
#[cfg(not(windows))]
#[test]
fn hooks_of_the_persons_own_are_not_replaced_when_no_backup_can_hold_them() {
    let own = SETTINGS_WITH_HOOKS.replace("BIN notify", "/opt/mine/bin/handoff notify");
    let sandbox = sandbox_with(&own);
    sandbox.place(BACKUP, "what an earlier init found");
    let change = claude_hooks::add(sandbox.env(), &launch()).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert!(
        manual
            .reason
            .contains(&sandbox.path(BACKUP).display().to_string()),
        "{}",
        manual.reason
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(own.as_str()));
    assert_eq!(
        sandbox.read(BACKUP).as_deref(),
        Some("what an earlier init found")
    );
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

// ----- The exact entry -----

#[cfg(not(windows))]
#[test]
fn the_hooks_are_written_as_section_10_shows_them_with_the_path_of_the_binary() {
    // Into settings that are not there yet.
    let sandbox = Sandbox::new();
    assert_eq!(
        claude_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        ONLY_HOOKS.replace("BIN", BIN),
        "one group without a matcher at each event, with one command handler"
    );
    // What Claude Code reads is the shape of section 10 and nothing more:
    // { "hooks": { "<event>": [ { "hooks": [ { "type": "command",
    // "command": "<path> notify" } ] } ] } }
    assert_eq!(
        parsed(&sandbox),
        json!({
            "hooks": {
                "SessionStart": [ { "hooks": [ { "type": "command", "command": format!("{BIN} notify") } ] } ],
                "UserPromptSubmit": [ { "hooks": [ { "type": "command", "command": format!("{BIN} notify") } ] } ],
            }
        })
    );
    assert_eq!(EVENTS, ["SessionStart", "UserPromptSubmit"]);

    // Into settings that hold other hooks and other settings.
    let sandbox = sandbox_with(SETTINGS);
    assert_eq!(
        claude_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        SETTINGS_WITH_HOOKS.replace("BIN", BIN)
    );
    // The same again changes nothing.
    assert_eq!(
        claude_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        SETTINGS_WITH_HOOKS.replace("BIN", BIN)
    );
    assert_eq!(sandbox.env().record().tools().unwrap(), [NAME]);
    assert!(sandbox.all_runs().is_empty());
}

#[cfg(not(windows))]
#[test]
fn the_installed_binary_of_the_sandbox_is_what_the_hook_runs() {
    let sandbox = sandbox_with("{}\n");
    let launch = sandbox.launch();
    assert!(Path::new(&launch.command).is_absolute());
    assert_eq!(
        launch.command,
        sandbox.path(".handoff/bin/handoff").to_str().unwrap()
    );
    claude_hooks::add(sandbox.env(), &launch).unwrap();
    for event in EVENTS {
        let groups = parsed(&sandbox)["hooks"][event].clone();
        let handlers = groups[0]["hooks"].as_array().unwrap().clone();
        assert_eq!(groups.as_array().unwrap().len(), 1);
        assert_eq!(handlers.len(), 1);
        assert_eq!(handlers[0]["type"], "command");
        // The path may need quotes, when the sandbox is in a folder with a
        // space in its name. `sh` reads the line as two words either way.
        let command = handlers[0]["command"].as_str().unwrap();
        assert!(
            command == format!("{} notify", launch.command)
                || command == format!("'{}' notify", launch.command),
            "{command}"
        );
        assert_eq!(handlers[0].as_object().unwrap().len(), 2, "nothing else");
    }
    assert!(claude_hooks::verify(sandbox.env(), &launch).is_registered());
}

#[cfg(not(windows))]
#[test]
fn a_handoff_folder_that_is_not_the_default_one_goes_in_front_of_the_command() {
    let sandbox = sandbox_with("{}\n");
    let elsewhere = launch_in("/srv/handoff");
    assert_eq!(
        claude_hooks::add(sandbox.env(), &elsewhere).unwrap(),
        Change::Added
    );
    let expected = group_of("HANDOFF_HOME=/srv/handoff /srv/handoff/bin/handoff notify");
    for event in EVENTS {
        assert_eq!(parsed(&sandbox)["hooks"][event], json!([expected]));
    }
    let verified = claude_hooks::verify(sandbox.env(), &elsewhere);
    assert!(
        matches!(&verified, Verification::Registered(detail)
            if detail.ends_with("runs /srv/handoff/bin/handoff notify, with HANDOFF_HOME set at \
                                 SessionStart and UserPromptSubmit")),
        "{verified:?}"
    );
    assert_eq!(
        claude_hooks::add(sandbox.env(), &elsewhere).unwrap(),
        Change::AlreadyRight
    );

    // The same binary without the folder is another hook, and so is the
    // folder with another binary.
    for other in [
        Launch {
            env: Vec::new(),
            ..elsewhere.clone()
        },
        Launch {
            command: BIN.to_owned(),
            ..elsewhere.clone()
        },
        launch_in("/srv/other"),
    ] {
        assert!(matches!(
            claude_hooks::verify(sandbox.env(), &other),
            Verification::Different(_)
        ));
    }

    // A folder and a path with a space, a quote and a dollar sign in them.
    let odd = launch_in("/srv/it's a $HOME");
    assert_eq!(
        claude_hooks::add(sandbox.env(), &odd).unwrap(),
        Change::Replaced
    );
    let expected =
        group_of("HANDOFF_HOME='/srv/it'\\''s a $HOME' '/srv/it'\\''s a $HOME/bin/handoff' notify");
    for event in EVENTS {
        assert_eq!(parsed(&sandbox)["hooks"][event], json!([expected]));
    }
    assert!(claude_hooks::verify(sandbox.env(), &odd).is_registered());
    assert_eq!(
        claude_hooks::add(sandbox.env(), &odd).unwrap(),
        Change::AlreadyRight
    );
}

#[cfg(not(windows))]
#[test]
fn a_path_a_shell_would_split_is_written_in_quotes() {
    let sandbox = sandbox_with("{}\n");
    let spaced = Launch {
        command: "/Users/John Smith/.handoff/bin/handoff".to_owned(),
        ..launch()
    };
    assert_eq!(
        claude_hooks::add(sandbox.env(), &spaced).unwrap(),
        Change::Added
    );
    let expected = group_of("'/Users/John Smith/.handoff/bin/handoff' notify");
    for event in EVENTS {
        assert_eq!(parsed(&sandbox)["hooks"][event], json!([expected]));
    }
    assert!(claude_hooks::verify(sandbox.env(), &spaced).is_registered());
    assert_eq!(
        claude_hooks::add(sandbox.env(), &spaced).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(
        claude_hooks::remove(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some("{}\n"));
}

#[test]
fn without_the_installed_binary_no_hook_is_written() {
    let sandbox = sandbox_with(SETTINGS);
    // Placing the binary failed, so the server is started through npm.
    let through_npm = Launch::of(sandbox.handoff());
    assert_eq!(through_npm.command, "npx");
    let change = claude_hooks::add(sandbox.env(), &through_npm).unwrap();
    let Change::Manual(manual) = change else {
        panic!("a hook needs a path: {change:?}");
    };
    assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
    assert!(
        manual
            .reason
            .starts_with("handoff is not installed at a fixed path"),
        "{}",
        manual.reason
    );
    // What the person may paste is the entry of section 10 as it is.
    let entry: Value = serde_json::from_str(&manual.entry).unwrap();
    if cfg!(not(windows)) {
        assert_eq!(
            entry,
            json!({ "hooks": {
                "SessionStart": [group_of("handoff notify")],
                "UserPromptSubmit": [group_of("handoff notify")],
            } })
        );
    }
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS));
    nothing_was_done(&sandbox);
    assert!(matches!(
        claude_hooks::verify(sandbox.env(), &through_npm),
        Verification::NotRegistered(_)
    ));
}

// ----- Hooks that are there already -----

#[test]
fn hooks_that_run_the_binary_already_are_left_alone_however_they_are_written() {
    let variants = [
        // The shell form, on one line.
        format!("{{\"type\": \"command\", \"command\": \"{BIN} notify\"}}"),
        // In quotes, and with a member a person added.
        format!("{{\"type\": \"command\", \"command\": \"'{BIN}' notify\", \"timeout\": 5}}"),
        format!("{{\"command\": \"\\\"{BIN}\\\"  notify\", \"type\": \"command\"}}"),
        // The exec form.
        format!("{{\"type\": \"command\", \"command\": \"{BIN}\", \"args\": [\"notify\"]}}"),
    ];
    for handler in variants {
        // At one event the group has a matcher of the person, and at the
        // other the hook shares its group with another.
        let settings = format!(
            "{{\"hooks\": {{\"SessionStart\": [{{\"matcher\": \"startup|resume\", \"hooks\": \
             [{handler}]}}], \"UserPromptSubmit\": [{{\"hooks\": [{{\"type\": \"command\", \
             \"command\": \"date\"}}, {handler}]}}]}}, \"model\": \"opus\"}}\n"
        );
        let sandbox = sandbox_with(&settings);
        assert!(
            claude_hooks::verify(sandbox.env(), &launch()).is_registered(),
            "{handler}"
        );
        assert_eq!(
            claude_hooks::add(sandbox.env(), &launch()).unwrap(),
            Change::AlreadyRight,
            "{handler}"
        );
        assert_eq!(sandbox.read(FILE).unwrap(), settings, "not a byte changed");
        assert_eq!(sandbox.files().len(), 1);
        // Hooks `init` did not add are not recorded as its own.
        nothing_was_done(&sandbox);
    }
}

#[cfg(not(windows))]
#[test]
fn a_hook_that_runs_another_handoff_is_replaced() {
    for stale in [
        "/old/place/handoff notify".to_owned(),
        // The entry of section 10 as it stands there, by its name alone.
        "handoff notify".to_owned(),
        format!("HANDOFF_HOME=/srv/other {BIN} notify"),
    ] {
        let settings = SETTINGS_WITH_HOOKS.replace("BIN notify", &stale);
        let sandbox = sandbox_with(&settings);
        let verified = claude_hooks::verify(sandbox.env(), &launch());
        let Verification::Different(detail) = &verified else {
            panic!("{stale}: {verified:?}");
        };
        assert!(
            detail.contains("at SessionStart it runs ")
                && detail.contains("; at UserPromptSubmit it runs ")
                && detail.contains("which is not what `handoff init` writes"),
            "{detail}"
        );
        assert!(
            !detail.contains("/srv/other"),
            "no value of a variable: {detail}"
        );

        assert_eq!(
            claude_hooks::add(sandbox.env(), &launch()).unwrap(),
            Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)]),
            "{stale}: `init` did not write those hooks, so the answer names the backup"
        );
        assert_eq!(
            sandbox.read(FILE).unwrap(),
            SETTINGS_WITH_HOOKS.replace("BIN", BIN),
            "{stale}: one hook at each event, and everything else as it was"
        );
        assert_eq!(sandbox.read(BACKUP).unwrap(), settings);
        assert!(claude_hooks::verify(sandbox.env(), &launch()).is_registered());
        assert_eq!(sandbox.env().record().tools().unwrap(), [NAME]);

        // Taking the hooks out does not bring the old ones back. The array
        // the person had for the old one stays, empty.
        assert_eq!(
            claude_hooks::remove(sandbox.env()).unwrap(),
            Change::Removed
        );
        assert_eq!(
            sandbox.read(FILE).unwrap(),
            SETTINGS.replace(
                "    ]\n  },\n  \"model\"",
                "    ],\n    \"UserPromptSubmit\": []\n  },\n  \"model\""
            ),
            "{stale}"
        );
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }
}

#[cfg(not(windows))]
#[test]
fn the_hooks_of_an_earlier_run_for_another_binary_go_and_the_new_ones_come() {
    // Settings with other hooks, and settings in which everything for the
    // hooks has to be created.
    for (before, with_hooks) in [(SETTINGS, SETTINGS_WITH_HOOKS), ("{}\n", ONLY_HOOKS)] {
        let sandbox = sandbox_with(before);
        let old = Launch {
            command: "/old/place/handoff".to_owned(),
            ..launch()
        };
        assert_eq!(
            claude_hooks::add(sandbox.env(), &old).unwrap(),
            Change::Added
        );
        assert_eq!(
            sandbox.read(FILE).unwrap(),
            with_hooks.replace("BIN", "/old/place/handoff")
        );
        // A later run of `init`, after the binary moved.
        let later = sandbox.later();
        assert_eq!(
            claude_hooks::add(&later, &launch()).unwrap(),
            Change::Replaced
        );
        assert_eq!(
            sandbox.read(FILE).unwrap(),
            with_hooks.replace("BIN", BIN),
            "the new hooks are where the old ones were"
        );
        assert_eq!(claude_hooks::remove(&later).unwrap(), Change::Removed);
        assert_eq!(
            sandbox.read(FILE).as_deref(),
            Some(before),
            "what the first run created for its hooks is gone with them"
        );
    }
}

#[cfg(not(windows))]
#[test]
fn the_one_hook_that_is_missing_is_added() {
    // The person deleted one of the two.
    let (first, rest) = SETTINGS_WITH_HOOKS.split_at(
        SETTINGS_WITH_HOOKS
            .find(",\n    \"UserPromptSubmit\"")
            .unwrap(),
    );
    let one = format!("{first}\n  }},\n  \"model\": \"opus\"\n}}\n").replace("BIN", BIN);
    assert!(rest.ends_with("\"model\": \"opus\"\n}\n"));
    let sandbox = sandbox_with(&one);
    let verified = claude_hooks::verify(sandbox.env(), &launch());
    assert!(
        matches!(&verified, Verification::Different(detail)
            if detail.ends_with("settings.json: at UserPromptSubmit it has no hook that runs \
                                 handoff notify")),
        "{verified:?}"
    );
    assert_eq!(
        claude_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        SETTINGS_WITH_HOOKS.replace("BIN", BIN)
    );
    assert!(claude_hooks::verify(sandbox.env(), &launch()).is_registered());
}

#[test]
fn a_hook_that_shares_its_group_and_would_have_to_change_is_left_to_the_person() {
    let settings = "{\n  \"hooks\": {\n    \"SessionStart\": [\n      {\n        \"hooks\": [\n          \
                    { \"type\": \"command\", \"command\": \"date\" },\n          { \"type\": \
                    \"command\", \"command\": \"/old/place/handoff notify\" }\n        ]\n      }\n    \
                    ]\n  }\n}\n";
    let sandbox = sandbox_with(settings);
    assert!(matches!(
        claude_hooks::verify(sandbox.env(), &launch()),
        Verification::Different(_)
    ));

    let change = claude_hooks::add(sandbox.env(), &launch()).unwrap();
    let Change::Manual(manual) = change else {
        panic!("only a whole group is changed: {change:?}");
    };
    assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
    assert_eq!(
        manual.reason,
        "the hook that runs handoff notify at SessionStart shares its group with other hooks, and \
         only a whole group is changed"
    );
    let entry: Value = serde_json::from_str(&manual.entry).unwrap();
    assert_eq!(entry["hooks"].as_object().unwrap().len(), 2);

    let change = claude_hooks::remove(sandbox.env()).unwrap();
    let Change::Manual(manual) = change else {
        panic!("only a whole group is taken out: {change:?}");
    };
    assert!(
        manual.reason.contains("shares its group"),
        "{}",
        manual.reason
    );
    assert_eq!(
        manual.entry,
        "the hooks that run `handoff notify`, under hooks > SessionStart and hooks > \
         UserPromptSubmit"
    );

    assert_eq!(sandbox.read(FILE).as_deref(), Some(settings), "untouched");
    nothing_was_done(&sandbox);
}

#[test]
fn nothing_is_half_done_when_one_of_the_two_events_cannot_be_changed() {
    // The first event could get its hook. The second cannot be changed.
    let settings = "{\"hooks\": {\"UserPromptSubmit\": [{\"hooks\": [{\"type\": \"command\", \
                    \"command\": \"date\"}, {\"type\": \"command\", \"command\": \"handoff \
                    notify\"}]}]}}\n";
    let sandbox = sandbox_with(settings);
    assert!(matches!(
        claude_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Manual(_)
    ));
    assert_eq!(sandbox.read(FILE).as_deref(), Some(settings));
    nothing_was_done(&sandbox);

    // And of two hooks to take out, the one that could go stays as well.
    let settings = format!(
        "{{\"hooks\": {{\"SessionStart\": [{{\"hooks\": [{{\"type\": \"command\", \"command\": \
         \"{BIN} notify\"}}]}}], \"UserPromptSubmit\": [{{\"hooks\": [{{\"type\": \"command\", \
         \"command\": \"date\"}}, {{\"type\": \"command\", \"command\": \"{BIN} notify\"}}]}}]}}}}\n"
    );
    let sandbox = sandbox_with(&settings);
    assert_eq!(
        claude_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::AlreadyRight
    );
    assert!(matches!(
        claude_hooks::remove(sandbox.env()).unwrap(),
        Change::Manual(_)
    ));
    assert_eq!(sandbox.read(FILE).unwrap(), settings);
    nothing_was_done(&sandbox);
}

// ----- Settings that cannot be read -----

#[test]
fn settings_that_cannot_be_parsed_are_left_untouched_and_the_person_gets_the_entry() {
    for (broken, why) in [
        // Cut off in the middle.
        (
            "{\n  \"hooks\": {\n    \"SessionStart\": [\n",
            "it is not valid JSON",
        ),
        // Settings are strict JSON: a comment or a comma after a last
        // member is a syntax error for Claude Code as well.
        (
            "{\n  // mine\n  \"model\": \"opus\"\n}\n",
            "it is not valid JSON",
        ),
        ("{\n  \"model\": \"opus\",\n}\n", "it is not valid JSON"),
        // What should hold the hooks holds something else.
        ("{\"hooks\": []}\n", "the member \"hooks\" is not an object"),
        (
            "{\"hooks\": \"none\"}\n",
            "the member \"hooks\" is not an object",
        ),
        ("[]\n", "the document is not an object"),
        (
            "{\"hooks\": {\"SessionStart\": {}}}\n",
            "the member \"SessionStart\" is not an array",
        ),
        (
            "{\"hooks\": {\"SessionStart\": [], \"UserPromptSubmit\": null}}\n",
            "the member \"UserPromptSubmit\" is not an array",
        ),
        // Which of the two would Claude Code read?
        (
            "{\"hooks\": {}, \"hooks\": {}}\n",
            "the member \"hooks\" is there more than once",
        ),
        (
            "{\"hooks\": {\"SessionStart\": [], \"SessionStart\": []}}\n",
            "the member \"SessionStart\" is there more than once",
        ),
    ] {
        let sandbox = sandbox_with(broken);
        let change = claude_hooks::add(sandbox.env(), &launch()).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{broken:?} should be left to the person: {change:?}");
        };
        assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
        assert!(
            manual.reason.starts_with(why),
            "{broken:?}: {}",
            manual.reason
        );
        assert!(!manual.reason.contains('\n'));
        // The entry is a whole settings file that would work.
        let entry: Value = serde_json::from_str(&manual.entry).unwrap();
        for event in EVENTS {
            let handler = &entry["hooks"][event][0]["hooks"][0];
            assert_eq!(handler["type"], "command", "{}", manual.entry);
            if cfg!(not(windows)) {
                assert_eq!(handler["command"], format!("{BIN} notify"));
            }
        }
        assert_eq!(sandbox.read(FILE).as_deref(), Some(broken), "untouched");
        assert_eq!(sandbox.files().len(), 1);
        nothing_was_done(&sandbox);
    }
}

#[test]
fn settings_that_are_not_json_say_so_when_they_are_verified_or_cleaned() {
    for broken in [
        "{\n  \"hooks\": {\n".as_bytes(),
        b"{\n  // mine\n  \"hooks\": {}\n}\n",
        b"{\"hooks\": {}, \"hooks\": {}}\n",
        &[0xff, 0xfe, 0x00],
    ] {
        let sandbox = Sandbox::new();
        sandbox.place(FILE, broken);
        let verified = claude_hooks::verify(sandbox.env(), &launch());
        let Verification::Unknown(detail) = &verified else {
            panic!("{verified:?}");
        };
        assert!(
            detail.contains("settings.json cannot be read: "),
            "{detail}"
        );
        assert!(!detail.contains('\n'), "one line: {detail:?}");

        let change = claude_hooks::remove(sandbox.env()).unwrap();
        assert!(matches!(change, Change::Manual(_)), "{change:?}");
        let change = claude_hooks::add(sandbox.env(), &launch()).unwrap();
        assert!(matches!(change, Change::Manual(_)), "{change:?}");
        assert_eq!(std::fs::read(sandbox.path(FILE)).unwrap(), broken);
        assert_eq!(sandbox.files().len(), 1);
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }
}

// ----- Verifying -----

#[test]
fn verify_says_what_is_there_and_changes_nothing() {
    let sandbox = Sandbox::new();
    // No file, and nothing is created by looking.
    assert!(matches!(
        claude_hooks::verify(sandbox.env(), &launch()),
        Verification::NotRegistered(detail) if detail.ends_with("settings.json is not there")
    ));
    assert!(sandbox.files().is_empty());

    // No such hook.
    sandbox.place(FILE, SETTINGS);
    assert!(matches!(
        claude_hooks::verify(sandbox.env(), &launch()),
        Verification::NotRegistered(detail)
            if detail.ends_with("settings.json has no hook that runs handoff notify")
    ));

    // Both hooks.
    claude_hooks::add(sandbox.env(), &launch()).unwrap();
    let files = sandbox.files();
    let verified = claude_hooks::verify(sandbox.env(), &launch());
    assert!(
        matches!(&verified, Verification::Registered(detail)
        if detail.ends_with(&format!(
            "settings.json runs {BIN} notify at SessionStart and UserPromptSubmit"
        ))),
        "{verified:?}"
    );

    // For another binary they are other hooks.
    let verified = claude_hooks::verify(
        sandbox.env(),
        &Launch {
            command: "/new/place/handoff".to_owned(),
            ..launch()
        },
    );
    assert!(
        matches!(&verified, Verification::Different(detail)
            if detail.contains(&format!("at SessionStart it runs {BIN} notify, which is not what"))),
        "{verified:?}"
    );
    assert_eq!(sandbox.files(), files, "verifying changes nothing");
    assert!(sandbox.all_runs().is_empty());
}

#[test]
fn verify_says_when_the_settings_turn_all_hooks_off() {
    let handler =
        format!("{{\"type\": \"command\", \"command\": \"{BIN}\", \"args\": [\"notify\"]}}");
    let hooks = format!(
        "\"hooks\": {{\"SessionStart\": [{{\"hooks\": [{handler}]}}], \"UserPromptSubmit\": \
         [{{\"hooks\": [{handler}]}}]}}"
    );
    for (setting, off) in [
        ("\"disableAllHooks\": true, ", true),
        ("\"disableAllHooks\": false, ", false),
        ("\"disableAllHooks\": \"true\", ", false),
        ("", false),
    ] {
        let sandbox = sandbox_with(&format!("{{{setting}{hooks}}}\n"));
        let verified = claude_hooks::verify(sandbox.env(), &launch());
        let Verification::Registered(detail) = &verified else {
            panic!("{setting}: {verified:?}");
        };
        assert_eq!(
            detail.ends_with(", but the file sets disableAllHooks, which turns hooks off"),
            off,
            "{setting}: {detail}"
        );
    }
}

// ----- Taking the hooks out -----

#[cfg(not(windows))]
#[test]
fn what_the_person_changed_since_stays_when_the_hooks_are_taken_out() {
    let sandbox = sandbox_with(SETTINGS);
    claude_hooks::add(sandbox.env(), &launch()).unwrap();
    // The person changes a setting, adds a hook of their own after one of
    // the two, and another event.
    let with_hooks = SETTINGS_WITH_HOOKS.replace("BIN", BIN);
    let changed = with_hooks
        .replace("\"model\": \"opus\"", "\"model\": \"sonnet\"")
        .replace(
            "    \"UserPromptSubmit\": [\n",
            "    \"Stop\": [],\n    \"UserPromptSubmit\": [\n      { \"hooks\": [] },\n",
        );
    assert_ne!(changed, with_hooks);
    sandbox.place(FILE, &changed);

    // A later run of `init --remove`.
    let later = sandbox.later();
    assert_eq!(claude_hooks::remove(&later).unwrap(), Change::Removed);
    let expected = SETTINGS
        .replace("\"model\": \"opus\"", "\"model\": \"sonnet\"")
        .replace(
            "    ]\n  },\n  \"model\"",
            "    ],\n    \"Stop\": [],\n    \"UserPromptSubmit\": [\n      { \"hooks\": [] }\n    \
             ]\n  },\n  \"model\"",
        );
    assert_eq!(sandbox.read(FILE).unwrap(), expected);
    assert_eq!(
        sandbox.read(BACKUP).as_deref(),
        Some(SETTINGS),
        "the backup is never replaced, and it stays: the file is not what it holds"
    );
    assert!(later.record().tools().unwrap().is_empty());
    assert_eq!(
        claude_hooks::remove(&later).unwrap(),
        Change::NothingToRemove
    );
}

/// Section 9: "`handoff init --remove` deletes every entry it added." The
/// record is kept for each event. A hook the person wrote by hand, which
/// `add` found right and left alone, is not one `init` added: it is still
/// there afterwards, and the settings are what they were before `init`,
/// byte for byte.
#[cfg(not(windows))]
#[test]
fn a_hook_the_person_wrote_stays_when_the_one_init_added_is_taken_out() {
    for (by_hand, added) in [(EVENTS[0], EVENTS[1]), (EVENTS[1], EVENTS[0])] {
        // The person's own hook: right, with a member of theirs.
        let alone = format!(
            "{{\n  \"hooks\": {{\n    \"{by_hand}\": [\n      {{ \"hooks\": [ {{ \"type\": \"command\", \"command\": \"{BIN} notify\", \"timeout\": 5 }} ] }}\n    ]\n  }},\n  \"model\": \"opus\"\n}}\n"
        );
        // The same, in a group it shares with another hook of the person.
        let shared = format!(
            "{{\n  \"hooks\": {{\n    \"{by_hand}\": [\n      {{ \"hooks\": [ {{ \"type\": \"command\", \"command\": \"date\" }}, {{ \"type\": \"command\", \"command\": \"{BIN} notify\" }} ] }}\n    ]\n  }}\n}}\n"
        );
        for settings in [alone, shared] {
            let sandbox = sandbox_with(&settings);
            assert_eq!(
                claude_hooks::add(sandbox.env(), &launch()).unwrap(),
                Change::Added,
                "{by_hand} by hand"
            );
            let with_both = parsed(&sandbox);
            assert_eq!(
                with_both["hooks"][added],
                json!([group_of(&format!("{BIN} notify"))]),
                "the hook that was missing was added"
            );
            assert_eq!(
                with_both["hooks"][by_hand],
                serde_json::from_str::<Value>(&settings).unwrap()["hooks"][by_hand],
                "the person's hook was left alone"
            );
            assert!(claude_hooks::verify(sandbox.env(), &launch()).is_registered());
            assert_eq!(sandbox.env().record().tools().unwrap(), [NAME]);

            // A later run of `init --remove`.
            let later = sandbox.later();
            assert_eq!(
                claude_hooks::remove(&later).unwrap(),
                Change::Removed,
                "{by_hand} by hand"
            );
            assert_eq!(
                sandbox.read(FILE).unwrap(),
                settings,
                "the settings are what they were before `init`, the person's hook at {by_hand} \
                 among them"
            );
            assert!(later.record().tools().unwrap().is_empty());
        }
    }
}

/// The same when `init` runs a second time in between: a hook that was right
/// when it was looked at is never taken for one `init` added.
#[cfg(not(windows))]
#[test]
fn a_second_init_does_not_make_the_persons_hook_one_of_inits() {
    let settings = format!(
        "{{\n  \"hooks\": {{\n    \"SessionStart\": [\n      {{ \"hooks\": [ {{ \"type\": \"command\", \"command\": \"{BIN} notify\", \"timeout\": 5 }} ] }}\n    ]\n  }}\n}}\n"
    );
    let sandbox = sandbox_with(&settings);
    assert_eq!(
        claude_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    let registered = sandbox.read(FILE).unwrap();
    let again = sandbox.later();
    assert_eq!(
        claude_hooks::add(&again, &launch()).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(FILE).unwrap(), registered);
    assert_eq!(
        claude_hooks::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).unwrap(), settings);
}

#[cfg(not(windows))]
#[test]
fn without_the_record_the_hooks_are_taken_out_by_what_they_run() {
    let sandbox = sandbox_with(SETTINGS);
    claude_hooks::add(sandbox.env(), &launch()).unwrap();
    std::fs::remove_file(sandbox.env().record().file()).unwrap();
    assert!(sandbox.env().record().tools().unwrap().is_empty());

    assert_eq!(
        claude_hooks::remove(sandbox.env()).unwrap(),
        Change::Removed
    );
    // The array that was created for the second hook stays, empty: without
    // the record nothing says that the person did not write it.
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        SETTINGS.replace(
            "    ]\n  },\n  \"model\"",
            "    ],\n    \"UserPromptSubmit\": []\n  },\n  \"model\""
        )
    );
    assert_eq!(
        parsed(&sandbox),
        {
            let mut settings: Value = serde_json::from_str(SETTINGS).unwrap();
            settings["hooks"]["UserPromptSubmit"] = json!([]);
            settings
        },
        "every other hook and setting is what it was"
    );
}

#[test]
fn hooks_a_person_wrote_are_taken_out_too_and_hooks_that_only_look_alike_stay() {
    let settings = format!(
        "{{\n  \"hooks\": {{\n    \"SessionStart\": [\n      {{ \"hooks\": [ {{ \"type\": \
         \"command\", \"command\": \"handoff inbox\" }} ] }},\n      {{ \"hooks\": [ {{ \"type\": \
         \"command\", \"command\": \"/old/place/handoff notify\" }} ] }},\n      {{ \"hooks\": [ \
         {{ \"type\": \"command\", \"command\": \"{BIN} notify | tee /tmp/log\" }} ] }},\n      {{ \
         \"hooks\": [ {{ \"type\": \"command\", \"command\": \"{BIN}\", \"args\": [\"notify\"] }} ] \
         }}\n    ]\n  }}\n}}\n"
    );
    let sandbox = sandbox_with(&settings);
    assert_eq!(
        claude_hooks::remove(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        format!(
            "{{\n  \"hooks\": {{\n    \"SessionStart\": [\n      {{ \"hooks\": [ {{ \"type\": \
             \"command\", \"command\": \"handoff inbox\" }} ] }},\n      {{ \"hooks\": [ {{ \
             \"type\": \"command\", \"command\": \"{BIN} notify | tee /tmp/log\" }} ] }}\n    ]\n  \
             }}\n}}\n"
        ),
        "a command that is more than `handoff notify` is the person's own"
    );
    assert_eq!(sandbox.read(BACKUP).unwrap(), settings);
}

#[test]
fn where_there_is_nothing_to_take_out_nothing_is_written() {
    let sandbox = Sandbox::new();
    assert_eq!(
        claude_hooks::remove(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert!(sandbox.files().is_empty(), "no file and no folder is made");

    sandbox.place(FILE, SETTINGS);
    assert_eq!(
        claude_hooks::remove(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS));
    nothing_was_done(&sandbox);

    // The person took the hooks out themselves after `init` added them.
    claude_hooks::add(sandbox.env(), &launch()).unwrap();
    assert_eq!(sandbox.env().record().tools().unwrap(), [NAME]);
    sandbox.place(FILE, SETTINGS);
    assert_eq!(
        claude_hooks::remove(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS));
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "what is gone is not kept in the record"
    );

    // Or deleted the settings altogether.
    claude_hooks::add(sandbox.env(), &launch()).unwrap();
    assert_eq!(sandbox.env().record().tools().unwrap(), [NAME]);
    std::fs::remove_file(sandbox.path(FILE)).unwrap();
    assert_eq!(
        claude_hooks::remove(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.read(FILE), None, "the settings are not made again");
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

// ----- Another folder, and the record -----

#[test]
fn with_claude_config_dir_the_settings_are_the_ones_in_that_folder() {
    let sandbox = Sandbox::new();
    let folder = sandbox.folder("work/claude");
    sandbox.set_var("CLAUDE_CONFIG_DIR", &folder);
    assert_eq!(
        claude_hooks::settings_file(sandbox.env()),
        folder.join("settings.json")
    );
    // The settings in the home directory are not Claude Code's now.
    sandbox.place(FILE, SETTINGS);
    sandbox.place("work/claude/settings.json", "{\"model\": \"opus\"}\n");

    assert_eq!(
        claude_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    assert!(claude_hooks::verify(sandbox.env(), &launch()).is_registered());
    let moved: Value =
        serde_json::from_str(&sandbox.read("work/claude/settings.json").unwrap()).unwrap();
    assert_eq!(moved["hooks"].as_object().unwrap().len(), 2);
    assert_eq!(
        sandbox.read(FILE).as_deref(),
        Some(SETTINGS),
        "never touched"
    );

    assert_eq!(
        claude_hooks::remove(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox.read("work/claude/settings.json").as_deref(),
        Some("{\"model\": \"opus\"}\n")
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS));
}

/// A `CLAUDE_CONFIG_DIR` that is not an absolute path names a folder that
/// depends on where a command happens to run. `init` never writes settings
/// under the directory it runs in: the person gets the entry to add.
#[test]
fn a_claude_config_dir_that_is_not_an_absolute_path_is_left_to_the_person() {
    // The working directory of the tests is the crate's folder, where such
    // a file would appear.
    let stray = Path::new("handoff-test-relative-claude");
    assert!(
        !stray.exists(),
        "{stray:?} is left from an earlier run of this test"
    );
    for value in [
        "handoff-test-relative-claude",
        "./handoff-test-relative-claude",
    ] {
        let sandbox = sandbox_with(SETTINGS);
        sandbox.set_var("CLAUDE_CONFIG_DIR", value);
        let before = sandbox.files();

        let verified = claude_hooks::verify(sandbox.env(), &launch());
        assert!(
            matches!(&verified, Verification::Unknown(detail)
                if detail.contains("CLAUDE_CONFIG_DIR")),
            "{value}: {verified:?}"
        );

        let added = claude_hooks::add(sandbox.env(), &launch());
        let removed = claude_hooks::remove(sandbox.env());
        // Looked at before anything else, and cleaned up when it is wrong,
        // so that a fault here leaves nothing in the repository.
        let strayed = stray.exists();
        if strayed {
            std::fs::remove_dir_all(stray).unwrap();
        }
        assert!(!strayed, "{value}: written under the working directory");

        let change = added.unwrap();
        let Change::Manual(manual) = change else {
            panic!("{value} should be left to the person: {change:?}");
        };
        assert!(manual.reason.contains("CLAUDE_CONFIG_DIR"), "{manual:?}");
        let entry: Value = serde_json::from_str(&manual.entry).unwrap();
        assert_eq!(
            entry["hooks"].as_object().unwrap().len(),
            2,
            "the two hooks to add by hand"
        );

        let change = removed.unwrap();
        let Change::Manual(manual) = change else {
            panic!("{value}: {change:?}");
        };
        assert!(manual.reason.contains("CLAUDE_CONFIG_DIR"), "{manual:?}");
        assert_eq!(sandbox.files(), before, "{value}: nothing was changed");
        nothing_was_done(&sandbox);
    }
}

#[test]
fn without_claude_config_dir_the_settings_are_in_dot_claude() {
    let sandbox = Sandbox::new();
    assert_eq!(
        claude_hooks::settings_file(sandbox.env()),
        sandbox.path(".claude").join("settings.json")
    );
}

#[test]
fn what_was_put_into_other_settings_is_not_looked_for_in_these() {
    // The hooks were added while `CLAUDE_CONFIG_DIR` named another folder.
    let sandbox = sandbox_with(SETTINGS);
    let folder = sandbox.folder("work/claude");
    sandbox.set_var("CLAUDE_CONFIG_DIR", &folder);
    claude_hooks::add(sandbox.env(), &launch()).unwrap();
    assert_eq!(sandbox.env().record().tools().unwrap(), [NAME]);

    // Now it names none, and the hooks are added to the usual settings.
    sandbox.set_var("CLAUDE_CONFIG_DIR", "");
    let later = sandbox.later();
    assert_eq!(claude_hooks::add(&later, &launch()).unwrap(), Change::Added);
    assert_eq!(claude_hooks::remove(&later).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS));
}

/// Section 9: "`init --remove` deletes exactly those parts, and a part a
/// person had in place stays." A note about settings somewhere else says
/// where `init` added the hooks: they go from there, and the settings found
/// now are not touched.
#[cfg(not(windows))]
#[test]
fn a_note_about_other_settings_leaves_these_untouched() {
    let sandbox = sandbox_with(SETTINGS);
    claude_hooks::add(sandbox.env(), &launch()).unwrap();
    // The record is about settings somewhere else, which are gone.
    let record = sandbox.env().record();
    let mut note = record.get(NAME).unwrap().unwrap();
    assert_eq!(
        note.get("file"),
        Some(sandbox.path(FILE).to_str().unwrap()),
        "the note names the settings it is about"
    );
    assert_eq!(note.get("SessionStart#removed"), Some(""));
    note.set(
        "file",
        sandbox.path("elsewhere/settings.json").to_str().unwrap(),
    );
    note.set("SessionStart#removed", "\n\n\n");
    record.put(NAME, &note).unwrap();
    let here = sandbox.read(FILE).unwrap();

    assert_eq!(
        claude_hooks::remove(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.read(FILE).unwrap(), here, "these are not `init`'s");
    assert!(record.tools().unwrap().is_empty());
}

/// The reviewer's case: `init` added the hooks to `~/.claude/settings.json`,
/// and at `init --remove` `CLAUDE_CONFIG_DIR` names another folder, whose
/// settings hold a hook of the person's own. Only `init`'s hooks go, from
/// the file they were added to.
#[cfg(not(windows))]
#[test]
fn init_remove_with_another_claude_config_dir_takes_the_hooks_from_where_init_added_them() {
    let sandbox = sandbox_with(SETTINGS);
    assert_eq!(
        claude_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    let own = r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/opt/other/handoff notify"}]}]}}"#;
    sandbox.place("work/settings.json", own);
    sandbox.set_var("CLAUDE_CONFIG_DIR", sandbox.path("work"));

    assert_eq!(
        claude_hooks::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read("work/settings.json").as_deref(), Some(own));
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS));
    assert_eq!(sandbox.read(BACKUP), None);
    assert_eq!(sandbox.read("work/settings.json.handoff-backup"), None);
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

/// Section 9: "An entry or a skill named `handoff` that `init` did not
/// write is replaced. `init` says so and names the backup that holds it",
/// and "a part a person had in place stays". A hook `init` added that the
/// person has since made run another program is not what `init` added, and
/// the backup, which holds the settings as they were before `init`, cannot
/// hold it: a later `init` leaves it, and `init --remove` takes out only
/// the other hook.
#[cfg(not(windows))]
#[test]
fn a_hook_the_person_changed_since_init_added_it_is_left_by_init_and_by_init_remove() {
    for later_step in ["add", "remove"] {
        let sandbox = sandbox_with(SETTINGS);
        assert_eq!(
            claude_hooks::add(sandbox.env(), &launch()).unwrap(),
            Change::Added
        );
        let added = sandbox.read(FILE).unwrap();
        let first = added
            .find(&format!("\"command\": \"{BIN} notify\""))
            .unwrap();
        let changed = format!(
            "{}\"command\": \"/opt/mine/handoff notify\"{}",
            &added[..first],
            &added[first + format!("\"command\": \"{BIN} notify\"").len()..]
        );
        sandbox.place(FILE, &changed);

        let later = sandbox.later();
        let answer = match later_step {
            "add" => claude_hooks::add(&later, &launch()).unwrap(),
            _ => claude_hooks::remove(&later).unwrap(),
        };
        let Change::Manual(manual) = &answer else {
            panic!("{later_step}: {answer:?}");
        };
        assert!(
            manual.reason.contains("changed"),
            "{later_step}: {}",
            manual.reason
        );
        match later_step {
            "add" => assert_eq!(sandbox.read(FILE).unwrap(), changed),
            _ => {
                // The hook at UserPromptSubmit was `init`'s and goes. The
                // one the person changed stays, byte for byte.
                let left = sandbox.read(FILE).unwrap();
                assert_eq!(left.matches("/opt/mine/handoff notify").count(), 1);
                assert_eq!(left.matches(&format!("{BIN} notify")).count(), 0);
                assert!(!left.contains("UserPromptSubmit\": [\n      {"), "{left}");
                assert!(sandbox.env().record().tools().unwrap().is_empty());
            }
        }
        assert_eq!(
            sandbox.holding("/opt/mine/handoff notify"),
            [Path::new(FILE)],
            "{later_step}"
        );
        assert_eq!(sandbox.read(BACKUP).as_deref(), Some(SETTINGS));
    }
}

#[test]
fn the_hooks_are_recorded_under_a_name_of_their_own() {
    assert_eq!(NAME, "Claude Code hooks");
    assert_ne!(NAME, ClaudeCode.name());
    let sandbox = sandbox_with(SETTINGS);
    let record = sandbox.env().record();
    // `init` registered the server with Claude Code.
    record.put(ClaudeCode.name(), &Note::new()).unwrap();

    claude_hooks::add(sandbox.env(), &launch()).unwrap();
    assert_eq!(record.tools().unwrap(), [ClaudeCode.name(), NAME]);
    // What is kept is the file and the bytes that were put in: no key, and
    // nothing of the person's settings.
    let note = format!("{:?}", record.get(NAME).unwrap().unwrap());
    assert!(
        note.contains("settings.json") && note.contains("notify"),
        "{note}"
    );
    for other in ["EDITOR", "opus", "lint-check", "Bash("] {
        assert!(!note.contains(other), "{other} is in the record: {note}");
    }

    // Forgetting the one leaves the other.
    record.forget(ClaudeCode.name()).unwrap();
    assert_eq!(record.tools().unwrap(), [NAME]);
    record.put(ClaudeCode.name(), &Note::new()).unwrap();
    claude_hooks::remove(sandbox.env()).unwrap();
    assert_eq!(record.tools().unwrap(), [ClaudeCode.name()]);
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS));
}

/// After hooks that could not be added, the record is what it was before.
/// A record that named the hooks though none was written would have a later
/// `init --remove` take out hooks the person wrote by hand in the meantime.
#[test]
fn settings_that_cannot_be_written_leave_the_record_as_it_was() {
    // The settings are there and cannot be backed up: a folder has the
    // backup's name.
    let sandbox = sandbox_with(SETTINGS);
    sandbox.folder(BACKUP);
    let error = claude_hooks::add(sandbox.env(), &launch()).unwrap_err();
    assert!(matches!(error, AdapterError::Io { .. }), "{error:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS));
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "nothing was written, so nothing is recorded"
    );
}

#[test]
fn a_record_that_cannot_be_read_stops_the_hooks_before_the_settings_are_touched() {
    let sandbox = sandbox_with(SETTINGS);
    let record = sandbox.env().record().file().to_path_buf();
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(&record, "not a record").unwrap();
    assert!(matches!(
        claude_hooks::add(sandbox.env(), &launch()),
        Err(AdapterError::Record(_))
    ));
    assert!(matches!(
        claude_hooks::remove(sandbox.env()),
        Err(AdapterError::Record(_))
    ));
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS));
    assert_eq!(sandbox.files().len(), 1);
}
