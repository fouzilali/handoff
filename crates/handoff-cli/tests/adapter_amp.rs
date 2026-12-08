//! The Amp adapter on sample settings files (section 9, Agent tool
//! adapters; section 12, stage 5 and acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.config/amp/settings.json` or `settings.jsonc` in it.
//! No real Amp is run and no real settings are read.
//!
//! Amp's settings may hold comments, so these samples are also the hard
//! test of the editor in `adapters::json_file`: comments, commas after last
//! members and unusual layouts must survive byte for byte. Two tests go
//! further than samples written by hand: they take settings files of each
//! kind and put one more comment, space or line break into every place
//! where one may stand, one at a time, and expect the entry to go in and
//! come out of each of these files with every comment kept.
//!
//! What the samples take from Amp's documentation, read on 26 November
//! 2026 (<https://ampcode.com/docs/cli/settings>,
//! <https://ampcode.com/docs/customize/mcp>,
//! <https://ampcode.com/cli-settings.schema.json>):
//!
//! - the two file names, and the folder `~/.config/amp`;
//! - the one key `"amp.mcpServers"`, and the servers `playwright`, `linear`
//!   and `sourcegraph` of the MCP page's example;
//! - the settings file of the settings page's example ([`DOCUMENTED`]), and
//!   the `//` comments of its `amp.mcpPermissions` example;
//! - a local server's members: `command`, `args` and `env`, and no other.
//!
//! What is assumed, because the documentation does not say: that comments
//! are allowed under both names of the file, that a comma after a last
//! member is allowed where comments are, and that Amp reads a file that
//! holds only `{ "amp.mcpServers": {} }` as no servers.

#[path = "support/adapters.rs"]
mod support;

use std::path::Path;

use handoff_cli::adapters::amp::Amp;
use handoff_cli::adapters::json_file::{self, Dialect, JsonError, Set};
use handoff_cli::adapters::{Adapter, AdapterError, Change, Detection, Launch, Verification};
use serde_json::json;
use support::{
    BACKUP_SUFFIX, Sandbox, acceptance_17, acceptance_17_in_later_runs,
    acceptance_17_over_the_persons_own, fail,
};

/// Amp's folder, inside the home directory.
const FOLDER: &str = ".config/amp";

/// Amp's settings file under its first name.
const JSON: &str = ".config/amp/settings.json";

/// Amp's settings file under its second name.
const JSONC: &str = ".config/amp/settings.jsonc";

/// The backup of the first.
const JSON_BACKUP: &str = ".config/amp/settings.json.handoff-backup";

/// The backup of the second.
const JSONC_BACKUP: &str = ".config/amp/settings.jsonc.handoff-backup";

/// A settings file with the three servers of the MCP page's example, between
/// other settings.
const OTHER_SERVERS: &str = r#"{
  "$schema": "https://ampcode.com/cli-settings.schema.json",
  "amp.showCosts": true,
  "amp.mcpServers": {
    "playwright": {
      "command": "npx",
      "args": ["-y", "@playwright/mcp@latest", "--headless"]
    },
    "linear": {
      "url": "https://mcp.linear.app/sse"
    },
    "sourcegraph": {
      "url": "${SRC_ENDPOINT}/.api/mcp/v1",
      "headers": { "Authorization": "token ${SRC_ACCESS_TOKEN}" }
    }
  },
  "amp.tools.disable": ["builtin:edit_file"]
}
"#;

/// A settings file written by hand: tabs, comments of both kinds and in
/// every place, commas after last members, a comment that looks like the
/// entry, and strings that look like comments.
const COMMENTED: &str = concat!(
    "// Amp settings: https://ampcode.com/docs/cli/settings\n",
    "{\n",
    "\t\"$schema\": \"https://ampcode.com/cli-settings.schema.json\",\n",
    "\t/* Costs are shown\n",
    "\t   in the status line. */\n",
    "\t\"amp.showCosts\": true, // for every thread\n",
    "\t\"amp.mcpPermissions\": [\n",
    "\t\t// Allow specific trusted MCP servers\n",
    "\t\t{ \"matches\": { \"command\": \"npx\", \"args\": \"* @playwright/mcp@*\" }, \"action\": \"allow\" },\n",
    "\t\t// Block potentially risky MCP servers\n",
    "\t\t{ \"matches\": { \"url\": \"*/malicious.com*\" }, \"action\": \"reject\" },\n",
    "\t],\n",
    "\t// \"amp.mcpServers\": { \"handoff\": { \"command\": \"/commented/out\" } },\n",
    "\t\"amp.mcpServers\": {\n",
    "\t\t// Browser automation.\n",
    "\t\t\"playwright\": {\n",
    "\t\t\t\"command\": \"npx\",\n",
    "\t\t\t\"args\": [\"-y\", \"@playwright/mcp@latest\", \"--headless\"], // no window\n",
    "\t\t},\n",
    "\t\t\"linear\": { \"url\": \"https://mcp.linear.app/sse\" }, /* remote */\n",
    "\t\t// \"old\": { \"command\": \"old-server\" },\n",
    "\t},\n",
    "\t\"amp.note\": \"a string with // slashes, /* stars */ and a \\\"quoted\\\" } brace\",\n",
    "}\n",
    "// The end.\n",
);

/// Every comment of [`COMMENTED`], and its other servers.
const COMMENTED_KEPT: [&str; 14] = [
    "// Amp settings: https://ampcode.com/docs/cli/settings",
    "/* Costs are shown\n\t   in the status line. */",
    "// for every thread",
    "// Allow specific trusted MCP servers",
    "// Block potentially risky MCP servers",
    "// \"amp.mcpServers\": { \"handoff\": { \"command\": \"/commented/out\" } },",
    "// Browser automation.",
    "// no window",
    "/* remote */",
    "// \"old\": { \"command\": \"old-server\" },",
    "// The end.",
    "\"playwright\": {",
    "\"linear\": { \"url\": \"https://mcp.linear.app/sse\" },",
    "\"a string with // slashes, /* stars */ and a \\\"quoted\\\" } brace\"",
];

/// The settings file that Amp's settings page shows as its example. It has
/// no servers yet.
const DOCUMENTED: &str = "{\n\t\"$schema\": \"https://ampcode.com/cli-settings.schema.json\",\n\t\"amp.showCosts\": true\n}\n";

/// A settings file on one line, with a comma after every last member.
const ONE_LINE_WITH_COMMAS: &str = r#"{"amp.mcpServers": {"a": {"command": "a"},},}"#;

/// A settings file written in a way that is unusual and that Amp can read.
struct Sample {
    /// What is unusual.
    what: &'static str,
    /// The file.
    text: &'static str,
    /// Texts in it that must stay as they are.
    kept: &'static [&'static str],
}

/// Layouts a person or a formatter could leave behind. The entry must go
/// into each, and come out again without a trace.
const UNUSUAL: &[Sample] = &[
    Sample {
        what: "members at the left edge",
        text: "{\n\"amp.showCosts\": true,\n\"amp.mcpServers\": {\n\"a\": { \"command\": \"a\" }\n}\n}\n",
        kept: &["\"a\": { \"command\": \"a\" }"],
    },
    Sample {
        what: "braces on lines of their own",
        text: "{\n    \"amp.mcpServers\":\n    {\n        \"a\":\n        {\n            \"command\": \"a\"\n        }\n    }\n}\n",
        kept: &["\"command\": \"a\""],
    },
    Sample {
        what: "closing braces that share a line with the last member",
        text: "{\n  \"amp.mcpServers\": {\n    \"a\": { \"command\": \"a\" } } }\n",
        kept: &["\"a\": { \"command\": \"a\" }"],
    },
    Sample {
        what: "comments between a name, its colon, its value and its comma",
        text: "{\n  \"amp.mcpServers\" /* name */ : /* value */ {\n    \"a\" /* name */ : /* value */ { \"command\": \"a\" } /* after */ , // end\n  } /* closed */ , // the last setting\n}\n",
        kept: &[
            "\"amp.mcpServers\" /* name */ : /* value */ {",
            "\"a\" /* name */ : /* value */ { \"command\": \"a\" } /* after */ , // end",
            "} /* closed */ , // the last setting",
        ],
    },
    Sample {
        what: "the setting's name written with an escape",
        text: "{\n  \"amp\\u002emcpServers\": {\n    \"a\": { \"command\": \"a\" }\n  }\n}\n",
        kept: &["\"amp\\u002emcpServers\": {"],
    },
    Sample {
        what: "no servers, and a comment where they would be",
        text: "{\n  \"amp.mcpServers\": { /* none yet */ }\n}\n",
        kept: &["/* none yet */"],
    },
    Sample {
        what: "no servers, and comments on lines of their own where they would be",
        text: "{\n  \"amp.mcpServers\": {\n    // none yet\n    /* really */\n  }\n}\n",
        kept: &["// none yet", "/* really */"],
    },
    Sample {
        what: "empty lines and a comment before the closing brace",
        text: "{\n  \"amp.mcpServers\": {\n    \"a\": { \"command\": \"a\" }\n\n    // more to come\n\n  }\n}\n",
        kept: &["\"a\": { \"command\": \"a\" }", "// more to come"],
    },
    Sample {
        what: "no setting for servers, a comma after the last setting and comments after it",
        text: "{\n  \"amp.showCosts\": true, // yes\n  // more to come\n}\n",
        kept: &["\"amp.showCosts\": true, // yes", "// more to come"],
    },
    Sample {
        what: "the servers as the last setting, with a comma and a comment",
        text: "{\n  \"amp.mcpServers\": {\n    \"a\": { \"command\": \"a\" },\n  }, // servers\n}\n",
        kept: &["\"a\": { \"command\": \"a\" },", "}, // servers"],
    },
    Sample {
        what: "one line with comments",
        text: "{ /* a */ \"amp.mcpServers\": { /* b */ } /* c */ }",
        kept: &["/* a */", "/* b */", "/* c */"],
    },
    Sample {
        what: "one line with commas after last members",
        text: ONE_LINE_WITH_COMMAS,
        kept: &["{\"a\": {\"command\": \"a\"},"],
    },
    Sample {
        what: "a comment after the document and no final line feed",
        text: "{\n  \"amp.mcpServers\": {}\n} // the end",
        kept: &["// the end"],
    },
    Sample {
        what: "strings that look like comments and braces",
        text: "{\n  \"amp.note\": \"// not a comment, /* nor this */ and a } brace\",\n  \"amp.mcpServers\": {\n    \"odd \\\"name\\\" // here\": { \"url\": \"https://example.com/a//b?c=/*d*/\" }\n  }\n}\n",
        kept: &[
            "\"// not a comment, /* nor this */ and a } brace\"",
            "\"odd \\\"name\\\" // here\": { \"url\": \"https://example.com/a//b?c=/*d*/\" }",
        ],
    },
    Sample {
        what: "letters outside ASCII in comments, names and values",
        text: "{\n  // Réglages d'Amp – 設定 🚀\n  \"amp.größe\": \"naïve café\",\n  \"amp.mcpServers\": {\n    \"日本語\": { \"command\": \"サーバー\", \"args\": [\"\\ud83d\\ude80\", \"\\u00e9\"] } // ✓\n  }\n}\n",
        kept: &[
            "// Réglages d'Amp – 設定 🚀",
            "\"amp.größe\": \"naïve café\",",
            "\"日本語\": { \"command\": \"サーバー\", \"args\": [\"\\ud83d\\ude80\", \"\\u00e9\"] }",
            "// ✓",
        ],
    },
    Sample {
        what: "deep values, odd numbers and commas after last elements",
        text: "{\n  \"amp.other\": [1, -2.5e+10, [[], {}], {\"k\": [null, true, false,],},],\n  \"amp.mcpServers\": {\"a\": {\"command\": \"a\", \"args\": [], \"env\": {}}}\n}\n",
        kept: &[
            "[1, -2.5e+10, [[], {}], {\"k\": [null, true, false,],},],",
            "\"a\": {\"command\": \"a\", \"args\": [], \"env\": {}}",
        ],
    },
    Sample {
        what: "spaces before colons and commas, and none after",
        text: "{\n  \"amp.showCosts\" :true ,\n  \"amp.mcpServers\" :{\n    \"a\" :{ \"command\" :\"a\" } ,\n    \"b\" :{ \"command\" :\"b\" }\n  }\n}\n",
        kept: &[
            "\"amp.showCosts\" :true ,",
            "\"a\" :{ \"command\" :\"a\" } ,",
            "\"b\" :{ \"command\" :\"b\" }",
        ],
    },
    Sample {
        what: "a comment over two lines after the last server",
        text: "{\n  \"amp.mcpServers\": {\n    \"a\": { \"command\": \"a\" } /* spans\n    two lines */\n  }\n}\n",
        kept: &["/* spans\n    two lines */"],
    },
    Sample {
        what: "tabs and then spaces",
        text: "{\n\t\"amp.mcpServers\": {\n\t  \"a\": { \"command\": \"a\" }\n\t}\n}\n",
        kept: &["\t  \"a\": { \"command\": \"a\" }"],
    },
    Sample {
        what: "an empty document over two lines, with spaces at their ends",
        text: "{   \n   }   \n",
        kept: &[],
    },
    Sample {
        what: "a byte order mark",
        text: "\u{feff}{\n  \"amp.mcpServers\": {}\n}\n",
        kept: &["\u{feff}"],
    },
    Sample {
        what: "other things named handoff, and other things named amp.mcpServers",
        text: "{\n  \"handoff\": { \"command\": \"decoy\" },\n  \"amp.mcpServers\": {\n    \"handoffs\": { \"command\": \"decoy\" }\n  },\n  \"amp.other\": { \"amp.mcpServers\": { \"handoff\": { \"command\": \"decoy\" } } }\n}\n",
        kept: &[
            "\"handoff\": { \"command\": \"decoy\" },",
            "\"handoffs\": { \"command\": \"decoy\" }",
            "\"amp.other\": { \"amp.mcpServers\": { \"handoff\": { \"command\": \"decoy\" } } }",
        ],
    },
];

