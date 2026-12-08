//! The Codex hooks on sample files (section 10, Notices, item 4; section 9,
//! Agent tool adapters; section 12, acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.codex/hooks.json` in it. No real Codex is run and no
//! real file of Codex is read. The hooks are added by editing the file, so
//! there is no command to stand in for: a `codex` that is on the sandbox's
//! `PATH` is there only to show that it is never run.
//!
//! The samples are written as Codex's documentation of 2 December 2026
//! shapes the file (<https://learn.chatgpt.com/docs/hooks>): the hooks under
//! `hooks`, then the event, then a matcher group, then its handlers, and an
//! optional `description`.
//!
//! On Windows `init` writes no hook for Codex (see the module
//! `adapters::codex_hooks`), and what it says there is tested in that
//! module, which this machine can run without being Windows.

#![cfg(not(windows))]

#[path = "support/adapters.rs"]
mod support;

use std::path::Path;

use handoff_cli::adapters::codex::Codex;
use handoff_cli::adapters::codex_hooks::{self, CODEX, NAME};
use handoff_cli::adapters::{
    Adapter, AdapterError, Change, Detection, Env, Launch, Verification, claude_hooks,
};
use serde_json::{Value, json};
use support::{
    Sandbox, acceptance_17, acceptance_17_in_later_runs,
    acceptance_17_over_what_is_left_in_the_backup, fail,
};

/// Codex's hooks file, inside the home directory.
const FILE: &str = ".codex/hooks.json";

/// The backup that is made beside it.
const BACKUP: &str = ".codex/hooks.json.handoff-backup";

/// Codex's configuration, beside the hooks.
const CONFIG: &str = ".codex/config.toml";

/// The hooks as an adapter, so that the check of acceptance test 17 runs on
/// them as it runs on a tool.
struct Hooks;

impl Adapter for Hooks {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        Codex.detect(env)
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        codex_hooks::add(env, launch)
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        codex_hooks::remove(env)
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        codex_hooks::verify(env, launch)
    }
}

/// Hooks as a person keeps them: a description, a hook of their own at one
/// of the two events, with a matcher, and a hook at another event. Laid out
/// as the documentation's example is.
const HOOKS_FILE: &str = r#"{
  "description": "Hooks of my own.",
  "hooks": {
    "SessionStart": [
      {
        "matcher": "startup|resume",
        "hooks": [
          {
            "type": "command",
            "command": "python3 ~/.codex/hooks/session_start.py",
            "statusMessage": "Loading session notes"
          }
        ]
      }
    ],
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "/usr/bin/python3 \"$(git rev-parse --show-toplevel)/.codex/hooks/pre_tool_use_policy.py\"",
            "statusMessage": "Checking Bash command"
          }
        ]
      }
    ]
  }
}
"#;

/// The texts of [`HOOKS_FILE`] that must be there as often after any
/// change.
const KEPT: [&str; 6] = [
    "\"description\": \"Hooks of my own.\"",
    "\"matcher\": \"startup|resume\"",
    "\"command\": \"python3 ~/.codex/hooks/session_start.py\"",
    "\"statusMessage\": \"Loading session notes\"",
    "\"matcher\": \"Bash\"",
    "\"statusMessage\": \"Checking Bash command\"",
];

/// A file that held nothing, with the two hooks for `BIN`: the entry of
/// section 10, item 4, laid out as `init` writes a file it creates.
const ONLY_HOOKS: &str = r#"{
  "hooks": {
    "SessionStart": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "BIN notify --for codex",
            "timeout": 10
          }
        ]
      }
    ],
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "BIN notify --for codex",
            "timeout": 10
          }
        ]
      }
    ]
  }
}
"#;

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

/// A sandbox with Codex's folder, these hooks, and a `codex` command that
/// must never be run.
fn sandbox_with(hooks: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, hooks);
    sandbox.command("codex", |_| fail(1, "the hooks are added without codex\n"));
    sandbox
}

/// What Codex would read from the hooks file.
fn parsed(sandbox: &Sandbox) -> Value {
    serde_json::from_str(&sandbox.read(FILE).unwrap()).unwrap()
}

