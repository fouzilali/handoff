//! Pi's extension on sample folders (section 10, Notices, item 6; section
//! 9, Agent tool adapters, the Pi note; section 12, stage 5 and acceptance
//! test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.pi/agent` in it. No real Pi is run and no real
//! configuration is read. The extension is put in place by writing a file,
//! so there is no command of Pi to stand in for.
//!
//! What the extension does in a Pi session is tested under Node in
//! `tests/pi_extension.rs`.

#[path = "support/adapters.rs"]
mod support;

use std::path::Path;

use handoff_cli::adapters::pi::Pi;
use handoff_cli::adapters::pi_extension::{self, NAME, SOURCE};
use handoff_cli::adapters::{Adapter, AdapterError, Change, Detection, Env, Launch, Verification};
use support::{
    Sandbox, acceptance_17, acceptance_17_in_later_runs, acceptance_17_over_the_persons_own,
};

/// Pi's agent directory, inside the home directory.
const AGENT: &str = ".pi/agent";

/// The folder of the person's extensions.
const EXTENSIONS: &str = ".pi/agent/extensions";

/// Where the extension is installed.
const FILE: &str = ".pi/agent/extensions/handoff.js";

/// Its backup.
const BACKUP: &str = ".pi/agent/extensions/handoff.js.handoff-backup";

/// An extension of the person's own, beside handoff's.
const OTHER: &str = ".pi/agent/extensions/permission-gate.ts";

/// What it holds.
const OTHER_TEXT: &str = "// Asks before rm -rf.\nexport default function (pi) {\n  \
                          pi.on(\"tool_call\", async () => {});\n}\n";

/// Pi's own example of the name, which a person may have copied: another
/// file, which Pi loads beside handoff's.
const EXAMPLE: &str = ".pi/agent/extensions/handoff.ts";

/// What it starts with.
const EXAMPLE_TEXT: &str = "/**\n * Handoff extension - transfer context to a new focused \
                            session\n */\nexport default function (pi) {}\n";

/// An extension of the person's own under handoff's name.
const OWN: &str = "// My own handoff.js\nexport default function (pi) {\n  \
                   pi.registerCommand(\"mine\", { handler: async () => {} });\n}\n";

/// The extension as an adapter, so that the checks of acceptance test 17
/// run on it as they run on a tool.
struct Extension;

impl Adapter for Extension {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        Pi.detect(env)
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        pi_extension::add(env, launch)
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        pi_extension::remove(env)
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        pi_extension::verify(env, launch)
    }
}

/// A machine on which Pi has been run: its agent directory is there.
fn with_pi(sandbox: &Sandbox) {
    sandbox.folder(AGENT);
}

/// The text the extension has for `launch`.
fn text_for(launch: &Launch) -> String {
    pi_extension::text(launch).unwrap()
}

/// The tools the record names.
fn recorded(sandbox: &Sandbox) -> Vec<String> {
    sandbox.env().record().tools().unwrap()
}

// ----- Acceptance test 17 -----

/// Section 12, acceptance test 17, with extensions of the person's own in
/// the folder: they stay byte for byte, and the folder stays.
#[test]
fn e2e_17_pi_extension_beside_extensions_of_the_persons_own() {
    for check in [acceptance_17, acceptance_17_in_later_runs] {
        let sandbox = Sandbox::new();
        with_pi(&sandbox);
        sandbox.place(OTHER, OTHER_TEXT);
        sandbox.place(EXAMPLE, EXAMPLE_TEXT);
        let created = check(
            &sandbox,
            &Extension,
            &[
                "pi.on(\"tool_call\"",
                "transfer context to a new focused session",
            ],
        );
        assert!(created.is_empty(), "{created:?}");
        assert_eq!(sandbox.read(OTHER).as_deref(), Some(OTHER_TEXT));
        assert_eq!(sandbox.read(EXAMPLE).as_deref(), Some(EXAMPLE_TEXT));
        assert_eq!(sandbox.read(FILE), None);
        assert_eq!(sandbox.files().len(), 2, "no backup is left");
        assert!(sandbox.all_runs().is_empty());
    }
}

