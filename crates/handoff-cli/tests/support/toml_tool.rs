//! What a tool that keeps its MCP servers in a TOML file reads from it, for
//! the tests of the Codex and Grok Build adapters and of `handoff init`
//! (section 9, Agent tool adapters).
//!
//! A test file includes this file by its path:
//!
//! ```ignore
//! #[path = "support/toml_tool.rs"]
//! mod toml_tool;
//! ```

use toml_edit::{DocumentMut, Item};

fn parsed(text: &str) -> Result<DocumentMut, String> {
    text.parse()
        .map_err(|error: toml_edit::TomlError| error.message().to_owned())
}

/// The whole text as a JSON value: what a tool reads from its file,
/// whatever way the file is written. It panics for a text that is not
/// TOML.
pub fn read(text: &str) -> serde_json::Value {
    fn of(item: &Item) -> serde_json::Value {
        match item {
            Item::None => serde_json::Value::Null,
            Item::Value(found) => of_value(found),
            Item::Table(table) => table
                .iter()
                .map(|(name, item)| (name.to_owned(), of(item)))
                .collect::<serde_json::Map<_, _>>()
                .into(),
            Item::ArrayOfTables(tables) => tables
                .iter()
                .map(|table| of(&Item::Table(table.clone())))
                .collect(),
        }
    }
    fn of_value(found: &toml_edit::Value) -> serde_json::Value {
        match found {
            toml_edit::Value::String(text) => text.value().clone().into(),
            toml_edit::Value::Integer(number) => (*number.value()).into(),
            toml_edit::Value::Float(number) => (*number.value()).into(),
            toml_edit::Value::Boolean(flag) => (*flag.value()).into(),
            toml_edit::Value::Datetime(date) => date.value().to_string().into(),
            toml_edit::Value::Array(elements) => elements.iter().map(of_value).collect(),
            toml_edit::Value::InlineTable(table) => table
                .iter()
                .map(|(name, found)| (name.to_owned(), of_value(found)))
                .collect::<serde_json::Map<_, _>>()
                .into(),
        }
    }
    of(parsed(text).unwrap().as_item())
}