/// A string as JSON writes it.
fn quoted(text: &str) -> String {
    serde_json::Value::String(text.to_owned()).to_string()
}

/// The entry `init` writes for `launch`, as Amp's documentation shapes a
/// local server: `command`, `args` and, when there is a variable, `env`.
fn entry_of(launch: &Launch) -> serde_json::Value {
    let mut entry = json!({
        "command": launch.command,
        "args": launch.args,
    });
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

/// Copies the string that starts at `chars[*at]`, with its quotes, to
/// `out`, and moves `at` past it.
fn copy_string(chars: &[char], at: &mut usize, out: &mut String) {
    let start = *at;
    *at += 1;
    while chars[*at] != '"' {
        if chars[*at] == '\\' {
            *at += 1;
        }
        *at += 1;
    }
    *at += 1;
    out.extend(&chars[start..*at]);
}

/// What a settings file says when it is read as JSON with comments: its
/// text without the byte order mark, the comments and the commas after last
/// members, read by `serde_json`. A file with nothing in it says `{}`.
///
/// This reader shares no code with the editor it checks.
fn as_json(text: &str) -> serde_json::Value {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let chars: Vec<char> = text.chars().collect();
    let mut plain = String::new();
    let mut at = 0;
    while at < chars.len() {
        match (chars[at], chars.get(at + 1)) {
            ('"', _) => copy_string(&chars, &mut at, &mut plain),
            ('/', Some('/')) => {
                while at < chars.len() && chars[at] != '\n' {
                    at += 1;
                }
            }
            ('/', Some('*')) => {
                at += 2;
                while !(chars[at] == '*' && chars[at + 1] == '/') {
                    at += 1;
                }
                at += 2;
                plain.push(' ');
            }
            (other, _) => {
                plain.push(other);
                at += 1;
            }
        }
    }
    let chars: Vec<char> = plain.chars().collect();
    let mut strict = String::new();
    let mut at = 0;
    while at < chars.len() {
        match chars[at] {
            '"' => copy_string(&chars, &mut at, &mut strict),
            ',' => {
                let next = chars[at + 1..].iter().find(|ch| !ch.is_whitespace());
                if !matches!(next, Some('}' | ']')) {
                    strict.push(',');
                }
                at += 1;
            }
            other => {
                strict.push(other);
                at += 1;
            }
        }
    }
    if strict.trim().is_empty() {
        return json!({});
    }
    serde_json::from_str(&strict).unwrap_or_else(|error| panic!("{error} in:\n{strict}"))
}

/// What registering did to a file, as the bytes it took out and the bytes
/// it put in their place: what is left of the two texts without what they
/// begin with alike and end with alike.
fn spliced(original: &str, registered: &str) -> (String, String) {
    let (old, new) = (original.as_bytes(), registered.as_bytes());
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let room = old.len().min(new.len()) - head;
    let tail = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (
        text(&old[head..old.len() - tail]),
        text(&new[head..new.len() - tail]),
    )
}

/// Moves `at` past the string that starts at `bytes[at]`.
fn past_string(bytes: &[u8], mut at: usize) -> usize {
    at += 1;
    while bytes[at] != b'"' {
        if bytes[at] == b'\\' {
            at += 1;
        }
        at += 1;
    }
    at + 1
}

/// Moves `at` past the comment that starts at `bytes[at]`: to the end of
/// its line, or past its `*/`.
fn past_comment(bytes: &[u8], mut at: usize) -> usize {
    if bytes[at + 1] == b'/' {
        while at < bytes.len() && bytes[at] != b'\n' {
            at += 1;
        }
        return at;
    }
    at += 2;
    while !(bytes[at] == b'*' && bytes[at + 1] == b'/') {
        at += 1;
    }
    at + 2
}

/// The comments of a settings file, in their order. A comment that ends a
/// line is given without the line's ending.
///
/// Like [`as_json`], this shares no code with the editor it checks.
fn comments_of(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut comments = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => at = past_string(bytes, at),
            b'/' => {
                let end = past_comment(bytes, at);
                comments.push(text[at..end].trim_end_matches('\r'));
                at = end;
            }
            _ => at += 1,
        }
    }
    comments
}

/// Where a settings file has room for white space or a comment: at its
/// beginning, at its end, and before and after each of its tokens, which
/// are its strings, its numbers and words, and each of `{}[],:`. The
/// comments that are there are passed over.
fn gaps(text: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut gaps = vec![0];
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b' ' | b'\t' | b'\n' | b'\r' => at += 1,
            b'/' => at = past_comment(bytes, at),
            first => {
                gaps.push(at);
                at = match first {
                    b'"' => past_string(bytes, at),
                    b'{' | b'}' | b'[' | b']' | b',' | b':' => at + 1,
                    _ => {
                        let rest = &bytes[at..];
                        let length = rest
                            .iter()
                            .position(|byte| b" \t\r\n{}[],:/\"".contains(byte))
                            .unwrap_or(rest.len());
                        at + length
                    }
                };
                gaps.push(at);
            }
        }
    }
    gaps.push(bytes.len());
    gaps.dedup();
    gaps
}

/// What a person or a formatter may put between two tokens of a settings
/// file: white space, line breaks of both kinds, and comments of both kinds
/// with and without lines of their own.
const BETWEEN: [&str; 10] = [
    " ",
    "\t",
    "\n",
    "\n\n",
    "\r\n",
    "/* c */",
    " /* c */ ",
    "/* a\n   b */",
    "// c\n",
    "\n// c\n",
];

/// A settings file with one more piece between two of its tokens.
struct Variant {
    /// Which file, which gap and which piece.
    what: String,
    /// Where the piece was put.
    gap: usize,
    /// The piece: one of [`BETWEEN`].
    piece: &'static str,
    /// The file.
    text: String,
}

/// `base` with each piece of [`BETWEEN`] in each of its gaps, one at a
/// time. Every one of them says what `base` says.
fn with_a_piece_in_each_gap(name: &str, base: &str) -> Vec<Variant> {
    let said = as_json(base);
    let mut variants = Vec::new();
    for gap in gaps(base) {
        for piece in BETWEEN {
            let text = format!("{}{piece}{}", &base[..gap], &base[gap..]);
            let what = format!("{name}, {piece:?} at byte {gap}");
            assert_eq!(as_json(&text), said, "{what}: the sample is wrong");
            variants.push(Variant {
                what,
                gap,
                piece,
                text,
            });
        }
    }
    variants
}

/// Where the entry is in the settings, for the editor.
const SETTING: [&str; 2] = ["amp.mcpServers", "handoff"];

/// A launch that needs no sandbox, for the checks on text alone.
fn sample_launch() -> Launch {
    Launch {
        command: "/Users/me/.handoff/bin/handoff".to_owned(),
        args: vec!["mcp".to_owned()],
        env: Vec::new(),
    }
}

/// Checks that `registered` is `original` with the entry for `launch` and
/// nothing else: by its bytes, and by what Amp would read from it.
fn assert_only_the_entry_was_put_in(what: &str, original: &str, registered: &str, launch: &Launch) {
    // By its bytes: one run of bytes was put in, which holds the entry.
    // What it took the place of is white space, or is in it again.
    let (taken, put) = spliced(original, registered);
    assert!(
        put.contains("\"handoff\"") && put.contains(&quoted(&launch.command)),
        "{what}: the entry is not what was put in: {put:?}"
    );
    assert!(
        taken.trim().is_empty() || put.contains(&taken),
        "{what}: registering took out {taken:?} and put in {put:?}"
    );

    // By what is read: the entry is in the one setting, and everything else
    // says what it said.
    let before = as_json(original);
    let mut now = as_json(registered);
    let servers = now["amp.mcpServers"]
        .as_object_mut()
        .unwrap_or_else(|| panic!("{what}: the servers are not an object:\n{registered}"));
    assert_eq!(
        servers.remove("handoff"),
        Some(entry_of(launch)),
        "{what}:\n{registered}"
    );
    if before.get("amp.mcpServers").is_none() {
        assert_eq!(
            now.as_object_mut().unwrap().remove("amp.mcpServers"),
            Some(json!({})),
            "{what}: the setting was created for the entry alone"
        );
    }
    assert_eq!(
        now, before,
        "{what}: something else than the entry changed:\n{registered}"
    );
}

/// Registers in a sandbox whose one settings file is `sample`, checks what
/// was written, unregisters, and expects the sample back. Then the whole of
/// acceptance test 17 in a sandbox of its own.
fn round_trip(what: &str, file: &str, sample: &str, kept: &[&str]) {
    let sandbox = Sandbox::new();
    sandbox.place(file, sample);
    let launch = sandbox.launch();
    let change = Amp.register(sandbox.env(), &launch);
    assert!(matches!(change, Ok(Change::Added)), "{what}: {change:?}");
    let registered = sandbox.read(file).unwrap();
    assert_only_the_entry_was_put_in(what, sample, &registered, &launch);
    let change = Amp.unregister(sandbox.env());
    assert!(matches!(change, Ok(Change::Removed)), "{what}: {change:?}");
    assert_eq!(sandbox.read(file).as_deref(), Some(sample), "{what}");

    let sandbox = Sandbox::new();
    sandbox.place(file, sample);
    let created = acceptance_17(&sandbox, &Amp, kept);
    assert!(created.is_empty(), "{what}: {created:?}");
    assert_eq!(sandbox.read(file).as_deref(), Some(sample), "{what}");
    assert_eq!(
        sandbox.files().len(),
        1,
        "{what}: the file, no backup of a file that is what it was, and no file under the \
         other name"
    );
}

/// Checks what is left of `original` after the entry went in and was taken
/// out again by its structure, without the bytes to put back: it says what
/// `original` said, and holds every comment of it, in their order. A
/// setting that was created for the entry may be left without servers.
fn assert_says_again(what: &str, original: &str, left: &str) {
    let said = as_json(original);
    let mut says = as_json(left);
    if said.get("amp.mcpServers").is_none() {
        assert_eq!(
            says.as_object_mut().unwrap().remove("amp.mcpServers"),
            Some(json!({})),
            "{what}: the setting that was created is left without servers:\n{left}"
        );
    }
    assert_eq!(says, said, "{what}:\n{left}");
    assert_eq!(
        comments_of(left),
        comments_of(original),
        "{what}: a comment was lost, changed or moved past another:\n{left}"
    );
}

/// Checks that a settings file the editor does not write into is left
/// untouched by `register`, and that the person gets the entry to paste.
fn assert_left_to_the_person(what: &str, file: &str, sample: &str) {
    let sandbox = Sandbox::new();
    sandbox.place(file, sample);
    let launch = sandbox.launch();
    assert!(
        matches!(
            Amp.verify(sandbox.env(), &launch),
            Verification::NotRegistered(_)
        ),
        "{what}"
    );
    let change = Amp.register(sandbox.env(), &launch).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{what}: {change:?}");
    };
    assert_eq!(manual.place, sandbox.path(file).display().to_string());
    assert_eq!(
        manual.reason, "it is written in a way this program does not edit",
        "{what}"
    );
    let pasted: serde_json::Value = serde_json::from_str(&manual.entry).unwrap();
    assert_eq!(
        pasted,
        json!({ "amp.mcpServers": { "handoff": entry_of(&launch) } })
    );
    assert_eq!(sandbox.read(file).as_deref(), Some(sample), "{what}");
    assert_eq!(
        sandbox.files().len(),
        1,
        "{what}: no backup and no other file"
    );
    assert!(nothing_recorded(&sandbox), "{what}");
}

