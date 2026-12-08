//! The Gemini CLI adapter on sample settings files (section 9, Agent tool
//! adapters; section 12, stage 5 and acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.gemini/settings.json` in it. `init` edits that file and
//! runs no command of Gemini CLI (section 9: "Codex, Grok Build and Gemini
//! CLI. Each has an `mcp add` command, and `init` does not use it"). Gemini
//! CLI is found by its command, so a stand-in for `gemini` is on the
//! sandbox's `PATH`: it fails when it is run, and the tests assert that it
//! was not. No real Gemini CLI is run and no real configuration is read.

#[path = "support/adapters.rs"]
mod support;

use std::path::Path;

use handoff_cli::adapters::gemini_cli::GeminiCli;
use handoff_cli::adapters::{Adapter, AdapterError, Change, Detection, Launch, Verification};
use support::{
    Sandbox, acceptance_17, acceptance_17_in_later_runs, acceptance_17_over_the_persons_own, fail,
    ok,
};

/// Gemini CLI's file, inside the home directory.
const FILE: &str = ".gemini/settings.json";

/// Its backup.
const BACKUP: &str = ".gemini/settings.json.handoff-backup";

/// Antigravity's file, which is in the same folder and is not Gemini CLI's.
const ANTIGRAVITY_FILE: &str = ".gemini/config/mcp_config.json";

/// What an Antigravity user has in it.
const ANTIGRAVITY_SERVERS: &str = "{\n  \"mcpServers\": {\n    \"sqlite-explorer\": {\n      \
                                   \"command\": \"node\"\n    }\n  }\n}\n";

/// The name the adapter gives itself, and is recorded under.
const NAME: &str = "Gemini CLI";

/// A settings file with other settings and two other servers, one of them
/// with a token.
const OTHER_SERVERS: &str = r#"{
  "general": {
    "vimMode": true
  },
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-github"],
      "env": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "ghp_sample_token"
      }
    },
    "docs": {
      "httpUrl": "https://example.com/mcp",
      "timeout": 5000
    }
  },
  "ui": {
    "theme": "GitHub"
  }
}
"#;

/// The same servers with comments, which Gemini CLI reads over.
const COMMENTED: &str = r#"// My settings for Gemini CLI.
{
  "mcpServers": {
    /* The token is a sample. */
    "github": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-github"] // pinned
    },
    "docs": { "httpUrl": "https://example.com/mcp" } // remote
  }
}
"#;

/// A settings file of someone who has no servers yet.
const NO_SERVERS: &str = "{\n  \"ui\": {\n    \"theme\": \"GitHub\"\n  }\n}\n";

/// What must be in the sample as often after a change as before it.
const KEPT: [&str; 5] = [
    "\"github\": {",
    "\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"ghp_sample_token\"",
    "\"docs\": {",
    "\"vimMode\": true",
    "\"theme\": \"GitHub\"",
];

/// What must be in the commented sample as often after a change as before.
const KEPT_COMMENTS: [&str; 4] = [
    "// My settings for Gemini CLI.",
    "/* The token is a sample. */",
    "// pinned",
    "// remote",
];

/// A string as JSON writes it.
fn quoted(text: &str) -> String {
    serde_json::Value::String(text.to_owned()).to_string()
}

/// What Gemini CLI reads from its file, without the comments.
fn parsed(sandbox: &Sandbox, file: &str) -> serde_json::Value {
    serde_json::from_str(&strip_comments(&sandbox.read(file).unwrap())).unwrap()
}

/// A text without its `//` and `/* */` comments and the commas after last
/// members, as Gemini CLI reads it. Enough for the samples here.
fn strip_comments(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if ch == '\\' {
                out.extend(chars.next());
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match (ch, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(ch);
            }
            ('/', Some('/')) => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for next in chars.by_ref() {
                    if last == '*' && next == '/' {
                        break;
                    }
                    last = next;
                }
            }
            _ => out.push(ch),
        }
    }
    // Commas after last members.
    let mut tidy = String::new();
    let stripped: Vec<char> = out.chars().collect();
    for (index, ch) in stripped.iter().enumerate() {
        if *ch == ',' {
            let next = stripped[index + 1..].iter().find(|c| !c.is_whitespace());
            if matches!(next, Some('}' | ']')) {
                continue;
            }
        }
        tidy.push(*ch);
    }
    tidy
}

/// The entry `init` writes for `launch`.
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

