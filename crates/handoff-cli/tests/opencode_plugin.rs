//! The plugin that puts the notices into an open OpenCode session (section
//! 10, Notices, item 7), run under Node.
//!
//! The plugin is the file `handoff init` installs, made by
//! `opencode_plugin::text_for`, and it is run unchanged by
//! `tests/opencode/run.js` against a stand-in for what OpenCode 2 gives a
//! plugin: `ctx.location.directory`, `ctx.session.list` and
//! `ctx.session.synthetic`. No OpenCode is run.
//!
//! Most tests give the plugin a stand-in for `handoff`: a short shell script
//! that records how it was started and prints what the test chose. The last
//! one gives it the real binary and a handoff folder with notices in it, so
//! that the real `handoff notify --for opencode` decides what is told.
//!
//! # Node
//!
//! The plugin needs `node` to run here. Where there is none, a test fails
//! and says so, as the tests of the card do: a person without Node sets
//! `HANDOFF_TEST_WITHOUT_NODE=1` to let them end early, with a line on
//! standard error, which is refused where `CI` is set.

#![cfg(unix)]

#[path = "support/cli.rs"]
mod cli;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use handoff_cli::adapters::Launch;
use handoff_cli::adapters::opencode_plugin::{SOURCE, text_for};
use serde_json::{Value, json};
use tempfile::TempDir;

/// The folder OpenCode has open, as the plugin is told it.
const FOLDER: &str = "/Users/me/api";

/// The line `notify --for opencode` prints for one message.
const ONE: &str = "Handoff: 1 message is waiting. Call handoff_inbox.";

/// What the plugin asks OpenCode for: the newest session of its folder that
/// is no subagent's and not archived (section 10, item 7).
fn listing() -> Value {
    json!({
        "directory": FOLDER,
        "order": "desc",
        "parentID": null,
        "archived": false,
        "limit": 1,
    })
}

/// True when `node` can be started.
fn node_is_there() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// One run of the stand-in for `handoff`, as it recorded it.
#[derive(Debug)]
struct Run {
    args: Vec<String>,
    input: Value,
    handoff_home: String,
    /// True when it was started while another run was not finished.
    overlapped: bool,
}

/// A place for one test: a handoff folder, its notices, and a stand-in for
/// `handoff` that prints `print` and ends with `status`.
struct Bench {
    dir: TempDir,
}

impl Bench {
    fn new() -> Self {
        let bench = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(bench.log()).unwrap();
        bench
    }

    /// The handoff folder the plugin is given.
    fn folder(&self) -> PathBuf {
        self.dir.path().join("handoff")
    }

    /// Its `state/notices/`.
    fn notices(&self) -> PathBuf {
        self.folder().join("state").join("notices")
    }

    /// Where the stand-in records its runs.
    fn log(&self) -> PathBuf {
        self.dir.path().join("log")
    }