/// True when nothing is in the record of what `init` registered.
fn nothing_recorded(sandbox: &Sandbox) -> bool {
    sandbox.env().record().tools().unwrap().is_empty()
}

// ----- Detecting -----

#[test]
fn amp_is_one_of_the_adapters_under_the_name_of_section_9() {
    assert_eq!(Amp.name(), "Amp");
    assert!(
        handoff_cli::adapters::all()
            .iter()
            .any(|adapter| adapter.name() == "Amp")
    );
}

#[test]
fn amp_is_found_by_its_folder() {
    let sandbox = Sandbox::new();
    assert_eq!(Amp.detect(sandbox.env()), Detection::Absent);

    // `~/.config` is every program's.
    sandbox.folder(".config");
    assert_eq!(Amp.detect(sandbox.env()), Detection::Absent);
    // A file of that name is not Amp's folder.
    let file = sandbox.place(FOLDER, "not a folder");
    assert_eq!(Amp.detect(sandbox.env()), Detection::Absent);
    std::fs::remove_file(file).unwrap();

    let folder = sandbox.folder(FOLDER);
    assert_eq!(Amp.detect(sandbox.env()), Detection::Folder(folder));
    assert!(sandbox.files().is_empty(), "detecting creates nothing");
    // Everything of Amp is reached through its settings file.
    assert_eq!(Amp.by_hand(sandbox.env(), &sandbox.launch()), None);
}

#[test]
fn amp_is_found_by_its_command_and_the_command_is_never_run() {
    let sandbox = Sandbox::new();
    sandbox.command("amp", |_| fail(1, "the adapter must not run Amp"));
    let command = sandbox.env().find_command("amp").unwrap();
    assert_eq!(
        Amp.detect(sandbox.env()),
        Detection::Command(command.clone())
    );
    assert!(
        !sandbox.path(".config").exists(),
        "detecting creates nothing"
    );
    // The command is named before the folder.
    sandbox.folder(FOLDER);
    assert_eq!(Amp.detect(sandbox.env()), Detection::Command(command));

    // Amp has `amp mcp add`, and no command that removes or lists a server:
    // section 9 has the adapter edit the file for all three.
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    assert!(Amp.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        Amp.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(Amp.unregister(sandbox.env()).unwrap(), Change::Removed);
    assert!(
        sandbox.all_runs().is_empty(),
        "the file is edited, and nothing is started: {:?}",
        sandbox.all_runs()
    );
}

#[test]
fn a_command_of_another_name_does_not_make_amp_present() {
    let sandbox = Sandbox::new();
    for name in ["ampcode", "amp-cli", "agent"] {
        sandbox.command(name, |_| fail(1, "not Amp"));
    }
    assert_eq!(Amp.detect(sandbox.env()), Detection::Absent);
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_amp_a_settings_file_with_other_servers_and_other_settings() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let created = acceptance_17(
        &sandbox,
        &Amp,
        &[
            "\"$schema\": \"https://ampcode.com/cli-settings.schema.json\",",
            "\"playwright\": {",
            "\"args\": [\"-y\", \"@playwright/mcp@latest\", \"--headless\"]",
            "\"linear\": {",
            "\"sourcegraph\": {",
            "\"headers\": { \"Authorization\": \"token ${SRC_ACCESS_TOKEN}\" }",
            "\"amp.tools.disable\": [\"builtin:edit_file\"]",
        ],
    );
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(JSON).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(
        sandbox.read(JSON_BACKUP),
        None,
        "the file is again what the backup held, so the backup is gone"
    );
    assert_eq!(sandbox.read(JSONC), None, "the other name is not created");
    assert_eq!(sandbox.files().len(), 1);
}

/// Acceptance test 17 as a person lives it: `init`, `init` again and `init
/// --remove` are runs of their own.
#[test]
fn e2e_17_amp_in_later_runs() {
    for (file, sample, kept) in [
        (
            JSON,
            OTHER_SERVERS,
            &["\"playwright\": {", "\"linear\": {"][..],
        ),
        (JSONC, COMMENTED, &COMMENTED_KEPT[..]),
    ] {
        let sandbox = Sandbox::new();
        sandbox.place(file, sample);
        let created = acceptance_17_in_later_runs(&sandbox, &Amp, kept);
        assert!(created.is_empty(), "{file}: {created:?}");
        assert_eq!(sandbox.read(file).as_deref(), Some(sample));
        assert_eq!(sandbox.files().len(), 1, "{file}: no backup is left");
    }
}

/// The same, starting from a server of the person's own under the name
/// `handoff`. Section 9: it "is replaced. `init` says so and names the
/// backup that holds it. The record keeps what was replaced, and `init
/// --remove` puts it back in the place of what `init` wrote: the same bytes
/// in a file `init` edits." So the file is byte for byte what it was, and
/// the backup, which held it all along, goes.
#[test]
fn e2e_17_amp_over_a_server_of_the_persons_own_named_handoff() {
    let sandbox = Sandbox::new();
    let own = OTHER_SERVERS.replace(
        "    \"linear\": {",
        "    \"handoff\": {\n      \"url\": \"https://mine.example/mcp\",\n      \"headers\": { \
         \"Authorization\": \"Bearer sample_token_of_mine\" }\n    },\n    \"linear\": {",
    );
    assert_ne!(own, OTHER_SERVERS);
    sandbox.place(JSON, &own);
    let seen = acceptance_17_over_the_persons_own(
        &sandbox,
        &Amp,
        &[
            "\"playwright\": {",
            "\"linear\": {",
            "\"sourcegraph\": {",
            "\"amp.tools.disable\": [\"builtin:edit_file\"]",
        ],
    );
    assert_eq!(seen.backups, [Path::new(JSON_BACKUP)]);
    assert_eq!(seen.registered[Path::new(JSON_BACKUP)], own.as_bytes());
    assert_eq!(
        seen.removed[Path::new(JSON)],
        own.as_bytes(),
        "the person's own server, with its token, is in the place of the entry `init` wrote"
    );
    assert_eq!(
        seen.removed.keys().collect::<Vec<_>>(),
        [Path::new(JSON)],
        "the file is again what the backup held, so the backup is gone"
    );
}

/// The same in `settings.jsonc`, where the person's own server is written
/// by hand with comments in it: the bytes of its value come back as they
/// were, comments and all.
#[test]
fn e2e_17_amp_over_a_commented_server_of_the_persons_own_in_settings_jsonc() {
    let sandbox = Sandbox::new();
    let own = "// Amp settings.\n{\n\t\"amp.mcpServers\": {\n\t\t\"handoff\": { // mine\n\t\t\t\"url\" \
               : \"https://mine.example/mcp\", /* remote */\n\t\t},\n\t\t\"playwright\": { \
               \"command\": \"npx\" }, // local\n\t},\n}\n";
    sandbox.place(JSONC, own);
    let seen = acceptance_17_over_the_persons_own(
        &sandbox,
        &Amp,
        &["// Amp settings.", "\"playwright\": {", "// local"],
    );
    assert_eq!(seen.backups, [Path::new(JSONC_BACKUP)]);
    assert_eq!(seen.removed[Path::new(JSONC)], own.as_bytes());
    assert_eq!(seen.removed.keys().collect::<Vec<_>>(), [Path::new(JSONC)]);
    assert!(nothing_recorded(&sandbox));
}

#[test]
fn the_entry_follows_the_other_servers_and_every_other_byte_stays() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    let expected = OTHER_SERVERS.replace(
        "      \"headers\": { \"Authorization\": \"token ${SRC_ACCESS_TOKEN}\" }\n    }\n",
        &format!(
            "      \"headers\": {{ \"Authorization\": \"token ${{SRC_ACCESS_TOKEN}}\" }}\n    \
             }},\n    \"handoff\": {{\n      \"command\": {},\n      \"args\": [\"mcp\"]\n    }}\n",
            quoted(&launch.command)
        ),
    );
    assert_ne!(expected, OTHER_SERVERS);
    let registered = sandbox.read(JSON).unwrap();
    assert_eq!(registered, expected);
    assert_only_the_entry_was_put_in("other servers", OTHER_SERVERS, &registered, &launch);
}

#[test]
fn the_entry_is_a_command_and_mcp_under_the_one_key_with_a_dot() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    Amp.register(sandbox.env(), &launch).unwrap();
    let file: serde_json::Value = serde_json::from_str(&sandbox.read(JSON).unwrap()).unwrap();
    // Amp's schema for a local server: `command`, `args`, `env`, and no
    // other member. So there is no "type" here.
    assert_eq!(
        file["amp.mcpServers"]["handoff"],
        json!({
            "command": sandbox.path(".handoff/bin/handoff"),
            "args": ["mcp"],
        }),
        "a path and `mcp`: no type, no key, no hub and no variable"
    );
    assert!(Path::new(&launch.command).is_absolute());
    assert_eq!(
        file.get("amp"),
        None,
        "the setting is one key, not a member `mcpServers` of a member `amp`"
    );
    // The other servers and settings are what they were.
    let original: serde_json::Value = serde_json::from_str(OTHER_SERVERS).unwrap();
    for other in ["playwright", "linear", "sourcegraph"] {
        assert_eq!(
            file["amp.mcpServers"][other],
            original["amp.mcpServers"][other]
        );
    }
    assert_eq!(file["amp.mcpServers"].as_object().unwrap().len(), 4);
    for setting in ["$schema", "amp.showCosts", "amp.tools.disable"] {
        assert_eq!(file[setting], original[setting]);
    }
    assert_eq!(file.as_object().unwrap().len(), 4);
}

#[test]
fn a_handoff_folder_that_is_not_the_default_one_is_carried_in_the_entrys_env() {
    for (file, sample) in [(JSON, OTHER_SERVERS), (JSONC, COMMENTED), (JSON, "")] {
        let sandbox = Sandbox::new();
        sandbox.place(file, sample);
        let launch = sandbox.launch_elsewhere();
        assert_eq!(launch.env.len(), 1);
        assert_eq!(launch.env[0].0, "HANDOFF_HOME");
        assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
        let registered = sandbox.read(file).unwrap();
        // `entry_of` holds the variable, so this checks that it is there.
        assert_only_the_entry_was_put_in(file, sample, &registered, &launch);
        assert_eq!(
            as_json(&registered)["amp.mcpServers"]["handoff"]["env"],
            json!({ "HANDOFF_HOME": launch.env[0].1 }),
            "HANDOFF_HOME and nothing else"
        );
        assert!(Amp.verify(sandbox.env(), &launch).is_registered());
        // The entry for the default folder is another entry.
        assert!(matches!(
            Amp.verify(sandbox.env(), &sandbox.launch()),
            Verification::Different(_)
        ));
        assert_eq!(Amp.unregister(sandbox.env()).unwrap(), Change::Removed);
        assert_eq!(sandbox.read(file).as_deref(), Some(sample));
    }
}

#[test]
fn the_launch_through_npx_is_registered_as_its_command_and_its_three_arguments() {
    // Section 9: when the binary could not be put in its place, `init`
    // registers `npx -y @handoffmd/cli mcp` instead.
    let sandbox = Sandbox::new();
    sandbox.place(JSONC, COMMENTED);
    let launch = Launch::npx(sandbox.handoff());
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    let registered = sandbox.read(JSONC).unwrap();
    assert_only_the_entry_was_put_in("npx", COMMENTED, &registered, &launch);
    assert_eq!(
        as_json(&registered)["amp.mcpServers"]["handoff"],
        json!({ "command": "npx", "args": ["-y", "@handoffmd/cli", "mcp"] })
    );
    let verified = Amp.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Registered(detail)
            if detail.ends_with("settings.jsonc starts npx -y @handoffmd/cli mcp")),
        "{verified:?}"
    );
    // Once the binary is in its place, the entry is another one, and a
    // later `init` replaces it.
    let installed = sandbox.launch();
    assert!(matches!(
        Amp.verify(sandbox.env(), &installed),
        Verification::Different(_)
    ));
    assert_eq!(
        Amp.register(&sandbox.later(), &installed).unwrap(),
        Change::Replaced
    );
    assert!(Amp.verify(sandbox.env(), &installed).is_registered());
    assert_eq!(Amp.unregister(&sandbox.later()).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(JSONC).as_deref(), Some(COMMENTED));
}

