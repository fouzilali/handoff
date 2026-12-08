//! The Kimi Code adapter on sample configuration files (section 9, Agent
//! tool adapters; section 12, acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.kimi-code/mcp.json` in it. `init` edits that file:
//! Kimi Code has no command that adds a server. A stand-in for `kimi` on the
//! sandbox's `PATH` is there only to show that it is never run. No real Kimi
//! Code is run and no real configuration is read.
//!
//! The samples are shaped as Kimi Code's documentation of 2 December 2026
//! shapes `mcp.json`
//! (<https://moonshotai.github.io/kimi-code/en/customization/mcp.html>):
//! servers under `mcpServers`, a stdio server with `command`, `args` and
//! `env`. Kimi Code reads the file with `JSON.parse`, so the samples are
//! strict JSON.

#[path = "support/adapters.rs"]
mod support;

use std::path::Path;

use handoff_cli::adapters::kimi_code::KimiCode;
use handoff_cli::adapters::{Adapter, Change, Detection, Launch, Verification};
use support::{
    Sandbox, acceptance_17, acceptance_17_in_later_runs, acceptance_17_over_the_persons_own, fail,
};

/// Kimi Code's file, inside the home directory.
const FILE: &str = ".kimi-code/mcp.json";

/// Its backup.
const BACKUP: &str = ".kimi-code/mcp.json.handoff-backup";

/// A file with three other servers, as the documentation's example has
/// them, one of them with a token.
const OTHER_SERVERS: &str = r#"{
  "mcpServers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"],
      "env": { "LOG_LEVEL": "debug", "TOKEN": "sample_token" }
    },
    "linear": {
      "url": "https://mcp.linear.app/mcp"
    },
    "legacy-events": {
      "transport": "sse",
      "url": "https://mcp.example.com/sse"
    }
  }
}
"#;

/// What must be in the file as often after every change as before.
const KEPT: [&str; 4] = [
    "\"filesystem\": {",
    "\"TOKEN\": \"sample_token\"",
    "\"url\": \"https://mcp.linear.app/mcp\"",
    "\"transport\": \"sse\"",
];

/// A sandbox with `content` as Kimi Code's file, and a stand-in for `kimi`
/// that fails the test if it is ever run.
fn sandbox_with(content: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, content);
    sandbox.command("kimi", |_| fail(1, "kimi must not be run"));
    sandbox
}

/// No command of Kimi Code was run.
fn nothing_was_run(sandbox: &Sandbox) {
    assert!(
        sandbox.all_runs().is_empty(),
        "the file is edited, and nothing is started: {:?}",
        sandbox.all_runs()
    );
}

/// What Kimi Code would read from its file.
fn parsed(sandbox: &Sandbox, file: &str) -> serde_json::Value {
    serde_json::from_str(&sandbox.read(file).unwrap()).unwrap()
}