/// The matcher group that is written for a command line.
fn group_of(command: &str) -> Value {
    json!({ "hooks": [ { "type": "command", "command": command, "timeout": 10 } ] })
}

/// Nothing is in the record, and nothing was put beside the hooks.
fn nothing_was_done(sandbox: &Sandbox) {
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    assert_eq!(sandbox.read(BACKUP), None, "no change, so no backup");
    assert!(sandbox.all_runs().is_empty(), "no command is ever run");
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_codex_hooks_a_file_with_other_hooks() {
    let sandbox = sandbox_with(HOOKS_FILE);
    let created = acceptance_17(&sandbox, &Hooks, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(HOOKS_FILE));
    // Section 9: "`init --remove` deletes the backup when the file is again
    // what the backup holds".
    assert_eq!(sandbox.read(BACKUP), None);
    assert_eq!(sandbox.files().len(), 1, "the hooks, and no backup");
    assert!(sandbox.all_runs().is_empty(), "no command is ever run");
}

/// Acceptance test 17 as a person lives it: `init`, `init` again and `init
/// --remove` are runs of their own.
#[test]
fn e2e_17_codex_hooks_in_later_runs() {
    let sandbox = sandbox_with(HOOKS_FILE);
    let created = acceptance_17_in_later_runs(&sandbox, &Hooks, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(HOOKS_FILE));
    assert!(sandbox.all_runs().is_empty(), "no command is ever run");
}

/// The same, starting from hooks of the person's own that run another
/// handoff's `notify --for codex`. They are replaced, and the backup holds
/// them. A hook has no name, so `init --remove` does not put them back, as
/// for Claude Code's hooks.
#[test]
fn e2e_17_codex_hooks_over_hooks_of_the_persons_own_that_run_another_handoff() {
    let own = with_hooks_for(HOOKS_FILE, "/opt/mine/bin/handoff notify --for codex");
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
        "neither `init`'s hooks nor the person's are in the file"
    );
    assert!(sandbox.all_runs().is_empty(), "no command is ever run");
}

/// Section 9: "a file that did not exist does not exist."
#[test]
fn e2e_17_codex_hooks_a_missing_file_is_created_and_does_not_exist_afterwards() {
    for folder_is_there in [true, false] {
        for check in [acceptance_17, acceptance_17_in_later_runs] {
            let sandbox = Sandbox::new();
            if folder_is_there {
                sandbox.folder(".codex");
            }
            let created = check(&sandbox, &Hooks, &[]);
            assert!(created.is_empty(), "{created:?}");
            assert!(sandbox.files().is_empty(), "no hooks file and no backup");
            assert_eq!(
                sandbox.path(".codex").is_dir(),
                folder_is_there,
                "the folder goes when `init` made it, and stays when it was there"
            );
            assert!(!sandbox.env().record().file().exists(), "no record is left");
        }
    }
}

/// `text` with one group at each of the two events that runs `command`.
fn with_hooks_for(text: &str, command: &str) -> String {
    let mut value: Value = serde_json::from_str(text).unwrap();
    for event in claude_hooks::EVENTS {
        let groups = value["hooks"][event]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut groups = groups;
        groups.push(group_of(command));
        value["hooks"][event] = Value::Array(groups);
    }
    serde_json::to_string_pretty(&value).unwrap() + "\n"
}

// ----- What is written -----