#[test]
fn req_02_an_account_key_in_the_environment_reaches_neither_the_settings_nor_the_record() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    sandbox.set_var("HANDOFF_ACCOUNT_KEY", "sample-account-key-not-a-real-one");
    sandbox.set_var("HANDOFF_HUB", "https://hub.example");
    for launch in [sandbox.launch(), sandbox.launch_elsewhere()] {
        Amp.register(sandbox.env(), &launch).unwrap();
        let mut written: Vec<Vec<u8>> = sandbox.files().into_values().collect();
        written.push(std::fs::read(sandbox.env().record().file()).unwrap());
        for bytes in written {
            let text = String::from_utf8(bytes).unwrap();
            assert!(!text.contains("sample-account-key"), "{text}");
            assert!(!text.contains("hub.example"), "{text}");
        }
    }
}

#[test]
fn e2e_17_amp_a_jsonc_file_with_comments_tabs_and_commas_after_last_members() {
    let sandbox = Sandbox::new();
    sandbox.place(JSONC, COMMENTED);
    let created = acceptance_17(&sandbox, &Amp, &COMMENTED_KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(JSONC).as_deref(), Some(COMMENTED));
    assert_eq!(sandbox.read(JSONC_BACKUP), None, "no backup is left");
    assert_eq!(
        sandbox.read(JSON),
        None,
        "the file that is there is edited, and the other name is not created"
    );
}

#[test]
fn e2e_17_amp_comments_are_kept_whichever_of_the_two_names_the_file_has() {
    // Amp's documentation shows comments in settings without saying that
    // they need the second name.
    let sandbox = Sandbox::new();
    sandbox.place(JSON, COMMENTED);
    let created = acceptance_17(&sandbox, &Amp, &COMMENTED_KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(JSON).as_deref(), Some(COMMENTED));
    assert_eq!(sandbox.read(JSONC), None);
}

#[test]
fn in_a_file_written_by_hand_the_entry_takes_the_files_tabs_and_commas() {
    let sandbox = Sandbox::new();
    sandbox.place(JSONC, COMMENTED);
    let launch = sandbox.launch();
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    // After the last server and the comment that ends its line, before the
    // comment on the next line. Not where a comment names the setting.
    let expected = COMMENTED.replace(
        "}, /* remote */\n",
        &format!(
            "}}, /* remote */\n\t\t\"handoff\": {{\n\t\t\t\"command\": {},\n\t\t\t\"args\": \
             [\"mcp\"]\n\t\t}},\n",
            quoted(&launch.command)
        ),
    );
    assert_ne!(expected, COMMENTED);
    let registered = sandbox.read(JSONC).unwrap();
    assert_eq!(registered, expected);
    assert_only_the_entry_was_put_in("comments", COMMENTED, &registered, &launch);
    for comment in &COMMENTED_KEPT[..11] {
        assert_eq!(registered.matches(comment).count(), 1, "{comment}");
    }
}

#[test]
fn e2e_17_amp_the_settings_file_of_amps_documentation_gets_the_setting_and_the_entry() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, DOCUMENTED);
    let launch = sandbox.launch();
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    assert_eq!(
        sandbox.read(JSON).unwrap(),
        format!(
            "{{\n\t\"$schema\": \"https://ampcode.com/cli-settings.schema.json\",\n\t\"amp.\
             showCosts\": true,\n\t\"amp.mcpServers\": {{\n\t\t\"handoff\": \
             {{\n\t\t\t\"command\": {},\n\t\t\t\"args\": [\"mcp\"]\n\t\t}}\n\t}}\n}}\n",
            quoted(&launch.command)
        )
    );
    assert_eq!(Amp.unregister(sandbox.env()).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(JSON).as_deref(), Some(DOCUMENTED));

    round_trip(
        "the documentation's example",
        JSON,
        DOCUMENTED,
        &["\"amp.showCosts\": true"],
    );
}

#[test]
fn e2e_17_amp_settings_written_in_unusual_ways() {
    for sample in UNUSUAL {
        for file in [JSON, JSONC] {
            round_trip(sample.what, file, sample.text, sample.kept);
        }
    }
}

#[test]
fn e2e_17_amp_windows_line_endings_and_no_final_line_feed() {
    for (file, sample, kept) in [
        (JSON, OTHER_SERVERS, &["\"linear\": {"][..]),
        (JSONC, COMMENTED, &["/* remote */", "// The end."][..]),
        (JSON, DOCUMENTED, &[][..]),
    ] {
        let windows = sample.trim_end().replace('\n', "\r\n");
        let sandbox = Sandbox::new();
        sandbox.place(file, &windows);
        let launch = sandbox.launch();
        Amp.register(sandbox.env(), &launch).unwrap();
        let registered = sandbox.read(file).unwrap();
        assert_eq!(
            registered.matches('\n').count(),
            registered.matches("\r\n").count(),
            "every line of the file ends as its lines did:\n{registered:?}"
        );
        assert!(
            !registered.ends_with('\n'),
            "no line feed is added at the end"
        );
        round_trip("Windows line endings", file, &windows, kept);
    }
}

#[test]
fn e2e_17_amp_a_file_on_one_line() {
    let one_line = r#"{"amp.showCosts":true,"amp.mcpServers":{"playwright":{"command":"npx","args":["-y","@playwright/mcp@latest"]}},"amp.tools.disable":[]}"#;
    round_trip(
        "one line",
        JSON,
        one_line,
        &[
            r#""playwright":{"command":"npx","args":["-y","@playwright/mcp@latest"]}"#,
            r#""amp.tools.disable":[]"#,
        ],
    );
    let sandbox = Sandbox::new();
    sandbox.place(JSON, one_line);
    let launch = sandbox.launch();
    Amp.register(sandbox.env(), &launch).unwrap();
    assert_eq!(
        sandbox.read(JSON).unwrap(),
        one_line.replace(
            "]}}",
            &format!(
                "]}}, \"handoff\": {{\"command\": {}, \"args\": [\"mcp\"]}}}}",
                quoted(&launch.command)
            )
        ),
        "the entry joins the line"
    );

    // Where the servers end with a comma, they still do.
    let sandbox = Sandbox::new();
    sandbox.place(JSONC, ONE_LINE_WITH_COMMAS);
    let launch = sandbox.launch();
    Amp.register(sandbox.env(), &launch).unwrap();
    assert_eq!(
        sandbox.read(JSONC).unwrap(),
        format!(
            "{{\"amp.mcpServers\": {{\"a\": {{\"command\": \"a\"}}, \"handoff\": \
             {{\"command\": {}, \"args\": [\"mcp\"]}},}},}}",
            quoted(&launch.command)
        ),
        "the entry joins the line, and takes the comma after it"
    );
}

#[test]
fn e2e_17_amp_a_file_without_servers() {
    for empty in [
        "{}",
        "{}\n",
        "{ }\n",
        "{\n}\n",
        "{\"amp.mcpServers\": {}}\n",
        "{\n  \"amp.mcpServers\": {\n  }\n}\n",
        "{\n    \"amp.showCosts\": true\n}\n",
        // Comments and no servers.
        "{\n  // none yet\n  \"amp.mcpServers\": {\n    // add them here\n  }\n}\n",
    ] {
        round_trip(empty, JSON, empty, &[]);
    }
}

#[test]
fn e2e_17_amp_an_empty_file() {
    for blank in ["", "\n", "  \r\n", "\u{feff}"] {
        for file in [JSON, JSONC] {
            let sandbox = Sandbox::new();
            sandbox.place(file, blank);
            assert!(matches!(
                Amp.verify(sandbox.env(), &sandbox.launch()),
                Verification::NotRegistered(_)
            ));
            let created = acceptance_17(&sandbox, &Amp, &[]);
            assert!(created.is_empty(), "{blank:?}: {created:?}");
            assert_eq!(
                sandbox.read(file).as_deref(),
                Some(blank),
                "the file is empty again, as it was"
            );
        }
    }
}

#[test]
fn an_empty_file_becomes_a_document_with_just_the_entry() {
    let sandbox = Sandbox::new();
    sandbox.place(JSONC, "");
    let launch = sandbox.launch();
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    assert_eq!(
        sandbox.read(JSONC).unwrap(),
        format!(
            "{{\n  \"amp.mcpServers\": {{\n    \"handoff\": {{\n      \"command\": {},\n      \
             \"args\": [\"mcp\"]\n    }}\n  }}\n}}\n",
            quoted(&launch.command)
        )
    );
}

/// Section 9: "a file that did not exist does not exist", and neither does
/// a folder that `init` made for it.
#[test]
fn e2e_17_amp_a_missing_file_is_created_as_settings_json_and_does_not_exist_afterwards() {
    // With Amp's folder there, and without it: Amp was then found by its
    // command, and has not written a setting yet.
    for with_folder in [true, false] {
        for check in [acceptance_17, acceptance_17_in_later_runs] {
            let sandbox = Sandbox::new();
            if with_folder {
                sandbox.folder(FOLDER);
            }
            let launch = sandbox.launch();
            let verified = Amp.verify(sandbox.env(), &launch);
            assert!(
                matches!(&verified, Verification::NotRegistered(detail)
                if detail.starts_with("neither settings.json nor settings.jsonc is in ")
                    && detail.ends_with("amp")),
                "{verified:?}"
            );

            // The first of the two names is created.
            assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
            assert_eq!(
                sandbox.files().keys().collect::<Vec<_>>(),
                [Path::new(JSON)],
                "the first of the two names, and no backup: there was nothing to back up"
            );
            assert_eq!(Amp.unregister(sandbox.env()).unwrap(), Change::Removed);

            let created = check(&sandbox, &Amp, &[]);
            assert!(created.is_empty(), "{created:?}");
            assert!(sandbox.files().is_empty(), "no file and no backup");
            assert_eq!(
                sandbox.path(FOLDER).exists(),
                with_folder,
                "Amp's folder stays when it was there, and goes when `init` made it"
            );
            assert_eq!(
                sandbox.path(".config").exists(),
                with_folder,
                "and so does the folder above it"
            );
            assert!(nothing_recorded(&sandbox));
            assert!(!sandbox.env().record().file().exists());

            // Registering again creates the file again.
            assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
            assert_eq!(
                as_json(&sandbox.read(JSON).unwrap()),
                json!({ "amp.mcpServers": { "handoff": entry_of(&launch) } })
            );
            assert_eq!(sandbox.read(JSON_BACKUP), None, "nothing to back up");
            assert_eq!(sandbox.read(JSONC), None);
        }
    }
}

/// What Amp does when a setting is saved: it writes its settings again, in
/// its own layout. The bytes `init` put in are then not found, and the
/// entry goes by its structure.
fn written_anew(sandbox: &Sandbox, file: &str) {
    let text = serde_json::to_string_pretty(&as_json(&sandbox.read(file).unwrap())).unwrap();
    sandbox.place(file, text);
}

/// Section 9: "A file or a container that `init` created and that holds
/// nothing else afterwards goes with them", and a container the person had
/// stays, also an empty one.
#[test]
fn after_amp_wrote_its_settings_anew_what_init_created_goes_and_what_was_there_stays() {
    for (before, after) in [
        // The setting was created for the entry.
        (
            "{\n  \"amp.showCosts\": true\n}\n",
            Some("{\n  \"amp.showCosts\": true\n}"),
        ),
        ("{}\n", Some("{}")),
        // It was there, with no server in it.
        (
            "{\"amp.mcpServers\": {}}\n",
            Some("{\n  \"amp.mcpServers\": {}\n}"),
        ),
        // The file held no document.
        ("\n", Some("\n")),
    ] {
        for file in [JSON, JSONC] {
            let sandbox = Sandbox::new();
            sandbox.place(file, before);
            let launch = sandbox.launch();
            assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
            written_anew(&sandbox, file);
            assert_eq!(
                Amp.unregister(&sandbox.later()).unwrap(),
                Change::Removed,
                "{file}, {before:?}"
            );
            assert_eq!(sandbox.read(file).as_deref(), after, "{file}, {before:?}");
            assert!(nothing_recorded(&sandbox));
        }
    }

    // A file that `init` created, in folders that `init` made.
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    written_anew(&sandbox, JSON);
    assert_eq!(Amp.unregister(&sandbox.later()).unwrap(), Change::Removed);
    assert!(sandbox.files().is_empty());
    assert!(!sandbox.path(".config").exists());
}