/// Section 9: "A file or a container that `init` created and that holds
/// nothing else afterwards goes with them." Pi's agent directory has no
/// folder `extensions` until a person adds one.
#[test]
fn e2e_17_pi_extension_the_folder_init_made_goes_with_it() {
    for check in [acceptance_17, acceptance_17_in_later_runs] {
        let sandbox = Sandbox::new();
        with_pi(&sandbox);
        sandbox.place(".pi/agent/settings.json", "{}\n");
        let created = check(&sandbox, &Extension, &[]);
        assert!(created.is_empty(), "{created:?}");
        assert!(
            !sandbox.path(EXTENSIONS).exists(),
            "the folder that was made for the extension goes with it"
        );
        assert!(sandbox.path(AGENT).is_dir(), "Pi's agent directory stays");
    }
}

/// Section 9: the extension is installed, recorded, replaced and put back
/// "as it does the skill". An extension of the person's own named
/// `handoff.js` is replaced after a backup, and `init --remove` puts it back
/// byte for byte.
#[test]
fn e2e_17_pi_extension_over_an_extension_of_the_persons_own_named_handoff() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    sandbox.place(OTHER, OTHER_TEXT);
    sandbox.place(FILE, OWN);
    let seen = acceptance_17_over_the_persons_own(&sandbox, &Extension, &["pi.on(\"tool_call\""]);
    assert_eq!(seen.backups, [Path::new(BACKUP)]);
    assert_eq!(seen.registered[Path::new(BACKUP)], OWN.as_bytes());
    assert_eq!(
        seen.registered[Path::new(FILE)],
        text_for(&sandbox.launch()).as_bytes()
    );
    assert_eq!(seen.removed[Path::new(FILE)], OWN.as_bytes());
    assert_eq!(
        seen.removed.keys().collect::<Vec<_>>(),
        [Path::new(FILE), Path::new(OTHER)],
        "no backup is left"
    );
    assert!(recorded(&sandbox).is_empty());
}

// ----- What is installed -----