    /// The stand-in for `handoff`: it records its arguments, its input and
    /// `HANDOFF_HOME`, waits `pause` seconds, prints `print`, and ends with
    /// `status`. A run that starts while another is not finished says so.
    fn stand_in(&self, print: &str, status: i32, pause: &str) -> PathBuf {
        let script = self.dir.path().join("bin").join("handoff");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        let log = self.log();
        std::fs::write(log.join("print"), print).unwrap();
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 log='{log}'\n\
                 run=$(mktemp -d \"$log/run.XXXXXX\")\n\
                 mkdir \"$log/busy\" 2>/dev/null || touch \"$run/overlapped\"\n\
                 printf '%s\\n' \"$@\" > \"$run/args\"\n\
                 cat > \"$run/input\"\n\
                 printf '%s' \"${{HANDOFF_HOME-unset}}\" > \"$run/home\"\n\
                 sleep {pause}\n\
                 cat \"$log/print\"\n\
                 rmdir \"$log/busy\" 2>/dev/null\n\
                 exit {status}\n",
                log = log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    /// The plugin as `init` writes it for a handoff folder that `HANDOFF_HOME`
    /// names, with `command` as the binary.
    fn plugin(&self, command: &Path) -> String {
        text_for(&Launch {
            command: command.to_str().unwrap().to_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![(
                "HANDOFF_HOME".to_owned(),
                self.folder().to_str().unwrap().to_owned(),
            )],
        })
        .unwrap()
    }

    /// The runs of the stand-in, in no particular order.
    fn runs(&self) -> Vec<Run> {
        let mut runs = Vec::new();
        for entry in std::fs::read_dir(self.log()).unwrap() {
            let path = entry.unwrap().path();
            if !path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("run.")
            {
                continue;
            }
            let read = |name: &str| std::fs::read_to_string(path.join(name)).unwrap_or_default();
            runs.push(Run {
                args: read("args").lines().map(str::to_owned).collect(),
                input: serde_json::from_str(&read("input")).unwrap_or(Value::Null),
                handoff_home: read("home"),
                overlapped: path.join("overlapped").exists(),
            });
        }
        runs
    }

    /// Runs the plugin `text` through the scene's `steps`, with OpenCode's
    /// folder holding `sessions`, newest first. `None` only where there is
    /// no `node` and a person chose to go on without it.
    #[track_caller]
    fn play(&self, text: &str, sessions: &[&str], steps: Value, what: &str) -> Option<Value> {
        self.play_with_env(&self.notices(), text, sessions, steps, &[], what)
    }

    /// [`Bench::play`] for a scene that changes the notices in `notices`.
    #[track_caller]
    fn play_in(
        &self,
        notices: &Path,
        text: &str,
        sessions: &[&str],
        steps: Value,
        what: &str,
    ) -> Option<Value> {
        self.play_with_env(notices, text, sessions, steps, &[], what)
    }

    /// [`Bench::play_in`] with extra environment variables passed to Node.
    #[track_caller]
    fn play_with_env(
        &self,
        notices: &Path,
        text: &str,
        sessions: &[&str],
        steps: Value,
        extra_env: &[(&str, &str)],
        what: &str,
    ) -> Option<Value> {
        if !node_is_there() {
            let allowed = std::env::var_os("HANDOFF_TEST_WITHOUT_NODE").is_some_and(|v| v == "1");
            let on_ci = std::env::var_os("CI").is_some();
            assert!(
                allowed && !on_ci,
                "`node` was not found, and this test runs the OpenCode plugin with it: {what}. \
                 Install Node. On a machine without it, HANDOFF_TEST_WITHOUT_NODE=1 lets these \
                 tests end without running the plugin, which is refused where CI is set"
            );
            let line = format!(
                "\nNOT RUN: `node` was not found, and HANDOFF_TEST_WITHOUT_NODE is set. The \
                 OpenCode plugin was not run, so this was not tested: {what}\n"
            );
            let _ = std::io::stderr().lock().write_all(line.as_bytes());
            return None;
        }
        // The file is put where OpenCode finds it, under the name `init`
        // gives it.
        let plugin = self
            .dir
            .path()
            .join("opencode")
            .join("plugins")
            .join("handoff.js");
        std::fs::create_dir_all(plugin.parent().unwrap()).unwrap();
        std::fs::write(&plugin, text).unwrap();
        let scene = self.dir.path().join("scene.json");
        std::fs::write(
            &scene,
            json!({
                "directory": FOLDER,
                "notices": notices,
                "log": self.log(),
                "sessions": sessions,
                "steps": steps,
            })
            .to_string(),
        )
        .unwrap();
        let harness = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("opencode")
            .join("run.js");
        // The plugin passes its environment on to `handoff`: it is given
        // nothing that names another handoff folder or a session, and a
        // home directory of its own.
        let home = self.dir.path().join("user");
        std::fs::create_dir_all(&home).unwrap();
        let mut cmd = Command::new("node");
        cmd.arg(harness)
            .arg(&plugin)
            .arg(&scene)
            .env("HOME", &home)
            .env_remove("HANDOFF_HOME")
            .env_remove("HANDOFF_HUB")
            .env_remove("HANDOFF_ACCOUNT_KEY")
            .env_remove("CLAUDE_CODE_SESSION_ID");
        for (name, value) in extra_env {
            cmd.env(name, value);
        }
        let output = cmd.output().expect("node starts");
        assert!(
            output.status.success(),
            "run.js failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).expect("run.js writes JSON");
        assert_eq!(report["errors"], json!([]), "{what}: {report}");
        Some(report)
    }
}

/// Every wait of the scene saw what it waited for.
#[track_caller]
fn all_reached(report: &Value) {
    for wait in report["waits"].as_array().unwrap() {
        assert_eq!(wait["reached"], true, "{wait} in {report}");
    }
}

/// Section 10, item 7: after a change in `state/notices/`, the plugin asks
/// OpenCode for the session used last in its folder, runs `handoff notify
/// --for opencode` with that session and the folder as its input, and puts
/// what it prints into that session as a synthetic message with
/// `delivery: "queue"`, which starts an idle session.
#[test]
fn after_a_change_the_session_used_last_is_given_what_notify_prints() {
    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "0");
    let Some(report) = bench.play(
        &bench.plugin(&handoff),
        &["ses_used_last", "ses_older"],
        json!([
            { "setup": true },
            // Nothing runs until something changes.
            { "pause": 600 },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "until": "synthetic", "count": 1 },
            { "pause": 600 },
            { "cleanup": true },
        ]),
        "a change tells the session used last",
    ) else {
        return;
    };
    all_reached(&report);
    assert_eq!(report["id"], "handoff");
    assert_eq!(report["setup"], "function", "it returns its cleanup");
    assert_eq!(report["asked"]["list"], json!([listing()]));
    assert_eq!(
        report["asked"]["synthetic"],
        json!([{ "sessionID": "ses_used_last", "text": ONE, "delivery": "queue" }])
    );
    let runs = bench.runs();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].args, ["notify", "--for", "opencode"]);
    assert_eq!(
        runs[0].input,
        json!({ "session_id": "ses_used_last", "cwd": FOLDER })
    );
    assert_eq!(runs[0].handoff_home, bench.folder().to_str().unwrap());
}

