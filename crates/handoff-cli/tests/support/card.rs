//! Runs the script of the handoff card without a browser, for the tests of
//! section 10, Cards, and of acceptance test 31 (section 12).
//!
//! `tests/card/run.js` takes the card's one script out of its HTML file and
//! runs it, unchanged, under Node against a stand-in for a page and a
//! stand-in for the chat that holds the card. [`play`] starts it with the
//! scenes a test wrote and returns what the page then held: every element
//! the script made, every text, every attribute, and every message the card
//! sent to the chat.
//!
//! The stand-in page has no parser of markup: a text is a text in it. What
//! a browser would parse as markup is a trap there, and [`Played::sound`]
//! fails a test when one was touched. So these tests show what the card's
//! own script does with what it is given. They do not show how a browser
//! lays the card out: `tests/card/mock-host.html` is for looking at that.
//!
//! # Node
//!
//! The script needs `node` to run. Where there is none, a test that needs
//! it fails and says so: an acceptance test that did not run has not
//! passed. A person without Node sets `HANDOFF_TEST_WITHOUT_NODE=1` to let
//! these tests end early instead, with a line on standard error that says
//! what was not run. That is refused where `CI` is set.

#![allow(dead_code)]

use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

use serde_json::{Value, json};

/// A subject that is markup, as acceptance test 31 has it: "shows a subject
/// that contains markup as text".
pub const MARKUP: &str = "<img src=x onerror=alert(1)><b>bold</b>";

/// The elements the card's script may make. None of them loads or runs
/// anything.
pub const ELEMENTS: [&str; 13] = [
    "button", "dd", "div", "dl", "dt", "h1", "h2", "li", "p", "pre", "section", "span", "ul",
];

/// The attributes the card's script may set, each with the values it may
/// have. `id` and `data-theme` take one of a few fixed words.
pub const ATTRIBUTES: [(&str, &[&str]); 5] = [
    ("type", &["button"]),
    ("disabled", &[""]),
    ("tabindex", &["-1"]),
    ("id", &["said", "step"]),
    ("data-theme", &["light", "dark"]),
];

/// What the card may ask of the chat that holds it (section 10, Cards).
pub const REQUESTS: [&str; 4] = ["ui/initialize", "ui/message", "ui/open-link", "tools/call"];

/// What the card may tell the chat without asking.
pub const NOTIFICATIONS: [&str; 2] = [
    "ui/notifications/initialized",
    "ui/notifications/size-changed",
];

/// The tools the card may call (section 10, Cards: "The card calls no other
/// tool").
pub const TOOLS: [&str; 3] = ["handoff_inbox", "handoff_status", "handoff_approve"];

/// The folder of `run.js` and of the stand-in chat for a browser.
fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("card")
}

/// True when `node` can be started.
fn node_is_there() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// Says, where a person reads it also when the test passes, that the card's
/// script was not run. `eprintln!` would be kept back by the test harness.
fn say_not_run(what: &str) {
    let line = format!(
        "\nNOT RUN: `node` was not found, and HANDOFF_TEST_WITHOUT_NODE is set. The card's \
         script was not run, so this was not tested: {what}\n"
    );
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}

/// Runs the card's script for each scene. `html` is the card's file, as a
/// server gave it. `what` says what the test shows with it.
///
/// `None` only where there is no `node` and a person chose to go on without
/// it. The caller then ends: it has nothing to judge.
#[track_caller]
pub fn play(html: &str, scenes: &Value, what: &str) -> Option<Vec<Played>> {
    if !node_is_there() {
        let allowed = std::env::var_os("HANDOFF_TEST_WITHOUT_NODE").is_some_and(|v| v == "1");
        let on_ci = std::env::var_os("CI").is_some();
        assert!(
            allowed && !on_ci,
            "`node` was not found, and this test runs the card's script with it: {what}. Install \
             Node. On a machine without it, HANDOFF_TEST_WITHOUT_NODE=1 lets the tests of the \
             card end without running the script, which is refused where CI is set"
        );
        say_not_run(what);
        return None;
    }
    let dir = tempfile::tempdir().unwrap();
    let card = dir.path().join("card.html");
    let script = dir.path().join("scenes.json");
    std::fs::write(&card, html).unwrap();
    std::fs::write(&script, scenes.to_string()).unwrap();
    let output = Command::new("node")
        .arg(folder().join("run.js"))
        .arg(&card)
        .arg(&script)
        .output()
        .expect("node starts");
    assert!(
        output.status.success(),
        "run.js failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reports: Vec<Value> = serde_json::from_slice(&output.stdout).expect("run.js writes JSON");
    assert_eq!(reports.len(), scenes.as_array().map_or(0, Vec::len));
    Some(reports.into_iter().map(Played).collect())
}

/// One scene with one result: the chat gives the card `result`, and the
/// page is looked at as `shown`.
pub fn scene(name: &str, result: &Value) -> Value {
    json!({
        "name": name,
        "steps": [
            { "notify": "ui/notifications/tool-result", "params": result },
            { "snapshot": "shown" },
        ],
    })
}

/// [`scene`], and then the steps of `more`.
pub fn scene_with(name: &str, result: &Value, more: Value) -> Value {
    let mut made = scene(name, result);
    let steps = made["steps"].as_array_mut().unwrap();
    steps.extend(more.as_array().cloned().unwrap_or_default());
    made
}

/// A step that presses the button with this label.
pub fn click(label: &str) -> Value {
    json!({ "click": label })
}

/// A step that looks at the page.
pub fn snapshot(name: &str) -> Value {
    json!({ "snapshot": name })
}

/// A tool result with one text, and what a card is given beside it.
pub fn result(text: &str, structured: Value) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "structuredContent": structured })
}