/// The entry `init` writes for `launch`: the documentation's stdio server.
fn entry_of(launch: &Launch) -> serde_json::Value {
    let mut entry = serde_json::json!({ "command": launch.command, "args": launch.args });
    if !launch.env.is_empty() {
        entry["env"] = launch
            .env
            .iter()
            .map(|(name, value)| (name.clone(), serde_json::Value::String(value.clone())))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    entry
}

// ----- Detecting -----

#[test]
fn kimi_code_is_found_by_its_command_or_by_its_folder() {
    let sandbox = Sandbox::new();
    assert_eq!(KimiCode.name(), "Kimi Code");
    assert_eq!(KimiCode.detect(sandbox.env()), Detection::Absent);

    let folder = sandbox.folder(".kimi-code");
    assert_eq!(KimiCode.detect(sandbox.env()), Detection::Folder(folder));

    sandbox.command("kimi", |_| fail(1, "kimi must not be run"));
    assert!(matches!(
        KimiCode.detect(sandbox.env()),
        Detection::Command(path) if path.ends_with("kimi")
    ));
    assert!(sandbox.files().is_empty(), "detecting creates nothing");
    assert_eq!(KimiCode.by_hand(sandbox.env(), &sandbox.launch()), None);
    nothing_was_run(&sandbox);
}

#[test]
fn the_folder_kimi_code_home_names_shows_kimi_code_and_a_relative_one_does_not() {
    let sandbox = Sandbox::new();
    let elsewhere = sandbox.folder("elsewhere/kimi");
    sandbox.set_var("KIMI_CODE_HOME", elsewhere.as_os_str());
    assert_eq!(
        KimiCode.detect(sandbox.env()),
        Detection::Folder(elsewhere.clone())
    );
    // `~/.kimi-code` is not Kimi Code's folder while the variable names
    // another.
    std::fs::remove_dir(&elsewhere).unwrap();
    sandbox.folder(".kimi-code");
    assert_eq!(KimiCode.detect(sandbox.env()), Detection::Absent);

    sandbox.set_var("KIMI_CODE_HOME", "kimi");
    sandbox.folder("kimi");
    assert_eq!(KimiCode.detect(sandbox.env()), Detection::Absent);
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_kimi_code_a_file_with_other_servers() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    let created = acceptance_17(&sandbox, &KimiCode, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(sandbox.read(BACKUP), None, "no backup is left");
    nothing_was_run(&sandbox);
}

#[test]
fn e2e_17_kimi_code_in_later_runs() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    let created = acceptance_17_in_later_runs(&sandbox, &KimiCode, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(sandbox.files().len(), 1, "no backup is left");
    nothing_was_run(&sandbox);
}

#[test]
fn e2e_17_kimi_code_over_a_server_of_the_persons_own_named_handoff() {
    let own = OTHER_SERVERS.replace(
        "    \"linear\": {",
        "    \"handoff\": {\n      \"command\": \"/opt/other/handoff-notes\",\n      \"env\": { \
         \"TOKEN\": \"sample_token_of_mine\" }\n    },\n    \"linear\": {",
    );
    assert_ne!(own, OTHER_SERVERS);
    let sandbox = sandbox_with(&own);
    let seen = acceptance_17_over_the_persons_own(&sandbox, &KimiCode, &KEPT);
    assert_eq!(seen.backups, [Path::new(BACKUP)]);
    assert_eq!(seen.registered[Path::new(BACKUP)], own.as_bytes());
    assert_eq!(
        seen.removed[Path::new(FILE)],
        own.as_bytes(),
        "the person's own server is back in the place of the entry `init` wrote"
    );
    nothing_was_run(&sandbox);
}

#[test]
fn e2e_17_kimi_code_a_file_with_windows_line_endings_and_no_final_line_feed() {
    let text = OTHER_SERVERS.trim_end().replace('\n', "\r\n");
    let sandbox = sandbox_with(&text);
    let created = acceptance_17(&sandbox, &KimiCode, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE), Some(text));
}

#[test]
fn e2e_17_kimi_code_a_file_without_servers() {
    let text = "{\n  \"mcpServers\": {}\n}\n";
    let sandbox = sandbox_with(text);
    let created = acceptance_17(&sandbox, &KimiCode, &[]);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(text));
}

#[test]
fn e2e_17_kimi_code_an_empty_file() {
    let sandbox = sandbox_with("");
    let created = acceptance_17(&sandbox, &KimiCode, &[]);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(""));
}

#[test]
fn e2e_17_kimi_code_a_missing_file_is_created_and_does_not_exist_afterwards() {
    let sandbox = Sandbox::new();
    sandbox.command("kimi", |_| fail(1, "kimi must not be run"));
    let created = acceptance_17(&sandbox, &KimiCode, &[]);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE), None);
    assert!(sandbox.folders().is_empty(), "{:?}", sandbox.folders());
    nothing_was_run(&sandbox);
}