/// Puts the `gemini` command on the `PATH`. It is never to be run.
fn install(sandbox: &Sandbox) {
    sandbox.command("gemini", |_| fail(1, "this stand-in is never to be run"));
}

/// A sandbox with Gemini CLI on the `PATH` and this settings file.
fn sandbox_with(sample: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, sample);
    install(&sandbox);
    sandbox
}

fn assert_nothing_run(sandbox: &Sandbox) {
    assert!(
        sandbox.all_runs().is_empty(),
        "the file is edited, and no command is run: {:?}",
        sandbox.all_runs()
    );
}

/// The names of the tools in the record.
fn recorded(sandbox: &Sandbox) -> Vec<String> {
    sandbox.env().record().tools().unwrap()
}

// ----- Detecting -----

#[test]
fn gemini_cli_is_found_by_its_command_and_never_by_the_folder_it_shares() {
    let sandbox = Sandbox::new();
    assert_eq!(GeminiCli.name(), NAME);
    assert_eq!(GeminiCli.detect(sandbox.env()), Detection::Absent);

    // `~/.gemini` is Antigravity's folder too, and what is in it stays
    // when Gemini CLI is replaced by Antigravity.
    sandbox.place(FILE, OTHER_SERVERS);
    sandbox.place(ANTIGRAVITY_FILE, ANTIGRAVITY_SERVERS);
    sandbox.folder(".gemini/antigravity-cli");
    sandbox.command("agy", |_| ok(""));
    assert_eq!(
        GeminiCli.detect(sandbox.env()),
        Detection::Absent,
        "the folder alone, and Antigravity's command, are not Gemini CLI"
    );

    install(&sandbox);
    let found = GeminiCli.detect(sandbox.env());
    assert!(
        matches!(&found, Detection::Command(path) if path.ends_with("gemini")),
        "{found:?}"
    );
    assert_nothing_run(&sandbox);
    assert_eq!(sandbox.files().len(), 2, "detecting creates nothing");
    assert_eq!(GeminiCli.by_hand(sandbox.env(), &sandbox.launch()), None);
}