/// Section 10, item 4: "The Codex entry has this shape, with a `timeout` in
/// seconds", one group without a matcher at `SessionStart` and at
/// `UserPromptSubmit`, whose handler runs `<path> notify --for codex`.
#[test]
fn the_hooks_are_written_as_section_10_shows_them_with_the_path_of_the_binary() {
    // Into a file that is not there yet.
    let sandbox = Sandbox::new();
    assert_eq!(
        codex_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    assert_eq!(sandbox.read(FILE).unwrap(), ONLY_HOOKS.replace("BIN", BIN));
    assert_eq!(
        parsed(&sandbox),
        json!({
            "hooks": {
                "SessionStart": [ { "hooks": [ { "type": "command", "command": format!("{BIN} notify --for codex"), "timeout": 10 } ] } ],
                "UserPromptSubmit": [ { "hooks": [ { "type": "command", "command": format!("{BIN} notify --for codex"), "timeout": 10 } ] } ],
            }
        })
    );

    // Into a file that holds other hooks: they stay, and the person's own
    // hook at `SessionStart` keeps its place before `init`'s.
    let sandbox = sandbox_with(HOOKS_FILE);
    assert_eq!(
        codex_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    let value = parsed(&sandbox);
    assert_eq!(value["description"], "Hooks of my own.");
    assert_eq!(value["hooks"]["SessionStart"].as_array().unwrap().len(), 2);
    assert_eq!(
        value["hooks"]["SessionStart"][1],
        group_of(&format!("{BIN} notify --for codex"))
    );
    assert_eq!(
        value["hooks"]["UserPromptSubmit"],
        json!([group_of(&format!("{BIN} notify --for codex"))])
    );
    assert_eq!(value["hooks"]["PreToolUse"][0]["matcher"], "Bash");
    let once = sandbox.read(FILE).unwrap();
    for text in KEPT {
        assert_eq!(once.matches(text).count(), 1, "{text}");
    }
    // The same again changes nothing.
    assert_eq!(
        codex_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(FILE).unwrap(), once);
    assert_eq!(sandbox.env().record().tools().unwrap(), [NAME]);
    assert!(sandbox.all_runs().is_empty());
}

/// The installed binary of the handoff folder is what the hooks run, and
/// they hold nothing else than section 10 shows.
#[test]
fn the_installed_binary_of_the_sandbox_is_what_the_hook_runs() {
    let sandbox = sandbox_with("{}\n");
    let launch = sandbox.launch();
    assert!(Path::new(&launch.command).is_absolute());
    codex_hooks::add(sandbox.env(), &launch).unwrap();
    for event in claude_hooks::EVENTS {
        let groups = parsed(&sandbox)["hooks"][event].clone();
        assert_eq!(groups.as_array().unwrap().len(), 1);
        let handlers = groups[0]["hooks"].as_array().unwrap().clone();
        assert_eq!(handlers.len(), 1);
        assert_eq!(handlers[0]["type"], "command");
        assert_eq!(handlers[0]["timeout"], 10);
        // The path may need quotes, when the sandbox is in a folder with a
        // space in its name. A shell reads the line as four words either
        // way.
        let command = handlers[0]["command"].as_str().unwrap();
        assert!(
            command == format!("{} notify --for codex", launch.command)
                || command == format!("'{}' notify --for codex", launch.command),
            "{command}"
        );
        assert_eq!(handlers[0].as_object().unwrap().len(), 3, "nothing else");
    }
    assert!(codex_hooks::verify(sandbox.env(), &launch).is_registered());
}

/// Section 10, item 4: "Codex runs `command` through a shell, so a handoff
/// folder that is not the default one stands in front of it, as for
/// Claude Code."
#[test]
fn a_handoff_folder_that_is_not_the_default_one_goes_in_front_of_the_command() {
    let sandbox = sandbox_with("{}\n");
    let elsewhere = launch_in("/srv/handoff");
    assert_eq!(
        codex_hooks::add(sandbox.env(), &elsewhere).unwrap(),
        Change::Added
    );
    let expected =
        group_of("HANDOFF_HOME=/srv/handoff /srv/handoff/bin/handoff notify --for codex");
    for event in claude_hooks::EVENTS {
        assert_eq!(parsed(&sandbox)["hooks"][event], json!([expected]));
    }
    let verified = codex_hooks::verify(sandbox.env(), &elsewhere);
    assert_eq!(
        verified,
        Verification::Registered(format!(
            "{} runs /srv/handoff/bin/handoff notify --for codex, with HANDOFF_HOME set at \
             SessionStart and UserPromptSubmit",
            sandbox.path(FILE).display()
        ))
    );
    assert_eq!(
        codex_hooks::add(sandbox.env(), &elsewhere).unwrap(),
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
            codex_hooks::verify(sandbox.env(), &other),
            Verification::Different(_)
        ));
    }

    // A folder and a path with a space, a quote and a dollar sign in them.
    let odd = launch_in("/srv/it's a $HOME");
    assert_eq!(
        codex_hooks::add(sandbox.env(), &odd).unwrap(),
        Change::Replaced
    );
    let expected = group_of(
        "HANDOFF_HOME='/srv/it'\\''s a $HOME' '/srv/it'\\''s a $HOME/bin/handoff' notify --for \
         codex",
    );
    for event in claude_hooks::EVENTS {
        assert_eq!(parsed(&sandbox)["hooks"][event], json!([expected]));
    }
    assert!(codex_hooks::verify(sandbox.env(), &odd).is_registered());
    assert_eq!(codex_hooks::remove(sandbox.env()).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(FILE).as_deref(), Some("{}\n"));
}