#[test]
fn the_extension_names_the_installed_binary_and_the_folder_of_the_notices() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    let launch = sandbox.launch();
    assert_eq!(
        pi_extension::add(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let text = sandbox.read(FILE).unwrap();
    assert_eq!(text, text_for(&launch));
    let root = sandbox.handoff().root().to_str().unwrap().to_owned();
    assert!(
        text.contains(&format!(
            "const HANDOFF = {{\"command\":{},\"env\":{{}},\"notices\":{}}};\n",
            serde_json::Value::String(format!("{root}/bin/handoff")),
            serde_json::Value::String(format!("{root}/state/notices")),
        )),
        "{text}"
    );
    // The rest is the extension as the repository keeps it.
    let line = text
        .lines()
        .find(|line| line.starts_with("const HANDOFF = "))
        .unwrap();
    assert_eq!(
        text.replace(line, "const HANDOFF = null;"),
        SOURCE,
        "only the one line differs"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(sandbox.path(FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "a new file of a tool gets mode 0600");
    }
    assert_eq!(recorded(&sandbox), [NAME]);
    let verified = pi_extension::verify(sandbox.env(), &launch);
    assert_eq!(
        verified,
        Verification::Registered(format!(
            "{} runs {} notify --for pi",
            sandbox.path(FILE).display(),
            launch.command
        ))
    );
}

/// Section 10, item 6: `init` writes `HANDOFF_HOME` into the extension when
/// the handoff folder is not the default one.
#[test]
fn a_handoff_folder_that_is_not_the_default_one_is_written_into_the_extension() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    let launch = sandbox.launch_elsewhere();
    let folder = launch.env[0].1.clone();
    assert_eq!(
        pi_extension::add(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let text = sandbox.read(FILE).unwrap();
    assert!(
        text.contains(&format!(
            "\"env\":{{\"HANDOFF_HOME\":{}}},\"notices\":{}}};",
            serde_json::Value::String(folder.clone()),
            serde_json::Value::String(format!("{folder}/state/notices")),
        )),
        "{text}"
    );
    assert!(pi_extension::verify(sandbox.env(), &launch).is_registered());
    // The extension of the default folder is another text.
    assert!(matches!(
        pi_extension::verify(sandbox.env(), &sandbox.launch()),
        Verification::Different(_)
    ));
}

/// Section 9: "When `init` could only register `npx -y @handoffmd/cli
/// mcp`, there is no fixed path to write into it, and `init` installs no
/// extension and says so."
#[test]
fn without_the_installed_binary_nothing_is_installed_and_the_person_is_told_why() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    let launch = Launch::npx(sandbox.handoff());
    let change = pi_extension::add(sandbox.env(), &launch).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
    assert!(
        manual.reason.contains("not installed at a fixed path"),
        "{manual:?}"
    );
    assert!(manual.entry.contains("handoff init"), "{manual:?}");
    assert!(sandbox.files().is_empty(), "nothing was written");
    assert!(recorded(&sandbox).is_empty());
    assert!(matches!(
        pi_extension::verify(sandbox.env(), &launch),
        Verification::NotRegistered(detail) if detail.ends_with("handoff.js is not there")
    ));
    // An extension that is there cannot start a binary that is not.
    sandbox.place(FILE, text_for(&sandbox.launch()));
    assert!(matches!(
        pi_extension::verify(sandbox.env(), &launch),
        Verification::Different(detail) if detail.contains("not installed at a fixed path")
    ));
}

#[test]
fn an_agent_directory_that_is_not_an_absolute_path_is_left_to_the_person() {
    for value in ["relative/pi-agent", "~/pi-agent", "."] {
        let sandbox = Sandbox::new();
        with_pi(&sandbox);
        sandbox.set_var("PI_CODING_AGENT_DIR", value);
        let launch = sandbox.launch();
        assert_eq!(Extension.detect(sandbox.env()), Detection::Absent);
        let change = pi_extension::add(sandbox.env(), &launch).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{value}: {change:?}");
        };
        assert!(manual.reason.contains("PI_CODING_AGENT_DIR"), "{manual:?}");
        assert_eq!(manual.entry, text_for(&launch), "the text to put there");
        assert!(matches!(
            pi_extension::verify(sandbox.env(), &launch),
            Verification::Unknown(detail) if detail.contains("PI_CODING_AGENT_DIR")
        ));
        assert!(sandbox.files().is_empty(), "{value}: nothing was written");
        assert!(recorded(&sandbox).is_empty(), "{value}");
    }
}

/// The agent directory is the one `PI_CODING_AGENT_DIR` names (section 9).
#[test]
fn the_extension_goes_to_the_agent_directory_pi_coding_agent_dir_names() {
    let sandbox = Sandbox::new();
    sandbox.folder("work/pi-agent");
    sandbox.set_var("PI_CODING_AGENT_DIR", sandbox.path("work/pi-agent"));
    let launch = sandbox.launch();
    assert_eq!(
        pi_extension::add(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        sandbox
            .read("work/pi-agent/extensions/handoff.js")
            .as_deref(),
        Some(text_for(&launch).as_str())
    );
    assert_eq!(sandbox.read(FILE), None);
    assert_eq!(
        pi_extension::remove(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert!(sandbox.files().is_empty());
    assert!(!sandbox.path("work/pi-agent/extensions").exists());
}

/// Section 10, item 6: `init` installs the extension "whether Pi's MCP
/// support is on or off": `notify` needs no MCP.
#[test]
fn the_extension_is_installed_also_where_pis_mcp_support_is_off() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    sandbox.place(
        ".pi/agent/settings.json",
        "{\n  \"extensions\": [\"-builtin:mcp\"]\n}\n",
    );
    let created = acceptance_17(&sandbox, &Extension, &["\"-builtin:mcp\""]);
    assert!(created.is_empty(), "{created:?}");
}

// ----- Whose the file is -----

/// An extension that `init` wrote for another handoff folder, or that
/// another version of handoff wrote, is `init`'s: it is replaced without a
/// backup, and goes with `init --remove`.
#[test]
fn an_extension_init_wrote_for_another_folder_is_replaced_and_still_goes() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    sandbox.place(OTHER, OTHER_TEXT);
    let before = sandbox.files();
    let elsewhere = sandbox.launch_elsewhere();
    assert_eq!(
        pi_extension::add(sandbox.env(), &elsewhere).unwrap(),
        Change::Added
    );
    let launch = sandbox.launch();
    assert_eq!(
        pi_extension::add(&sandbox.later(), &launch).unwrap(),
        Change::Replaced
    );
    assert_eq!(sandbox.read(FILE), Some(text_for(&launch)));
    assert_eq!(sandbox.read(BACKUP), None, "no backup of `init`'s own");
    assert_eq!(
        pi_extension::add(&sandbox.later(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(
        pi_extension::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.files(), before);
    assert!(recorded(&sandbox).is_empty());
}

/// A second `init` does not lose what the first one replaced: the record
/// goes on keeping the person's own, and `init --remove` puts it back.
#[test]
fn the_persons_own_is_put_back_also_after_init_replaced_its_own_extension() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    sandbox.place(FILE, OWN);
    let elsewhere = sandbox.launch_elsewhere();
    let first = pi_extension::add(sandbox.env(), &elsewhere).unwrap();
    assert_eq!(
        first,
        Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)])
    );
    let launch = sandbox.launch();
    assert_eq!(
        pi_extension::add(&sandbox.later(), &launch).unwrap(),
        Change::Replaced
    );
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some(OWN));
    assert_eq!(
        pi_extension::remove(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OWN));
    assert_eq!(sandbox.read(BACKUP), None, "the backup went with it");
    assert!(recorded(&sandbox).is_empty());
}