/// Section 9: `verify` "reads the tool's file and runs no command of the
/// tool". No command of Gemini CLI is run at all, even with `gemini` on the
/// `PATH`, and Antigravity's file in the same folder is never touched.
#[test]
fn no_program_named_gemini_is_started_and_antigravitys_file_is_never_touched() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    sandbox.place(ANTIGRAVITY_FILE, ANTIGRAVITY_SERVERS);
    let launch = sandbox.launch();
    assert!(!GeminiCli.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        GeminiCli.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert!(GeminiCli.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        GeminiCli.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(
        GeminiCli.unregister(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(
        sandbox.read(ANTIGRAVITY_FILE).as_deref(),
        Some(ANTIGRAVITY_SERVERS)
    );
    assert_nothing_run(&sandbox);
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_gemini_cli_a_file_with_other_servers_and_settings() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    sandbox.place(ANTIGRAVITY_FILE, ANTIGRAVITY_SERVERS);
    let created = acceptance_17(&sandbox, &GeminiCli, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(sandbox.read(BACKUP), None, "no backup is left");
    assert_nothing_run(&sandbox);
}

#[test]
fn e2e_17_gemini_cli_in_later_runs() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    let created = acceptance_17_in_later_runs(&sandbox, &GeminiCli, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(sandbox.files().len(), 1, "no backup is left");
}

/// Section 9: an entry named `handoff` that `init` did not write "is
/// replaced. `init` says so and names the backup that holds it. The record
/// keeps what was replaced, and `init --remove` puts it back in the place
/// of what `init` wrote: the same bytes in a file `init` edits."
#[test]
fn e2e_17_gemini_cli_over_a_server_of_the_persons_own_named_handoff() {
    let own = OTHER_SERVERS.replace(
        "    \"docs\": {",
        "    \"handoff\": {\n      \"httpUrl\": \"https://mine.example/mcp\",\n      \
         \"headers\": { \"Authorization\": \"Bearer my-own-token\" }\n    },\n    \"docs\": {",
    );
    assert_ne!(own, OTHER_SERVERS);
    let sandbox = sandbox_with(&own);
    let seen = acceptance_17_over_the_persons_own(&sandbox, &GeminiCli, &KEPT);
    assert_eq!(seen.backups, [Path::new(BACKUP)]);
    assert_eq!(seen.registered[Path::new(BACKUP)], own.as_bytes());
    assert_eq!(
        sandbox.read(FILE).as_deref(),
        Some(own.as_str()),
        "the person's own server, with its token, is in the place of the entry `init` wrote"
    );
    assert_eq!(
        sandbox.read(BACKUP),
        None,
        "the file is again what the backup held, so the backup is gone"
    );
    assert_nothing_run(&sandbox);
}

#[test]
fn e2e_17_gemini_cli_a_file_with_comments() {
    for check in [acceptance_17, acceptance_17_in_later_runs] {
        let sandbox = sandbox_with(COMMENTED);
        let created = check(&sandbox, &GeminiCli, &KEPT_COMMENTS);
        assert!(created.is_empty(), "{created:?}");
        assert_eq!(sandbox.read(FILE).as_deref(), Some(COMMENTED));
    }
}

#[test]
fn e2e_17_gemini_cli_a_file_without_servers() {
    for sample in [NO_SERVERS, "{}\n", "{\"mcpServers\": {}}\n", "\n"] {
        for check in [acceptance_17, acceptance_17_in_later_runs] {
            let sandbox = sandbox_with(sample);
            let created = check(&sandbox, &GeminiCli, &[]);
            assert!(created.is_empty(), "{sample:?}: {created:?}");
            assert_eq!(sandbox.read(FILE).as_deref(), Some(sample), "{sample:?}");
            assert_eq!(sandbox.files().len(), 1, "{sample:?}");
        }
    }
}

#[test]
fn e2e_17_gemini_cli_a_file_with_windows_line_endings_and_no_final_line_feed() {
    let windows = OTHER_SERVERS.replace('\n', "\r\n");
    let windows = windows.trim_end_matches("\r\n");
    let sandbox = sandbox_with(windows);
    let created = acceptance_17_in_later_runs(&sandbox, &GeminiCli, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(windows));
}

/// Section 9: "a file that did not exist does not exist", and the folder
/// `init` made for it goes with it.
#[test]
fn e2e_17_gemini_cli_a_missing_file_is_created_and_does_not_exist_afterwards() {
    for with_folder in [true, false] {
        for check in [acceptance_17, acceptance_17_in_later_runs] {
            let sandbox = Sandbox::new();
            if with_folder {
                sandbox.folder(".gemini");
            }
            install(&sandbox);
            let created = check(&sandbox, &GeminiCli, &[]);
            assert!(created.is_empty(), "{created:?}");
            assert!(sandbox.files().is_empty(), "no file and no backup");
            assert_eq!(sandbox.path(".gemini").is_dir(), with_folder);
            assert!(!sandbox.env().record().file().exists(), "no record is left");
            assert_nothing_run(&sandbox);
        }
    }

    let sandbox = Sandbox::new();
    install(&sandbox);
    let launch = sandbox.launch();
    assert_eq!(
        GeminiCli.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        format!(
            "{{\n  \"mcpServers\": {{\n    \"handoff\": {{\n      \"command\": {},\n      \
             \"args\": [\"mcp\"]\n    }}\n  }}\n}}\n",
            quoted(&launch.command)
        )
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(sandbox.path(FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o600);
    }
}

#[test]
fn e2e_17_gemini_cli_a_configuration_moved_with_gemini_cli_home() {
    let sandbox = Sandbox::new();
    install(&sandbox);
    let root = sandbox.path("moved");
    let moved = "moved/.gemini/settings.json";
    sandbox.place(moved, OTHER_SERVERS);
    sandbox.set_var("GEMINI_CLI_HOME", &root);
    let launch = sandbox.launch();
    assert!(matches!(
        GeminiCli.verify(sandbox.env(), &launch),
        Verification::NotRegistered(detail) if detail.contains("moved")
    ));
    let created = acceptance_17(&sandbox, &GeminiCli, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(moved).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(
        sandbox.read(FILE),
        None,
        "nothing is looked for or made in ~/.gemini then"
    );
    assert_nothing_run(&sandbox);
}

/// Section 9: "`init --remove` deletes exactly those parts, and a part a
/// person had in place stays." When `GEMINI_CLI_HOME` names another folder
/// at `init --remove` than at `init`, the entry goes from the file `init`
/// wrote it to, and a server of the person's own in the file the variable
/// names now is not touched.
#[test]
fn init_remove_with_another_gemini_cli_home_leaves_that_file_alone() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(
        GeminiCli.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let own = "{\n  \"mcpServers\": {\n    \"handoff\": { \"httpUrl\": \"https://mine.example/mcp\", \
               \"headers\": { \"Authorization\": \"Bearer secret-p6\" } }\n  }\n}\n";
    let moved = "work/.gemini/settings.json";
    sandbox.place(moved, own);
    sandbox.set_var("GEMINI_CLI_HOME", sandbox.path("work"));

    assert_eq!(
        GeminiCli.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(moved).as_deref(), Some(own), "not `init`'s");
    assert_eq!(sandbox.holding("secret-p6"), [Path::new(moved)]);
    assert_eq!(
        sandbox.read(FILE).as_deref(),
        Some(OTHER_SERVERS),
        "`init`'s entry went from the file it was written to"
    );
    assert_eq!(sandbox.read(BACKUP), None);
    assert!(recorded(&sandbox).is_empty());
    assert_nothing_run(&sandbox);
}

#[test]
fn init_remove_with_a_relative_gemini_cli_home_removes_the_recorded_entry() {
    for value in ["relative/gemini", "~/gemini", "."] {
        let sandbox = sandbox_with(OTHER_SERVERS);
        let launch = sandbox.launch();
        assert_eq!(
            GeminiCli.register(sandbox.env(), &launch).unwrap(),
            Change::Added
        );
        sandbox.set_var("GEMINI_CLI_HOME", value);
        assert_eq!(
            GeminiCli.unregister(&sandbox.later()).unwrap(),
            Change::Removed,
            "{value}"
        );
        assert_eq!(
            sandbox.read(FILE).as_deref(),
            Some(OTHER_SERVERS),
            "{value}"
        );
        assert_eq!(sandbox.read(BACKUP), None, "{value}");
        assert!(recorded(&sandbox).is_empty(), "{value}");
        assert_nothing_run(&sandbox);
    }
}

/// A `GEMINI_CLI_HOME` that is not an absolute path names a folder that
/// depends on where a command happens to run. Nothing is read or written
/// under the directory `init` runs in: the person gets the entry to paste.
#[test]
fn a_gemini_cli_home_that_is_not_an_absolute_path_is_left_to_the_person() {
    for value in ["relative/gemini", "~/gemini", "."] {
        let sandbox = sandbox_with(OTHER_SERVERS);
        sandbox.set_var("GEMINI_CLI_HOME", value);
        let launch = sandbox.launch();
        let before = sandbox.files();

        let verified = GeminiCli.verify(sandbox.env(), &launch);
        assert!(
            matches!(&verified, Verification::Unknown(detail)
                if detail.contains("GEMINI_CLI_HOME")),
            "{value}: {verified:?}"
        );
        let change = GeminiCli.register(sandbox.env(), &launch).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{value} should be left to the person: {change:?}");
        };
        assert!(manual.reason.contains("GEMINI_CLI_HOME"), "{manual:?}");
        let pasted: serde_json::Value = serde_json::from_str(&manual.entry).unwrap();
        assert_eq!(pasted["mcpServers"]["handoff"], entry_of(&launch));
        let change = GeminiCli.unregister(sandbox.env()).unwrap();
        assert!(
            matches!(&change, Change::Manual(manual) if manual.reason.contains("GEMINI_CLI_HOME")),
            "{value}: {change:?}"
        );
        assert_eq!(sandbox.files(), before, "{value}: nothing was changed");
        assert_nothing_run(&sandbox);
        assert!(recorded(&sandbox).is_empty(), "{value}");
    }
}

// ----- What is written -----

#[test]
fn the_entry_follows_the_other_servers_and_every_other_byte_stays() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    let launch = sandbox.launch_elsewhere();
    assert_eq!(
        GeminiCli.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let registered = sandbox.read(FILE).unwrap();
    let entry = format!(
        "\"docs\": {{\n      \"httpUrl\": \"https://example.com/mcp\",\n      \"timeout\": \
         5000\n    }},\n    \"handoff\": {{\n      \"command\": {},\n      \"args\": \
         [\"mcp\"],\n      \"env\": {{\n        \"HANDOFF_HOME\": {}\n      }}\n    }}\n",
        quoted(&launch.command),
        quoted(&launch.env[0].1)
    );
    assert_eq!(
        registered,
        OTHER_SERVERS.replace(
            "\"docs\": {\n      \"httpUrl\": \"https://example.com/mcp\",\n      \"timeout\": \
             5000\n    }\n",
            &entry
        )
    );
    assert_eq!(
        parsed(&sandbox, FILE)["mcpServers"]["handoff"],
        entry_of(&launch)
    );
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some(OTHER_SERVERS));
}

#[test]
fn a_launch_with_a_dollar_sign_is_not_registered_because_gemini_would_replace_it() {
    // The documentation: "String values within your `settings.json` [...]
    // can reference environment variables using `$VAR_NAME`,
    // `${VAR_NAME}`, or `${VAR_NAME:-DEFAULT_VALUE}` syntax."
    for launch in [
        Launch {
            command: "/Users/a$b/.handoff/bin/handoff".to_owned(),
            args: vec!["mcp".to_owned()],
            env: Vec::new(),
        },
        Launch {
            command: "/srv/handoff/bin/handoff".to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![("HANDOFF_HOME".to_owned(), "/srv/${x}".to_owned())],
        },
    ] {
        let sandbox = sandbox_with(OTHER_SERVERS);
        let change = GeminiCli.register(sandbox.env(), &launch).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{change:?}");
        };
        assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
        assert!(manual.reason.contains("`$`"), "{manual:?}");
        assert!(!manual.reason.contains('\n'), "one line: {manual:?}");
        let pasted: serde_json::Value = serde_json::from_str(&manual.entry).unwrap();
        assert_eq!(
            pasted,
            serde_json::json!({ "mcpServers": { "handoff": entry_of(&launch) } })
        );
        assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
        assert_eq!(sandbox.files().len(), 1);
        assert!(recorded(&sandbox).is_empty());
    }
}

/// With no `gemini mcp add -e NAME=value` to run, a folder whose path holds
/// a `=` is written into the entry as it is.
#[test]
fn a_folder_whose_path_holds_an_equals_sign_is_registered() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    let launch = Launch {
        command: "/srv/a=b/bin/handoff".to_owned(),
        args: vec!["mcp".to_owned()],
        env: vec![("HANDOFF_HOME".to_owned(), "/srv/a=b".to_owned())],
    };
    assert_eq!(
        GeminiCli.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        parsed(&sandbox, FILE)["mcpServers"]["handoff"],
        entry_of(&launch)
    );
    assert!(GeminiCli.verify(sandbox.env(), &launch).is_registered());
}

#[cfg(unix)]
#[test]
fn a_file_that_was_there_keeps_its_mode_as_does_its_backup() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    let sandbox = sandbox_with(OTHER_SERVERS);
    let file = sandbox.path(FILE);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    GeminiCli
        .register(sandbox.env(), &sandbox.launch())
        .unwrap();
    assert_eq!(mode(&file), 0o644);
    assert_eq!(mode(&sandbox.path(BACKUP)), 0o644);
}

// ----- An entry that is there already -----

#[test]
fn an_entry_that_is_right_is_left_alone_byte_for_byte_and_is_not_inits() {
    let sandbox = Sandbox::new();
    install(&sandbox);
    let launch = sandbox.launch();
    let by_hand = format!(
        "{{\"mcpServers\": {{\"handoff\": {{\"args\": [\"mcp\"], \"command\": {}, \"env\": {{}}, \
         \"timeout\": 30000, \"trust\": false, \"includeTools\": [\"handoff_inbox\"]}}}}}}",
        quoted(&launch.command)
    );
    sandbox.place(FILE, &by_hand);
    assert!(GeminiCli.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        GeminiCli.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(FILE).unwrap(), by_hand);
    assert_eq!(sandbox.files().len(), 1, "nothing was written");
    assert!(recorded(&sandbox).is_empty());
}

#[test]
fn an_entry_is_another_one_when_what_it_starts_differs() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let command = quoted(&launch.command);
    for (found, said) in [
        (
            "{\"command\": \"/old/handoff\", \"args\": [\"mcp\"]}".to_owned(),
            "it starts /old/handoff mcp",
        ),
        (
            format!("{{\"command\": {command}, \"args\": [\"mcp\"], \"httpUrl\": \"https://x\"}}"),
            "it names a URL",
        ),
        (
            format!(
                "{{\"command\": {command}, \"args\": [\"mcp\"], \"env\": {{\"TOKEN\": \"x\"}}}}"
            ),
            "other environment variables",
        ),
    ] {
        let sandbox = sandbox_with(&format!(
            "{{\n  \"mcpServers\": {{\n    \"handoff\": {found}\n  }}\n}}\n"
        ));
        let launch = Launch {
            command: launch.command.clone(),
            ..sandbox.launch()
        };
        let verified = GeminiCli.verify(sandbox.env(), &launch);
        assert!(
            matches!(&verified, Verification::Different(line) if line.contains(said)),
            "{found}: {verified:?}"
        );
        assert!(!verified.detail().contains("TOKEN"));
        assert_eq!(
            GeminiCli.register(sandbox.env(), &launch).unwrap(),
            Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)]),
            "{found}"
        );
        assert_eq!(
            parsed(&sandbox, FILE)["mcpServers"]["handoff"],
            entry_of(&launch)
        );
    }
}