/// A hook in Codex's file that runs `handoff notify` without `--for codex`
/// is not one of these: it is left as it is, and these are added beside
/// it. And Codex's hooks in Claude Code's settings are not Claude Code's.
#[test]
fn only_a_hook_that_runs_notify_for_codex_is_one_of_these() {
    let claude_style = with_hooks_for("{\"hooks\": {}}", &format!("{BIN} notify"));
    let sandbox = sandbox_with(&claude_style);
    assert!(matches!(
        codex_hooks::verify(sandbox.env(), &launch()),
        Verification::NotRegistered(_)
    ));
    assert_eq!(
        codex_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    for event in claude_hooks::EVENTS {
        assert_eq!(
            parsed(&sandbox)["hooks"][event],
            json!([
                group_of(&format!("{BIN} notify")),
                group_of(&format!("{BIN} notify --for codex"))
            ])
        );
    }
    assert_eq!(codex_hooks::remove(sandbox.env()).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(FILE).unwrap(), claude_style);

    // Claude Code's settings that hold Codex's hooks hold none of Claude
    // Code's.
    let sandbox = Sandbox::new();
    sandbox.place(
        ".claude/settings.json",
        with_hooks_for("{\"hooks\": {}}", &format!("{BIN} notify --for codex")),
    );
    assert!(matches!(
        claude_hooks::verify(sandbox.env(), &launch()),
        Verification::NotRegistered(_)
    ));
}

// ----- `config.toml` -----

/// Section 10, item 4: "Codex warns when one folder declares hooks both in
/// `hooks.json` and in `config.toml`, so when `config.toml` there declares
/// hooks, `init` writes no `hooks.json` and prints the entry to paste."
#[test]
fn when_config_toml_declares_hooks_no_hooks_json_is_written_and_the_person_gets_the_entry() {
    for config in [
        // The documentation's own form.
        "[[hooks.SessionStart]]\nmatcher = \"^compact$\"\n\n[[hooks.SessionStart.hooks]]\ntype = \
         \"command\"\ncommand = \"/usr/bin/python3 session_start.py\"\n",
        "model = \"gpt-5.5\"\n\n[hooks]\n",
        "hooks = { }\n",
        "hooks.UserPromptSubmit = []\n",
        "[mcp_servers.handoff]\ncommand = \"/x\"\n\n[hooks.PreToolUse]\n",
    ] {
        for hooks_file in [None, Some(HOOKS_FILE)] {
            let sandbox = Sandbox::new();
            sandbox.place(CONFIG, config);
            if let Some(text) = hooks_file {
                sandbox.place(FILE, text);
            }
            let before = sandbox.files();
            let change = codex_hooks::add(sandbox.env(), &launch()).unwrap();
            let Change::Manual(manual) = change else {
                panic!("{config:?}: {change:?}");
            };
            assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
            assert_eq!(
                manual.reason,
                format!(
                    "{} declares hooks, and Codex warns when one folder declares hooks both \
                     there and in hooks.json; add these to the hooks of that folder in one of \
                     the two files",
                    sandbox.path(CONFIG).display()
                )
            );
            // The entry is the two hooks of section 10, item 4.
            let entry: Value = serde_json::from_str(&manual.entry).unwrap();
            assert_eq!(
                entry,
                serde_json::from_str::<Value>(&ONLY_HOOKS.replace("BIN", BIN)).unwrap()
            );
            assert_eq!(sandbox.files(), before, "{config:?}: nothing was written");
            nothing_was_done(&sandbox);
        }
    }
}

/// A `config.toml` that declares no hooks keeps nothing back: the one the
/// Codex adapter writes the server into, among others.
#[test]
fn a_config_toml_without_hooks_keeps_nothing_back() {
    for config in [
        "",
        "model = \"gpt-5.5\"\n",
        "[mcp_servers.handoff]\ncommand = \"/home/me/.handoff/bin/handoff\"\nargs = [\"mcp\"]\n",
        // Hooks turned off, or a hook of a profile, are no hooks of this
        // folder's root.
        "[features]\nhooks = false\n",
        "[profiles.work.hooks]\n",
        "# [hooks]\n",
    ] {
        let sandbox = sandbox_with(HOOKS_FILE);
        sandbox.place(CONFIG, config);
        assert_eq!(
            codex_hooks::add(sandbox.env(), &launch()).unwrap(),
            Change::Added,
            "{config:?}"
        );
        assert_eq!(sandbox.read(CONFIG).as_deref(), Some(config), "untouched");
    }
}

/// Whether a `config.toml` that cannot be read declares hooks cannot be
/// told: nothing is written, and the person gets the entry.
#[test]
fn a_config_toml_that_cannot_be_read_keeps_the_hooks_back() {
    for config in [&b"[hooks\n"[..], b"model = \n", b"\xff\xfe"] {
        let sandbox = sandbox_with(HOOKS_FILE);
        sandbox.place(CONFIG, config);
        let before = sandbox.files();
        let change = codex_hooks::add(sandbox.env(), &launch()).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{change:?}");
        };
        assert!(
            manual.reason.contains("cannot be read as TOML"),
            "{manual:?}"
        );
        assert_eq!(sandbox.files(), before);
        nothing_was_done(&sandbox);
    }
}