/// Section 10, item 7: when `notify` prints nothing, fails, or cannot be
/// started, nothing is put into the session.
#[test]
fn nothing_is_put_in_when_notify_prints_nothing_or_fails() {
    for (print, status, what) in [
        ("", 0, "notify printed nothing"),
        ("\n  \n", 0, "notify printed only white space"),
        (&*format!("{ONE}\n"), 1, "notify failed"),
        (
            &*format!("{ONE}\n"),
            2,
            "notify was given a wrong command line",
        ),
    ] {
        let bench = Bench::new();
        std::fs::create_dir_all(bench.notices()).unwrap();
        let handoff = bench.stand_in(print, status, "0");
        let Some(report) = bench.play(
            &bench.plugin(&handoff),
            &["ses_used_last"],
            json!([
                { "setup": true },
                { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
                { "until": "notify", "count": 1 },
                { "pause": 800 },
                { "cleanup": true },
            ]),
            what,
        ) else {
            return;
        };
        all_reached(&report);
        assert_eq!(report["asked"]["synthetic"], json!([]), "{what}");
    }

    // A binary that is not there.
    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    let missing = bench.dir.path().join("bin").join("not-there");
    let Some(report) = bench.play(
        &bench.plugin(&missing),
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "until": "list", "count": 1 },
            { "pause": 800 },
            { "cleanup": true },
        ]),
        "a binary that is not there",
    ) else {
        return;
    };
    all_reached(&report);
    assert_eq!(report["asked"]["synthetic"], json!([]));
}

/// A folder in which OpenCode holds no session has nobody to tell, and
/// `notify` is not run: it would mark messages as told to nobody.
#[test]
fn a_folder_without_a_session_runs_no_notify() {
    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "0");
    let Some(report) = bench.play(
        &bench.plugin(&handoff),
        &[],
        json!([
            { "setup": true },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "until": "list", "count": 1 },
            { "pause": 800 },
            { "cleanup": true },
        ]),
        "a folder without a session",
    ) else {
        return;
    };
    all_reached(&report);
    assert_eq!(report["asked"]["list"], json!([listing()]));
    assert_eq!(report["notify"], 0);
    assert_eq!(report["asked"]["synthetic"], json!([]));
}

/// Section 10, item 7: "one `notify` at a time: changes during a run bring
/// one more run after it". A burst of changes that settles is one run.
#[test]
fn one_notify_runs_at_a_time_and_changes_during_it_bring_one_more() {
    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "1.5");
    let Some(report) = bench.play(
        &bench.plugin(&handoff),
        &["ses_used_last"],
        json!([
            { "setup": true },
            // A burst: three changes within the time a change settles.
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B001.json" },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B002.json" },
            { "remove": "msg_01JDK5Z8Q4T7W9X2R6M3N0B001.json" },
            { "until": "notify", "count": 1 },
            // Three changes while that run waits.
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B003.json" },
            { "pause": 400 },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B004.json" },
            { "pause": 400 },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B005.json" },
            { "until": "notify", "count": 2 },
            { "until": "synthetic", "count": 2, "within": 15000 },
            { "pause": 2500 },
            { "cleanup": true },
        ]),
        "one notify at a time",
    ) else {
        return;
    };
    all_reached(&report);
    let runs = bench.runs();
    assert_eq!(runs.len(), 2, "one run, and one more after it: {runs:?}");
    assert!(runs.iter().all(|run| !run.overlapped), "{runs:?}");
    assert_eq!(report["asked"]["synthetic"].as_array().unwrap().len(), 2);
}