#[test]
fn an_entry_init_wrote_earlier_is_replaced_and_no_backup_is_written_for_it() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    let earlier = sandbox.launch_elsewhere();
    assert_eq!(
        GeminiCli.register(sandbox.env(), &earlier).unwrap(),
        Change::Added
    );
    let launch = sandbox.launch();
    assert_eq!(
        GeminiCli.register(&sandbox.later(), &launch).unwrap(),
        Change::Replaced
    );
    assert_eq!(
        parsed(&sandbox, FILE)["mcpServers"]["handoff"],
        entry_of(&launch)
    );
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(
        GeminiCli.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(sandbox.read(BACKUP), None);
}

#[test]
fn a_server_of_the_persons_own_is_not_replaced_when_no_backup_can_hold_it() {
    let own = "{\n  \"mcpServers\": {\n    \"handoff\": { \"command\": \"/opt/mine\" }\n  }\n}\n";
    let sandbox = sandbox_with(own);
    sandbox.place(BACKUP, "what the file was before an earlier init");
    let launch = sandbox.launch();
    let change = GeminiCli.register(sandbox.env(), &launch).unwrap();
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
    assert_eq!(sandbox.read(FILE).as_deref(), Some(own));
    assert!(recorded(&sandbox).is_empty());
}

// ----- A file that cannot be parsed, and a registration that fails -----

