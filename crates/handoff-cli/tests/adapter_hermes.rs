//! The Hermes Agent adapter on sample configuration files (section 9, Agent
//! tool adapters; section 12, stage 5 and acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.hermes/config.yaml` in it. `init` edits that file and
//! runs no command of Hermes (section 9: `hermes mcp add` starts the server
//! and writes the whole file again), so a stand-in for `hermes` on the
//! sandbox's `PATH` fails when it is run, and the checks assert that it was
//! not. No real Hermes is run and no real configuration is read.

#[path = "support/adapters.rs"]
mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use handoff_cli::adapters::hermes::{Hermes, server_entry};
use handoff_cli::adapters::yaml_file::{self, document};
use handoff_cli::adapters::{Adapter, Change, Detection, Launch, Verification};
use support::{
    BACKUP_SUFFIX, Sandbox, acceptance_17, acceptance_17_in_later_runs,
    acceptance_17_over_the_persons_own, fail,
};

const NAME: &str = "Hermes Agent";
const FILE: &str = ".hermes/config.yaml";
const SERVERS: [&str; 2] = ["mcp_servers", "handoff"];

/// A file as Hermes's installer seeds it and a person goes on with it:
/// comments in every place, banners, settings, two servers, one with a
/// token and one with a list of tools, and examples left as comments at the
/// end.
const SAMPLE: &str = r#"# Hermes Agent CLI Configuration
# Copy settings from this example into ~/.hermes/config.yaml.

# Schema version of this file.
_config_version: 56

# =============================================================================
# Plugin Installation
# =============================================================================
plugins:
  # Deadline for each Git clone. Default: 300
  clone_timeout_seconds: 300

model:
  default: "anthropic/claude-opus-4.6"   # the model
  provider: openrouter

terminal:
  cwd: "."
  backend: local

mcp_servers:
  github:
    command: "npx"
    args: ["-y", "@modelcontextprotocol/server-github"]
    env:
      GITHUB_PERSONAL_ACCESS_TOKEN: "ghp_sample_token"
  linear:
    url: "https://mcp.linear.app/mcp"
    auth: oauth
    tools:
      include:
        - find_issues   # read only
        - get_issue

# =============================================================================
# Text-to-Speech
# =============================================================================
# voice:
#   auto_tts: false
"#;

/// What must be in the file as often after a change as before it.
const KEPT: [&str; 10] = [
    "# Hermes Agent CLI Configuration",
    "_config_version: 56",
    "clone_timeout_seconds: 300",
    "# the model",
    "GITHUB_PERSONAL_ACCESS_TOKEN: \"ghp_sample_token\"",
    "- find_issues   # read only",
    "url: \"https://mcp.linear.app/mcp\"",
    "# Text-to-Speech",
    "# voice:",
    "#   auto_tts: false",
];

/// A sandbox with Hermes's folder and this file in it, and a stand-in for
/// `hermes` on the `PATH` that fails if it is ever run.
fn sandbox_with(sample: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, sample);
    install(&sandbox);
    sandbox
}

fn install(sandbox: &Sandbox) {
    sandbox.command("hermes", |_| fail(1, "this stand-in is never to be run"));
}

#[track_caller]
fn assert_nothing_run(sandbox: &Sandbox) {
    assert!(
        sandbox.all_runs().is_empty(),
        "the file is edited, and no command is run: {:?}",
        sandbox.all_runs()
    );
}

/// The lines `init` adds for `launch` in a mapping whose keys are at two
/// spaces.
fn entry_lines(launch: &Launch) -> String {
    let mut lines = format!(
        "  handoff:\n    command: {}\n    args: [\"mcp\"]\n",
        yaml_file::quoted(&launch.command)
    );
    for (name, value) in &launch.env {
        lines.push_str(&format!(
            "    env:\n      {name}: {}\n",
            yaml_file::quoted(value)
        ));
    }
    lines
}