/// Once OpenCode unloads the plugin, a change runs nothing.
#[test]
fn after_its_cleanup_the_plugin_runs_nothing() {
    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "0");
    let Some(report) = bench.play(
        &bench.plugin(&handoff),
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "cleanup": true },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "pause": 1200 },
        ]),
        "a plugin that was unloaded",
    ) else {
        return;
    };
    assert_eq!(report["asked"]["list"], json!([]));
    assert_eq!(report["notify"], 0);
    assert_eq!(report["asked"]["synthetic"], json!([]));
}

/// A notices folder that is not there yet is watched once it is: the
/// plugin tries again every few seconds, and breaks nothing meanwhile.
#[test]
fn a_notices_folder_that_comes_later_is_watched_once_it_is_there() {
    let bench = Bench::new();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "0");
    let Some(report) = bench.play(
        &bench.plugin(&handoff),
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "pause": 300 },
            { "mkdir": true },
            // The plugin looks again after 5 seconds.
            { "pause": 5800 },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "until": "synthetic", "count": 1 },
            { "cleanup": true },
        ]),
        "a notices folder that comes later",
    ) else {
        return;
    };
    all_reached(&report);
    assert_eq!(bench.runs().len(), 1);
}

/// A change that comes while the watch is being set up is told as well, once:
/// on macOS `watch` returns before it watches, and says nothing of it.
#[test]
fn a_change_that_comes_before_the_watch_is_in_place_is_told_once() {
    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "0");
    let Some(report) = bench.play(
        &bench.plugin(&handoff),
        &["ses_used_last"],
        json!([
            { "setup": true, "watch_late": 1000 },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "until": "synthetic", "count": 1 },
            // The plugin looks at the folder every 5 seconds.
            { "pause": 5800 },
            { "cleanup": true },
        ]),
        "a change before the watch is in place",
    ) else {
        return;
    };
    all_reached(&report);
    assert_eq!(bench.runs().len(), 1);
}

/// What OpenCode refuses breaks nothing: a listing that fails runs no
/// `notify`, a message OpenCode refuses leaves no unhandled error, and the
/// next change is told as usual (section 10, item 7: "What is lost").
#[test]
fn what_opencode_refuses_breaks_nothing() {
    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "0");
    let Some(report) = bench.play(
        &bench.plugin(&handoff),
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "list_fails": true },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B001.json" },
            { "until": "list", "count": 1 },
            { "pause": 500 },
            { "list_fails": false },
            { "synthetic_fails": true },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B002.json" },
            { "until": "synthetic", "count": 1 },
            { "pause": 500 },
            { "synthetic_fails": false },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B003.json" },
            { "until": "synthetic", "count": 2 },
            { "cleanup": true },
        ]),
        "what OpenCode refuses",
    ) else {
        return;
    };
    all_reached(&report);
    // `play` asserted that no error went unhandled.
    assert_eq!(bench.runs().len(), 2, "no notify after the failed listing");
}

/// Section 10, item 7: OpenCode 1 calls `server()` of the same export, and
/// the plugin gives it nothing to do. A context without a folder starts
/// nothing either.
#[test]
fn opencode_1_and_a_context_without_a_folder_get_nothing_to_do() {
    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "0");
    let Some(report) = bench.play(
        &bench.plugin(&handoff),
        &["ses_used_last"],
        json!([
            { "server": true },
            { "setup": true, "without_location": true },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "pause": 1000 },
        ]),
        "OpenCode 1",
    ) else {
        return;
    };
    assert_eq!(report["server"], "{}");
    assert_eq!(report["setup"], "undefined");
    assert_eq!(report["asked"]["list"], json!([]));
    assert_eq!(report["notify"], 0);
}