#[test]
fn a_file_that_cannot_be_parsed_is_left_untouched_and_the_entry_is_given_to_paste() {
    for broken in [
        "{\n  \"mcpServers\": {\n    \"github\": {\n",
        "{\"mcpServers\": []}",
        "[]",
        "{\"mcpServers\": {}, \"mcpServers\": {}}",
        "// nothing yet\n",
    ] {
        let sandbox = sandbox_with(broken);
        let launch = sandbox.launch();
        assert!(
            matches!(
                GeminiCli.verify(sandbox.env(), &launch),
                Verification::Unknown(_) | Verification::NotRegistered(_)
            ),
            "{broken:?}"
        );
        let change = GeminiCli.register(sandbox.env(), &launch).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{broken:?} should be left to the person: {change:?}");
        };
        assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
        let pasted: serde_json::Value = serde_json::from_str(&manual.entry).unwrap();
        assert_eq!(
            pasted,
            serde_json::json!({ "mcpServers": { "handoff": entry_of(&launch) } })
        );
        assert_eq!(sandbox.read(FILE).as_deref(), Some(broken), "untouched");
        assert_eq!(sandbox.files().len(), 1, "no backup and no temporary file");
        assert!(recorded(&sandbox).is_empty());
        assert_nothing_run(&sandbox);
    }
    let sandbox = sandbox_with("{\n  \"mcpServers\": {\n    \"handoff\": {\n");
    assert!(matches!(
        GeminiCli.unregister(sandbox.env()).unwrap(),
        Change::Manual(manual) if manual.entry == "the member mcpServers > handoff"
    ));
    let verified = GeminiCli.verify(sandbox.env(), &sandbox.launch());
    assert!(
        matches!(&verified, Verification::Unknown(line) if line.contains("settings.json cannot be read")),
        "{verified:?}"
    );
}