/// Before the file is replaced it is read again. What Amp saved in that
/// moment is kept: the entry is put into the settings as they are then.
#[test]
fn what_amp_saves_while_init_edits_the_settings_is_kept() {
    let sandbox = Sandbox::new();
    sandbox.place(JSONC, COMMENTED);
    let launch = sandbox.launch();
    let saved = COMMENTED.replace("\"--headless\"", "\"--isolated\"");
    assert_ne!(saved, COMMENTED);
    let once = std::sync::atomic::AtomicBool::new(false);
    let env = {
        let saved = saved.clone();
        sandbox.pausing(move |path| {
            if !once.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::fs::write(path, &saved).unwrap();
            }
        })
    };
    assert_eq!(Amp.register(&env, &launch).unwrap(), Change::Added);
    let registered = sandbox.read(JSONC).unwrap();
    assert_only_the_entry_was_put_in("saved in that moment", &saved, &registered, &launch);
    assert_eq!(sandbox.read(JSONC_BACKUP).as_deref(), Some(saved.as_str()));

    assert_eq!(Amp.unregister(&sandbox.later()).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(JSONC).as_deref(), Some(saved.as_str()));
    assert_eq!(sandbox.read(JSONC_BACKUP), None);
}

#[test]
fn e2e_17_amp_three_nested_keys_are_not_the_setting() {
    // Section 9: the member `handoff` of the ONE key "amp.mcpServers". What
    // is under `amp` > `mcpServers` is not Amp's setting, and is not
    // touched.
    let nested = "{\n  \"amp\": {\n    \"mcpServers\": {\n      \"handoff\": { \"command\": \
                  \"/nested/handoff\", \"args\": [\"mcp\"] }\n    }\n  }\n}\n";
    let sandbox = Sandbox::new();
    sandbox.place(JSON, nested);
    let launch = sandbox.launch();
    let verified = Amp.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::NotRegistered(detail)
            if detail.ends_with("settings.json has no server named handoff")),
        "{verified:?}"
    );
    assert_eq!(
        Amp.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.read(JSON).as_deref(), Some(nested));

    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    assert_eq!(
        sandbox.read(JSON).unwrap(),
        nested.replace(
            "    }\n  }\n}\n",
            &format!(
                "    }}\n  }},\n  \"amp.mcpServers\": {{\n    \"handoff\": {{\n      \"command\": \
                 {},\n      \"args\": [\"mcp\"]\n    }}\n  }}\n}}\n",
                quoted(&launch.command)
            )
        )
    );
    assert_eq!(Amp.unregister(sandbox.env()).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(JSON).as_deref(), Some(nested));

    round_trip(
        "three nested keys",
        JSON,
        nested,
        &["\"handoff\": { \"command\": \"/nested/handoff\", \"args\": [\"mcp\"] }"],
    );
}

#[cfg(unix)]
#[test]
fn a_file_that_is_created_is_closed_to_other_users_and_one_that_was_there_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;

    let sandbox = Sandbox::new();
    Amp.register(sandbox.env(), &sandbox.launch()).unwrap();
    assert_eq!(mode(&sandbox.path(JSON)), 0o600);

    let sandbox = Sandbox::new();
    let file = sandbox.place(JSONC, COMMENTED);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    Amp.register(sandbox.env(), &sandbox.launch()).unwrap();
    assert_eq!(mode(&file), 0o644);
    assert_eq!(mode(&sandbox.path(JSONC_BACKUP)), 0o644);
}

#[cfg(unix)]
#[test]
fn a_settings_file_that_is_a_link_stays_a_link_and_the_file_it_names_is_edited() {
    // Settings kept with other dotfiles, and linked into Amp's folder.
    let sandbox = Sandbox::new();
    let kept = sandbox.place("dotfiles/amp-settings.jsonc", COMMENTED);
    let link = sandbox.folder(FOLDER).join("settings.jsonc");
    std::os::unix::fs::symlink(&kept, &link).unwrap();
    let is_link = || std::fs::symlink_metadata(&link).unwrap().is_symlink();

    let launch = sandbox.launch();
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    assert!(is_link(), "the link was not replaced by a file");
    let registered = sandbox.read("dotfiles/amp-settings.jsonc").unwrap();
    assert_only_the_entry_was_put_in("a link", COMMENTED, &registered, &launch);
    assert_eq!(sandbox.read(JSONC).unwrap(), registered);
    assert_eq!(
        sandbox.read(JSONC_BACKUP).as_deref(),
        Some(COMMENTED),
        "the backup is beside the link, in Amp's folder"
    );
    assert_eq!(
        sandbox.read(JSON),
        None,
        "the file that is there is the one that is edited"
    );
    assert!(Amp.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        Amp.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );

    assert_eq!(Amp.unregister(sandbox.env()).unwrap(), Change::Removed);
    assert!(is_link());
    assert_eq!(
        sandbox.read("dotfiles/amp-settings.jsonc").as_deref(),
        Some(COMMENTED)
    );
    assert!(nothing_recorded(&sandbox));
}

#[test]
fn xdg_config_home_does_not_move_the_settings_file_that_is_edited() {
    // Amp's settings page gives `~/.config/amp/settings.json` for a
    // person's settings and names no variable. Only its page on plugins
    // names `XDG_CONFIG_HOME`, and for plugins. So the adapter reads no
    // variable, and the file it edits is the one the settings page gives.
    let sandbox = Sandbox::new();
    sandbox.place("xdg/amp/settings.json", OTHER_SERVERS);
    sandbox.set_var("XDG_CONFIG_HOME", sandbox.path("xdg"));
    assert_eq!(
        Amp.detect(sandbox.env()),
        Detection::Absent,
        "a folder under XDG_CONFIG_HOME is not the folder Amp's settings page gives"
    );

    let launch = sandbox.launch();
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    assert_eq!(
        as_json(&sandbox.read(JSON).unwrap()),
        json!({ "amp.mcpServers": { "handoff": entry_of(&launch) } })
    );
    assert_eq!(
        sandbox.read("xdg/amp/settings.json").as_deref(),
        Some(OTHER_SERVERS)
    );
    assert!(Amp.verify(sandbox.env(), &launch).is_registered());
}

// ----- Both files are there -----

#[test]
fn with_both_files_there_neither_is_changed_and_the_entry_is_given_to_paste() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    sandbox.place(JSONC, COMMENTED);
    let launch = sandbox.launch();
    let before = sandbox.files();

    let verified = Amp.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::NotRegistered(detail)
            if detail.contains("settings.json has no server named handoff; ")
                && detail.ends_with("settings.jsonc has no server named handoff")),
        "{verified:?}"
    );

    // Amp's documentation does not say which of the two it reads.
    let change = Amp.register(sandbox.env(), &launch).unwrap();
    let Change::Manual(manual) = change else {
        panic!("with both files there the person decides: {change:?}");
    };
    assert_eq!(
        manual.place,
        format!(
            "{} or {}",
            sandbox.path(JSON).display(),
            sandbox.path(JSONC).display()
        )
    );
    assert_eq!(
        manual.reason,
        "both files are there, and Amp's documentation does not say which of them Amp reads"
    );
    let pasted: serde_json::Value = serde_json::from_str(&manual.entry).unwrap();
    assert_eq!(
        pasted,
        json!({ "amp.mcpServers": { "handoff": entry_of(&launch) } })
    );

    assert_eq!(sandbox.files(), before, "no file, no backup, no change");
    assert!(nothing_recorded(&sandbox));
    assert_eq!(
        Amp.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.files(), before);
}

#[test]
fn with_both_files_there_amp_is_registered_only_when_both_hold_the_entry() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    let registered = sandbox.read(JSON).unwrap();

    // The person now starts a `settings.jsonc` beside it.
    sandbox.place(JSONC, COMMENTED);
    let verified = Amp.verify(sandbox.env(), &launch);
    let Verification::Unknown(detail) = &verified else {
        panic!("which file Amp reads is not known: {verified:?}");
    };
    assert!(
        detail.contains(&format!("settings.json starts {}; ", launch.command_line())),
        "{detail}"
    );
    assert!(
        detail.contains("settings.jsonc has no server named handoff: both files are there"),
        "{detail}"
    );
    assert!(
        detail.ends_with("Amp's documentation does not say which of them Amp reads"),
        "{detail}"
    );
    assert!(!detail.contains('\n'), "one line: {detail:?}");

    // A later `init` does not choose for the person.
    let files = sandbox.files();
    let change = Amp.register(&sandbox.later(), &launch).unwrap();
    assert!(matches!(change, Change::Manual(_)), "{change:?}");
    assert_eq!(sandbox.files(), files);

    // The person pastes the entry into the other file too, in their own
    // way.
    let pasted = COMMENTED.replace(
        "\t\t// Browser automation.\n",
        &format!(
            "\t\t\"handoff\": {{ \"args\": [\"mcp\"], \"command\": {} }},\n\t\t// Browser \
             automation.\n",
            quoted(&launch.command)
        ),
    );
    assert_ne!(pasted, COMMENTED);
    sandbox.place(JSONC, &pasted);
    let verified = Amp.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Registered(detail)
            if detail.matches(&format!(" starts {}", launch.command_line())).count() == 2),
        "{verified:?}"
    );
    let files = sandbox.files();
    assert_eq!(
        Amp.register(&sandbox.later(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.files(), files, "nothing is written");
    assert_eq!(sandbox.read(JSON).unwrap(), registered);

    // `init --remove` takes the entry out of both.
    assert_eq!(Amp.unregister(&sandbox.later()).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(JSON).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(sandbox.read(JSONC).as_deref(), Some(COMMENTED));
    assert!(nothing_recorded(&sandbox));
    assert_eq!(
        Amp.unregister(&sandbox.later()).unwrap(),
        Change::NothingToRemove
    );
}

#[test]
fn with_both_files_there_an_entry_that_is_wrong_in_both_is_left_to_the_person() {
    let stale = "{\n  \"amp.mcpServers\": {\n    \"handoff\": { \"command\": \
                 \"/old/place/handoff\", \"args\": [\"mcp\"] }\n  }\n}\n";
    let sandbox = Sandbox::new();
    sandbox.place(JSON, stale);
    sandbox.place(JSONC, stale);
    let launch = sandbox.launch();
    let verified = Amp.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Different(detail)
            if detail.matches("it starts /old/place/handoff mcp").count() == 2
                && !detail.contains('\n')),
        "{verified:?}"
    );
    let before = sandbox.files();
    let change = Amp.register(sandbox.env(), &launch).unwrap();
    assert!(matches!(change, Change::Manual(_)), "{change:?}");
    assert_eq!(sandbox.files(), before);
    assert!(nothing_recorded(&sandbox));
}

#[test]
fn with_both_files_there_one_that_cannot_be_parsed_is_named_and_the_other_is_cleaned() {
    let by_hand = "{\n  \"amp.mcpServers\": {\n    \"handoff\": { \"command\": \
                   \"/somewhere/handoff\", \"args\": [\"mcp\"] },\n    \"other\": { \"command\": \
                   \"other\" }\n  }\n}\n";
    let broken = "{\n  \"amp.mcpServers\": {\n    \"handoff\": {\n";
    let sandbox = Sandbox::new();
    sandbox.place(JSON, by_hand);
    sandbox.place(JSONC, broken);
    let launch = sandbox.launch();

    let verified = Amp.verify(sandbox.env(), &launch);
    let Verification::Unknown(detail) = &verified else {
        panic!("{verified:?}");
    };
    assert!(
        detail.contains("it starts /somewhere/handoff mcp; "),
        "{detail}"
    );
    assert!(detail.contains("settings.jsonc cannot be read"), "{detail}");
    let change = Amp.register(sandbox.env(), &launch).unwrap();
    assert!(matches!(change, Change::Manual(_)), "{change:?}");
    assert_eq!(sandbox.read(JSON).as_deref(), Some(by_hand));

    let change = Amp.unregister(sandbox.env()).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert_eq!(manual.place, sandbox.path(JSONC).display().to_string());
    assert!(manual.reason.contains("line 4"), "{}", manual.reason);
    assert_eq!(manual.entry, "the member amp.mcpServers > handoff");
    assert_eq!(sandbox.read(JSONC).as_deref(), Some(broken), "untouched");
    assert_eq!(sandbox.read(JSONC_BACKUP), None);
    assert_eq!(
        sandbox.read(JSON).unwrap(),
        "{\n  \"amp.mcpServers\": {\n    \"other\": { \"command\": \"other\" }\n  }\n}\n",
        "the file that can be read is cleaned"
    );

    // Neither can be parsed: both are named, and neither is touched.
    let sandbox = Sandbox::new();
    sandbox.place(JSON, "[");
    sandbox.place(JSONC, broken);
    let before = sandbox.files();
    let change = Amp.unregister(sandbox.env()).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert_eq!(
        manual.place,
        format!(
            "{} and {}",
            sandbox.path(JSON).display(),
            sandbox.path(JSONC).display()
        )
    );
    assert!(manual.reason.contains("; "), "{}", manual.reason);
    assert_eq!(manual.entry, "the member amp.mcpServers > handoff");
    assert_eq!(sandbox.files(), before);
}