/// The plugin as the repository keeps it, before `init` filled it in, runs
/// nothing: it knows no binary.
#[test]
fn the_plugin_before_init_filled_it_in_runs_nothing() {
    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    let Some(report) = bench.play(
        SOURCE,
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "pause": 1000 },
        ]),
        "the plugin before init filled it in",
    ) else {
        return;
    };
    assert_eq!(report["setup"], "undefined");
    assert_eq!(report["asked"]["list"], json!([]));
}

/// The whole push with the real `handoff notify --for opencode`: a message
/// that arrives is told to the session used last as the count line alone,
/// once, and a message that arrives later is told as one more. Nothing the
/// sender wrote reaches the session (section 10, "A tool that takes the
/// text as the person's own").
#[test]
fn with_the_real_notify_the_session_is_told_the_count_of_new_messages_once() {
    let sandbox = cli::Sandbox::set_up();
    let bench = Bench::new();
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_handoff"));
    let text = text_for(&Launch {
        command: binary.to_str().unwrap().to_owned(),
        args: vec!["mcp".to_owned()],
        env: vec![(
            "HANDOFF_HOME".to_owned(),
            sandbox.home.root().to_str().unwrap().to_owned(),
        )],
    })
    .unwrap();
    let notices = sandbox.home.state_dir().join("notices");
    handoff_cli::paths::create_private_dir(&sandbox.home.state_dir()).unwrap();
    handoff_cli::paths::create_private_dir(&notices).unwrap();
    let notice = |id: &str, subject: &str| {
        format!(
            "{{\"id\":\"{id}\",\"from\":\"elena@hub.example\",\"subject\":{},\"files\":1,\
             \"bytes\":2048,\"created\":\"2026-11-23T10:15:00Z\",\"not_for\":null,\
             \"only_for\":null}}\n",
            Value::from(subject)
        )
    };
    // The scene writes into the handoff folder's own notices, which the
    // real `notify` reads.
    let first = notice(
        "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
        "Point api at the new <b>load balancer</b>",
    );
    let Some(report) = bench.play_in(
        &notices,
        &text,
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json", "text": first },
            { "until": "synthetic", "count": 1 },
            // A change that brings nothing new tells nothing.
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json", "text": first },
            { "until": "list", "count": 2 },
            { "pause": 1500 },
            { "write": "msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV.json",
              "text": notice("msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV", "Rotate the staging keys") },
            { "until": "synthetic", "count": 2 },
            { "pause": 800 },
            { "cleanup": true },
        ]),
        "the push with the real notify",
    ) else {
        return;
    };
    all_reached(&report);
    for sender_wrote in ["load balancer", "Rotate", "elena@hub.example", "msg_01JDK"] {
        assert!(
            !report["asked"]["synthetic"]
                .to_string()
                .contains(sender_wrote),
            "{report}"
        );
    }
    assert_eq!(
        report["asked"]["synthetic"],
        json!([
            { "sessionID": "ses_used_last", "text": ONE, "delivery": "queue" },
            { "sessionID": "ses_used_last", "text": ONE, "delivery": "queue" },
        ]),
        "the count line, once for each message, and never a subject"
    );
    assert_eq!(report["asked"]["list"].as_array().unwrap().len(), 3);
}

/// Section 10, item 7, "When it runs": "A notice that was there before the
/// plugin started is told as in item 1." The plugin runs no `notify` for it
/// and puts nothing into a session, not when it starts and not when it looks
/// at the folder again: so no turn begins for a message that was waiting
/// already. A notice that comes after the start is told, once.
#[test]
fn a_notice_that_was_there_before_the_plugin_started_begins_no_turn() {
    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    std::fs::write(
        bench.notices().join("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json"),
        "{}\n",
    )
    .unwrap();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "0");

    // Nothing runs for it, also after the plugin has looked at the folder
    // again, which it does every 5 seconds.
    let Some(report) = bench.play(
        &bench.plugin(&handoff),
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "pause": 5800 },
            { "cleanup": true },
        ]),
        "a notice from before the start",
    ) else {
        return;
    };
    all_reached(&report);
    assert_eq!(report["notify"], 0, "{report}");
    assert_eq!(report["asked"]["list"], json!([]));
    assert_eq!(report["asked"]["synthetic"], json!([]));

    // One that comes after the start is told, and that is the one run.
    let Some(report) = bench.play(
        &bench.plugin(&handoff),
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "pause": 600 },
            { "write": "msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "until": "synthetic", "count": 1 },
            { "pause": 600 },
            { "cleanup": true },
        ]),
        "a notice after the start, beside one from before it",
    ) else {
        return;
    };
    all_reached(&report);
    assert_eq!(
        report["asked"]["synthetic"],
        json!([{ "sessionID": "ses_used_last", "text": ONE, "delivery": "queue" }])
    );
    assert_eq!(bench.runs().len(), 1);
}

