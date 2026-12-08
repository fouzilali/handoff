//! The Kimi Code hook on sample `config.toml` files (section 10, Notices,
//! item 9; section 12, acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.kimi-code/config.toml` in it. No real Kimi Code is run
//! and no real configuration is read. The hook is added by editing the
//! file, so there is no command to stand in for: a `kimi` on the sandbox's
//! `PATH` is there only to show that it is never run.
//!
//! The samples are written as Kimi Code's documentation of 2 December 2026
//! shapes its configuration
//! (<https://moonshotai.github.io/kimi-code/en/customization/hooks.html>,
//! <https://moonshotai.github.io/kimi-code/en/configuration/config-files.html>):
//! one table of `[[hooks]]` for each hook, with `event`, `matcher`,
//! `command` and `timeout`.
//!
//! The tests that compare the command with section 10's shape are for macOS
//! and Linux. What is given on Windows is tested in the module itself.

#![cfg(unix)]

#[path = "support/adapters.rs"]
mod support;
#[path = "support/toml_tool.rs"]
mod toml_tool;

use std::path::Path;

use handoff_cli::adapters::kimi_code::KimiCode;
use handoff_cli::adapters::kimi_hooks::{self, EVENT, NAME};
use handoff_cli::adapters::{Adapter, AdapterError, Change, Detection, Env, Launch, Verification};
use serde_json::{Value, json};
use support::{
    Sandbox, acceptance_17, acceptance_17_in_later_runs,
    acceptance_17_over_what_is_left_in_the_backup, fail,
};

/// Kimi Code's configuration, inside the home directory.
const FILE: &str = ".kimi-code/config.toml";

/// The backup that is made beside it.
const BACKUP: &str = ".kimi-code/config.toml.handoff-backup";

/// The hook as an adapter, so that the check of acceptance test 17 runs on
/// it as it runs on a tool.
struct Hook;

impl Adapter for Hook {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        KimiCode.detect(env)
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        kimi_hooks::add(env, launch)
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        kimi_hooks::remove(env)
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        kimi_hooks::verify(env, launch)
    }
}

/// A configuration as a person keeps it: settings before and after, the
/// documentation's hook at another event, and a hook of the person's own
/// at `UserPromptSubmit`.
const CONFIG: &str = r#"default_model = "kimi-code/k3"
default_permission_mode = "manual"  # ask first

[[permission.rules]]
decision = "allow"
pattern = "Read"

# Block dangerous commands.
[[hooks]]
event = "PreToolUse"
matcher = "Bash"
command = "node ~/.kimi-code/hooks/check-bash.mjs"
timeout = 5

[[hooks]]
event = "UserPromptSubmit"
command = "echo \"branch: $(git branch --show-current)\""

[thinking]
enabled = true
effort = "high" # the last table
"#;

/// What must be in the file as often after every change as before.
const KEPT: [&str; 7] = [
    "default_model = \"kimi-code/k3\"",
    "# ask first",
    "pattern = \"Read\"",
    "# Block dangerous commands.",
    "command = \"node ~/.kimi-code/hooks/check-bash.mjs\"",
    "git branch --show-current",
    "# the last table",
];

/// A sandbox with `config` as Kimi Code's configuration, and a stand-in for
/// `kimi` that fails the test if it is ever run.
fn sandbox_with(config: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, config);
    sandbox.command("kimi", |_| fail(1, "kimi must not be run"));
    sandbox
}

/// No command was run.
fn nothing_was_run(sandbox: &Sandbox) {
    assert!(sandbox.all_runs().is_empty(), "{:?}", sandbox.all_runs());
}

/// The tables of `[[hooks]]`, as Kimi Code reads them.
fn hooks_of(sandbox: &Sandbox, file: &str) -> Vec<Value> {
    match toml_tool::read(&sandbox.read(file).unwrap()).get("hooks") {
        Some(Value::Array(tables)) => tables.clone(),
        None => Vec::new(),
        Some(other) => panic!("not an array of tables: {other}"),
    }
}

/// The hook `init` writes for this command, as Kimi Code reads it.
fn hook_of(command: &str) -> Value {
    json!({ "event": EVENT, "command": command })
}