/// The entry of the sandbox's file, as Hermes reads it.
fn entry(sandbox: &Sandbox) -> Option<serde_json::Value> {
    let text = sandbox.read(FILE)?;
    yaml_file::get(&text, &SERVERS)
        .unwrap()
        .map(|found| serde_json::to_value(json_of(&found)).unwrap())
}

fn json_of(json: &handoff_cli::adapters::Json) -> serde_json::Value {
    use handoff_cli::adapters::Json;
    match json {
        Json::Null => serde_json::Value::Null,
        Json::Bool(flag) => serde_json::Value::Bool(*flag),
        Json::Number(text) => serde_json::from_str(text).unwrap(),
        Json::String(text) => serde_json::Value::String(text.clone()),
        Json::Array(items) => items.iter().map(json_of).collect(),
        Json::Object(members) => members
            .iter()
            .map(|(name, value)| (name.clone(), json_of(value)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
    }
}

/// The entry `init` writes for `launch`, as Hermes reads it.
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
fn hermes_is_one_of_the_adapters_under_the_name_of_section_9() {
    assert_eq!(Hermes.name(), NAME);
    assert!(
        handoff_cli::adapters::all()
            .iter()
            .any(|adapter| adapter.name() == NAME)
    );
}

/// Section 9: "Hermes is found by its folder alone: `hermes` is also the
/// command of React Native's JavaScript engine."
#[test]
fn hermes_is_found_by_its_folder_alone() {
    let sandbox = Sandbox::new();
    install(&sandbox);
    assert_eq!(Hermes.detect(sandbox.env()), Detection::Absent);
    let folder = sandbox.folder(".hermes");
    assert_eq!(Hermes.detect(sandbox.env()), Detection::Folder(folder));

    // The folder `HERMES_HOME` names, a profile's among them, and not the
    // default one then.
    let profile = sandbox.folder("elsewhere/.hermes/profiles/coder");
    sandbox.set_var("HERMES_HOME", profile.as_os_str());
    assert_eq!(Hermes.detect(sandbox.env()), Detection::Folder(profile));
    sandbox.set_var("HERMES_HOME", sandbox.path("no-such-folder").as_os_str());
    assert_eq!(Hermes.detect(sandbox.env()), Detection::Absent);
    assert_nothing_run(&sandbox);
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_hermes_a_file_with_other_servers_settings_and_comments() {
    let left = acceptance_17(&sandbox_with(SAMPLE), &Hermes, &KEPT);
    assert!(left.is_empty(), "{left:?}");
    let left = acceptance_17_in_later_runs(&sandbox_with(SAMPLE), &Hermes, &KEPT);
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn e2e_17_hermes_a_file_with_settings_and_no_servers() {
    let sample = "# Hermes\nmodel:\n  default: gpt-5   # mine\nterminal:\n  backend: local\n";
    let kept = ["# Hermes", "# mine", "backend: local"];
    let sandbox = sandbox_with(sample);
    assert!(acceptance_17(&sandbox, &Hermes, &kept).is_empty());
    let sandbox = sandbox_with(sample);
    assert!(acceptance_17_in_later_runs(&sandbox, &Hermes, &kept).is_empty());
}

#[test]
fn e2e_17_hermes_servers_with_nothing_below_them() {
    let sample = "mcp_servers:\n# none yet\nmodel:\n  default: gpt-5\n";
    let sandbox = sandbox_with(sample);
    assert!(acceptance_17(&sandbox, &Hermes, &["# none yet", "default: gpt-5"]).is_empty());
}

#[test]
fn e2e_17_hermes_an_empty_file() {
    for sample in ["", "# nothing set yet\n", "\n\n"] {
        let sandbox = sandbox_with(sample);
        assert!(
            acceptance_17(&sandbox, &Hermes, &[]).is_empty(),
            "{sample:?}"
        );
    }
}

#[test]
fn e2e_17_hermes_a_missing_file_is_created_and_does_not_exist_afterwards() {
    let sandbox = Sandbox::new();
    sandbox.folder(".hermes");
    install(&sandbox);
    assert!(acceptance_17(&sandbox, &Hermes, &[]).is_empty());
    assert!(!sandbox.path(FILE).exists());
}

#[test]
fn e2e_17_hermes_a_file_with_windows_line_endings_and_no_final_line_feed() {
    let sample = "# Hermes\r\nmcp_servers:\r\n  github:\r\n    command: npx\r\nmodel: gpt-5";
    let sandbox = sandbox_with(sample);
    assert!(acceptance_17(&sandbox, &Hermes, &["# Hermes", "command: npx"]).is_empty());
    let sandbox = sandbox_with(sample);
    Hermes.register(sandbox.env(), &sandbox.launch()).unwrap();
    let text = sandbox.read(FILE).unwrap();
    assert_eq!(
        text.matches('\n').count(),
        text.matches("\r\n").count(),
        "{text:?}"
    );
}

#[test]
fn e2e_17_hermes_four_spaces_quoted_keys_and_lists_at_the_keys_own_indentation() {
    let sample = "\"mcp_servers\":\n    github:\n        command: npx\n        args:\n        - -y\n        - server-github\nplugins:\n    enabled:\n    - foo\n";
    let sandbox = sandbox_with(sample);
    assert!(acceptance_17(&sandbox, &Hermes, &["        - server-github", "    - foo"]).is_empty());
    let sandbox = sandbox_with(sample);
    Hermes.register(sandbox.env(), &sandbox.launch()).unwrap();
    let launch = sandbox.launch();
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        format!(
            "\"mcp_servers\":\n    github:\n        command: npx\n        args:\n        - -y\n        - \
             server-github\n    handoff:\n        command: {}\n        args: [\"mcp\"]\nplugins:\n    \
             enabled:\n    - foo\n",
            yaml_file::quoted(&launch.command)
        ),
        "the indentation the file already uses"
    );
}

/// Section 9: "An entry or a skill named `handoff` that `init` did not
/// write is replaced", where it stands, and put back.
#[test]
fn e2e_17_hermes_over_a_server_of_the_persons_own_named_handoff() {
    let own = SAMPLE.replace(
        "  linear:\n",
        "  handoff:\n    # mine\n    url: \"https://mine.example/mcp\"\n    headers:\n      Authorization: \"Bearer MY_OWN_TOKEN\"\n  linear:\n",
    );
    assert_ne!(own, SAMPLE);
    let sandbox = sandbox_with(&own);
    let replaced = acceptance_17_over_the_persons_own(&sandbox, &Hermes, &KEPT);
    assert_eq!(
        replaced.backups,
        [std::path::PathBuf::from(format!("{FILE}{BACKUP_SUFFIX}"))]
    );
    // While `init`'s entry is there, it stands where the person's stood.
    let registered =
        String::from_utf8(replaced.registered[&std::path::PathBuf::from(FILE)].clone()).unwrap();
    let launch = sandbox.launch();
    assert!(
        registered.contains(&format!("{}  linear:\n", entry_lines(&launch))),
        "{registered}"
    );
    assert!(!registered.contains("MY_OWN_TOKEN"));
    assert_nothing_run(&sandbox);
}

/// Section 9: the folder `HERMES_HOME` names, and the entry carries a
/// handoff folder that is not the default one.
#[test]
fn e2e_17_hermes_the_folder_that_hermes_home_names() {
    let sandbox = Sandbox::new();
    install(&sandbox);
    let profile = "profiles/coder/config.yaml";
    sandbox.place(profile, SAMPLE);
    sandbox.set_var("HERMES_HOME", sandbox.path("profiles/coder").as_os_str());
    assert!(acceptance_17(&sandbox, &Hermes, &KEPT).is_empty());

    let launch = sandbox.launch_elsewhere();
    assert_eq!(
        Hermes.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        sandbox
            .read(profile)
            .map(|text| text.contains(&entry_lines(&launch))),
        Some(true)
    );
    assert_eq!(
        yaml_file::get(&sandbox.read(profile).unwrap(), &SERVERS)
            .unwrap()
            .map(|found| json_of(&found)),
        Some(entry_of(&launch))
    );
    assert!(Hermes.verify(sandbox.env(), &launch).is_registered());
    assert!(
        !Hermes
            .verify(sandbox.env(), &sandbox.launch())
            .is_registered()
    );
    assert!(!sandbox.path(FILE).exists(), "~/.hermes is not touched");
}

#[test]
fn a_hermes_home_that_is_not_an_absolute_path_is_left_to_the_person() {
    let sandbox = sandbox_with(SAMPLE);
    sandbox.set_var("HERMES_HOME", "~/.hermes");
    assert_eq!(Hermes.detect(sandbox.env()), Detection::Absent);
    let launch = sandbox.launch();
    let Change::Manual(manual) = Hermes.register(sandbox.env(), &launch).unwrap() else {
        panic!("left to the person");
    };
    assert!(manual.reason.contains("HERMES_HOME"), "{}", manual.reason);
    assert_eq!(manual.entry, document(&SERVERS, &server_entry(&launch)));
    assert!(matches!(
        Hermes.unregister(sandbox.env()).unwrap(),
        Change::Manual(_)
    ));
    assert!(matches!(
        Hermes.verify(sandbox.env(), &launch),
        Verification::Unknown(_)
    ));
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SAMPLE));
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

#[test]
fn init_remove_takes_the_recorded_entry_when_hermes_home_moved_or_is_relative() {
    for value in ["elsewhere/.hermes", "relative/hermes", "~/.hermes", "."] {
        let sandbox = sandbox_with(SAMPLE);
        let own = SAMPLE.replace(
            "  linear:\n",
            "  handoff:\n    command: \"/mine/handoff\"\n    args: [\"mcp\"]\n  linear:\n",
        );
        sandbox.place("elsewhere/.hermes/config.yaml", &own);
        let launch = sandbox.launch();
        assert_eq!(
            Hermes.register(sandbox.env(), &launch).unwrap(),
            Change::Added
        );
        if value == "elsewhere/.hermes" {
            sandbox.set_var("HERMES_HOME", sandbox.path(value));
        } else {
            sandbox.set_var("HERMES_HOME", value);
        }
        assert_eq!(
            Hermes.unregister(&sandbox.later()).unwrap(),
            Change::Removed,
            "{value}"
        );
        assert_eq!(
            sandbox.read("elsewhere/.hermes/config.yaml").as_deref(),
            Some(own.as_str()),
            "{value}"
        );
        assert_eq!(sandbox.read(FILE).as_deref(), Some(SAMPLE), "{value}");
        assert_eq!(sandbox.files().len(), 2, "{value}: no backup is left");
        assert!(
            sandbox.env().record().tools().unwrap().is_empty(),
            "{value}"
        );
        assert_nothing_run(&sandbox);
    }
}

// ----- What the file holds afterwards -----

/// The entry goes after the last server, at their indentation, and every
/// other byte stays where it was.
#[test]
fn the_entry_goes_after_the_last_server_and_every_other_byte_stays() {
    let sandbox = sandbox_with(SAMPLE);
    let launch = sandbox.launch();
    assert_eq!(
        Hermes.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        SAMPLE.replace(
            "        - get_issue\n",
            &format!("        - get_issue\n{}", entry_lines(&launch))
        )
    );
    assert_eq!(entry(&sandbox), Some(entry_of(&launch)));
    assert_eq!(
        sandbox.read(&format!("{FILE}{BACKUP_SUFFIX}")).as_deref(),
        Some(SAMPLE)
    );
    assert_nothing_run(&sandbox);
}

/// An entry that starts the launch is left alone, byte for byte, however
/// it is written, and it is not `init`'s to take out.
#[test]
fn an_entry_that_is_right_is_left_alone_byte_for_byte() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let by_hand = format!(
        "mcp_servers:\n  handoff: {{command: '{}', args: [mcp]}}   # by hand\n  other:\n    \
         command: x\n",
        launch.command
    );
    sandbox.place(FILE, &by_hand);
    install(&sandbox);
    assert_eq!(
        Hermes.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(by_hand.as_str()));
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    assert!(Hermes.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(sandbox.files().len(), 1, "no backup");
    // `init --remove` asks an adapter only when the record names its tool.
}

/// Hermes: "`enabled` | bool | If `false`, Hermes skips the server
/// entirely". The person switched it off, and it stays off.
#[test]
fn an_entry_the_person_switched_off_is_still_the_entry() {
    let sandbox = sandbox_with(SAMPLE);
    let launch = sandbox.launch();
    Hermes.register(sandbox.env(), &launch).unwrap();
    let off = sandbox.read(FILE).unwrap().replace(
        "    args: [\"mcp\"]\n",
        "    args: [\"mcp\"]\n    enabled: false\n",
    );
    sandbox.place(FILE, &off);
    assert_eq!(
        Hermes.register(&sandbox.later(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(off.as_str()));
    let verified = Hermes.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Registered(line) if line.ends_with("switched off with `enabled: false`")),
        "{verified:?}"
    );
    // It is still `init`'s, with a member beside what `init` wrote, and goes.
    assert_eq!(
        Hermes.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SAMPLE));
}

/// An entry `init` wrote earlier, for a binary that has moved since, is
/// replaced, and no backup is written for it.
#[test]
fn an_entry_init_wrote_earlier_is_replaced_and_no_backup_is_written_for_it() {
    let sandbox = sandbox_with(SAMPLE);
    let old = Launch {
        command: "/old/place/handoff".to_owned(),
        args: vec!["mcp".to_owned()],
        env: Vec::new(),
    };
    assert_eq!(Hermes.register(sandbox.env(), &old).unwrap(), Change::Added);
    let launch = sandbox.launch();
    assert_eq!(
        Hermes.register(&sandbox.later(), &launch).unwrap(),
        Change::Replaced
    );
    assert_eq!(entry(&sandbox), Some(entry_of(&launch)));
    assert!(!sandbox.read(FILE).unwrap().contains("/old/place"));
    assert_eq!(
        sandbox.read(&format!("{FILE}{BACKUP_SUFFIX}")).as_deref(),
        Some(SAMPLE),
        "the backup holds the file as it was before the first init"
    );
    assert_eq!(
        Hermes.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SAMPLE));
    assert_eq!(sandbox.files().len(), 1, "no backup is left");
}