/// A notice that comes while the folder cannot be watched came after the
/// plugin started, and no watch tells of it. Here the folder is not there
/// when the plugin starts, and comes with a notice in it before the plugin
/// looks for it again: the notice is told, once.
#[test]
fn a_notice_that_comes_with_a_folder_that_could_not_be_watched_is_told_once() {
    let bench = Bench::new();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "0");
    let Some(report) = bench.play(
        &bench.plugin(&handoff),
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "pause": 300 },
            { "mkdir": true },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "until": "synthetic", "count": 1, "within": 15_000 },
            { "pause": 600 },
            { "cleanup": true },
        ]),
        "a notice that comes with its folder",
    ) else {
        return;
    };
    all_reached(&report);
    assert_eq!(
        report["asked"]["synthetic"],
        json!([{ "sessionID": "ses_used_last", "text": ONE, "delivery": "queue" }])
    );
    assert_eq!(bench.runs().len(), 1);
}

/// A watch that breaks is set up again after 5 seconds. What came while
/// there was none is told then, once. What was there before the plugin
/// started is still not told (section 10, item 7).
#[test]
fn a_watch_that_breaks_tells_what_came_meanwhile_and_nothing_older() {
    // An old notice, a watch that breaks, and nothing new: nothing runs.
    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    std::fs::write(
        bench.notices().join("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json"),
        "{}\n",
    )
    .unwrap();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "0");
    let Some(report) = bench.play(
        &bench.plugin(&handoff),
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "pause": 300 },
            { "break_watch": true },
            // The plugin watches again after 5 seconds.
            { "pause": 5800 },
            { "cleanup": true },
        ]),
        "a watch that breaks beside a notice from before the start",
    ) else {
        return;
    };
    all_reached(&report);
    assert_eq!(report["watches"], 2, "the watch was set up again: {report}");
    assert_eq!(report["notify"], 0, "{report}");
    assert_eq!(report["asked"]["synthetic"], json!([]));

    // A notice that comes while there is no watch is told when there is
    // one again.
    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "0");
    let Some(report) = bench.play(
        &bench.plugin(&handoff),
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "pause": 300 },
            { "break_watch": true },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "until": "synthetic", "count": 1, "within": 15_000 },
            { "pause": 600 },
            { "cleanup": true },
        ]),
        "a notice that comes while the watch is broken",
    ) else {
        return;
    };
    all_reached(&report);
    assert_eq!(report["watches"], 2, "{report}");
    assert_eq!(
        report["asked"]["synthetic"],
        json!([{ "sessionID": "ses_used_last", "text": ONE, "delivery": "queue" }])
    );
    assert_eq!(bench.runs().len(), 1);
}

/// What the session used last was told in one scene that writes one notice,
/// when the stand-in for `handoff` prints `printed` at once and ends with
/// status 0. `None` only where there is no `node` and a person chose to go
/// on without it.
#[track_caller]
fn told_of(printed: &str, what: &str) -> Option<String> {
    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    let handoff = bench.stand_in(printed, 0, "0");
    let report = bench.play(
        &bench.plugin(&handoff),
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "until": "synthetic", "count": 1 },
            { "pause": 600 },
            { "cleanup": true },
        ]),
        what,
    )?;
    all_reached(&report);
    assert_eq!(report["errors"], json!([]), "{what}");
    assert_eq!(bench.runs().len(), 1, "{what}");
    let told = report["asked"]["synthetic"].as_array().unwrap();
    assert_eq!(told.len(), 1, "{what}");
    assert_eq!(told[0]["sessionID"], "ses_used_last", "{what}");
    assert_eq!(told[0]["delivery"], "queue", "{what}");
    Some(told[0]["text"].as_str().unwrap().to_owned())
}

/// The most characters the plugin keeps of what `notify` prints (section
/// 10, item 7).
const KEPT: usize = 65_536;

