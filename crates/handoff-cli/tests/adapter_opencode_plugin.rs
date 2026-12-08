//! The plugin that puts the notices into an open OpenCode session, as `init`
//! installs it, records it and takes it out again (section 10, Notices,
//! item 7; section 9, Agent tool adapters; section 12, acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with OpenCode's folder `~/.config/opencode` in it. No real OpenCode is
//! run and no real configuration is read. What the plugin does once
//! OpenCode runs it is tested under Node in `tests/opencode_plugin.rs`.

#[path = "support/adapters.rs"]
mod support;

use std::path::Path;

use handoff_cli::adapters::opencode::OpenCode;
use handoff_cli::adapters::opencode_plugin::{self, NAME, SOURCE, plugin_file, text_for};
use handoff_cli::adapters::{
    Adapter, AdapterError, Change, Detection, Env, Launch, Note, Verification,
};
use support::{
    Sandbox, acceptance_17, acceptance_17_in_later_runs, acceptance_17_over_the_persons_own, ok,
};

/// The plugin's file, inside the home directory.
const FILE: &str = ".config/opencode/plugins/handoff.js";

/// Its backup.
const BACKUP: &str = ".config/opencode/plugins/handoff.js.handoff-backup";

/// OpenCode's global file, which the plugin leaves alone.
const CONFIG: &str = ".config/opencode/opencode.json";

const CONFIG_SAMPLE: &str = "{\n  \"$schema\": \"https://opencode.ai/config.json\",\n  \"theme\": \
\"opencode\"\n}\n";

/// A plugin of the person's own, in the same folder.
const OTHER_PLUGIN: &str = "export default { id: \"concise\", setup() {} }\n";

/// The plugin as an adapter, so that the checks of acceptance test 17 run
/// on it as they run on a tool.
struct Plugin;

impl Adapter for Plugin {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        OpenCode.detect(env)
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        opencode_plugin::add(env, launch)
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        opencode_plugin::remove(env)
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        opencode_plugin::verify(env, launch)
    }
}

/// A sandbox with OpenCode's folder, its global file, and a plugin of the
/// person's own.
fn opencode() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.place(CONFIG, CONFIG_SAMPLE);
    sandbox.place(".config/opencode/plugins/concise.js", OTHER_PLUGIN);
    sandbox
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_opencode_plugin_beside_the_persons_own_plugins() {
    let sandbox = opencode();
    let created = acceptance_17(
        &sandbox,
        &Plugin,
        &["\"theme\": \"opencode\"", "id: \"concise\""],
    );
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE), None);
    assert_eq!(
        sandbox
            .read(".config/opencode/plugins/concise.js")
            .as_deref(),
        Some(OTHER_PLUGIN)
    );
    assert_eq!(sandbox.read(CONFIG).as_deref(), Some(CONFIG_SAMPLE));
}

/// Section 9: "A file or a container that `init` created and that holds
/// nothing else afterwards goes with them": the folder `plugins` goes, and
/// OpenCode's folder, which was there, stays.
#[test]
fn e2e_17_opencode_plugin_in_later_runs_where_there_was_no_plugins_folder() {
    let sandbox = Sandbox::new();
    sandbox.place(CONFIG, CONFIG_SAMPLE);
    let created = acceptance_17_in_later_runs(&sandbox, &Plugin, &["\"theme\": \"opencode\""]);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(
        sandbox.folders(),
        [Path::new(".config"), Path::new(".config/opencode")]
    );
}

/// Section 9: "An entry, a skill or a plugin named `handoff` that `init`
/// did not write is replaced. `init` says so and names the backup that holds
/// it. The record keeps what was replaced, and `init --remove` puts it back".
#[test]
fn e2e_17_opencode_plugin_over_a_plugin_of_the_persons_own_named_handoff() {
    let sandbox = opencode();
    let own = "// My own handoff.\nexport default { id: \"my-handoff\", setup() {} }\n";
    sandbox.place(FILE, own);
    let seen = acceptance_17_over_the_persons_own(&sandbox, &Plugin, &["id: \"concise\""]);
    assert_eq!(seen.backups, [Path::new(BACKUP)]);
    assert_eq!(seen.registered[Path::new(BACKUP)], own.as_bytes());
    assert_eq!(seen.removed[Path::new(FILE)], own.as_bytes());
    assert!(!seen.removed.contains_key(Path::new(BACKUP)));
}

// ----- What is written -----