/// A file of the person's own whose bytes are not text comes back as it
/// was.
#[test]
fn an_extension_of_the_persons_own_that_is_not_text_is_put_back_byte_for_byte() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    let own: Vec<u8> = vec![0xff, 0xfe, 0x00, b'\n', 0x80];
    sandbox.place(FILE, &own);
    let launch = sandbox.launch();
    assert!(matches!(
        pi_extension::add(sandbox.env(), &launch).unwrap(),
        Change::ReplacedAfterBackup(_)
    ));
    assert_eq!(
        pi_extension::remove(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(std::fs::read(sandbox.path(FILE)).unwrap(), own);
    assert!(!sandbox.path(BACKUP).exists());
}

/// Section 9: "A part the person has changed otherwise is theirs: a later
/// `init` replaces it only after a backup holds it, and otherwise prints the
/// entry to paste, and `init --remove` leaves it, says so, and forgets it."
#[test]
fn an_extension_the_person_changed_since_is_theirs() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    let launch = sandbox.launch();
    assert_eq!(
        pi_extension::add(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let changed = format!("{}// mine now\n", text_for(&launch));
    sandbox.place(FILE, &changed);

    // `init` created the file, so no backup can hold what the person put
    // there: it is left, and the person gets the text.
    let again = pi_extension::add(&sandbox.later(), &launch).unwrap();
    let Change::Manual(manual) = again else {
        panic!("{again:?}");
    };
    assert!(manual.reason.contains("changed since"), "{manual:?}");
    assert_eq!(manual.entry, text_for(&launch));
    assert_eq!(sandbox.read(FILE), Some(changed.clone()));
    assert!(matches!(
        pi_extension::verify(sandbox.env(), &launch),
        Verification::Different(_)
    ));

    // `init --remove` leaves it, says so, and forgets it.
    let removed = pi_extension::remove(&sandbox.later()).unwrap();
    let Change::Manual(manual) = removed else {
        panic!("{removed:?}");
    };
    assert!(manual.reason.contains("changed since"), "{manual:?}");
    assert_eq!(sandbox.read(FILE), Some(changed.clone()));
    assert!(recorded(&sandbox).is_empty());
    assert_eq!(
        sandbox
            .later()
            .record()
            .touched(&sandbox.path(FILE))
            .unwrap(),
        None,
        "nothing of the file is left in the record"
    );

    // A later `init` takes it for the person's own: a backup holds it now.
    let later = pi_extension::add(&sandbox.later(), &launch).unwrap();
    assert_eq!(
        later,
        Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)])
    );
    assert_eq!(sandbox.read(BACKUP), Some(changed.clone()));
    assert_eq!(
        pi_extension::remove(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(sandbox.read(FILE), Some(changed));
}

/// Where an older backup is in the way, which is never replaced, nothing
/// would hold the person's own: it is left.
#[test]
fn an_extension_of_the_persons_own_is_left_where_no_backup_can_hold_it() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    sandbox.place(FILE, OWN);
    sandbox.place(BACKUP, "an older backup\n");
    let change = pi_extension::add(sandbox.env(), &sandbox.launch()).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert!(manual.reason.contains("did not write"), "{manual:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OWN));
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some("an older backup\n"));
    assert!(recorded(&sandbox).is_empty());
}