/// Section 10, item 7, "The person's own": "The plugin keeps up to 65,536
/// characters of what `notify` prints." What `notify` prints beyond them is
/// left out, and what is kept is put into the session: the first 65,536
/// characters, each of them whole. A run is not dropped for being long.
#[test]
fn what_notify_prints_beyond_65536_characters_is_left_out_and_the_rest_is_told() {
    // Characters of one byte.
    let Some(told) = told_of(&"x".repeat(70_000), "70,000 characters of one byte") else {
        return;
    };
    assert_eq!(told.chars().count(), KEPT);
    assert_eq!(told, "x".repeat(KEPT));

    // Characters of four bytes, which are two units each in a JavaScript
    // string. The cut falls between two characters and never inside one,
    // also where a character lies across two of the pieces the output
    // arrives in: 65,535 bytes come before the first of them.
    let long = format!("{}{}", "x".repeat(KEPT - 1), "😀".repeat(30_000));
    let told = told_of(&long, "a long run of characters of four bytes").unwrap();
    assert_eq!(told.chars().count(), KEPT);
    assert_eq!(told, format!("{}😀", "x".repeat(KEPT - 1)));
    assert!(!told.contains('\u{fffd}'), "a character was cut in two");
}

/// Section 10, item 7: what `notify` prints in 65,536 characters or fewer is
/// told whole. The measure is characters, not bytes: 65,536 characters of
/// three bytes each, and of four, are told whole too.
#[test]
fn what_notify_prints_in_65536_characters_is_told_whole() {
    for (character, what) in [
        ("x", "65,536 characters of one byte"),
        ("€", "65,536 characters of three bytes"),
        ("😀", "65,536 characters of four bytes"),
    ] {
        let printed = character.repeat(KEPT);
        let Some(told) = told_of(&printed, what) else {
            return;
        };
        assert_eq!(told.chars().count(), KEPT, "{what}");
        assert!(
            told == printed,
            "{what}: what was told is not what was printed"
        );
    }
    // The line feed at the end of the output is not counted against it: it
    // is left out, as for a short line.
    let told = told_of(
        &format!("{}\n", "x".repeat(KEPT - 1)),
        "a line feed at the end",
    )
    .unwrap();
    assert_eq!(told, "x".repeat(KEPT - 1));
}

/// When `HANDOFF.environment` has no `HANDOFF_HOME` (default `~/.handoff`),
/// an inherited `HANDOFF_HOME` from the parent process is deleted before
/// spawning `handoff notify`. When `HANDOFF.environment` sets `HANDOFF_HOME`,
/// it overrides the parent environment.
#[test]
fn default_folder_clears_inherited_handoff_home_while_custom_folder_sets_it() {
    let bench = Bench::new();
    // Without `HANDOFF_HOME` in `Launch.env`, `text_for` derives `notices` from
    // `command.parent().parent()`, which here is `bench.dir.path()`.
    let default_notices = bench.dir.path().join("state").join("notices");
    std::fs::create_dir_all(&default_notices).unwrap();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "0");
    let default_plugin = text_for(&Launch {
        command: handoff.to_str().unwrap().to_owned(),
        args: vec!["mcp".to_owned()],
        env: Vec::new(),
    })
    .unwrap();
    let Some(report) = bench.play_with_env(
        &default_notices,
        &default_plugin,
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "until": "synthetic", "count": 1 },
            { "cleanup": true },
        ]),
        &[("HANDOFF_HOME", "/stale/handoff/home")],
        "default folder deletes inherited HANDOFF_HOME",
    ) else {
        return;
    };
    all_reached(&report);
    let runs = bench.runs();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].handoff_home, "unset");

    let bench = Bench::new();
    std::fs::create_dir_all(bench.notices()).unwrap();
    let handoff = bench.stand_in(&format!("{ONE}\n"), 0, "0");
    let Some(report) = bench.play_with_env(
        &bench.notices(),
        &bench.plugin(&handoff),
        &["ses_used_last"],
        json!([
            { "setup": true },
            { "write": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json" },
            { "until": "synthetic", "count": 1 },
            { "cleanup": true },
        ]),
        &[("HANDOFF_HOME", "/stale/handoff/home")],
        "custom folder sets HANDOFF_HOME",
    ) else {
        return;
    };
    all_reached(&report);
    let runs = bench.runs();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].handoff_home, bench.folder().to_str().unwrap());
}