/// Section 10, item 7: the file is the plugin with the binary, the folder's
/// variable and the notices of the handoff folder filled in.
#[test]
fn the_plugin_holds_this_handoffs_binary_and_notices() {
    let sandbox = opencode();
    let launch = sandbox.launch();
    assert_eq!(
        opencode_plugin::add(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let written = sandbox.read(FILE).unwrap();
    assert_eq!(Some(written.clone()), text_for(&launch));
    let line = format!(
        "const HANDOFF = {{\"command\": {}, \"environment\": {{}}, \"notices\": {}}}\n",
        serde_json::Value::from(launch.command.clone()),
        serde_json::Value::from(
            sandbox
                .handoff()
                .state_dir()
                .join("notices")
                .to_str()
                .unwrap()
        )
    );
    assert!(written.contains(&line), "{written}");
    assert_eq!(
        plugin_file(sandbox.env()),
        Some(sandbox.path(FILE)),
        "in OpenCode's folder `plugins`"
    );
    let Verification::Registered(detail) = opencode_plugin::verify(sandbox.env(), &launch) else {
        panic!("registered");
    };
    assert_eq!(
        detail,
        format!(
            "{} runs {} notify --for opencode",
            sandbox.path(FILE).display(),
            launch.command
        )
    );

    // A handoff folder that is not the default one is carried in the
    // plugin's environment, and its notices are that folder's.
    let elsewhere = sandbox.launch_elsewhere();
    let folder = &elsewhere.env[0].1;
    let text = text_for(&elsewhere).unwrap();
    assert!(text.contains(&format!(
        "\"environment\": {{\"HANDOFF_HOME\": {}}}",
        serde_json::Value::from(folder.clone())
    )));
    assert!(text.contains(&format!(
        "\"notices\": {}",
        serde_json::Value::from(
            Path::new(folder)
                .join("state")
                .join("notices")
                .to_str()
                .unwrap()
        )
    )));
    assert!(matches!(
        opencode_plugin::verify(sandbox.env(), &elsewhere),
        Verification::Different(_)
    ));
}

/// Section 10, item 7: "When `init` could only register `npx -y
/// @handoffmd/cli mcp`, there is no fixed path to write: `init` installs no
/// plugin and says so."
#[test]
fn without_the_installed_binary_no_plugin_is_installed() {
    let sandbox = opencode();
    let npx = Launch::npx(sandbox.handoff());
    let before = sandbox.files();
    let Change::Manual(manual) = opencode_plugin::add(sandbox.env(), &npx).unwrap() else {
        panic!("said, and nothing written");
    };
    assert!(
        manual.reason.contains("not installed at a fixed path"),
        "{manual:?}"
    );
    assert_eq!(manual.entry, "", "there is no plugin to paste");
    assert_eq!(sandbox.files(), before);
    assert!(!sandbox.env().record().file().exists());
    assert!(matches!(
        opencode_plugin::verify(sandbox.env(), &npx),
        Verification::NotRegistered(_)
    ));
}

/// Section 9: "A folder variable that is not an absolute path ... is not
/// followed: `init` prints the entry instead." For the plugin that is its
/// text, to put into OpenCode's `plugins` folder.
#[test]
fn a_folder_variable_that_is_not_an_absolute_path_is_not_followed() {
    let sandbox = opencode();
    sandbox.set_var("OPENCODE_CONFIG_DIR", "relative/opencode");
    let launch = sandbox.launch();
    let before = sandbox.files();
    let Change::Manual(manual) = opencode_plugin::add(sandbox.env(), &launch).unwrap() else {
        panic!("left to the person");
    };
    assert!(
        manual.reason.contains("is not an absolute path"),
        "{manual:?}"
    );
    assert_eq!(Some(manual.entry), text_for(&launch));
    assert_eq!(sandbox.files(), before);
    assert!(matches!(
        opencode_plugin::verify(sandbox.env(), &launch),
        Verification::Unknown(_)
    ));
}

// ----- What was there -----

/// A plugin `init` wrote for another binary, or by another version of
/// handoff, is `init`'s: it is replaced, with no backup.
#[test]
fn a_plugin_init_wrote_for_another_binary_is_replaced() {
    let sandbox = opencode();
    let old = Launch {
        command: sandbox
            .path(".handoff/old/bin/handoff")
            .to_str()
            .unwrap()
            .to_owned(),
        args: vec!["mcp".to_owned()],
        env: Vec::new(),
    };
    assert_eq!(
        opencode_plugin::add(sandbox.env(), &old).unwrap(),
        Change::Added
    );
    let launch = sandbox.launch();
    assert!(matches!(
        opencode_plugin::verify(sandbox.env(), &launch),
        Verification::Different(_)
    ));
    assert_eq!(
        opencode_plugin::add(&sandbox.later(), &launch).unwrap(),
        Change::Replaced
    );
    assert_eq!(sandbox.read(FILE), text_for(&launch));
    assert_eq!(
        sandbox.read(BACKUP),
        None,
        "there was nothing before `init`"
    );
    assert_eq!(
        opencode_plugin::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE), None);
    assert!(
        sandbox.path(".config/opencode/plugins").is_dir(),
        "it holds the person's plugin"
    );
}

/// Section 9: "A part the person has changed otherwise is theirs: a later
/// `init` replaces it only after a backup holds it, and otherwise prints
/// the entry to paste, and `init --remove` leaves it, says so, and forgets
/// it."
#[test]
fn a_plugin_init_wrote_and_the_person_changed_is_theirs() {
    let sandbox = opencode();
    let launch = sandbox.launch();
    opencode_plugin::add(sandbox.env(), &launch).unwrap();
    let changed = sandbox
        .read(FILE)
        .unwrap()
        .replace("const SETTLE = 250", "const SETTLE = 1000");
    sandbox.place(FILE, &changed);

    // `init` created the file, so no backup can hold the person's change.
    let Change::Manual(manual) = opencode_plugin::add(&sandbox.later(), &launch).unwrap() else {
        panic!("left to the person");
    };
    assert!(manual.reason.contains("was changed since"), "{manual:?}");
    assert_eq!(sandbox.read(FILE).unwrap(), changed);

    let Change::Manual(manual) = opencode_plugin::remove(&sandbox.later()).unwrap() else {
        panic!("left to the person");
    };
    assert!(manual.reason.contains("delete it yourself"), "{manual:?}");
    assert_eq!(sandbox.read(FILE).unwrap(), changed, "it stays");
    assert!(
        sandbox.later().record().get(NAME).unwrap().is_none(),
        "and the record forgets it"
    );
    assert_eq!(
        opencode_plugin::remove(&sandbox.later()).unwrap(),
        Change::NothingToRemove
    );
}

/// A plugin of the person's own is not replaced where no backup can hold
/// it: an older backup is in the way, and a backup is never replaced.
#[test]
fn a_plugin_of_the_persons_own_is_not_replaced_when_no_backup_can_hold_it() {
    let sandbox = opencode();
    sandbox.place(FILE, "export default { id: \"mine\", setup() {} }\n");
    sandbox.place(BACKUP, "an older backup\n");
    let before = sandbox.files();
    let Change::Manual(manual) = opencode_plugin::add(sandbox.env(), &sandbox.launch()).unwrap()
    else {
        panic!("left to the person");
    };
    assert!(
        manual.reason.contains("no backup can hold it"),
        "{manual:?}"
    );
    assert_eq!(sandbox.files(), before, "nothing was changed");
    assert!(!sandbox.env().record().file().exists());
}

/// Section 9: "`init --remove` takes each part from the file the record
/// names, also when a folder variable names another folder now", and a
/// later `init` takes the plugin out of the folder it was written to before
/// it writes it into the new one.
#[test]
fn the_plugin_follows_the_folder_and_comes_out_of_the_one_it_was_in() {
    let sandbox = opencode();
    sandbox.folder("dotfiles/opencode");
    let launch = sandbox.launch();
    opencode_plugin::add(sandbox.env(), &launch).unwrap();
    assert!(sandbox.read(FILE).is_some());

    sandbox.set_var("OPENCODE_CONFIG_DIR", sandbox.path("dotfiles/opencode"));
    assert_eq!(
        opencode_plugin::add(&sandbox.later(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(sandbox.read(FILE), None, "out of the folder it was in");
    assert_eq!(
        sandbox.read("dotfiles/opencode/plugins/handoff.js"),
        text_for(&launch)
    );

    sandbox.set_var("OPENCODE_CONFIG_DIR", "relative");
    assert_eq!(
        opencode_plugin::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read("dotfiles/opencode/plugins/handoff.js"), None);
    assert!(!sandbox.path("dotfiles/opencode/plugins").exists());
}

/// The record names the plugin under its own name, with the file and what
/// was written there. Without a record nothing tells the plugin apart, and
/// nothing is taken out.
#[test]
fn the_record_names_the_plugin_and_without_it_nothing_is_taken_out() {
    let sandbox = opencode();
    let launch = sandbox.launch();
    opencode_plugin::add(sandbox.env(), &launch).unwrap();
    let note: Note = sandbox.env().record().get(NAME).unwrap().unwrap();
    assert_eq!(
        note.get("plugin"),
        Some(&*sandbox.path(FILE).to_string_lossy())
    );
    assert_eq!(note.get("plugin#text"), text_for(&launch).as_deref());
    assert_eq!(note.get("plugin#replaced"), None);
    assert_eq!(sandbox.env().record().tools().unwrap(), [NAME]);

    sandbox.env().record().forget(NAME).unwrap();
    assert_eq!(
        opencode_plugin::remove(&sandbox.later()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.read(FILE), text_for(&launch), "left as it is");
}

/// `verify` reads the file and changes nothing, and runs no command.
#[test]
fn verify_says_what_is_there_and_changes_nothing() {
    let sandbox = opencode();
    sandbox.command("opencode", |_| ok(""));
    let launch = sandbox.launch();
    assert!(matches!(
        opencode_plugin::verify(sandbox.env(), &launch),
        Verification::NotRegistered(detail) if detail.ends_with("handoff.js is not there")
    ));
    sandbox.place(FILE, SOURCE);
    assert!(matches!(
        opencode_plugin::verify(sandbox.env(), &launch),
        Verification::Different(detail)
            if detail.ends_with("is not the plugin `handoff init` installs for this handoff")
    ));
    let before = sandbox.files();
    opencode_plugin::verify(sandbox.env(), &launch);
    assert_eq!(sandbox.files(), before);
    assert!(sandbox.all_runs().is_empty());
}