// ----- `CODEX_HOME` -----

/// Section 10, item 4: the hooks go "to `hooks.json` in Codex's folder,
/// which is `~/.codex` unless `CODEX_HOME` names another".
#[test]
fn with_codex_home_the_hooks_are_in_that_folder() {
    let sandbox = Sandbox::new();
    let folder = sandbox.folder("elsewhere/codex");
    sandbox.set_var("CODEX_HOME", folder.as_os_str());
    assert_eq!(
        codex_hooks::hooks_file(sandbox.env()),
        Some(folder.join("hooks.json"))
    );
    assert_eq!(
        codex_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    assert!(folder.join("hooks.json").is_file());
    assert!(!sandbox.path(".codex").exists());

    // And `config.toml` in that folder is the one that counts.
    sandbox.place(".codex/config.toml", "[hooks]\n");
    assert_eq!(
        codex_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(codex_hooks::remove(sandbox.env()).unwrap(), Change::Removed);
    assert!(!folder.join("hooks.json").exists());
}

/// Section 9: "A folder variable that is not an absolute path (...
/// `CODEX_HOME` ...) is not followed: `init` prints the entry instead."
#[test]
fn a_codex_home_that_is_not_an_absolute_path_is_left_to_the_person() {
    let sandbox = sandbox_with(HOOKS_FILE);
    sandbox.set_var("CODEX_HOME", "relative/codex");
    let before = sandbox.files();
    assert_eq!(codex_hooks::hooks_file(sandbox.env()), None);

    let Change::Manual(manual) = codex_hooks::add(sandbox.env(), &launch()).unwrap() else {
        panic!("the folder cannot be told");
    };
    assert_eq!(manual.place, "hooks.json in Codex's folder");
    assert!(manual.reason.contains("CODEX_HOME"), "{manual:?}");
    let entry: Value = serde_json::from_str(&manual.entry).unwrap();
    assert_eq!(entry["hooks"].as_object().unwrap().len(), 2);

    let Change::Manual(manual) = codex_hooks::remove(sandbox.env()).unwrap() else {
        panic!("nothing is taken out where the folder cannot be told");
    };
    assert!(manual.reason.contains("CODEX_HOME"), "{manual:?}");
    assert!(matches!(
        codex_hooks::verify(sandbox.env(), &launch()),
        Verification::Unknown(detail) if detail.contains("CODEX_HOME")
    ));
    assert_eq!(sandbox.files(), before);
    nothing_was_done(&sandbox);
}

/// Section 9: "`init --remove` takes each part from the file the record
/// names, also when a folder variable names another folder now."
#[test]
fn init_remove_with_another_codex_home_takes_the_hooks_from_where_init_added_them() {
    let sandbox = sandbox_with(HOOKS_FILE);
    assert_eq!(
        codex_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    let other = sandbox.folder("other/codex");
    std::fs::write(other.join("hooks.json"), HOOKS_FILE).unwrap();
    sandbox.set_var("CODEX_HOME", other.as_os_str());

    assert_eq!(codex_hooks::remove(sandbox.env()).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(FILE).as_deref(), Some(HOOKS_FILE));
    assert_eq!(
        std::fs::read_to_string(other.join("hooks.json")).unwrap(),
        HOOKS_FILE,
        "the other folder's hooks were not touched"
    );
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

// ----- `verify` and the record -----

/// What `handoff doctor` says of the hooks comes from `verify`, which reads
/// the file and changes nothing.
#[test]
fn verify_says_what_is_there_and_changes_nothing() {
    let sandbox = Sandbox::new();
    let file = sandbox.path(FILE);
    assert_eq!(
        codex_hooks::verify(sandbox.env(), &launch()),
        Verification::NotRegistered(format!("{} is not there", file.display()))
    );
    sandbox.place(FILE, HOOKS_FILE);
    assert_eq!(
        codex_hooks::verify(sandbox.env(), &launch()),
        Verification::NotRegistered(format!(
            "{} has no hook that runs handoff notify --for codex",
            file.display()
        ))
    );

    codex_hooks::add(sandbox.env(), &launch()).unwrap();
    let files = sandbox.files();
    assert_eq!(
        codex_hooks::verify(sandbox.env(), &launch()),
        Verification::Registered(format!(
            "{} runs {BIN} notify --for codex at SessionStart and UserPromptSubmit",
            file.display()
        ))
    );

    // One of the two is gone.
    let mut value = parsed(&sandbox);
    value["hooks"]
        .as_object_mut()
        .unwrap()
        .remove("UserPromptSubmit");
    sandbox.place(FILE, serde_json::to_string_pretty(&value).unwrap());
    assert_eq!(
        codex_hooks::verify(sandbox.env(), &launch()),
        Verification::Different(format!(
            "{}: at UserPromptSubmit it has no hook that runs handoff notify --for codex",
            file.display()
        ))
    );

    // A file that cannot be read.
    sandbox.place(FILE, "{ \"hooks\": ");
    assert!(matches!(
        codex_hooks::verify(sandbox.env(), &launch()),
        Verification::Unknown(detail) if detail.contains("cannot be read")
    ));
    assert_eq!(sandbox.files().len(), files.len());
    assert!(sandbox.all_runs().is_empty());
}

/// The hooks are a part of their own in the record, beside Codex's server:
/// each is taken out by its own name, and neither forgets the other.
#[test]
fn the_hooks_are_recorded_under_a_name_of_their_own() {
    assert_eq!(NAME, "Codex hooks");
    assert_eq!(CODEX.name, NAME);
    assert_eq!(CODEX.arguments, ["notify", "--for", "codex"]);
    let sandbox = sandbox_with(HOOKS_FILE);
    sandbox.place(CONFIG, "model = \"gpt-5.5\"\n");
    assert_eq!(
        Codex.register(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    assert_eq!(
        codex_hooks::add(sandbox.env(), &launch()).unwrap(),
        Change::Added
    );
    let mut tools = sandbox.env().record().tools().unwrap();
    tools.sort();
    assert_eq!(tools, [Codex.name(), NAME]);

    // The server goes, and the hooks stay.
    assert_eq!(Codex.unregister(sandbox.env()).unwrap(), Change::Removed);
    assert_eq!(sandbox.env().record().tools().unwrap(), [NAME]);
    assert!(codex_hooks::verify(sandbox.env(), &launch()).is_registered());
    assert_eq!(codex_hooks::remove(sandbox.env()).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(FILE).as_deref(), Some(HOOKS_FILE));
    assert_eq!(
        sandbox.read(CONFIG).as_deref(),
        Some("model = \"gpt-5.5\"\n")
    );
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}
