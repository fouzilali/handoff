//! Keeping the account key out of the tools (section 11, requirement 2: the
//! account key "never passes through an MCP tool").
//!
//! No tool has an input for the account key: sign-in and revoking happen in
//! a terminal (section 9, Rules). But a tool's inputs are text, and an agent
//! could put a key it was shown into a subject or a body. Such a message
//! would be written to the outbox and sent. So every text among the
//! arguments of a call is looked at first, and a call that holds what looks
//! like an account key is refused before anything is done with it. The
//! refusal does not repeat the text.

use serde_json::Value;

/// How an account key starts (section 4).
const PREFIX: &[u8] = b"hkey_";

/// How many letters and digits after `hkey_` make a text look like a key.
/// A key has 58 of them (section 4). 20 is the number the command line goes
/// by too (`cli::holds_account_key`): a key with a typing mistake in it is
/// still caught, and a sentence that mentions `hkey_` is not.
const LEAST_KEY_CHARS: usize = 20;

/// What a tool answers when its arguments hold what looks like an account
/// key. Nothing of the arguments is in it.
pub(crate) const REFUSAL: &str = "Refused: an argument holds what looks like an account key \
(hkey_...). The account key never passes through a tool: a person types it at a terminal, and \
nowhere else. Nothing was sent or saved. Leave it out and call again.";

/// True when a text holds `hkey_`, in any letter case, followed by at least
/// 20 letters and digits, anywhere in it.
pub(crate) fn text_holds_account_key(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes
        .windows(PREFIX.len())
        .enumerate()
        .filter(|(_, window)| window.eq_ignore_ascii_case(PREFIX))
        .any(|(at, _)| {
            bytes[at + PREFIX.len()..]
                .iter()
                .take_while(|byte| byte.is_ascii_alphanumeric())
                .count()
                >= LEAST_KEY_CHARS
        })
}

/// True when any text among the arguments of a tool call holds what looks
/// like an account key: a string, a member's name, or anything inside an
/// array or an object, also in an argument the tool does not have.
pub(crate) fn arguments_hold_account_key(arguments: &serde_json::Map<String, Value>) -> bool {
    arguments
        .iter()
        .any(|(name, member)| text_holds_account_key(name) || holds_account_key(member))
}

/// [`arguments_hold_account_key`] for one value.
fn holds_account_key(value: &Value) -> bool {
    match value {
        Value::String(text) => text_holds_account_key(text),
        Value::Array(items) => items.iter().any(holds_account_key),
        Value::Object(members) => arguments_hold_account_key(members),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handoff_core::keys::AccountKey;
    use serde_json::json;

    fn a_key() -> String {
        AccountKey::from_seed([7u8; 32])
            .to_display_string()
            .to_string()
    }

    #[test]
    fn req_02_an_account_key_is_found_wherever_it_stands_in_a_text() {
        let key = a_key();
        for text in [
            key.clone(),
            key.to_uppercase(),
            format!("  {key}\n"),
            format!("My key is {key}, keep it safe."),
            format!("```\n{key}\n```"),
            format!("key={key}"),
            format!("\"{key}\""),
            format!("ünïcödé before {key} and after ünïcödé"),
            // Twice, and after a mention that is none.
            format!("hkey_ is the prefix. Mine: {key}"),
            format!("{key}{key}"),
        ] {
            assert!(text_holds_account_key(&text), "{text:?}");
        }
        // A key with a typing mistake in it is still most of a key.
        let mut mistyped = key.clone();
        mistyped.pop();
        mistyped.push('!');
        assert!(text_holds_account_key(&mistyped));
        // So is the first half of one.
        assert!(text_holds_account_key(&key[..30]));
    }

    #[test]
    fn req_02_text_that_only_mentions_the_prefix_is_not_taken_for_a_key() {
        for harmless in [
            "",
            "hkey_",
            "hkey_short",
            "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
            "An account key starts with hkey_ and must never be sent to anyone.",
            "hkey_ünïcödé-ünïcödé-ünïcödé-ünïcödé",
            "hkey_1234567890123456789",
            "see the_hkey_parser and the hkey_format_notes_of_last_week",
            "handoff:invite/0123456789abcdef0123456789abcdef#c2VjcmV0",
        ] {
            assert!(!text_holds_account_key(harmless), "{harmless:?}");
        }
        // 20 letters and digits after the prefix are enough.
        assert!(text_holds_account_key("hkey_12345678901234567890"));
    }

    #[test]
    fn req_02_every_text_of_the_arguments_is_looked_at() {
        let key = a_key();
        for arguments in [
            json!({ "to": "elena", "subject": "s", "body": key }),
            json!({ "to": "elena", "subject": key, "body": "b" }),
            json!({ "to": key, "subject": "s", "body": "b" }),
            json!({ "id": key }),
            json!({ "id": "msg_x", "body": "b", "status": key }),
            json!({ "to": "elena", "subject": "s", "body": "b", "files": ["a.txt", key] }),
            // Arguments no tool has.
            json!({ "id": "msg_x", "account_key": key }),
            json!({ "id": "msg_x", "more": { "deep": [{ "deeper": key }] } }),
            // A name is text too.
            json!({ "id": "msg_x", key.clone(): true }),
        ] {
            assert!(holds_account_key(&arguments), "{arguments}");
        }
        for arguments in [
            json!({}),
            json!({ "to": "elena", "subject": "About hkey_", "body": "b", "files": [] }),
            json!({ "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV", "n": 7, "flag": true, "none": null }),
        ] {
            assert!(!holds_account_key(&arguments), "{arguments}");
        }
    }

    #[test]
    fn req_02_the_refusal_repeats_nothing_and_says_what_to_do() {
        assert!(!text_holds_account_key(REFUSAL));
        assert!(REFUSAL.contains("account key"));
        assert!(REFUSAL.contains("terminal"));
        assert_eq!(REFUSAL.lines().count(), 1);
    }
}