/// The command the hook of the sandbox's own launch runs.
fn command_of(sandbox: &Sandbox) -> String {
    format!(
        "{} notify --for kimi",
        sandbox.path(".handoff/bin/handoff").display()
    )
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_kimi_hook_a_configuration_with_other_hooks_and_settings() {
    let sandbox = sandbox_with(CONFIG);
    let created = acceptance_17(&sandbox, &Hook, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(CONFIG));
    assert_eq!(sandbox.read(BACKUP), None, "no backup is left");
    nothing_was_run(&sandbox);
}

#[test]
fn e2e_17_kimi_hook_in_later_runs() {
    let sandbox = sandbox_with(CONFIG);
    let created = acceptance_17_in_later_runs(&sandbox, &Hook, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(CONFIG));
    nothing_was_run(&sandbox);
}

/// A hook of the person's own that runs another handoff is replaced, the
/// backup holds it, and it is not put back: it is no entry named `handoff`
/// (section 9), as for the Claude Code hooks.
#[test]
fn e2e_17_kimi_hook_over_a_hook_of_the_persons_own_that_runs_another_handoff() {
    let own = CONFIG.replace(
        "\n[thinking]",
        "\n[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"/opt/old/handoff notify --for \
         kimi\"\ntimeout = 3\n\n[thinking]",
    );
    let sandbox = sandbox_with(&own);
    let seen = acceptance_17_over_what_is_left_in_the_backup(&sandbox, &Hook, &KEPT);
    assert_eq!(seen.backups, [Path::new(BACKUP)]);
    assert_eq!(seen.registered[Path::new(BACKUP)], own.as_bytes());
    assert!(
        !String::from_utf8_lossy(&seen.removed[Path::new(FILE)]).contains("/opt/old/handoff"),
        "replaced, and not put back"
    );
    assert_eq!(
        seen.removed[Path::new(BACKUP)],
        own.as_bytes(),
        "the backup still holds it"
    );
    nothing_was_run(&sandbox);
}

#[test]
fn e2e_17_kimi_hook_a_configuration_in_every_layout() {
    for config in [
        "",
        "\n",
        "default_model = \"kimi-code/k3\"",
        "default_model = \"kimi-code/k3\"\r\n\r\n[thinking]\r\nenabled = true\r\n",
        "[[hooks]]\nevent = \"Stop\"\ncommand = \"say done\"",
    ] {
        let sandbox = sandbox_with(config);
        let created = acceptance_17(&sandbox, &Hook, &[]);
        assert!(created.is_empty(), "{config:?}: {created:?}");
        assert_eq!(sandbox.read(FILE).as_deref(), Some(config), "{config:?}");
    }
}

#[test]
fn e2e_17_kimi_hook_a_missing_configuration_is_created_and_does_not_exist_afterwards() {
    let sandbox = Sandbox::new();
    sandbox.command("kimi", |_| fail(1, "kimi must not be run"));
    let created = acceptance_17(&sandbox, &Hook, &[]);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE), None);
    assert!(sandbox.folders().is_empty(), "{:?}", sandbox.folders());
    nothing_was_run(&sandbox);
}

// ----- What is written -----