/// What one scene came to.
#[derive(Clone, Debug)]
pub struct Played(pub Value);

impl Played {
    /// Every text the page held at the snapshot `name`, each as the one
    /// text it was.
    #[track_caller]
    pub fn texts(&self, name: &str) -> Vec<String> {
        self.0["snapshots"][name]["texts"]
            .as_array()
            .unwrap_or_else(|| panic!("no snapshot {name}: {}", self.0))
            .iter()
            .map(|text| text.as_str().unwrap().to_owned())
            .collect()
    }

    /// The labels of the buttons the page held at the snapshot `name`.
    #[track_caller]
    pub fn buttons(&self, name: &str) -> Vec<String> {
        self.0["snapshots"][name]["buttons"]
            .as_array()
            .unwrap_or_else(|| panic!("no snapshot {name}: {}", self.0))
            .iter()
            .map(|button| button["label"].as_str().unwrap().to_owned())
            .collect()
    }

    /// True when the page held exactly this text, as one text of its own,
    /// at the snapshot `name`.
    #[track_caller]
    pub fn shows(&self, name: &str, text: &str) -> bool {
        self.texts(name).iter().any(|shown| shown == text)
    }

    /// Everything the card sent to the chat, in order.
    pub fn sent(&self) -> Vec<Value> {
        self.0["posted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|posted| posted["message"].clone())
            .collect()
    }

    /// The parameters of every request or notice with this method that the
    /// card sent.
    pub fn sent_as(&self, method: &str) -> Vec<Value> {
        self.sent()
            .into_iter()
            .filter(|message| message["method"] == method)
            .map(|message| message["params"].clone())
            .collect()
    }

    /// The sentences the card put into the chat with `ui/message`, whichever
    /// of the two shapes of its content it used.
    pub fn said(&self) -> Vec<String> {
        self.sent_as("ui/message")
            .iter()
            .map(|params| {
                assert_eq!(params["role"], "user", "{params}");
                let content = &params["content"];
                let block = if content.is_array() {
                    assert_eq!(content.as_array().unwrap().len(), 1, "{params}");
                    &content[0]
                } else {
                    content
                };
                assert_eq!(block["type"], "text", "{params}");
                block["text"].as_str().unwrap().to_owned()
            })
            .collect()
    }

    /// The tools the card called, each with its arguments.
    pub fn called(&self) -> Vec<(String, Value)> {
        self.sent_as("tools/call")
            .iter()
            .map(|params| {
                (
                    params["name"].as_str().unwrap().to_owned(),
                    params["arguments"].clone(),
                )
            })
            .collect()
    }

    /// Asserts what holds for every scene, whatever the card was given
    /// (section 10, Cards):
    ///
    /// - the script ran to its end without a fault;
    /// - nothing that a browser would parse as markup was touched;
    /// - every element it made is one of [`ELEMENTS`], so none is an
    ///   element that a text named;
    /// - every attribute it set is one of [`ATTRIBUTES`] with one of its
    ///   fixed values, so nothing it was given is in an attribute;
    /// - everything it sent the chat is one of [`REQUESTS`] and
    ///   [`NOTIFICATIONS`], and every tool it called one of [`TOOLS`].
    #[track_caller]
    pub fn sound(&self) -> &Self {
        let name = &self.0["name"];
        assert_eq!(self.0["errors"], json!([]), "{name}");
        assert_eq!(self.0["traps"], json!([]), "{name}");
        for made in self.0["created"].as_array().unwrap() {
            let tag = made.as_str().unwrap();
            assert!(ELEMENTS.contains(&tag), "{name}: the card made a <{tag}>");
        }
        for set in self.0["attributes"].as_array().unwrap() {
            let (attribute, value) = (set[1].as_str().unwrap(), set[2].as_str().unwrap());
            let allowed = ATTRIBUTES
                .iter()
                .find(|(known, _)| *known == attribute)
                .unwrap_or_else(|| panic!("{name}: the card set the attribute {attribute}"));
            assert!(
                allowed.1.contains(&value),
                "{name}: the card set {attribute} to {value:?}"
            );
        }
        for message in self.sent() {
            let method = message["method"].as_str().unwrap_or_default();
            if message.get("id").is_some() && message.get("method").is_some() {
                assert!(
                    REQUESTS.contains(&method),
                    "{name}: the card asked {method}"
                );
            } else if message.get("method").is_some() {
                assert!(
                    NOTIFICATIONS.contains(&method),
                    "{name}: the card sent {method}"
                );
            }
        }
        for (tool, _) in self.called() {
            assert!(
                TOOLS.contains(&tool.as_str()),
                "{name}: the card called {tool}"
            );
        }
        self
    }
}

/// What in a card's file would name an outside address, load something, or
/// reach the network or what a browser keeps (section 10, Cards: "The card
/// is one file with no outside address in it"). Empty for a card that does
/// none of it.
pub fn outside(html: &str) -> Vec<&'static str> {
    [
        "://",
        "http:",
        "//www",
        "src=",
        "href=",
        "srcset",
        "url(",
        "@import",
        "@font-face",
        "<link",
        "<img",
        "<iframe",
        "<object",
        "<embed",
        "<form",
        "<base",
        "<a ",
        "xmlns",
        "fetch(",
        "XMLHttpRequest",
        "WebSocket",
        "EventSource",
        "sendBeacon",
        "import(",
        "importScripts",
        "window.open",
    ]
    .into_iter()
    .filter(|needle| html.contains(needle))
    .collect()
}