/// Where an older backup is in the way, nothing would hold the person's
/// entry, so it is not replaced.
#[test]
fn a_server_of_the_persons_own_is_not_replaced_when_no_backup_can_hold_it() {
    let own = SAMPLE.replace(
        "  linear:\n",
        "  handoff:\n    url: \"https://mine.example\"\n  linear:\n",
    );
    let sandbox = sandbox_with(&own);
    let backup = format!("{FILE}{BACKUP_SUFFIX}");
    sandbox.place(&backup, "what the file was before an earlier init");
    let launch = sandbox.launch();
    let Change::Manual(manual) = Hermes.register(sandbox.env(), &launch).unwrap() else {
        panic!("left to the person");
    };
    assert!(
        manual
            .reason
            .contains(&sandbox.path(&backup).display().to_string()),
        "{}",
        manual.reason
    );
    assert_eq!(manual.entry, document(&SERVERS, &server_entry(&launch)));
    assert_eq!(sandbox.read(FILE).as_deref(), Some(own.as_str()));
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

/// Section 9: Hermes reads `${NAME}` as a variable, so a path that holds
/// `${` is not written, and the person is told why.
#[test]
fn a_path_hermes_would_read_as_a_variable_is_not_written() {
    let sandbox = sandbox_with(SAMPLE);
    for launch in [
        Launch {
            command: "/home/${USER}/.handoff/bin/handoff".to_owned(),
            args: vec!["mcp".to_owned()],
            env: Vec::new(),
        },
        Launch {
            command: "/srv/handoff/bin/handoff".to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![("HANDOFF_HOME".to_owned(), "/srv/${X}".to_owned())],
        },
    ] {
        let Change::Manual(manual) = Hermes.register(sandbox.env(), &launch).unwrap() else {
            panic!("left to the person");
        };
        assert!(manual.reason.contains("${"), "{}", manual.reason);
        assert_eq!(manual.entry, document(&SERVERS, &server_entry(&launch)));
    }
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SAMPLE));
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