#[test]
fn e2e_17_kimi_code_the_folder_that_kimi_code_home_names() {
    let sandbox = Sandbox::new();
    sandbox.place("elsewhere/kimi/mcp.json", OTHER_SERVERS);
    sandbox.place(FILE, OTHER_SERVERS);
    sandbox.set_var("KIMI_CODE_HOME", sandbox.path("elsewhere/kimi").as_os_str());
    let created = acceptance_17(&sandbox, &KimiCode, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(
        sandbox.read("elsewhere/kimi/mcp.json").as_deref(),
        Some(OTHER_SERVERS)
    );
    // The file in `~/.kimi-code` was never looked at.
    let launch = sandbox.launch();
    KimiCode.register(sandbox.env(), &launch).unwrap();
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert!(
        sandbox
            .read("elsewhere/kimi/mcp.json")
            .unwrap()
            .contains("\"handoff\"")
    );
}

// ----- What is written -----

#[test]
fn the_entry_is_the_command_and_mcp_and_nothing_else() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(
        KimiCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let file = parsed(&sandbox, FILE);
    assert_eq!(
        file["mcpServers"]["handoff"],
        serde_json::json!({
            "command": sandbox.path(".handoff/bin/handoff"),
            "args": ["mcp"],
        }),
        "a path and `mcp`: no type, no key, no hub and no variable"
    );
    let original: serde_json::Value = serde_json::from_str(OTHER_SERVERS).unwrap();
    for other in ["filesystem", "linear", "legacy-events"] {
        assert_eq!(file["mcpServers"][other], original["mcpServers"][other]);
    }
    // The entry follows the last server, on lines of its own.
    assert!(
        sandbox.read(FILE).unwrap().contains(&format!(
            "      \"url\": \"https://mcp.example.com/sse\"\n    }},\n    \"handoff\": {{\n      \
             \"command\": {},\n      \"args\": [\"mcp\"]\n    }}\n  }}\n}}\n",
            serde_json::Value::String(launch.command.clone())
        )),
        "{}",
        sandbox.read(FILE).unwrap()
    );
}

#[test]
fn a_handoff_folder_that_is_not_the_default_one_is_carried_in_the_entrys_env() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    let launch = sandbox.launch_elsewhere();
    KimiCode.register(sandbox.env(), &launch).unwrap();
    assert_eq!(
        parsed(&sandbox, FILE)["mcpServers"]["handoff"],
        entry_of(&launch)
    );
    assert!(KimiCode.verify(sandbox.env(), &launch).is_registered());
    assert!(matches!(
        KimiCode.verify(sandbox.env(), &sandbox.launch()),
        Verification::Different(_)
    ));
}

#[test]
fn a_file_with_a_comment_cannot_be_parsed_and_is_left_untouched() {
    // Kimi Code reads the file with `JSON.parse`: a comment, or a comma
    // after a last member, makes the whole file one it cannot read.
    for text in [
        "// mine\n{\n  \"mcpServers\": {}\n}\n",
        "{\n  \"mcpServers\": {\n    \"docs\": { \"url\": \"https://example.com/mcp\" },\n  }\n}\n",
        "{ not json",
    ] {
        let sandbox = sandbox_with(text);
        let launch = sandbox.launch();
        let Change::Manual(manual) = KimiCode.register(sandbox.env(), &launch).unwrap() else {
            panic!("{text:?} is not parsed");
        };
        assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
        assert!(
            manual.reason.contains("not valid JSON"),
            "{}",
            manual.reason
        );
        let pasted: serde_json::Value = serde_json::from_str(&manual.entry).unwrap();
        assert_eq!(pasted["mcpServers"]["handoff"], entry_of(&launch));
        assert_eq!(sandbox.read(FILE).as_deref(), Some(text), "untouched");
        assert_eq!(sandbox.read(BACKUP), None);
        assert!(matches!(
            KimiCode.verify(sandbox.env(), &launch),
            Verification::Unknown(_)
        ));
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }
}

#[test]
fn a_kimi_code_home_that_is_not_an_absolute_path_is_left_to_the_person() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    sandbox.set_var("KIMI_CODE_HOME", "kimi");
    let launch = sandbox.launch();
    let before = sandbox.files();
    let Change::Manual(manual) = KimiCode.register(sandbox.env(), &launch).unwrap() else {
        panic!("the folder cannot be told");
    };
    assert!(
        manual.reason.contains("KIMI_CODE_HOME"),
        "{}",
        manual.reason
    );
    let pasted: serde_json::Value = serde_json::from_str(&manual.entry).unwrap();
    assert_eq!(pasted["mcpServers"]["handoff"], entry_of(&launch));
    assert!(matches!(
        KimiCode.verify(sandbox.env(), &launch),
        Verification::Unknown(_)
    ));
    assert!(matches!(
        KimiCode.unregister(sandbox.env()).unwrap(),
        Change::Manual(_)
    ));
    assert_eq!(sandbox.files(), before, "nothing was read into or written");
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

