//! The Antigravity hook on sample files (section 10, Notices, item 5;
//! section 9, Agent tool adapters; section 12, acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.gemini/config/hooks.json` in it. No real Antigravity
//! is run and no real file of it is read. The hook is added by editing the
//! file, so there is no command to stand in for: an `agy` that is on the
//! sandbox's `PATH` is there only to show that it is never run.
//!
//! The samples are written as Antigravity's hooks page of 2 December 2026
//! shapes the file (<https://antigravity.google/docs/hooks>): hook names,
//! then events, then handlers.
//!
//! On Windows `init` writes no hook for Antigravity (section 10, item 5),
//! and what it says there is tested in the module
//! `adapters::antigravity_hooks`, which this machine can run without being
//! Windows.

#![cfg(not(windows))]

#[path = "support/adapters.rs"]
mod support;

use std::path::Path;

use handoff_cli::adapters::antigravity::Antigravity;
use handoff_cli::adapters::antigravity_hooks::{self, EVENTS, NAME};
use handoff_cli::adapters::{Adapter, AdapterError, Change, Detection, Env, Launch, Verification};
use serde_json::{Value, json};
use support::{
    Sandbox, acceptance_17, acceptance_17_in_later_runs, acceptance_17_over_the_persons_own, fail,
};

/// Antigravity's global hooks file, inside the home directory.
const FILE: &str = ".gemini/config/hooks.json";

/// The backup that is made beside it.
const BACKUP: &str = ".gemini/config/hooks.json.handoff-backup";

/// Antigravity's server file, beside it.
const SERVERS: &str = ".gemini/config/mcp_config.json";

/// The hook as an adapter, so that the check of acceptance test 17 runs on
/// it as it runs on a tool.
struct Hooks;

impl Adapter for Hooks {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        Antigravity.detect(env)
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        antigravity_hooks::add(env, launch)
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        antigravity_hooks::remove(env)
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        antigravity_hooks::verify(env, launch)
    }
}

/// The example of Antigravity's hooks page: four hooks of the person's own,
/// one of them turned off.
const HOOKS_FILE: &str = r#"{
  "my-linter-hook": {
    "PostToolUse": [
      {
        "matcher": "run_command",
        "hooks": [
          {
            "type": "command",
            "command": "./scripts/lint.sh",
            "timeout": 10
          }
        ]
      }
    ]
  },
  "safety-gate": {
    "enabled": false,
    "PreToolUse": [
      {
        "matcher": "run_command",
        "hooks": [
          {
            "command": "./scripts/safety-check.sh"
          }
        ]
      }
    ]
  },
  "reminder": {
    "PreInvocation": [
      {
        "type": "command",
        "command": "./scripts/reminder.sh"
      }
    ]
  },
  "session-init": {
    "SessionStart": [
      {
        "type": "command",
        "command": "./scripts/init-env.sh"
      }
    ]
  }
}
"#;

/// The texts of [`HOOKS_FILE`] that must be there as often after any
/// change.
const KEPT: [&str; 6] = [
    "\"my-linter-hook\": {",
    "\"command\": \"./scripts/lint.sh\"",
    "\"enabled\": false",
    "\"command\": \"./scripts/safety-check.sh\"",
    "\"command\": \"./scripts/reminder.sh\"",
    "\"command\": \"./scripts/init-env.sh\"",
];

/// A binary at a path that needs no quotes, whatever the sandbox's own path
/// is. No hook is ever run here, so the file need not be there.
const BIN: &str = "/home/me/.handoff/bin/handoff";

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

/// The hook of section 10, item 5, for a command line.
fn hook_of(command: &str) -> Value {
    let handler = json!({ "type": "command", "command": command, "timeout": 10 });
    json!({ "SessionStart": [handler], "PreInvocation": [handler] })
}

/// A sandbox with Antigravity's folder, these hooks, and an `agy` command
/// that must never be run.
fn sandbox_with(hooks: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, hooks);
    sandbox.command("agy", |_| fail(1, "the hook is added without agy\n"));
    sandbox
}

