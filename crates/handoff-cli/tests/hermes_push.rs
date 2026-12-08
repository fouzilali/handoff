//! The plugin that tells a session of Hermes Agent that a message waits,
//! as `init` installs it, takes it out and checks it (section 10, Notices,
//! item 8; section 9, Agent tool adapters; section 12, acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with `~/.hermes` in it and a sample `config.yaml`. No real Hermes is run
//! and no real configuration is read. What the plugin does once Hermes runs
//! it is tested in `tests/hermes_plugin.rs`.

#[path = "support/adapters.rs"]
mod support;

use std::path::{Path, PathBuf};

use handoff_cli::adapters::hermes::Hermes;
use handoff_cli::adapters::hermes_push::{self, MANIFEST, NAME, PLUGIN, config_snippet, settings};
use handoff_cli::adapters::yaml_file;
use handoff_cli::adapters::{Adapter, Change, Json, Launch, Verification};
use support::{BACKUP_SUFFIX, Sandbox};

const FILE: &str = ".hermes/config.yaml";
const FOLDER: &str = ".hermes/plugins/handoff";

/// A file as Hermes's installer seeds it: the plugins section with a
/// comment and a setting, and servers.
const SAMPLE: &str = r#"# Hermes Agent CLI Configuration
_config_version: 56

# =============================================================================
# Plugin Installation
# =============================================================================
plugins:
  # Deadline for each Git clone. Default: 300
  clone_timeout_seconds: 300

model:
  default: "anthropic/claude-opus-4.6"   # the model

mcp_servers:
  github:
    command: "npx"
    args: ["-y", "@modelcontextprotocol/server-github"]
"#;

fn sandbox_with(sample: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, sample);
    sandbox.command("hermes", |_| support::fail(1, "never to be run"));
    sandbox
}

/// The folder of the notices of the sandbox's handoff folder.
fn notices(sandbox: &Sandbox) -> PathBuf {
    sandbox.handoff().state_dir().join("notices")
}

fn add(sandbox: &Sandbox) -> Change {
    hermes_push::add(sandbox.env(), &sandbox.launch(), &notices(sandbox)).unwrap()
}

fn verify(sandbox: &Sandbox) -> Verification {
    hermes_push::verify(sandbox.env(), &sandbox.launch(), &notices(sandbox))
}

/// Everything in the home directory, the handoff folder left out.
fn files(sandbox: &Sandbox) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    sandbox.files()
}

#[track_caller]
fn assert_installed(sandbox: &Sandbox) {
    let folder = sandbox.path(FOLDER);
    assert_eq!(
        std::fs::read_to_string(folder.join("plugin.yaml")).unwrap(),
        MANIFEST
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("__init__.py")).unwrap(),
        PLUGIN
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("handoff.json")).unwrap(),
        settings(&sandbox.launch(), &notices(sandbox))
    );
    let config = sandbox.read(FILE).unwrap();
    assert_eq!(
        yaml_file::list(&config, &["plugins", "enabled"]).unwrap(),
        Some(vec![Json::string("handoff")])
    );
    assert_eq!(
        yaml_file::get(&config, &["plugins", "entries", "handoff"]).unwrap(),
        Some(Json::Object(vec![(
            "allow_gateway_injection".to_owned(),
            Json::Bool(true)
        )]))
    );
    assert!(verify(sandbox).is_registered(), "{:?}", verify(sandbox));
}