#[test]
fn a_registration_that_fails_leaves_nothing_in_the_record() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    sandbox.folder(BACKUP);
    let error = GeminiCli
        .register(sandbox.env(), &sandbox.launch())
        .unwrap_err();
    assert!(matches!(error, AdapterError::Io { .. }), "{error:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert!(recorded(&sandbox).is_empty());
}

#[test]
fn what_gemini_cli_saves_while_init_edits_the_file_is_kept() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    let launch = sandbox.launch();
    let saved = OTHER_SERVERS.replace("ghp_sample_token", "ghp_token_saved_just_now");
    let once = std::sync::atomic::AtomicBool::new(false);
    let env = {
        let saved = saved.clone();
        sandbox.pausing(move |path| {
            if !once.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::fs::write(path, &saved).unwrap();
            }
        })
    };
    assert_eq!(GeminiCli.register(&env, &launch).unwrap(), Change::Added);
    assert!(
        sandbox
            .read(FILE)
            .unwrap()
            .contains("ghp_token_saved_just_now")
    );
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some(saved.as_str()));
    assert_eq!(
        GeminiCli.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(saved.as_str()));
    assert_eq!(sandbox.read(BACKUP), None);
}

/// A record that cannot be read stops everything: nothing is put in
/// whose removal could not be recorded, and nothing is taken out while what
/// `init` made cannot be known.
#[test]
fn a_record_that_cannot_be_read_stops_everything() {
    let stale = "{\n  \"mcpServers\": {\n    \"handoff\": { \"command\": \"/old/place/handoff\", \
                 \"args\": [\"mcp\"] }\n  }\n}\n";
    let sandbox = sandbox_with(stale);
    let launch = sandbox.launch();
    // Something else wrote over the record of what `init` registered.
    sandbox.place(".handoff/state/adapters.json", "not a record");

    let error = GeminiCli.register(sandbox.env(), &launch).unwrap_err();
    assert!(matches!(error, AdapterError::Record(_)), "{error:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(stale));
    let error = GeminiCli.unregister(sandbox.env()).unwrap_err();
    assert!(matches!(error, AdapterError::Record(_)), "{error:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(stale));
    assert_eq!(sandbox.files().len(), 1);
    assert_nothing_run(&sandbox);

    // An entry that is right needs no record.
    let right = format!(
        "{{\"mcpServers\": {{\"handoff\": {{\"command\": {}, \"args\": [\"mcp\"]}}}}}}",
        quoted(&launch.command)
    );
    sandbox.place(FILE, &right);
    assert_eq!(
        GeminiCli.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
}

// ----- Removing -----

#[test]
fn what_the_person_changed_after_registering_is_kept_when_the_entry_is_removed() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    GeminiCli
        .register(sandbox.env(), &sandbox.launch())
        .unwrap();
    let changed = sandbox
        .read(FILE)
        .unwrap()
        .replace("\"vimMode\": true", "\"vimMode\": false");
    sandbox.place(FILE, &changed);
    assert_eq!(
        GeminiCli.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        OTHER_SERVERS.replace("\"vimMode\": true", "\"vimMode\": false")
    );
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some(OTHER_SERVERS));
}

#[test]
fn an_entry_a_person_added_is_removed_also_without_a_record_and_other_names_stay() {
    let by_hand = "{\n  \"mcpServers\": {\n    \"handoff\": { \"command\": \"/somewhere/handoff\" \
                   },\n    \"handoff-dev\": { \"command\": \"cargo\" }\n  }\n}\n";
    let sandbox = sandbox_with(by_hand);
    assert_eq!(
        GeminiCli.unregister(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        "{\n  \"mcpServers\": {\n    \"handoff-dev\": { \"command\": \"cargo\" }\n  }\n}\n"
    );
    assert_nothing_run(&sandbox);
}

#[test]
fn where_there_is_nothing_to_remove_nothing_is_written() {
    let sandbox = Sandbox::new();
    install(&sandbox);
    assert_eq!(
        GeminiCli.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert!(sandbox.files().is_empty());
    sandbox.place(FILE, OTHER_SERVERS);
    assert_eq!(
        GeminiCli.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.files().len(), 1, "no backup of a file left alone");
    assert_nothing_run(&sandbox);
}

// ----- Verifying -----

#[test]
fn verify_says_where_it_looked_and_changes_nothing() {
    let sandbox = sandbox_with(OTHER_SERVERS);
    let launch = sandbox.launch();
    let verified = GeminiCli.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::NotRegistered(line)
            if line.ends_with("settings.json has no server named handoff")),
        "{verified:?}"
    );
    GeminiCli.register(sandbox.env(), &launch).unwrap();
    let files = sandbox.files();
    let verified = GeminiCli.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Registered(line)
            if line.ends_with(&format!("settings.json starts {}", launch.command_line()))),
        "{verified:?}"
    );
    assert_eq!(sandbox.files(), files);
    assert_nothing_run(&sandbox);
}