/// What Antigravity would read from the hooks file.
fn parsed(sandbox: &Sandbox) -> Value {
    serde_json::from_str(&sandbox.read(FILE).unwrap()).unwrap()
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_antigravity_hooks_a_file_with_other_hooks() {
    let sandbox = sandbox_with(HOOKS_FILE);
    let created = acceptance_17(&sandbox, &Hooks, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(HOOKS_FILE));
    assert_eq!(sandbox.read(BACKUP), None, "no backup is left");
    assert_eq!(sandbox.files().len(), 1);
    assert!(sandbox.all_runs().is_empty(), "no command is ever run");
}

/// Acceptance test 17 as a person lives it: `init`, `init` again and `init
/// --remove` are runs of their own.
#[test]
fn e2e_17_antigravity_hooks_in_later_runs() {
    let sandbox = sandbox_with(HOOKS_FILE);
    let created = acceptance_17_in_later_runs(&sandbox, &Hooks, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(HOOKS_FILE));
    assert!(sandbox.all_runs().is_empty(), "no command is ever run");
}

/// The same, starting from a hook of the person's own named `handoff`.
/// Item 5: "the rules of section 9 for an entry named `handoff` apply to
/// it": it is replaced after a backup holds it, and `init --remove` puts it
/// back in the place of what `init` wrote, byte for byte.
#[test]
fn e2e_17_antigravity_hooks_over_a_hook_of_the_persons_own_named_handoff() {
    let own = HOOKS_FILE.replace(
        "  \"reminder\": {",
        "  \"handoff\": {\n    \"Stop\": [\n      { \"type\": \"command\", \"command\": \
         \"./scripts/my-handoff.sh\" }\n    ]\n  },\n  \"reminder\": {",
    );
    assert_ne!(own, HOOKS_FILE);
    let sandbox = sandbox_with(&own);
    let seen = acceptance_17_over_the_persons_own(&sandbox, &Hooks, &KEPT);
    assert_eq!(seen.backups, [Path::new(BACKUP)]);
    assert_eq!(seen.registered[Path::new(BACKUP)], own.as_bytes());
    assert_eq!(
        seen.removed[Path::new(FILE)],
        own.as_bytes(),
        "the person's own hook is in the place of the one `init` wrote"
    );
    assert!(sandbox.all_runs().is_empty(), "no command is ever run");
}

/// Section 9: "a file that did not exist does not exist."
#[test]
fn e2e_17_antigravity_hooks_a_missing_file_is_created_and_does_not_exist_afterwards() {
    for config_is_there in [true, false] {
        for check in [acceptance_17, acceptance_17_in_later_runs] {
            let sandbox = Sandbox::new();
            sandbox.folder(".gemini");
            if config_is_there {
                sandbox.folder(".gemini/config");
            }
            let created = check(&sandbox, &Hooks, &[]);
            assert!(created.is_empty(), "{created:?}");
            assert!(sandbox.files().is_empty(), "no hooks file and no backup");
            assert_eq!(
                sandbox.path(".gemini/config").is_dir(),
                config_is_there,
                "the folder goes when `init` made it, and stays when it was there"
            );
            assert!(!sandbox.env().record().file().exists(), "no record is left");
        }
    }
}

// ----- What is written -----

/// Section 10, item 5: "The Antigravity entry has this shape, with a
/// `timeout` in seconds", a hook named `handoff` whose `SessionStart` and
/// `PreInvocation` handlers run `<path> notify --for antigravity`.
#[test]
fn the_hook_is_written_as_section_10_shows_it_with_the_path_of_the_binary() {
    let sandbox = Sandbox::new();
    sandbox.folder(".gemini");
    assert_eq!(
        antigravity_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    let command = format!("{BIN} notify --for antigravity");
    assert_eq!(parsed(&sandbox), json!({ "handoff": hook_of(&command) }));
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        format!(
            "{{\n  \"handoff\": {{\n    \"SessionStart\": [\n      {{\n        \"type\": \
             \"command\",\n        \"command\": \"{command}\",\n        \"timeout\": 10\n      \
             }}\n    ],\n    \"PreInvocation\": [\n      {{\n        \"type\": \"command\",\n        \
             \"command\": \"{command}\",\n        \"timeout\": 10\n      }}\n    ]\n  }}\n}}\n"
        )
    );
    assert_eq!(EVENTS, ["SessionStart", "PreInvocation"]);

    // Into the page's example: the hook goes after the others, and every
    // other byte stays.
    let sandbox = sandbox_with(HOOKS_FILE);
    assert_eq!(
        antigravity_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    let value = parsed(&sandbox);
    assert_eq!(value["handoff"], hook_of(&command));
    let names: Vec<&String> = value.as_object().unwrap().keys().collect();
    assert_eq!(names.len(), 5);
    let once = sandbox.read(FILE).unwrap();
    // Every byte up to the end of the last hook of the person's stays.
    let last_hook_ends = HOOKS_FILE.rfind("  }").unwrap() + "  }".len();
    assert!(once.starts_with(&HOOKS_FILE[..last_hook_ends]), "{once}");
    assert!(once.ends_with("\n}\n"), "{once}");
    for text in KEPT {
        assert_eq!(once.matches(text).count(), 1, "{text}");
    }
    assert_eq!(
        antigravity_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(FILE).unwrap(), once);
    assert_eq!(sandbox.env().record().tools().unwrap(), [NAME]);
}

/// Item 5: "a handoff folder that is not the default one in front of it, as
/// for Claude Code", in the form `sh` reads.
#[test]
fn a_handoff_folder_that_is_not_the_default_one_goes_in_front_of_the_command() {
    let sandbox = sandbox_with("{}\n");
    let elsewhere = launch_in("/srv/handoff");
    assert_eq!(
        antigravity_hooks::add(sandbox.env(), &elsewhere).unwrap(),
        Change::Added
    );
    let command = "HANDOFF_HOME=/srv/handoff /srv/handoff/bin/handoff notify --for antigravity";
    assert_eq!(parsed(&sandbox)["handoff"], hook_of(command));
    assert_eq!(
        antigravity_hooks::verify(sandbox.env(), &elsewhere),
        Verification::Registered(format!(
            "{} runs /srv/handoff/bin/handoff notify --for antigravity, with HANDOFF_HOME set \
             at SessionStart and PreInvocation",
            sandbox.path(FILE).display()
        ))
    );
    // Another folder is another hook: it is replaced, as `init` wrote it.
    let odd = launch_in("/srv/it's a $HOME");
    assert!(matches!(
        antigravity_hooks::verify(sandbox.env(), &odd),
        Verification::Different(_)
    ));
    assert_eq!(
        antigravity_hooks::add(sandbox.env(), &odd).unwrap(),
        Change::Replaced
    );
    assert_eq!(
        parsed(&sandbox)["handoff"],
        hook_of(
            "HANDOFF_HOME='/srv/it'\\''s a $HOME' '/srv/it'\\''s a $HOME/bin/handoff' notify \
             --for antigravity"
        )
    );
    assert_eq!(
        antigravity_hooks::remove(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some("{}\n"));
}

/// A hook that runs the command at both events is right, whatever else the
/// person set for it: it is not written again. One the person turned off
/// stays off, and `verify` says so.
#[test]
fn a_hook_that_runs_the_command_is_left_as_the_person_set_it() {
    let command = format!("{BIN} notify --for antigravity");
    let tuned = json!({ "handoff": {
        "enabled": false,
        "SessionStart": [ { "command": command, "timeout": 30 } ],
        "PreInvocation": [
            { "type": "command", "command": "./scripts/first.sh" },
            { "type": "command", "command": command },
        ],
    } });
    let text = serde_json::to_string_pretty(&tuned).unwrap();
    let sandbox = sandbox_with(&text);
    assert_eq!(
        antigravity_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(text.as_str()));
    assert_eq!(sandbox.read(BACKUP), None);
    assert_eq!(
        antigravity_hooks::verify(sandbox.env(), &launch()),
        Verification::Registered(format!(
            "{} runs {command} at SessionStart and PreInvocation, but the hook sets enabled to \
             false, which turns it off",
            sandbox.path(FILE).display()
        ))
    );

    // One event without the command is not right.
    let half = json!({ "handoff": { "SessionStart": [ { "command": command } ] } });
    let sandbox = sandbox_with(&serde_json::to_string_pretty(&half).unwrap());
    assert!(matches!(
        antigravity_hooks::verify(sandbox.env(), &launch()),
        Verification::Different(detail) if detail.contains("does not run handoff notify --for antigravity")
    ));
}

/// Where Antigravity has not made `~/.gemini` yet, nothing is made for it:
/// a tool's folder is the tool's to make, as for its server.
#[test]
fn without_the_folder_of_antigravity_nothing_is_made_and_the_person_gets_the_entry() {
    let sandbox = Sandbox::new();
    let Change::Manual(manual) = antigravity_hooks::add(sandbox.env(), &launch()).unwrap() else {
        panic!("nothing is made");
    };
    assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
    assert!(
        manual
            .reason
            .starts_with("Antigravity has not made its folder "),
        "{manual:?}"
    );
    let entry: Value = serde_json::from_str(&manual.entry).unwrap();
    assert_eq!(
        entry,
        json!({ "handoff": hook_of(&format!("{BIN} notify --for antigravity")) })
    );
    assert!(sandbox.files().is_empty());
    assert!(!sandbox.path(".gemini").exists());
}

/// A file with comments is read as JSONC, as Antigravity's `mcp_config.json`
/// is, and keeps them.
#[test]
fn a_file_with_comments_keeps_them() {
    let commented = "// Hooks for every workspace.\n{\n  /* mine */\n  \"reminder\": {\n    \
                     \"PreInvocation\": [ { \"command\": \"./scripts/reminder.sh\" } ],\n  },\n}\n";
    let sandbox = sandbox_with(commented);
    assert_eq!(
        antigravity_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    let text = sandbox.read(FILE).unwrap();
    assert!(
        text.starts_with("// Hooks for every workspace.\n{\n  /* mine */\n"),
        "{text}"
    );
    assert_eq!(
        antigravity_hooks::remove(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(commented));
}

// ----- `verify` and the record -----

#[test]
fn verify_says_what_is_there_and_changes_nothing() {
    let sandbox = Sandbox::new();
    let file = sandbox.path(FILE);
    assert_eq!(
        antigravity_hooks::verify(sandbox.env(), &launch()),
        Verification::NotRegistered(format!("{} is not there", file.display()))
    );
    sandbox.place(FILE, HOOKS_FILE);
    assert_eq!(
        antigravity_hooks::verify(sandbox.env(), &launch()),
        Verification::NotRegistered(format!("{} has no hook named handoff", file.display()))
    );
    sandbox.place(FILE, "{ \"handoff\": ");
    assert!(matches!(
        antigravity_hooks::verify(sandbox.env(), &launch()),
        Verification::Unknown(detail) if detail.contains("cannot be read")
    ));
    assert!(sandbox.all_runs().is_empty());
}

/// The hook is a part of its own in the record, beside Antigravity's
/// server: each is taken out by its own name, and neither forgets the
/// other.
#[test]
fn the_hook_is_recorded_under_a_name_of_its_own() {
    assert_eq!(NAME, "Antigravity hooks");
    let sandbox = sandbox_with(HOOKS_FILE);
    assert_eq!(
        Antigravity.register(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    assert_eq!(
        antigravity_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    let mut tools = sandbox.env().record().tools().unwrap();
    tools.sort();
    assert_eq!(tools, [Antigravity.name(), NAME]);

    // The server goes, and the hook stays.
    assert_eq!(
        Antigravity.unregister(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.env().record().tools().unwrap(), [NAME]);
    assert!(antigravity_hooks::verify(sandbox.env(), &launch()).is_registered());
    assert_eq!(
        antigravity_hooks::remove(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(HOOKS_FILE));
    assert_eq!(
        sandbox.read(SERVERS),
        None,
        "the server's file was created and is gone"
    );
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}