/// Section 9: a file in a shape that `init` cannot edit without touching
/// other bytes is left untouched, and the person gets the entry to paste.
/// Nothing is recorded, and no backup is written.
#[test]
fn every_shape_this_program_does_not_edit_is_left_untouched_and_the_entry_is_given() {
    let not_text: &[u8] = b"model: \"\xff\xfe\"\n";
    for refused in [
        "\u{feff}mcp_servers:\n  a:\n    command: x\n".as_bytes(),
        b"%YAML 1.1\n---\nmcp_servers: {}\n",
        b"model: x\n---\nmcp_servers: {}\n",
        b"model: x\n...\n",
        b"mcp_servers:\n\tgithub:\n\t\tcommand: npx\n",
        b"model:\n  prompt: \"a long prompt\n    on two lines\"\n",
        b"mcp_servers:\n  github: {command: npx,\n    args: []}\n",
        b"? complex\n: key\n",
        b"model: a\nmodel: ghp_sample_token\n",
        b"base: &base\n  command: x\n<<: *base\n",
        b"model:\n  notes: |+\n    kept\n\n",
        b"  model: indented\n",
        b"- a list at the top\n",
        b"{mcp_servers: {}}\n",
        b"mcp_servers: {}\n",
        b"mcp_servers: none\n",
        b"mcp_servers: &servers\n  github:\n    command: npx\n",
        b"mcp_servers: !!map\n  github:\n    command: npx\n",
        b"mcp_servers:\n  - github\n",
        b"mcp_servers:\n  handoff: &h\n    command: x\nother: *h\n",
        b"mcp_servers:\n  github:\n    command: npx\n   bad: indentation\n",
        not_text,
    ] {
        let sandbox = sandbox_with("");
        sandbox.place(FILE, refused);
        let launch = sandbox.launch();
        let change = Hermes.register(sandbox.env(), &launch).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{:?}: {change:?}", String::from_utf8_lossy(refused));
        };
        assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
        assert!(
            !manual.reason.contains("ghp_sample_token"),
            "{}",
            manual.reason
        );
        assert_eq!(manual.entry, document(&SERVERS, &server_entry(&launch)));
        assert_eq!(
            std::fs::read(sandbox.path(FILE)).unwrap(),
            refused,
            "untouched: {:?}",
            String::from_utf8_lossy(refused)
        );
        assert_eq!(sandbox.files().len(), 1, "no backup and no temporary file");
        assert!(sandbox.env().record().tools().unwrap().is_empty());
        let verified = Hermes.verify(sandbox.env(), &launch);
        assert!(!verified.is_registered(), "{verified:?}");
        assert!(!verified.detail().contains("ghp_sample_token"));
        assert_nothing_run(&sandbox);
    }
}