/// Section 9: "`init --remove` takes each part from the file the record
/// names, also when a folder variable names another folder now", and when
/// it names none that can be followed.
#[test]
fn init_remove_takes_the_entry_from_the_file_the_record_names() {
    for named in ["elsewhere/kimi", "kimi"] {
        let sandbox = sandbox_with(OTHER_SERVERS);
        sandbox.place("elsewhere/kimi/mcp.json", OTHER_SERVERS);
        let launch = sandbox.launch();
        assert_eq!(
            KimiCode.register(sandbox.env(), &launch).unwrap(),
            Change::Added
        );
        let value = if named.starts_with("elsewhere") {
            sandbox.path(named).into_os_string()
        } else {
            named.into()
        };
        sandbox.set_var("KIMI_CODE_HOME", value);
        assert_eq!(
            KimiCode.unregister(&sandbox.later()).unwrap(),
            Change::Removed,
            "{named}"
        );
        assert_eq!(
            sandbox.read(FILE).as_deref(),
            Some(OTHER_SERVERS),
            "{named}"
        );
        assert_eq!(
            sandbox.read("elsewhere/kimi/mcp.json").as_deref(),
            Some(OTHER_SERVERS),
            "{named}: the file the variable names now is not touched"
        );
        assert!(sandbox.env().record().tools().unwrap().is_empty());
        assert_eq!(sandbox.files().len(), 2, "{named}: no backup is left");
    }
}

// ----- What is right -----

#[test]
fn an_entry_that_is_right_is_left_alone_whatever_else_the_person_set_for_it() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let command = serde_json::Value::String(launch.command.clone());
    for right in [
        format!("{{\"command\": {command}, \"args\": [\"mcp\"]}}"),
        format!("{{\"transport\": \"stdio\", \"command\": {command}, \"args\": [\"mcp\"]}}"),
        format!(
            "{{\"command\": {command}, \"args\": [\"mcp\"], \"enabled\": false, \"deferred\": \
             true, \"toolTimeoutMs\": 5000, \"cwd\": \"/tmp\"}}"
        ),
    ] {
        let text = format!("{{\n  \"mcpServers\": {{\n    \"handoff\": {right}\n  }}\n}}\n");
        sandbox.place(FILE, &text);
        assert_eq!(
            KimiCode.register(sandbox.env(), &launch).unwrap(),
            Change::AlreadyRight,
            "{right}"
        );
        assert_eq!(sandbox.read(FILE), Some(text), "byte for byte");
        assert!(KimiCode.verify(sandbox.env(), &launch).is_registered());
    }
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

#[test]
fn an_entry_that_kimi_code_does_not_start_as_a_stdio_server_is_another_entry() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let command = serde_json::Value::String(launch.command.clone());
    for other in [
        format!("{{\"transport\": \"http\", \"command\": {command}, \"args\": [\"mcp\"]}}"),
        format!("{{\"command\": {command}, \"args\": [\"mcp\", \"-v\"]}}"),
        "{\"url\": \"https://example.com/mcp\"}".to_owned(),
    ] {
        let text = format!("{{\n  \"mcpServers\": {{\n    \"handoff\": {other}\n  }}\n}}\n");
        sandbox.place(FILE, &text);
        assert!(
            matches!(
                KimiCode.verify(sandbox.env(), &launch),
                Verification::Different(_)
            ),
            "{other}"
        );
    }
}

#[test]
fn verify_says_where_it_looked_and_changes_nothing() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let file = sandbox.path(FILE);
    let seen = KimiCode.verify(sandbox.env(), &launch);
    assert_eq!(
        seen,
        Verification::NotRegistered(format!("{} is not there", file.display()))
    );
    sandbox.place(FILE, OTHER_SERVERS);
    assert_eq!(
        KimiCode.verify(sandbox.env(), &launch),
        Verification::NotRegistered(format!("{} has no server named handoff", file.display()))
    );
    KimiCode.register(sandbox.env(), &launch).unwrap();
    let before = sandbox.files();
    assert_eq!(
        KimiCode.verify(sandbox.env(), &launch),
        Verification::Registered(format!(
            "{} starts {}",
            file.display(),
            launch.command_line()
        ))
    );
    assert_eq!(sandbox.files(), before);
}