/// An extension with the text `init` writes that the record does not name
/// is right, and is not `init`'s: `init --remove` leaves it.
#[test]
fn an_extension_that_is_right_and_not_recorded_is_left_alone() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    let launch = sandbox.launch();
    sandbox.place(FILE, text_for(&launch));
    let before = sandbox.files();
    assert_eq!(
        pi_extension::add(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert!(recorded(&sandbox).is_empty());
    assert_eq!(
        pi_extension::remove(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.files(), before);
}

/// Section 9: the record notes the file, "so `init --remove` takes each
/// part from the file the record names, also when a folder variable names
/// another folder now". What is in the other folder is not touched.
#[test]
fn removal_takes_the_extension_from_the_file_the_record_names() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    sandbox.place(OTHER, OTHER_TEXT);
    let before = sandbox.files();
    let launch = sandbox.launch();
    pi_extension::add(sandbox.env(), &launch).unwrap();
    sandbox.place("work/pi-agent/extensions/handoff.js", OWN);
    sandbox.set_var("PI_CODING_AGENT_DIR", sandbox.path("work/pi-agent"));
    assert_eq!(
        pi_extension::remove(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox
            .read("work/pi-agent/extensions/handoff.js")
            .as_deref(),
        Some(OWN)
    );
    let mut now = sandbox.files();
    now.retain(|file, _| !file.starts_with("work"));
    assert_eq!(now, before);
    assert!(recorded(&sandbox).is_empty());
}

/// Section 9: "`init` replaces or deletes a file only while it is still
/// what it read". An extension saved in the moment `init` writes is read
/// again; one that keeps changing is left to the person.
#[test]
fn a_file_saved_while_it_is_written_is_read_again_and_one_that_keeps_changing_is_left() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    let launch = sandbox.launch();
    let file = sandbox.path(FILE);
    let saves = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = saves.clone();
    let once = file.clone();
    let env = sandbox.pausing(move |path| {
        if path == once && counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, OWN).unwrap();
        }
    });
    // The first write finds the person's own saved in that moment, and
    // starts over from it: a backup holds it, and it comes back.
    let change = pi_extension::add(&env, &launch).unwrap();
    assert_eq!(
        change,
        Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)])
    );
    assert_eq!(sandbox.read(FILE), Some(text_for(&launch)));
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some(OWN));
    assert_eq!(
        pi_extension::remove(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OWN));

    // A file that changes at every attempt is left as it is.
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let env = sandbox.pausing(move |path| {
        let n = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("// saved {n}\n")).unwrap();
    });
    let change = pi_extension::add(&env, &launch).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert!(manual.reason.contains("kept changing"), "{manual:?}");
    assert!(recorded(&sandbox).is_empty());
}

// ----- Doctor -----

/// What `verify` says, for `handoff doctor`.
#[test]
fn verify_says_where_the_extension_is_and_what_is_there() {
    let sandbox = Sandbox::new();
    with_pi(&sandbox);
    let launch = sandbox.launch();
    let shown = sandbox.path(FILE).display().to_string();
    assert_eq!(
        pi_extension::verify(sandbox.env(), &launch),
        Verification::NotRegistered(format!("{shown} is not there"))
    );
    sandbox.place(FILE, OWN);
    assert_eq!(
        pi_extension::verify(sandbox.env(), &launch),
        Verification::Different(format!(
            "{shown} is not the extension `handoff init` installs for this handoff"
        ))
    );
    sandbox.place(FILE, text_for(&launch));
    assert!(pi_extension::verify(sandbox.env(), &launch).is_registered());
    assert!(sandbox.all_runs().is_empty(), "nothing was run");
}