/// What the entry to paste holds reads, for Hermes, as what `init` writes.
#[test]
fn the_entry_to_paste_is_the_entry_init_writes() {
    let sandbox = Sandbox::new();
    for launch in [sandbox.launch(), sandbox.launch_elsewhere()] {
        let pasted = document(&SERVERS, &server_entry(&launch));
        assert_eq!(
            yaml_file::get(&pasted, &SERVERS)
                .unwrap()
                .map(|found| json_of(&found)),
            Some(entry_of(&launch))
        );
    }
}

// ----- While the file changes -----

/// What Hermes saves while `init` edits the file is kept: the edit starts
/// over from the file as it is, and gives up after three tries.
#[test]
fn what_hermes_saves_while_init_edits_the_file_is_kept() {
    let sandbox = sandbox_with(SAMPLE);
    let launch = sandbox.launch();
    let saved = format!("{SAMPLE}# saved just now\n");
    let once = AtomicBool::new(false);
    let env = {
        let saved = saved.clone();
        sandbox.pausing(move |path| {
            if !once.swap(true, Ordering::SeqCst) {
                std::fs::write(path, &saved).unwrap();
            }
        })
    };
    assert_eq!(Hermes.register(&env, &launch).unwrap(), Change::Added);
    let text = sandbox.read(FILE).unwrap();
    assert!(text.ends_with("# saved just now\n"), "{text}");
    assert!(text.contains(&entry_lines(&launch)), "{text}");
    assert_eq!(
        Hermes.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(saved.as_str()));

    let sandbox = sandbox_with(SAMPLE);
    let saves = Arc::new(AtomicUsize::new(0));
    let env = {
        let saves = Arc::clone(&saves);
        sandbox.pausing(move |path| {
            let number = saves.fetch_add(1, Ordering::SeqCst);
            std::fs::write(path, format!("{SAMPLE}# save {number}\n")).unwrap();
        })
    };
    let Change::Manual(manual) = Hermes.register(&env, &launch).unwrap() else {
        panic!("left to the person");
    };
    assert!(manual.reason.contains("kept changing"), "{}", manual.reason);
    assert_eq!(saves.load(Ordering::SeqCst), 3);
    assert_eq!(sandbox.read(FILE).unwrap(), format!("{SAMPLE}# save 2\n"));
    assert_eq!(sandbox.files().len(), 1, "no backup and no temporary file");
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

// ----- Removing -----

/// What the person changed after registering stays when the entry goes.
#[test]
fn what_the_person_changed_after_registering_is_kept_when_the_entry_is_removed() {
    let sandbox = sandbox_with(SAMPLE);
    Hermes.register(sandbox.env(), &sandbox.launch()).unwrap();
    let changed = format!(
        "# A note above.\n{}  mine:\n    command: \"mine\"\n",
        sandbox.read(FILE).unwrap().replace(
            "# =============================================================================\n# Text-to-Speech",
            "# =============================================================================\n# Speech"
        )
    );
    sandbox.place(FILE, &changed);
    assert_eq!(
        Hermes.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    let text = sandbox.read(FILE).unwrap();
    assert!(text.starts_with("# A note above.\n"), "{text}");
    assert!(text.ends_with("  mine:\n    command: \"mine\"\n"), "{text}");
    assert!(text.contains("# Speech\n"), "{text}");
    assert_eq!(entry(&sandbox), None);
    assert_eq!(
        sandbox.read(&format!("{FILE}{BACKUP_SUFFIX}")).as_deref(),
        Some(SAMPLE),
        "the backup stays: the file is not what it holds"
    );
}

/// A member the person put beside what `init` wrote leaves the entry
/// `init`'s, and it goes with it: by its lines, since the bytes that were
/// put in are no longer one piece.
#[test]
fn a_member_the_person_added_inside_inits_entry_goes_with_it() {
    let sandbox = sandbox_with(SAMPLE);
    let launch = sandbox.launch();
    Hermes.register(sandbox.env(), &launch).unwrap();
    let changed = sandbox.read(FILE).unwrap().replace(
        &format!("    command: {}\n", yaml_file::quoted(&launch.command)),
        &format!(
            "    timeout: 30\n    command: {}\n",
            yaml_file::quoted(&launch.command)
        ),
    );
    sandbox.place(FILE, &changed);
    assert!(Hermes.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        Hermes.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SAMPLE));
}

/// Section 9: "a part a person had in place stays". An entry `init` wrote
/// that the person made start something else is theirs.
#[test]
fn a_change_the_person_made_to_inits_entry_is_left_by_init_remove() {
    let sandbox = sandbox_with(SAMPLE);
    let launch = sandbox.launch();
    Hermes.register(sandbox.env(), &launch).unwrap();
    let changed = sandbox
        .read(FILE)
        .unwrap()
        .replace(&yaml_file::quoted(&launch.command), "\"/my/own/handoff\"");
    sandbox.place(FILE, &changed);
    let Change::Manual(manual) = Hermes.unregister(&sandbox.later()).unwrap() else {
        panic!("left to the person");
    };
    assert!(
        manual.reason.contains("was changed since"),
        "{}",
        manual.reason
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(changed.as_str()));
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "forgotten"
    );
}