#[test]
fn the_hook_is_written_as_section_10_shows_it_at_the_end_of_the_file() {
    let sandbox = sandbox_with(CONFIG);
    let launch = sandbox.launch();
    assert_eq!(
        kimi_hooks::add(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let command = command_of(&sandbox);
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        format!(
            "{CONFIG}\n[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = {}\n",
            serde_json::Value::String(command.clone())
        ),
        "a table of its own after the last byte, with two keys and nothing else"
    );
    let hooks = hooks_of(&sandbox, FILE);
    assert_eq!(hooks.len(), 3, "the two of the person's and this one");
    assert_eq!(hooks[2], hook_of(&command));
    // The table above stays whole: a header below it ends it.
    assert_eq!(
        toml_tool::read(&sandbox.read(FILE).unwrap())["thinking"],
        json!({ "enabled": true, "effort": "high" })
    );
    assert_eq!(
        kimi_hooks::verify(sandbox.env(), &launch),
        Verification::Registered(format!(
            "{} runs {command} at UserPromptSubmit",
            sandbox.path(FILE).display()
        ))
    );
    assert_eq!(sandbox.env().record().tools().unwrap(), [NAME]);
}

#[test]
fn a_handoff_folder_that_is_not_the_default_one_goes_in_front_of_the_command() {
    let sandbox = sandbox_with(CONFIG);
    let launch = sandbox.launch_elsewhere();
    assert_eq!(
        kimi_hooks::add(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let folder = &launch.env[0].1;
    assert_eq!(
        hooks_of(&sandbox, FILE)[2],
        hook_of(&format!(
            "HANDOFF_HOME={folder} {} notify --for kimi",
            launch.command
        ))
    );
    assert!(kimi_hooks::verify(sandbox.env(), &launch).is_registered());
    // The hook of the default folder is another hook.
    assert!(matches!(
        kimi_hooks::verify(sandbox.env(), &sandbox.launch()),
        Verification::Different(_)
    ));
}

#[test]
fn a_path_a_shell_would_split_is_written_in_quotes() {
    let sandbox = sandbox_with(CONFIG);
    let launch = Launch {
        command: "/Users/John Smith/.handoff/bin/handoff".to_owned(),
        args: vec!["mcp".to_owned()],
        env: Vec::new(),
    };
    kimi_hooks::add(sandbox.env(), &launch).unwrap();
    assert_eq!(
        hooks_of(&sandbox, FILE)[2],
        hook_of("'/Users/John Smith/.handoff/bin/handoff' notify --for kimi")
    );
    assert!(kimi_hooks::verify(sandbox.env(), &launch).is_registered());
}

#[test]
fn without_the_installed_binary_no_hook_is_written() {
    let sandbox = sandbox_with(CONFIG);
    let launch = Launch {
        command: "npx".to_owned(),
        args: vec![
            "-y".to_owned(),
            "@handoffmd/cli".to_owned(),
            "mcp".to_owned(),
        ],
        env: Vec::new(),
    };
    let Change::Manual(manual) = kimi_hooks::add(sandbox.env(), &launch).unwrap() else {
        panic!("a hook needs a path");
    };
    assert!(manual.reason.contains("fixed path"), "{}", manual.reason);
    assert_eq!(
        manual.entry,
        "[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"handoff notify --for kimi\"\n"
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(CONFIG), "untouched");
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

// ----- Which hooks are this one -----

#[test]
fn a_hook_that_runs_the_binary_already_is_left_alone_whatever_else_it_holds() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let command = command_of(&sandbox);
    for table in [
        format!("[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"{command}\"\n"),
        format!(
            "[[hooks]]\nmatcher = \".*\"\ncommand = \"'{}' notify --for kimi\"\ntimeout = \
             2\nevent = \"UserPromptSubmit\"\n",
            sandbox.path(".handoff/bin/handoff").display()
        ),
    ] {
        let text = format!("{CONFIG}\n{table}");
        sandbox.place(FILE, &text);
        assert_eq!(
            kimi_hooks::add(sandbox.env(), &launch).unwrap(),
            Change::AlreadyRight,
            "{table}"
        );
        assert_eq!(sandbox.read(FILE), Some(text), "byte for byte");
        assert!(kimi_hooks::verify(sandbox.env(), &launch).is_registered());
    }
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

#[test]
fn hooks_that_only_look_alike_are_the_persons_and_stay() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let alike = format!(
        "{CONFIG}\n[[hooks]]\nevent = \"SessionStart\"\ncommand = \"{0}\"\n\n[[hooks]]\nevent = \
         \"UserPromptSubmit\"\ncommand = \"{1} notify\"\n\n[[hooks]]\nevent = \
         \"UserPromptSubmit\"\ncommand = \"{1} notify --for codex\"\n\n[[hooks]]\nevent = \
         \"UserPromptSubmit\"\ncommand = \"{0} | tee /tmp/log\"\n",
        command_of(&sandbox),
        sandbox.path(".handoff/bin/handoff").display()
    );
    sandbox.place(FILE, &alike);
    assert!(matches!(
        kimi_hooks::verify(sandbox.env(), &launch),
        Verification::NotRegistered(_)
    ));
    assert_eq!(
        kimi_hooks::add(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert!(sandbox.read(FILE).unwrap().starts_with(&alike));
    assert_eq!(
        kimi_hooks::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE), Some(alike), "every look-alike stays");
}

#[test]
fn the_hook_of_an_earlier_run_for_another_binary_goes_and_the_new_one_comes() {
    let sandbox = sandbox_with(CONFIG);
    let old = Launch {
        command: "/opt/old/.handoff/bin/handoff".to_owned(),
        args: vec!["mcp".to_owned()],
        env: Vec::new(),
    };
    assert_eq!(kimi_hooks::add(sandbox.env(), &old).unwrap(), Change::Added);
    let launch = sandbox.launch();
    assert_eq!(
        kimi_hooks::add(&sandbox.later(), &launch).unwrap(),
        Change::Replaced,
        "the record says `init` wrote it"
    );
    assert_eq!(
        sandbox.read(BACKUP).as_deref(),
        Some(CONFIG),
        "the backup still holds the file as it was before `init`, not `init`'s first hook"
    );
    let hooks = hooks_of(&sandbox, FILE);
    assert_eq!(hooks.len(), 3);
    assert_eq!(hooks[2], hook_of(&command_of(&sandbox)));
    assert_eq!(
        kimi_hooks::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(CONFIG));
    assert_eq!(sandbox.read(BACKUP), None, "the file is again what it held");
}

#[test]
fn a_hook_of_the_persons_own_is_not_replaced_when_no_backup_can_hold_it() {
    let own = format!(
        "{CONFIG}\n[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"/opt/old/handoff notify \
         --for kimi\"\n"
    );
    let sandbox = sandbox_with(&own);
    // A backup from an earlier change is there, and is never replaced.
    sandbox.place(BACKUP, "an older backup");
    let launch = sandbox.launch();
    let Change::Manual(manual) = kimi_hooks::add(sandbox.env(), &launch).unwrap() else {
        panic!("nothing would hold the person's hook");
    };
    assert!(
        manual.reason.contains("no backup can hold it"),
        "{}",
        manual.reason
    );
    assert_eq!(sandbox.read(FILE), Some(own), "untouched");
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some("an older backup"));
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

/// Section 9: "a part a person had in place stays". A hook `init` added
/// that the person has made run something else since is theirs.
#[test]
fn a_hook_the_person_changed_since_init_added_it_is_left_by_init_and_by_init_remove() {
    let sandbox = sandbox_with(CONFIG);
    let launch = sandbox.launch();
    kimi_hooks::add(sandbox.env(), &launch).unwrap();
    let changed = sandbox
        .read(FILE)
        .unwrap()
        .replace(&command_of(&sandbox), "/opt/mine/handoff notify --for kimi");
    sandbox.place(FILE, &changed);

    let Change::Manual(manual) = kimi_hooks::remove(&sandbox.later()).unwrap() else {
        panic!("the person's hook is left");
    };
    assert!(manual.reason.contains("changed since"), "{}", manual.reason);
    assert_eq!(sandbox.read(FILE), Some(changed), "left as it is");
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "the record forgets it"
    );
}

#[test]
fn what_the_person_changed_since_stays_when_the_hook_is_taken_out() {
    let sandbox = sandbox_with(CONFIG);
    let launch = sandbox.launch();
    kimi_hooks::add(sandbox.env(), &launch).unwrap();
    let mut text = sandbox.read(FILE).unwrap();
    // A key of the person's below the hook makes it the hook's, and a
    // setting of their own above stays.
    text = text.replace("effort = \"high\"", "effort = \"max\"");
    text.push_str("timeout = 3\n");
    sandbox.place(FILE, &text);
    assert!(kimi_hooks::verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        kimi_hooks::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox.read(FILE),
        Some(CONFIG.replace("effort = \"high\"", "effort = \"max\""))
    );
}

#[test]
fn a_configuration_that_cannot_be_parsed_is_left_untouched_and_the_entry_is_given() {
    for config in [
        "default_model = \n",
        "hooks = [{ event = \"Stop\", command = \"x\" }]\n",
        "[hooks]\nevent = \"Stop\"\n",
    ] {
        let sandbox = sandbox_with(config);
        let launch = sandbox.launch();
        let Change::Manual(manual) = kimi_hooks::add(sandbox.env(), &launch).unwrap() else {
            panic!("{config:?} is not edited");
        };
        assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
        assert_eq!(
            manual.entry,
            format!(
                "[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = {}\n",
                serde_json::Value::String(command_of(&sandbox))
            )
        );
        assert_eq!(sandbox.read(FILE).as_deref(), Some(config), "untouched");
        assert_eq!(sandbox.read(BACKUP), None);
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }
    let sandbox = sandbox_with("default_model = \n");
    assert!(matches!(
        kimi_hooks::verify(sandbox.env(), &sandbox.launch()),
        Verification::Unknown(_)
    ));
}

// ----- Kimi Code's folder -----

#[test]
fn with_kimi_code_home_the_configuration_is_the_one_in_that_folder() {
    let sandbox = sandbox_with(CONFIG);
    sandbox.place("elsewhere/kimi/config.toml", CONFIG);
    sandbox.set_var("KIMI_CODE_HOME", sandbox.path("elsewhere/kimi").as_os_str());
    let created = acceptance_17(&sandbox, &Hook, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    let launch = sandbox.launch();
    kimi_hooks::add(sandbox.env(), &launch).unwrap();
    assert_eq!(sandbox.read(FILE).as_deref(), Some(CONFIG), "not looked at");
    assert_eq!(hooks_of(&sandbox, "elsewhere/kimi/config.toml").len(), 3);

    // `init --remove` takes it from where `init` added it, also when the
    // variable names no folder that can be followed now.
    sandbox.set_var("KIMI_CODE_HOME", "relative");
    assert_eq!(
        kimi_hooks::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox.read("elsewhere/kimi/config.toml").as_deref(),
        Some(CONFIG)
    );
}

#[test]
fn a_kimi_code_home_that_is_not_an_absolute_path_is_left_to_the_person() {
    let sandbox = sandbox_with(CONFIG);
    sandbox.set_var("KIMI_CODE_HOME", "kimi");
    let launch = sandbox.launch();
    let before = sandbox.files();
    let Change::Manual(manual) = kimi_hooks::add(sandbox.env(), &launch).unwrap() else {
        panic!("the folder cannot be told");
    };
    assert!(
        manual.reason.contains("KIMI_CODE_HOME"),
        "{}",
        manual.reason
    );
    assert!(matches!(
        kimi_hooks::verify(sandbox.env(), &launch),
        Verification::Unknown(_)
    ));
    assert!(matches!(
        kimi_hooks::remove(sandbox.env()).unwrap(),
        Change::Manual(_)
    ));
    assert_eq!(sandbox.files(), before);
}

// ----- Verifying and the record -----

#[test]
fn verify_says_what_is_there_and_changes_nothing() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let file = sandbox.path(FILE);
    assert_eq!(
        kimi_hooks::verify(sandbox.env(), &launch),
        Verification::NotRegistered(format!("{} is not there", file.display()))
    );
    sandbox.place(FILE, CONFIG);
    assert_eq!(
        kimi_hooks::verify(sandbox.env(), &launch),
        Verification::NotRegistered(format!(
            "{} has no hook that runs handoff notify --for kimi at UserPromptSubmit",
            file.display()
        ))
    );
    sandbox.place(
        FILE,
        format!(
            "{CONFIG}\n[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \
             \"HANDOFF_HOME=/srv/secret /opt/old/handoff notify --for kimi\"\n"
        ),
    );
    let before = sandbox.files();
    let Verification::Different(detail) = kimi_hooks::verify(sandbox.env(), &launch) else {
        panic!("another hook");
    };
    assert!(detail.contains("/opt/old/handoff"), "{detail}");
    assert!(
        !detail.contains("/srv/secret"),
        "no value of a variable: {detail}"
    );
    assert_eq!(sandbox.files(), before);
}

#[test]
fn the_hook_is_recorded_under_a_name_of_its_own_beside_kimi_codes_entry() {
    let sandbox = sandbox_with(CONFIG);
    let launch = sandbox.launch();
    assert_eq!(
        KimiCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        kimi_hooks::add(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        sandbox.env().record().tools().unwrap(),
        ["Kimi Code", "Kimi Code hook"]
    );
    let note = sandbox.env().record().get(NAME).unwrap().unwrap();
    assert_eq!(
        note.get("file"),
        Some(&*sandbox.path(FILE).to_string_lossy())
    );
    assert_eq!(
        note.get("UserPromptSubmit#command"),
        Some(command_of(&sandbox).as_str())
    );
    // Each goes on its own.
    assert_eq!(
        kimi_hooks::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.env().record().tools().unwrap(), ["Kimi Code"]);
    assert_eq!(sandbox.read(FILE).as_deref(), Some(CONFIG));
    assert!(KimiCode.verify(sandbox.env(), &launch).is_registered());
}