/// Section 9: "`handoff init --remove` deletes every entry it added." The
/// record names the file `register` wrote. A server named `handoff` that the
/// person put into the other file, and that is not the entry `init` wrote,
/// is theirs: that file is left byte for byte.
#[test]
fn a_server_of_the_persons_own_in_the_other_file_stays_when_inits_entry_is_removed() {
    let mine = "{\n  // my own server\n  \"amp.mcpServers\": {\n    \"handoff\": { \"command\": \"/opt/mine\" }\n  }\n}\n";
    for (written, other, sample) in [(JSON, JSONC, OTHER_SERVERS), (JSONC, JSON, COMMENTED)] {
        let sandbox = Sandbox::new();
        sandbox.place(written, sample);
        let launch = sandbox.launch();
        assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
        assert_eq!(sandbox.env().record().tools().unwrap(), ["Amp"]);

        // Later the person starts the other file, with a server of their
        // own under the same name.
        sandbox.place(other, mine);

        let later = sandbox.later();
        assert_eq!(
            Amp.unregister(&later).unwrap(),
            Change::Removed,
            "{written}"
        );
        assert_eq!(
            sandbox.read(written).as_deref(),
            Some(sample),
            "the file `init` wrote is what it was before `init`"
        );
        assert_eq!(
            sandbox.read(other).as_deref(),
            Some(mine),
            "the person's own server is not `init`'s to remove"
        );
        assert_eq!(
            sandbox.read(&format!("{other}{BACKUP_SUFFIX}")),
            None,
            "a file that is left alone is not backed up"
        );
        assert!(nothing_recorded(&sandbox));
    }

    // The same where `init` created its file: that file goes, and the
    // person's file is left alone.
    let sandbox = Sandbox::new();
    sandbox.folder(FOLDER);
    let launch = sandbox.launch();
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    sandbox.place(JSONC, mine);
    assert_eq!(Amp.unregister(&sandbox.later()).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(JSONC).as_deref(), Some(mine));
    assert_eq!(
        sandbox.read(JSON),
        None,
        "the file `init` created holds nothing else, and does not exist again"
    );
    assert_eq!(sandbox.files().len(), 1, "the person's file, and no backup");
    assert!(nothing_recorded(&sandbox));
}

/// When the file `init` wrote is gone and the other file holds a server of
/// the person's own, nothing there is `init`'s either.
#[test]
fn after_the_file_init_wrote_is_gone_a_server_of_the_persons_own_is_left_alone() {
    let mine =
        "{\n  \"amp.mcpServers\": {\n    \"handoff\": { \"command\": \"/opt/mine\" }\n  }\n}\n";
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    std::fs::remove_file(sandbox.path(JSON)).unwrap();
    sandbox.place(JSONC, mine);

    let later = sandbox.later();
    assert_eq!(Amp.unregister(&later).unwrap(), Change::NothingToRemove);
    assert_eq!(sandbox.read(JSONC).as_deref(), Some(mine));
    assert_eq!(sandbox.read(JSON), None);
    assert!(
        nothing_recorded(&sandbox),
        "the file the record was about is gone, and so is the record"
    );
}

#[test]
fn an_entry_is_still_found_and_removed_after_settings_json_became_settings_jsonc() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    assert_eq!(sandbox.env().record().tools().unwrap(), ["Amp"]);

    // The person renames the file to write comments in it, and writes one.
    let renamed = format!("// My settings.\n{}", sandbox.read(JSON).unwrap());
    std::fs::remove_file(sandbox.path(JSON)).unwrap();
    sandbox.place(JSONC, &renamed);

    let later = sandbox.later();
    assert!(Amp.verify(&later, &launch).is_registered());
    assert_eq!(Amp.register(&later, &launch).unwrap(), Change::AlreadyRight);
    assert_eq!(sandbox.read(JSONC).unwrap(), renamed);
    assert_eq!(sandbox.read(JSON), None, "the first name is not made again");

    assert_eq!(Amp.unregister(&later).unwrap(), Change::Removed);
    assert_eq!(
        sandbox.read(JSONC).unwrap(),
        format!("// My settings.\n{OTHER_SERVERS}")
    );
    assert_eq!(sandbox.read(JSON), None);
    assert!(
        nothing_recorded(&sandbox),
        "what was recorded for the first name is gone too"
    );
    assert_eq!(Amp.unregister(&later).unwrap(), Change::NothingToRemove);
}

// ----- A file that cannot be parsed -----

#[test]
fn a_file_that_cannot_be_parsed_is_left_untouched_and_the_entry_is_given_to_paste() {
    let broken: [&[u8]; 16] = [
        // Cut off in the middle.
        b"{\n  \"amp.mcpServers\": {\n    \"playwright\": {\n",
        // A comma is missing.
        b"{\"amp.mcpServers\": {\"a\": {\"command\": \"a\"} \"b\": {\"command\": \"b\"}}}",
        // Not an object where the servers should be.
        b"{\"amp.mcpServers\": []}",
        b"{\"amp.mcpServers\": null}",
        b"{\"amp.mcpServers\": \"none\"}",
        b"[]",
        // The setting is there twice: which does Amp read?
        b"{\"amp.mcpServers\": {}, \"amp.mcpServers\": {}}",
        // So is the server.
        b"{\"amp.mcpServers\": {\"handoff\": {\"command\": \"a\"}, \"handoff\": {\"command\": \"b\"}}}",
        // Comments and no document.
        b"// nothing yet\n",
        // A comment that does not end.
        b"{\n  /* \"amp.mcpServers\": {}\n}\n",
        // Other ways of writing that are not JSON with comments.
        b"{'amp.mcpServers': {}}",
        b"{amp.mcpServers: {}}",
        b"{\n  # servers\n  \"amp.mcpServers\": {}\n}\n",
        b"{\"amp.mcpServers\": {}} {}",
        b"{\"amp.mcpServers\": {\"a\": 01}}",
        // Not text.
        b"{\"amp.note\": \"\xff\xfe\", \"amp.mcpServers\": {}}",
    ];
    for file in [JSON, JSONC] {
        for bytes in broken {
            let shown = String::from_utf8_lossy(bytes);
            let sandbox = Sandbox::new();
            sandbox.place(file, bytes);
            let launch = sandbox.launch();
            let verified = Amp.verify(sandbox.env(), &launch);
            assert!(
                matches!(
                    verified,
                    Verification::Unknown(_) | Verification::NotRegistered(_)
                ),
                "{shown:?}: {verified:?}"
            );

            let change = Amp.register(sandbox.env(), &launch).unwrap();
            let Change::Manual(manual) = change else {
                panic!("{shown:?} should be left to the person: {change:?}");
            };
            assert_eq!(manual.place, sandbox.path(file).display().to_string());
            assert!(!manual.reason.is_empty(), "{shown:?}");
            // What is given to paste is a whole file with just the entry.
            let pasted: serde_json::Value = serde_json::from_str(&manual.entry).unwrap();
            assert_eq!(
                pasted,
                json!({ "amp.mcpServers": { "handoff": entry_of(&launch) } })
            );

            let files = sandbox.files();
            assert_eq!(
                files.get(Path::new(file)).map(Vec::as_slice),
                Some(bytes),
                "untouched"
            );
            assert_eq!(
                files.len(),
                1,
                "no backup, no temporary file, no other name"
            );
            assert!(
                nothing_recorded(&sandbox),
                "nothing was registered, so nothing is recorded"
            );
        }
    }
}

#[test]
fn a_layout_the_editor_does_not_write_into_is_left_untouched() {
    for odd in [
        // A comma on a line of its own.
        "{\n  \"amp.mcpServers\": {\n    \"a\": { \"command\": \"a\" }\n    ,\n  }\n}\n",
        // No servers, and the closing brace after a comment on its line.
        "{\n  \"amp.mcpServers\": {\n    /* none */ }\n}\n",
    ] {
        assert_left_to_the_person(odd, JSONC, odd);
    }
}

#[test]
fn a_file_that_cannot_be_parsed_says_so_to_doctor() {
    let sandbox = Sandbox::new();
    sandbox.place(JSONC, "{\n  // servers\n  \"amp.mcpServers\": {\n");
    let verified = Amp.verify(sandbox.env(), &sandbox.launch());
    let Verification::Unknown(detail) = verified else {
        panic!("{verified:?}");
    };
    assert!(detail.contains("settings.jsonc cannot be read"), "{detail}");
    assert!(detail.contains("line 4"), "{detail}");
    assert!(!detail.contains('\n'), "one line: {detail:?}");
}

// ----- A registration that fails -----

/// After a registration that failed, the record is what it was before. A
/// record that named Amp for an entry that was never written would have a
/// later `init --remove` take out an entry the person wrote by hand in the
/// meantime.
#[test]
fn a_registration_that_fails_leaves_nothing_in_the_record() {
    for (file, backup, sample) in [
        (JSON, JSON_BACKUP, OTHER_SERVERS),
        (JSONC, JSONC_BACKUP, COMMENTED),
    ] {
        // The file is there and cannot be backed up: a folder has the name.
        let sandbox = Sandbox::new();
        sandbox.place(file, sample);
        sandbox.folder(backup);
        let error = Amp.register(sandbox.env(), &sandbox.launch()).unwrap_err();
        assert!(matches!(error, AdapterError::Io { .. }), "{error:?}");
        assert_eq!(sandbox.read(file).as_deref(), Some(sample));
        assert!(
            nothing_recorded(&sandbox),
            "{file}: nothing was written, so nothing is recorded"
        );
    }
}

// ----- An entry that is there already -----

#[test]
fn an_entry_that_is_right_is_left_alone_byte_for_byte() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    // Written by hand: on one line, in another order, between comments.
    let by_hand = format!(
        "{{\n\t// by hand\n\t\"amp.mcpServers\": {{ \"handoff\": {{ \"args\": [\"mcp\"], \
         \"command\": {} }}, /* mine */ }},\n}}\n",
        quoted(&launch.command)
    );
    sandbox.place(JSONC, &by_hand);
    assert!(Amp.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        Amp.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(JSONC).unwrap(), by_hand);
    assert_eq!(sandbox.files().len(), 1, "nothing was written");
    assert!(
        nothing_recorded(&sandbox),
        "an entry `init` did not add is not recorded as its own"
    );
}

/// Amp's schema allows a local server three members: `command`, `args` and
/// `env`. So the one thing a person can add to the entry `init` wrote, and
/// still have a local server of Amp, is `env`. An empty one sets no
/// variable: the entry starts what it started, a later `init` leaves it byte
/// for byte, and `doctor` calls it registered.
#[test]
fn an_entry_with_an_empty_env_is_the_entry_and_is_left_alone() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(Amp.register(sandbox.env(), &launch).unwrap(), Change::Added);
    let registered = sandbox.read(JSON).unwrap();
    let edited = registered.replace(
        "\"args\": [\"mcp\"]\n",
        "\"args\": [\"mcp\"],\n      \"env\": {} // none yet\n",
    );
    assert_ne!(edited, registered);
    sandbox.place(JSON, &edited);

    let later = sandbox.later();
    let verified = Amp.verify(&later, &launch);
    assert!(
        matches!(&verified, Verification::Registered(detail)
            if detail.ends_with(&format!("settings.json starts {}", launch.command_line()))),
        "{verified:?}"
    );
    assert_eq!(Amp.register(&later, &launch).unwrap(), Change::AlreadyRight);
    assert_eq!(sandbox.read(JSON).unwrap(), edited, "byte for byte");
    assert_eq!(
        sandbox.read(JSON_BACKUP).as_deref(),
        Some(OTHER_SERVERS),
        "the later run wrote nothing, so it backed nothing up"
    );
    assert_eq!(Amp.unregister(&later).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(JSON).as_deref(), Some(OTHER_SERVERS));

    // With both files there, the same entry counts as right in each.
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let with_env = format!(
        "{{\n  \"amp.mcpServers\": {{\n    \"handoff\": {{ \"command\": {}, \"args\": [\"mcp\"], \"env\": {{}} }}\n  }}\n}}\n",
        quoted(&launch.command)
    );
    sandbox.place(JSON, &with_env);
    sandbox.place(JSONC, &with_env);
    assert!(Amp.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        Amp.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.files().len(), 2, "nothing was written");
}