/// Without a record, an entry named `handoff` goes by its lines, and other
/// names stay.
#[test]
fn an_entry_is_removed_also_without_a_record_and_other_names_stay() {
    let by_hand = "mcp_servers:\n  handoff:\n    command: /somewhere/handoff\n    args: [mcp]\n  handoff-dev:\n    command: cargo\n";
    let sandbox = sandbox_with(by_hand);
    assert_eq!(Hermes.unregister(sandbox.env()).unwrap(), Change::Removed);
    assert_eq!(
        sandbox.read(FILE).as_deref(),
        Some("mcp_servers:\n  handoff-dev:\n    command: cargo\n")
    );
    assert_nothing_run(&sandbox);
}

/// Section 9: "A file or a container that `init` created and that holds
/// nothing else afterwards goes with them." A comment the person wrote into
/// it since is something else, and stays.
#[test]
fn a_file_init_created_stays_with_what_the_person_wrote_into_it() {
    let sandbox = Sandbox::new();
    sandbox.folder(".hermes");
    install(&sandbox);
    Hermes.register(sandbox.env(), &sandbox.launch()).unwrap();
    let with_note = format!("# my notes\n{}", sandbox.read(FILE).unwrap());
    sandbox.place(FILE, &with_note);
    assert_eq!(
        Hermes.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some("# my notes\n"));
}