/// Section 12, acceptance test 17, for the plugin: installing twice is
/// installing once, and taking it out leaves every file as it was, byte for
/// byte, with no backup, no plugin folder and nothing in the record.
#[test]
fn e2e_17_the_plugin_is_installed_once_and_taken_out_to_the_byte() {
    let sandbox = sandbox_with(SAMPLE);
    let before = files(&sandbox);
    let folders_before = sandbox.folders();
    assert!(!verify(&sandbox).is_registered());

    assert_eq!(add(&sandbox), Change::Added);
    assert_installed(&sandbox);
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        SAMPLE.replace(
            "  clone_timeout_seconds: 300\n",
            "  clone_timeout_seconds: 300\n  enabled:\n    - handoff\n  entries:\n    handoff:\n      allow_gateway_injection: true\n"
        ),
        "the two switches go into the plugins section, and every other byte stays"
    );
    assert_eq!(
        sandbox.read(&format!("{FILE}{BACKUP_SUFFIX}")).as_deref(),
        Some(SAMPLE)
    );
    assert_eq!(sandbox.env().record().tools().unwrap(), [NAME]);
    let once = files(&sandbox);

    // Twice is once, in a later run too.
    assert_eq!(
        hermes_push::add(&sandbox.later(), &sandbox.launch(), &notices(&sandbox)).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(files(&sandbox), once);

    // Out again, in a later run.
    assert_eq!(
        hermes_push::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(files(&sandbox), before, "every file is what it was");
    assert_eq!(
        sandbox.folders(),
        folders_before,
        "the plugin's folders are gone"
    );
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    assert!(
        sandbox
            .env()
            .record()
            .touched(&sandbox.path(FILE))
            .unwrap()
            .is_none()
    );
    assert!(!verify(&sandbox).is_registered());
    assert_eq!(
        hermes_push::remove(&sandbox.later()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(files(&sandbox), before);
    assert!(sandbox.all_runs().is_empty(), "no command of Hermes is run");
}

/// The server and the plugin's switches are parts of one `config.yaml`.
/// Whichever goes first, the file is what it was once both are out, and the
/// backup goes with the last of them.
#[test]
fn e2e_17_the_server_and_the_plugin_share_one_file() {
    for plugin_first in [true, false] {
        let sandbox = sandbox_with(SAMPLE);
        let before = files(&sandbox);
        assert_eq!(
            Hermes.register(sandbox.env(), &sandbox.launch()).unwrap(),
            Change::Added
        );
        assert_eq!(add(&sandbox), Change::Added);
        assert_installed(&sandbox);
        assert!(
            Hermes
                .verify(sandbox.env(), &sandbox.launch())
                .is_registered()
        );
        let once = files(&sandbox);
        assert_eq!(
            Hermes
                .register(&sandbox.later(), &sandbox.launch())
                .unwrap(),
            Change::AlreadyRight
        );
        assert_eq!(add(&sandbox), Change::AlreadyRight);
        assert_eq!(files(&sandbox), once);

        let later = sandbox.later();
        if plugin_first {
            assert_eq!(hermes_push::remove(&later).unwrap(), Change::Removed);
            assert!(
                sandbox.read(&format!("{FILE}{BACKUP_SUFFIX}")).is_some(),
                "the server is still in the file, so its backup stays"
            );
            assert_eq!(Hermes.unregister(&later).unwrap(), Change::Removed);
        } else {
            assert_eq!(Hermes.unregister(&later).unwrap(), Change::Removed);
            assert!(sandbox.read(&format!("{FILE}{BACKUP_SUFFIX}")).is_some());
            assert_eq!(hermes_push::remove(&later).unwrap(), Change::Removed);
        }
        assert_eq!(files(&sandbox), before, "plugin first: {plugin_first}");
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }
}

/// Section 10, Notices, item 8: what Python made of `__init__.py` goes with
/// it, and the folder with them.
#[test]
fn the_cache_python_made_of_the_plugin_goes_with_it() {
    let sandbox = sandbox_with(SAMPLE);
    let before = files(&sandbox);
    let folders_before = sandbox.folders();
    add(&sandbox);
    // Hermes imported the plugin.
    sandbox.place(
        &format!("{FOLDER}/__pycache__/__init__.cpython-311.pyc"),
        b"bytecode",
    );
    assert_eq!(
        hermes_push::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(files(&sandbox), before);
    assert_eq!(sandbox.folders(), folders_before);

    // Something else in the folder is not `init`'s: it stays, and so does
    // the folder.
    add(&sandbox);
    sandbox.place(&format!("{FOLDER}/notes.txt"), "mine");
    assert_eq!(
        hermes_push::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox.read(&format!("{FOLDER}/notes.txt")).as_deref(),
        Some("mine")
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SAMPLE));
}

/// A `config.yaml` that does not exist is created with the switches, and
/// goes again.
#[test]
fn e2e_17_a_missing_config_is_created_and_does_not_exist_afterwards() {
    let sandbox = Sandbox::new();
    sandbox.folder(".hermes");
    let before = files(&sandbox);
    let folders_before = sandbox.folders();
    assert_eq!(add(&sandbox), Change::Added);
    assert_installed(&sandbox);
    assert_eq!(
        sandbox.read(FILE).as_deref(),
        Some(
            "plugins:\n  enabled:\n    - handoff\n  entries:\n    handoff:\n      allow_gateway_injection: true\n"
        )
    );
    assert_eq!(
        hermes_push::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(files(&sandbox), before);
    assert_eq!(sandbox.folders(), folders_before);
}

/// Section 9: settings of the person's own for a plugin named `handoff`
/// are replaced where they stand, kept by the backup and the record, and
/// put back.
#[test]
fn e2e_17_settings_of_the_persons_own_are_replaced_and_put_back() {
    let own = SAMPLE.replace(
        "  clone_timeout_seconds: 300\n",
        "  clone_timeout_seconds: 300\n  enabled:\n    - foo\n  entries:\n    handoff:\n      allow_gateway_injection: false   # mine\n      token: \"MY_OWN_TOKEN\"\n    foo:\n      x: 1\n",
    );
    let sandbox = sandbox_with(&own);
    let before = files(&sandbox);
    let backup = sandbox.path(&format!("{FILE}{BACKUP_SUFFIX}"));
    assert_eq!(
        add(&sandbox),
        Change::ReplacedAfterBackup(vec![backup.clone()])
    );
    let config = sandbox.read(FILE).unwrap();
    assert!(!config.contains("MY_OWN_TOKEN"), "{config}");
    assert!(
        config.contains("  enabled:\n    - foo\n    - handoff\n  entries:\n    handoff:\n      allow_gateway_injection: true\n    foo:\n"),
        "{config}"
    );
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), own);
    assert!(verify(&sandbox).is_registered());
    assert_eq!(add(&sandbox), Change::AlreadyRight);

    assert_eq!(
        hermes_push::remove(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(
        files(&sandbox),
        before,
        "the person's own settings are back"
    );
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

/// The person's own settings for the plugin are replaced also when the
/// server was written to the same file first: the backup holds them.
#[test]
fn settings_of_the_persons_own_are_replaced_after_the_server_went_into_the_file() {
    let own = SAMPLE.replace(
        "  clone_timeout_seconds: 300\n",
        "  clone_timeout_seconds: 300\n  entries:\n    handoff:\n      allow_gateway_injection: false\n",
    );
    let sandbox = sandbox_with(&own);
    let before = files(&sandbox);
    Hermes.register(sandbox.env(), &sandbox.launch()).unwrap();
    let backup = sandbox.path(&format!("{FILE}{BACKUP_SUFFIX}"));
    assert_eq!(add(&sandbox), Change::ReplacedAfterBackup(vec![backup]));
    Hermes.unregister(&sandbox.later()).unwrap();
    assert_eq!(
        hermes_push::remove(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(files(&sandbox), before);
}

/// An earlier plugin, for a binary that has moved since, is replaced, and
/// what was installed then goes when the plugin goes.
#[test]
fn an_earlier_plugin_is_replaced() {
    let sandbox = sandbox_with(SAMPLE);
    let before = files(&sandbox);
    let old = Launch {
        command: "/old/place/handoff".to_owned(),
        args: vec!["mcp".to_owned()],
        env: Vec::new(),
    };
    assert_eq!(
        hermes_push::add(sandbox.env(), &old, &notices(&sandbox)).unwrap(),
        Change::Added
    );
    assert_eq!(add(&sandbox), Change::Replaced);
    assert_installed(&sandbox);
    assert_eq!(
        hermes_push::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(files(&sandbox), before);
}

/// `handoff.json` carries a handoff folder that is not the default one.
#[test]
fn a_handoff_folder_that_is_not_the_default_one_is_carried_in_the_settings() {
    let sandbox = sandbox_with(SAMPLE);
    let launch = sandbox.launch_elsewhere();
    let folder_of_notices = Path::new("/srv/handoff/state/notices");
    assert_eq!(
        hermes_push::add(sandbox.env(), &launch, folder_of_notices).unwrap(),
        Change::Added
    );
    let written: serde_json::Value =
        serde_json::from_str(&sandbox.read(&format!("{FOLDER}/handoff.json")).unwrap()).unwrap();
    assert_eq!(
        written,
        serde_json::json!({
            "command": [launch.command, "notify", "--for", "hermes"],
            "env": { "HANDOFF_HOME": launch.env[0].1 },
            "notices": "/srv/handoff/state/notices",
        })
    );
    assert!(hermes_push::verify(sandbox.env(), &launch, folder_of_notices).is_registered());
    assert!(
        !verify(&sandbox).is_registered(),
        "another launch is another plugin"
    );
}

// ----- What is left to the person -----

#[track_caller]
fn assert_left_alone(sandbox: &Sandbox, before: &std::collections::BTreeMap<PathBuf, Vec<u8>>) {
    assert_eq!(&files(sandbox), before, "nothing was written");
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

/// "A `plugins.disabled` that names `handoff` is the person's choice".
#[test]
fn a_config_that_keeps_the_plugin_off_is_left_alone() {
    for disabled in [
        "plugins:\n  disabled:\n    - handoff\n",
        "plugins:\n  enabled: [handoff]\n  disabled: [handoff]\n",
    ] {
        let sandbox = sandbox_with(disabled);
        let before = files(&sandbox);
        let Change::Manual(manual) = add(&sandbox) else {
            panic!("left to the person");
        };
        assert!(
            manual.reason.contains("plugins.disabled"),
            "{}",
            manual.reason
        );
        assert_eq!(manual.entry, config_snippet());
        assert_left_alone(&sandbox, &before);
        assert!(matches!(verify(&sandbox), Verification::NotRegistered(_)));
    }
}

/// "A folder `plugins/handoff` that `init` did not write is another plugin
/// of that name, which no backup can hold".
#[test]
fn a_plugin_folder_init_did_not_install_is_left_alone() {
    let sandbox = sandbox_with(SAMPLE);
    sandbox.place(
        &format!("{FOLDER}/__init__.py"),
        "# someone else's plugin\n",
    );
    let before = files(&sandbox);
    let Change::Manual(manual) = add(&sandbox) else {
        panic!("left to the person");
    };
    assert!(
        manual.reason.contains("did not install"),
        "{}",
        manual.reason
    );
    assert_left_alone(&sandbox, &before);
    assert_eq!(
        hermes_push::remove(&sandbox.later()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(files(&sandbox), before);
}

/// "When `init` could only register `npx -y @handoffmd/cli mcp`, there is
/// no fixed path to run, and `init` installs no plugin."
#[test]
fn without_the_installed_binary_no_plugin_is_installed() {
    let sandbox = sandbox_with(SAMPLE);
    let before = files(&sandbox);
    let npx = Launch::npx(sandbox.handoff());
    let Change::Manual(manual) = hermes_push::add(sandbox.env(), &npx, &notices(&sandbox)).unwrap()
    else {
        panic!("left to the person");
    };
    assert!(manual.reason.contains("no fixed path"), "{}", manual.reason);
    assert_left_alone(&sandbox, &before);
}

/// A `config.yaml` that cannot take the switches leaves nothing installed,
/// and the person gets the lines to paste.
#[test]
fn a_config_that_cannot_take_the_switches_leaves_nothing_installed() {
    for refused in [
        "plugins:\n  enabled: [foo]\n",
        "plugins: {enabled: []}\n",
        "plugins:\n  entries: {other: {x: 1}}\n",
        "plugins:\n  enabled:\n\t- foo\n",
        "plugins:\n  entries:\n    handoff: &mine\n      allow_gateway_injection: false\n",
    ] {
        let sandbox = sandbox_with(refused);
        let before = files(&sandbox);
        let Change::Manual(manual) = add(&sandbox) else {
            panic!("{refused:?}: left to the person");
        };
        assert_eq!(manual.entry, config_snippet(), "{refused:?}");
        assert_left_alone(&sandbox, &before);
        assert!(!sandbox.path(FOLDER).exists(), "{refused:?}");
    }
}

/// Section 9: "a part a person had in place stays". A file of the plugin
/// the person changed is theirs.
#[test]
fn a_plugin_file_the_person_changed_stays() {
    let sandbox = sandbox_with(SAMPLE);
    add(&sandbox);
    let changed = format!("{PLUGIN}\n# mine\n");
    sandbox.place(&format!("{FOLDER}/__init__.py"), &changed);
    let Change::Manual(manual) = hermes_push::remove(&sandbox.later()).unwrap() else {
        panic!("left to the person");
    };
    assert!(
        manual.reason.contains("was changed since"),
        "{}",
        manual.reason
    );
    assert_eq!(
        sandbox.read(&format!("{FOLDER}/__init__.py")).as_deref(),
        Some(changed.as_str())
    );
    assert!(!sandbox.path(&format!("{FOLDER}/handoff.json")).exists());
    assert!(!sandbox.path(&format!("{FOLDER}/plugin.yaml")).exists());
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SAMPLE));
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "forgotten"
    );

    // A later `init` does not take it for its own.
    let Change::Manual(_) = add(&sandbox) else {
        panic!("left to the person");
    };
}

// ----- Verifying -----

#[test]
fn verify_says_what_is_missing_and_changes_nothing() {
    let sandbox = sandbox_with(SAMPLE);
    let folder = sandbox.path(FOLDER);
    let config = sandbox.path(FILE);
    assert_eq!(
        verify(&sandbox),
        Verification::NotRegistered(format!(
            "{} is not there",
            folder.join("plugin.yaml").display()
        ))
    );
    add(&sandbox);
    let installed = files(&sandbox);
    assert_eq!(
        verify(&sandbox),
        Verification::Registered(format!(
            "the plugin is in {}, and {} turns it on",
            folder.display(),
            config.display()
        ))
    );

    let switched = |from: &str, to: &str| {
        sandbox.place(FILE, sandbox.read(FILE).unwrap().replace(from, to));
        let found = verify(&sandbox);
        sandbox.place(FILE, &installed[&PathBuf::from(FILE)]);
        found
    };
    assert!(matches!(
        switched("    - handoff\n", "    - other\n"),
        Verification::NotRegistered(line) if line.contains("plugins.enabled")
    ));
    assert!(matches!(
        switched("allow_gateway_injection: true", "allow_gateway_injection: false"),
        Verification::NotRegistered(line) if line.contains("allow_gateway_injection")
    ));
    assert!(matches!(
        switched("  entries:\n", "  disabled:\n    - handoff\n  entries:\n"),
        Verification::Different(line) if line.contains("plugins.disabled")
    ));
    sandbox.place(&format!("{FOLDER}/__init__.py"), "# another\n");
    assert!(matches!(verify(&sandbox), Verification::Different(_)));
    sandbox.place(&format!("{FOLDER}/__init__.py"), PLUGIN);
    assert_eq!(files(&sandbox), installed);
    assert!(sandbox.all_runs().is_empty());
}

/// The plugin and its manifest are what the binary carries: Python's
/// standard library and Hermes's plugin API alone.
#[test]
fn the_plugin_uses_the_standard_library_and_hermes_alone() {
    let imports: Vec<&str> = PLUGIN
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("import ") || line.starts_with("from "))
        .collect();
    assert_eq!(
        imports,
        [
            "import json",
            "import logging",
            "import os",
            "import subprocess",
            "import threading",
            "from gateway.session_context import get_session_env",
        ]
    );
    // It runs nothing but the command `handoff.json` names, and never a
    // shell, and calls no tool: Hermes's plugin API calls a tool with
    // `ctx.call_mcp` or `ctx.dispatch_tool`.
    assert!(!PLUGIN.contains("shell=True"));
    for call in [
        "call_mcp",
        "dispatch_tool",
        "handoff_accept",
        "handoff_send",
        "handoff_reply",
    ] {
        assert!(!PLUGIN.contains(call), "{call}");
    }
    assert_eq!(PLUGIN.matches("subprocess.run(").count(), 1);
    assert!(MANIFEST.starts_with("name: handoff\n"));
}