#[test]
fn an_entry_with_another_path_is_replaced_and_nothing_else_changes() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let stale = OTHER_SERVERS.replace(
        "    \"linear\": {",
        "    \"handoff\": {\n      \"command\": \"/old/place/handoff\",\n      \"args\": \
         [\"mcp\"]\n    },\n    \"linear\": {",
    );
    assert_ne!(stale, OTHER_SERVERS);
    sandbox.place(JSON, &stale);

    let verified = Amp.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Different(detail)
            if detail.ends_with("it starts /old/place/handoff mcp")),
        "{verified:?}"
    );

    assert_eq!(
        Amp.register(sandbox.env(), &launch).unwrap(),
        Change::ReplacedAfterBackup(vec![sandbox.path(JSON_BACKUP)]),
        "`init` did not write that entry, so the answer names the backup that holds it"
    );
    assert_eq!(
        sandbox.read(JSON).unwrap(),
        stale.replace("\"/old/place/handoff\"", &quoted(&launch.command)),
        "only the value of the entry changed"
    );
    assert_eq!(sandbox.read(JSON_BACKUP).as_deref(), Some(stale.as_str()));
    assert!(Amp.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        Amp.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.env().record().tools().unwrap(), ["Amp"]);

    // Removing puts back what the entry was before `init`, byte for byte
    // (section 9: "`init --remove` puts it back in the place of what `init`
    // wrote"), and the backup goes with the file being what it holds.
    assert_eq!(Amp.unregister(&sandbox.later()).unwrap(), Change::PutBack);
    assert_eq!(sandbox.read(JSON).as_deref(), Some(stale.as_str()));
    assert_eq!(sandbox.read(JSON_BACKUP), None);
    assert!(nothing_recorded(&sandbox));
}

/// An entry that `init` wrote in an earlier run, for another handoff folder
/// or another path of the binary, is `init`'s own. It is replaced, no
/// backup is written for it, and `init --remove` still gives the file as it
/// was before `init`.
#[test]
fn an_entry_init_wrote_earlier_is_replaced_and_no_backup_is_written_for_it() {
    for (file, backup, sample) in [
        (JSON, JSON_BACKUP, OTHER_SERVERS),
        (JSONC, JSONC_BACKUP, COMMENTED),
    ] {
        let sandbox = Sandbox::new();
        sandbox.place(file, sample);
        let earlier = sandbox.launch_elsewhere();
        assert_eq!(
            Amp.register(sandbox.env(), &earlier).unwrap(),
            Change::Added
        );
        let launch = sandbox.launch();
        assert_eq!(
            Amp.register(&sandbox.later(), &launch).unwrap(),
            Change::Replaced,
            "{file}"
        );
        assert!(Amp.verify(sandbox.env(), &launch).is_registered());
        assert_eq!(
            sandbox.read(backup).as_deref(),
            Some(sample),
            "the backup holds the file as it was before `init` first changed it"
        );

        assert_eq!(Amp.unregister(&sandbox.later()).unwrap(), Change::Removed);
        assert_eq!(sandbox.read(file).as_deref(), Some(sample), "{file}");
        assert_eq!(sandbox.read(backup), None, "{file}");
        assert!(nothing_recorded(&sandbox));
    }
}

#[test]
fn an_entry_in_a_commented_file_is_replaced_between_its_comments() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let stale = COMMENTED.replace(
        "\t\t// \"old\": { \"command\": \"old-server\" },\n",
        "\t\t\"handoff\": /* moved */ { \"command\": \"/old/place/handoff\" }, // stale\n",
    );
    assert_ne!(stale, COMMENTED);
    sandbox.place(JSONC, &stale);
    assert_eq!(
        Amp.register(sandbox.env(), &launch).unwrap(),
        Change::ReplacedAfterBackup(vec![sandbox.path(JSONC_BACKUP)])
    );
    assert_eq!(sandbox.read(JSONC_BACKUP).as_deref(), Some(stale.as_str()));
    assert_eq!(
        sandbox.read(JSONC).unwrap(),
        stale.replace(
            "{ \"command\": \"/old/place/handoff\" }",
            &format!(
                "{{\n\t\t\t\"command\": {},\n\t\t\t\"args\": [\"mcp\"]\n\t\t}}",
                quoted(&launch.command)
            )
        ),
        "the value changed, and the comments around it stayed"
    );
    assert!(Amp.verify(sandbox.env(), &launch).is_registered());
}