#[test]
fn where_there_is_nothing_to_remove_nothing_is_written() {
    let sandbox = Sandbox::new();
    install(&sandbox);
    assert_eq!(
        Hermes.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert!(sandbox.files().is_empty() && sandbox.folders().is_empty());
    sandbox.place(FILE, SAMPLE);
    assert_eq!(
        Hermes.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SAMPLE));
    assert_eq!(sandbox.files().len(), 1, "no backup of a file left alone");
}

#[cfg(unix)]
#[test]
fn a_file_that_was_there_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = sandbox_with(SAMPLE);
    let path = sandbox.path(FILE);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    Hermes.register(sandbox.env(), &sandbox.launch()).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o640);
}

// ----- Verifying -----

/// `verify` reads the file and changes nothing, and says what it found.
#[test]
fn verify_says_where_it_looked_and_changes_nothing() {
    let sandbox = sandbox_with(SAMPLE);
    let launch = sandbox.launch();
    let file = sandbox.path(FILE).display().to_string();
    let before = sandbox.files();
    assert_eq!(
        Hermes.verify(sandbox.env(), &launch),
        Verification::NotRegistered(format!("{file} has no server named handoff"))
    );
    let other = SAMPLE.replace(
        "  linear:\n",
        "  handoff:\n    command: \"/else/handoff\"\n    args: [\"mcp\"]\n  linear:\n",
    );
    sandbox.place(FILE, &other);
    let verified = Hermes.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Different(line) if line.ends_with("it starts /else/handoff mcp")),
        "{verified:?}"
    );
    let remote = SAMPLE.replace(
        "  linear:\n",
        "  handoff:\n    url: \"https://mine.example/mcp\"\n  linear:\n",
    );
    sandbox.place(FILE, &remote);
    let verified = Hermes.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Different(line) if line.ends_with("reached by `url`")),
        "{verified:?}"
    );
    sandbox.place(FILE, SAMPLE);
    assert_eq!(sandbox.files(), before);
    std::fs::remove_file(sandbox.path(FILE)).unwrap();
    assert_eq!(
        Hermes.verify(sandbox.env(), &launch),
        Verification::NotRegistered(format!("{file} is not there"))
    );
    assert_nothing_run(&sandbox);
}

#[test]
fn verify_finds_an_entry_that_sets_other_variables_different() {
    let sandbox = sandbox_with(SAMPLE);
    let launch = Launch {
        env: vec![("HANDOFF_HOME".to_owned(), "/srv/handoff".to_owned())],
        ..sandbox.launch()
    };
    Hermes.register(sandbox.env(), &sandbox.launch()).unwrap();
    let verified = Hermes.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Different(line) if line.contains("environment variables")),
        "{verified:?}"
    );
}