/// Entries named `handoff` that are not the one `init` writes for `launch`,
/// each with what `doctor` says it starts.
fn other_entries(launch: &Launch) -> Vec<(String, String)> {
    let command = quoted(&launch.command);
    let unreadable = "nothing this program can read".to_owned();
    vec![
        // Amp's schema allows a local server no "type".
        (
            format!("{{\"type\": \"stdio\", \"command\": {command}, \"args\": [\"mcp\"]}}"),
            format!("{} mcp", launch.command),
        ),
        // A folder that is not the one this run is for.
        (
            format!(
                "{{\"command\": {command}, \"args\": [\"mcp\"], \"env\": {{\"HANDOFF_HOME\": \
                 \"/elsewhere\"}}}}"
            ),
            format!("{} mcp", launch.command),
        ),
        (
            r#"{"command": "npx", "args": ["-y", "@handoffmd/cli", "mcp"]}"#.to_owned(),
            "npx -y @handoffmd/cli mcp".to_owned(),
        ),
        (
            format!("{{\"command\": {command}}}"),
            launch.command.clone(),
        ),
        (
            r#"{"url": "https://handoff.example/mcp"}"#.to_owned(),
            unreadable.clone(),
        ),
        (r#""handoff mcp""#.to_owned(), unreadable.clone()),
        ("null".to_owned(), unreadable),
    ]
}

#[test]
fn an_entry_that_would_start_something_else_is_replaced() {
    let count = other_entries(&Sandbox::new().launch()).len();
    assert_eq!(count, 7);
    for index in 0..count {
        let sandbox = Sandbox::new();
        let launch = sandbox.launch();
        let (found, starts) = other_entries(&launch).swap_remove(index);
        sandbox.place(
            JSON,
            format!("{{\n  \"amp.mcpServers\": {{\n    \"handoff\": {found}\n  }}\n}}\n"),
        );
        let verified = Amp.verify(sandbox.env(), &launch);
        assert!(
            matches!(&verified, Verification::Different(detail)
                if detail.ends_with(&format!("it starts {starts}"))),
            "{found}: {verified:?}"
        );
        assert_eq!(
            Amp.register(sandbox.env(), &launch).unwrap(),
            Change::ReplacedAfterBackup(vec![sandbox.path(JSON_BACKUP)]),
            "{found}"
        );
        assert_eq!(
            as_json(&sandbox.read(JSON).unwrap()),
            json!({ "amp.mcpServers": { "handoff": entry_of(&launch) } })
        );
        assert!(Amp.verify(sandbox.env(), &launch).is_registered());
    }
}

// ----- Removing -----

#[test]
fn what_the_person_changed_after_registering_is_kept_when_the_entry_is_removed() {
    let sandbox = Sandbox::new();
    sandbox.place(JSONC, COMMENTED);
    Amp.register(sandbox.env(), &sandbox.launch()).unwrap();
    // The person changes a server, and puts one where a comment was, after
    // the entry.
    let theirs = |text: &str| {
        text.replace("\"--headless\"", "\"--isolated\"").replace(
            "\t\t// \"old\": { \"command\": \"old-server\" },\n",
            "\t\t\"mine\": { \"command\": \"mine\" }, // added later\n",
        )
    };
    let changed = theirs(&sandbox.read(JSONC).unwrap());
    assert_ne!(theirs(COMMENTED), COMMENTED);
    sandbox.place(JSONC, &changed);

    // A later run of `init --remove`.
    let later = sandbox.later();
    assert_eq!(Amp.unregister(&later).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(JSONC).unwrap(), theirs(COMMENTED));
    assert_eq!(
        sandbox.read(JSONC_BACKUP).as_deref(),
        Some(COMMENTED),
        "the backup is never replaced, and it stays: the file is not what it holds"
    );
    assert!(nothing_recorded(&sandbox));
}

#[test]
fn without_the_record_the_entry_is_taken_out_with_its_lines_and_its_comma() {
    for (file, sample) in [(JSON, OTHER_SERVERS), (JSONC, COMMENTED)] {
        let sandbox = Sandbox::new();
        sandbox.place(file, sample);
        Amp.register(sandbox.env(), &sandbox.launch()).unwrap();
        std::fs::remove_file(sandbox.env().record().file()).unwrap();
        assert!(nothing_recorded(&sandbox));

        assert_eq!(Amp.unregister(&sandbox.later()).unwrap(), Change::Removed);
        assert_eq!(
            sandbox.read(file).as_deref(),
            Some(sample),
            "servers were there before: the file is as it was"
        );
    }

    // Where the setting was created for the entry, it stays, without
    // servers. Amp reads the same as before.
    let sandbox = Sandbox::new();
    sandbox.place(JSON, DOCUMENTED);
    Amp.register(sandbox.env(), &sandbox.launch()).unwrap();
    std::fs::remove_file(sandbox.env().record().file()).unwrap();
    assert_eq!(Amp.unregister(&sandbox.later()).unwrap(), Change::Removed);
    assert_eq!(
        sandbox.read(JSON).unwrap(),
        DOCUMENTED.replace("true\n", "true,\n\t\"amp.mcpServers\": {}\n")
    );
}

#[test]
fn without_the_record_a_file_written_in_an_unusual_way_says_again_what_it_said() {
    // Without the record there are no bytes to put back, and the entry is
    // taken out by its structure. That leaves an object that was opened for
    // the entry open, and a setting that was created for it empty. Nothing
    // else may differ, and no comment may be lost.
    for sample in UNUSUAL {
        for file in [JSON, JSONC] {
            let what = sample.what;
            let sandbox = Sandbox::new();
            sandbox.place(file, sample.text);
            let launch = sandbox.launch();
            Amp.register(sandbox.env(), &launch).unwrap();
            std::fs::remove_file(sandbox.env().record().file()).unwrap();

            let later = sandbox.later();
            let change = Amp.unregister(&later);
            assert!(matches!(change, Ok(Change::Removed)), "{what}: {change:?}");
            let left = sandbox.read(file).unwrap();
            assert_says_again(what, sample.text, &left);
            for kept in sample.kept {
                assert_eq!(
                    left.matches(kept).count(),
                    sample.text.matches(kept).count(),
                    "{what}: {kept:?} in\n{left}"
                );
            }
            assert!(
                matches!(Amp.verify(&later, &launch), Verification::NotRegistered(_)),
                "{what}"
            );
            assert_eq!(
                Amp.unregister(&later).unwrap(),
                Change::NothingToRemove,
                "{what}"
            );
        }
    }
}

#[test]
fn an_entry_a_person_wrote_is_removed_also_without_a_record_and_other_names_stay() {
    let sandbox = Sandbox::new();
    let by_hand = "{\n  // mine\n  \"amp.mcpServers\": {\n    \"handoff\": { \"command\": \
                   \"/somewhere/handoff\", \"args\": [\"mcp\"] }, // by hand\n    \
                   \"handoff-dev\": { \"command\": \"cargo\" },\n  },\n}\n";
    sandbox.place(JSONC, by_hand);
    assert!(nothing_recorded(&sandbox));
    assert_eq!(Amp.unregister(sandbox.env()).unwrap(), Change::Removed);
    assert_eq!(
        sandbox.read(JSONC).unwrap(),
        "{\n  // mine\n  \"amp.mcpServers\": {\n    // by hand\n    \"handoff-dev\": { \"command\": \
         \"cargo\" },\n  },\n}\n",
        "only the entry named handoff goes, and no comment with it"
    );
    assert_eq!(sandbox.read(JSONC_BACKUP).as_deref(), Some(by_hand));
}

#[test]
fn where_there_is_nothing_to_remove_nothing_is_written() {
    let sandbox = Sandbox::new();
    assert_eq!(
        Amp.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert!(sandbox.files().is_empty());
    assert!(
        !sandbox.path(".config").exists(),
        "no file and no folder is made"
    );

    for (file, sample) in [(JSON, OTHER_SERVERS), (JSONC, COMMENTED), (JSON, "")] {
        let sandbox = Sandbox::new();
        sandbox.place(file, sample);
        assert_eq!(
            Amp.unregister(sandbox.env()).unwrap(),
            Change::NothingToRemove
        );
        assert_eq!(sandbox.read(file).as_deref(), Some(sample));
        assert_eq!(sandbox.files().len(), 1, "no backup of a file left alone");
    }
}

#[test]
fn a_file_that_cannot_be_parsed_is_not_removed_from() {
    let sandbox = Sandbox::new();
    let broken = "{\n  \"amp.mcpServers\": {\n    \"handoff\": {\n";
    sandbox.place(JSON, broken);
    let change = Amp.unregister(sandbox.env()).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert_eq!(manual.place, sandbox.path(JSON).display().to_string());
    assert_eq!(manual.entry, "the member amp.mcpServers > handoff");
    assert_eq!(sandbox.read(JSON).as_deref(), Some(broken));
    assert_eq!(sandbox.files().len(), 1);
}

// ----- A comment or a line break in every gap -----

#[test]
fn e2e_17_amp_a_comment_or_a_line_break_in_any_gap_of_a_settings_file() {
    // Settings files of every kind above, and each of them again with one
    // more comment, space or line break in each place where one may stand.
    // The entry goes in and comes out of every one of them, and the few the
    // editor does not write into stay as they are.
    let one_line = r#"{"amp.showCosts":true,"amp.mcpServers":{"playwright":{"command":"npx","args":["-y"]}},"amp.tools.disable":[]}"#;
    let no_servers = "{\n  \"amp.showCosts\": true,\n  \"amp.mcpServers\": {}\n}\n";
    let windows = OTHER_SERVERS.replace('\n', "\r\n");
    let bases = [
        ("other servers", OTHER_SERVERS),
        ("comments, tabs and commas", COMMENTED),
        ("one line", one_line),
        (
            "one line with commas after last members",
            ONE_LINE_WITH_COMMAS,
        ),
        ("no setting for servers", DOCUMENTED),
        ("no servers", no_servers),
        ("Windows line endings", windows.as_str()),
    ];
    let launch = sample_launch();
    let value = launch.entry();
    let mut total = 0;
    let mut refused = Vec::new();
    for (name, base) in bases {
        for variant in with_a_piece_in_each_gap(name, base) {
            let (what, sample) = (variant.what.as_str(), variant.text.as_str());
            total += 1;
            match json_file::set(sample, &SETTING, &value, Dialect::Jsonc) {
                Ok(Set::Added { text, splice }) => {
                    assert_only_the_entry_was_put_in(what, sample, &text, &launch);
                    assert_eq!(
                        comments_of(&text),
                        comments_of(sample),
                        "{what}: a comment was lost, changed or moved past another:\n{text}"
                    );
                    // Twice is once.
                    assert_eq!(
                        json_file::set(&text, &SETTING, &value, Dialect::Jsonc),
                        Ok(Set::Unchanged),
                        "{what}"
                    );
                    // With the bytes that were put in: the file as it was.
                    assert_eq!(
                        json_file::undo(&text, &SETTING, &splice, Dialect::Jsonc).unwrap(),
                        Some(sample.to_owned()),
                        "{what}"
                    );
                    // Without them: a file that says the same.
                    let left = json_file::remove(&text, &SETTING, Dialect::Jsonc)
                        .unwrap_or_else(|error| panic!("{what}: {error}"))
                        .unwrap_or_else(|| panic!("{what}: the entry was not found again"));
                    assert_says_again(what, sample, &left);
                    // And now and then through the adapter, on a file.
                    if total % 97 == 0 {
                        let file = [JSON, JSONC][total / 97 % 2];
                        round_trip(what, file, sample, &[]);
                    }
                }
                Err(JsonError::Layout) => {
                    assert!(
                        variant.piece.contains('\n'),
                        "{what}: only a line break makes a layout that is not written into"
                    );
                    assert_left_to_the_person(what, JSONC, sample);
                    refused.push(variant.what);
                }
                other => panic!("{what}: {other:?}"),
            }
        }
    }
    assert!(total > 3000, "the samples were made: {total}");
    assert!(
        refused.len() * 100 <= total,
        "more than one settings file in a hundred is left to the person: {refused:#?}"
    );
}

/// A settings file with an entry named `handoff` that a person wrote, which
/// starts something else than `init` registers.
struct ByHand {
    /// What kind of file.
    name: &'static str,
    /// The file.
    text: String,
    /// The value of its entry, as it is written in the file.
    value: &'static str,
}

/// Where the entry of `by_hand` begins and where its value begins and ends
/// in `text`, which is the file with or without one more piece in a gap.
fn entry_in(text: &str, by_hand: &ByHand) -> (usize, usize, usize) {
    assert_eq!(text.matches(by_hand.value).count(), 1);
    let value = text.find(by_hand.value).unwrap();
    let name = text[..value].rfind("\"handoff\"").unwrap();
    (name, value, value + by_hand.value.len())
}

#[test]
fn an_entry_a_person_wrote_is_replaced_and_removed_with_a_comment_or_a_line_break_in_any_gap() {
    let samples = [
        ByHand {
            name: "between other servers",
            text: OTHER_SERVERS.replace(
                "    \"linear\": {",
                "    \"handoff\": { \"command\": \"/old/place/handoff\", \"args\": [\"mcp\"] },\n    \
                 \"linear\": {",
            ),
            value: "{ \"command\": \"/old/place/handoff\", \"args\": [\"mcp\"] }",
        },
        ByHand {
            name: "the last server, with a comma and comments",
            text: COMMENTED.replace(
                "\t\t// \"old\": { \"command\": \"old-server\" },\n",
                "\t\t\"handoff\": { \"command\": \"/old/place/handoff\" }, // stale\n",
            ),
            value: "{ \"command\": \"/old/place/handoff\" }",
        },
        ByHand {
            name: "the first server, on one line",
            text: r#"{"amp.mcpServers":{"handoff":{"command":"/old/place/handoff"},"playwright":{"command":"npx"}},"amp.showCosts":true}"#.to_owned(),
            value: r#"{"command":"/old/place/handoff"}"#,
        },
        ByHand {
            name: "the last server, without a comma",
            text: OTHER_SERVERS.replace(
                "token ${SRC_ACCESS_TOKEN}\" }\n    }\n",
                "token ${SRC_ACCESS_TOKEN}\" }\n    },\n    \"handoff\": { \"command\": \
                 \"/old/place/handoff\" }\n",
            ),
            value: "{ \"command\": \"/old/place/handoff\" }",
        },
        ByHand {
            name: "the last server, on one line",
            text: r#"{"amp.mcpServers": {"playwright": {"command": "npx"}, "handoff": {"command": "/old/place/handoff"}}}"#.to_owned(),
            value: r#"{"command": "/old/place/handoff"}"#,
        },
        ByHand {
            name: "the only server",
            text: "{\n  \"amp.mcpServers\": {\n    \"handoff\": {\n      \"command\": \
                   \"/old/place/handoff\"\n    }\n  }\n}\n"
                .to_owned(),
            value: "{\n      \"command\": \"/old/place/handoff\"\n    }",
        },
    ];
    let launch = sample_launch();
    let value = launch.entry();
    let mut total = 0;
    let mut refused = Vec::new();
    for by_hand in &samples {
        let (name, _, end) = entry_in(&by_hand.text, by_hand);
        let mut said_without = as_json(&by_hand.text);
        let removed = said_without["amp.mcpServers"]
            .as_object_mut()
            .unwrap()
            .remove("handoff");
        assert_eq!(removed, Some(as_json(by_hand.value)), "{}", by_hand.name);

        for variant in with_a_piece_in_each_gap(by_hand.name, &by_hand.text) {
            // What stands inside the entry is the entry's: it goes with it.
            if name < variant.gap && variant.gap < end {
                continue;
            }
            let (what, sample) = (variant.what.as_str(), variant.text.as_str());
            let (_, from, to) = entry_in(sample, by_hand);
            total += 1;

            // Registering replaces the value, and not a byte around it.
            let (replaced, was) = match json_file::set(sample, &SETTING, &value, Dialect::Jsonc) {
                Ok(Set::Replaced { text, replaced }) => (text, replaced),
                other => panic!("{what}: {other:?}"),
            };
            assert!(replaced.starts_with(&sample[..from]), "{what}:\n{replaced}");
            assert!(replaced.ends_with(&sample[to..]), "{what}:\n{replaced}");
            // What was replaced is the person's value, byte for byte, and
            // putting it back gives the file as it was (section 9: "the
            // same bytes in a file `init` edits").
            assert_eq!(was, &sample[from..to], "{what}");
            assert_eq!(
                json_file::put_back(&replaced, &SETTING, &was, Dialect::Jsonc)
                    .unwrap()
                    .as_deref(),
                Some(sample),
                "{what}"
            );
            let written = &replaced[from..replaced.len() - (sample.len() - to)];
            assert_eq!(as_json(written), entry_of(&launch), "{what}:\n{replaced}");
            assert_eq!(comments_of(&replaced), comments_of(sample), "{what}");
            assert_eq!(
                json_file::set(&replaced, &SETTING, &value, Dialect::Jsonc),
                Ok(Set::Unchanged),
                "{what}"
            );

            // Removing takes the entry out, as the person wrote it and as
            // `init` wrote it, and neither another server nor a comment.
            let mut left_to_the_person = false;
            for (which, entry) in [("as written", sample), ("replaced", replaced.as_str())] {
                match json_file::remove(entry, &SETTING, Dialect::Jsonc) {
                    Ok(Some(left)) => {
                        assert_eq!(as_json(&left), said_without, "{what}, {which}:\n{left}");
                        assert_eq!(
                            comments_of(&left),
                            comments_of(sample),
                            "{what}, {which}: a comment went with the entry:\n{left}"
                        );
                        assert!(!left.contains("/place/handoff"), "{what}, {which}:\n{left}");
                    }
                    Err(JsonError::Layout) => {
                        assert!(
                            variant.piece.contains('\n'),
                            "{what}, {which}: only a line break makes a layout that is not \
                             written into"
                        );
                        left_to_the_person = true;
                    }
                    other => panic!("{what}, {which}: {other:?}"),
                }
            }
            if left_to_the_person {
                refused.push(variant.what.clone());
            }

            // And now and then through the adapter, on a file.
            if total % 97 == 0 && !left_to_the_person {
                let file = [JSON, JSONC][total / 97 % 2];
                let sandbox = Sandbox::new();
                sandbox.place(file, sample);
                let launch = sandbox.launch();
                assert!(
                    matches!(
                        Amp.verify(sandbox.env(), &launch),
                        Verification::Different(_)
                    ),
                    "{what}"
                );
                let backup = format!("{file}{BACKUP_SUFFIX}");
                assert_eq!(
                    Amp.register(sandbox.env(), &launch).unwrap(),
                    Change::ReplacedAfterBackup(vec![sandbox.path(&backup)]),
                    "{what}"
                );
                assert!(Amp.verify(sandbox.env(), &launch).is_registered(), "{what}");
                assert_eq!(
                    sandbox.read(&backup).as_deref(),
                    Some(sample),
                    "{what}: what the person wrote is in the backup"
                );
                // Section 9: `init --remove` puts what the person wrote
                // back, "the same bytes in a file `init` edits".
                assert_eq!(
                    Amp.unregister(&sandbox.later()).unwrap(),
                    Change::PutBack,
                    "{what}"
                );
                assert_eq!(sandbox.read(file).as_deref(), Some(sample), "{what}");
                assert_eq!(sandbox.read(&backup), None, "{what}: the backup goes");
                assert!(nothing_recorded(&sandbox), "{what}");
            }
        }
    }
    assert!(total > 2000, "the samples were made: {total}");
    assert!(
        refused.len() * 100 <= total,
        "more than one settings file in a hundred is left to the person: {refused:#?}"
    );
}

// ----- Verifying -----

#[test]
fn verify_says_where_it_looked_and_changes_nothing() {
    let sandbox = Sandbox::new();
    sandbox.command("amp", |_| fail(1, "the adapter must not run Amp"));
    let launch = sandbox.launch();
    assert!(matches!(
        Amp.verify(sandbox.env(), &launch),
        Verification::NotRegistered(_)
    ));
    assert!(sandbox.files().is_empty());

    sandbox.place(JSONC, COMMENTED);
    let verified = Amp.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::NotRegistered(detail)
            if detail.ends_with("settings.jsonc has no server named handoff")),
        "a comment that names the entry is not the entry: {verified:?}"
    );

    Amp.register(sandbox.env(), &launch).unwrap();
    let verified = Amp.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Registered(detail)
            if detail.ends_with(&format!("settings.jsonc starts {}", launch.command_line()))),
        "{verified:?}"
    );
    let files = sandbox.files();
    for launch in [sandbox.launch(), sandbox.launch_elsewhere()] {
        let verified = Amp.verify(sandbox.env(), &launch);
        assert!(!verified.detail().contains('\n'), "{verified:?}");
    }
    assert_eq!(sandbox.files(), files);
    assert!(
        sandbox.all_runs().is_empty(),
        "verify reads the file, and starts nothing"
    );
}
