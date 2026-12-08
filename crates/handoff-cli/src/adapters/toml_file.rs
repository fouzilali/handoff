//! Editing one server of a TOML file without disturbing anything else
//! (section 9, Agent tool adapters).
//!
//! Codex and Grok Build keep their MCP servers in a TOML file, one table
//! `[mcp_servers.<name>]` for each. Each has an `mcp add` command, and
//! section 9 has `init` edit the file instead: "Codex writes every server's
//! table again, Grok Build writes the whole file again from its values",
//! and comments or bytes of the person's file would be lost. So this module
//! changes the file itself, as [`super::json_file`] does for a JSON file:
//! back it up, change only the `handoff` entry, keep comments and every
//! other entry, and write atomically.
//!
//! # The two layers
//!
//! The functions [`get`], [`difference`], [`document`], [`add`], [`undo`],
//! [`remove`], [`cut`] and [`put_back`] work on text and touch nothing. [`TomlEntry`] puts them
//! together for one server of one file of a tool: it reads and writes
//! through an [`Env`], backs the file up, and keeps in the record what it
//! needs to take the entry out again.
//!
//! [`append_table`], [`undo_append_table`] and [`remove_table`] do the same
//! for one table of an array of tables, such as one of Kimi Code's
//! `[[hooks]]` (section 10, Notices, item 9), and work on text too. The
//! hooks of Kimi Code put them together themselves
//! ([`super::kimi_hooks`]).
//!
//! # Never a document written anew
//!
//! The library that reads TOML here (`toml_edit`) can write a document
//! back, but not byte for byte: it writes every line ending as a line feed.
//! So no text is ever written from a parsed document. Every edit is made
//! on the bytes of the file, and the library only reads:
//!
//! - **Adding** puts the table after the last byte of the file, as one
//!   block of lines with the file's line ending ([`add`]). TOML lets a
//!   table stand anywhere below the tables it belongs to, so nothing else
//!   moves. A blank line stands between the block and what is above it.
//! - **Taking out what was added** looks for exactly the bytes that were
//!   put in and takes them out again ([`undo`]), which gives the original
//!   file byte for byte, also when the person has since changed other parts
//!   of it.
//! - **Taking out a table** when those bytes are not there in one piece,
//!   because the person changed the entry or it was the person's own, cuts
//!   whole lines: the table's header and every line down to its last key,
//!   and the same for each table below it, such as `[mcp_servers.handoff.env]`
//!   ([`remove`]). Comments above the header and after the last key stay.
//!   A blank line that set the table apart goes with it, so that a table
//!   added with a blank line above it goes without leaving one.
//! - **Putting back an entry of the person's own** that `init` replaced
//!   puts the lines that were cut where they stood ([`cut`], [`put_back`]):
//!   see "What was replaced" below.
//!
//! Every edit is checked before it is returned: the new text is read again,
//! and it must hold exactly what the old text held with the one entry added
//! or taken out. An edit that cannot be shown sound this way is refused
//! with [`TomlError::Layout`], and the file stays as it is. That is what
//! happens to a file whose `mcp_servers` is one inline table, which no
//! table can be added below.
//!
//! # When an entry is right
//!
//! An entry starts the launch command when its `command`, its `args` and
//! its `env` are those of the [`Launch`]: the same program, the same
//! arguments in the same order, and the same environment variables with
//! nothing more and nothing less. An entry without `args` has no
//! arguments, and one without `env` sets no variable.
//!
//! Every other key of the table is left out of the comparison: a person
//! may have set a timeout there. Such an entry still starts the launch
//! command, and replacing it would lose what the person set.
//!
//! One of those keys is `enabled`, which both tools document: `enabled =
//! false` switches a server off without deleting it. An entry that is
//! switched off is still the entry, and `register` does not switch it on
//! again: the person switched it off. `verify` finds it registered and says
//! in its line that it is switched off. Neither tool needs `enabled = true`
//! for a server to load: Codex's `enabled` is "optional", and Grok Build's
//! guide gives its default as true. So it is not written.
//!
//! # The record
//!
//! [`TomlEntry`] keeps in the record (`state/adapters.json`), under the
//! adapter's name, texts named after the entry's path:
//! `mcp_servers.handoff#file`, the file, and `mcp_servers.handoff#inserted`,
//! the bytes that were put in. An entry that the record names for the file
//! is `init`'s. Anything else under the name is the person's: section 9,
//! "An entry or a skill named `handoff` that `init` did not write is
//! replaced. `init` says so and names the backup that holds it."
//!
//! # What was replaced
//!
//! Section 9 goes on: "The record keeps what was replaced, and `init
//! --remove` puts it back in the place of what `init` wrote: the same bytes
//! in a file `init` edits. So acceptance test 17 of section 12 also holds
//! for a person's own entry." And: "A table `init` adds to a TOML file goes
//! at the end of the file".
//!
//! So the person's entry and `init`'s do not stand in the same place: the
//! person's lines are cut where they were, and `init`'s table goes at the
//! end. For the file to be byte for byte what it was, the lines that were
//! cut must go back where they were cut, not where `init`'s table stood.
//! The record therefore keeps, as a third text
//! `mcp_servers.handoff#replaced`, one line of JSON with each run of lines
//! that was cut ([`Cut`]): its bytes, where it stood counted from the start
//! and from the end of the text that was left, and the line above and the
//! line below it there.
//!
//! [`put_back`] puts each run where it stood: at its place counted from the
//! start, or else from the end, when the lines above and below are still
//! the ones the record names. A file nobody changed in between is then
//! byte for byte what it was before `init`. Where the person has changed
//! the file since so that a place is no longer found, the runs go to the
//! end of the file instead, where `init`'s table stood and where TOML lets
//! a table stand. Either way the edit is checked as every other: the file
//! must read as it did, with the entry back and nothing else changed. An
//! edit that cannot be shown sound, such as keys of a table that is no
//! longer above them, is refused, and the file stays as it is.

#![warn(missing_docs)]

use std::ops::Range;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use toml_edit::{
    Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, Value, value,
};

use super::env::{ATTEMPTS, KEEPS_CHANGING};
use super::json_file::{Lookup, holds};
use super::{
    AdapterError, Change, Env, Json, Launch, Manual, Note, SERVER_NAME, Verification, started_by,
    still_inits,
};
use crate::cli::plain;

/// What is said of a file that is not UTF-8.
const NOT_TEXT: &str = "it is not UTF-8 text";

/// The key of a server's table that switches the server off when it is
/// `false`. Codex: "Set `false` to disable a server without deleting it."
/// Grok Build: "Enable or disable the server."
const ENABLED: &str = "enabled";

/// Why a text could not be read or edited.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TomlError {
    /// The text is not TOML. The text says what was found and where, and
    /// holds nothing of the file itself.
    #[error("it is not valid TOML: {0}")]
    Syntax(String),
    /// Something on the way to the entry is not a table, so no entry can
    /// be in it.
    #[error("{what} is not a table")]
    NotATable {
        /// What it is that should be a table.
        what: String,
    },
    /// The edit could not be shown to change the one entry and nothing
    /// else. Nothing is changed.
    #[error(
        "it is written in a way this program does not edit without touching other bytes, such \
         as one inline table for all servers"
    )]
    Layout,
}

/// How a tool's documentation writes the variables of a server, which is
/// how [`document`] and [`add`] write them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// As a table of their own below the server's: Codex's
    /// `[mcp_servers.context7.env]`.
    EnvTable,
    /// As an inline table inside the server's table: Grok Build's `env = {
    /// API_KEY = "${MY_API_KEY}" }`.
    EnvInline,
}

/// The value at `path` in a TOML text: the table `[mcp_servers.handoff]`
/// for the path `["mcp_servers", "handoff"]`, however it is written. `None`
/// when there is none. A name is taken whole, also when it holds a dot.
///
/// The value is given as a [`Json`] value, which the adapters compare: a
/// table is an object, and a date is a string.
pub fn get(text: &str, path: &[&str]) -> Result<Option<Json>, TomlError> {
    let document = parse(text)?;
    let Some((last, parents)) = path.split_last() else {
        return Ok(None);
    };
    let mut table: &dyn TableLike = document.as_table();
    for (depth, name) in parents.iter().enumerate() {
        table = match table.get(name) {
            None => return Ok(None),
            Some(item) => item.as_table_like().ok_or_else(|| TomlError::NotATable {
                what: path[..=depth].join("."),
            })?,
        };
    }
    Ok(table.get(last).map(json_of))
}

/// Reads a text, keeping where each part of it is.
fn parse(text: &str) -> Result<toml_edit::Document<&str>, TomlError> {
    toml_edit::Document::parse(text).map_err(|error| syntax(text, &error))
}

/// The error for a text that is not TOML: what the parser found and the
/// line and column, without the line itself, which could hold a secret.
fn syntax(text: &str, error: &toml_edit::TomlError) -> TomlError {
    let what = plain(error.message());
    TomlError::Syntax(match error.span() {
        Some(span) => {
            let before = text.get(..span.start).unwrap_or(text);
            let line = before.matches('\n').count() + 1;
            let column = before
                .rsplit('\n')
                .next()
                .map_or(0, |last| last.chars().count())
                + 1;
            format!("{what} at line {line}, column {column}")
        }
        None => what,
    })
}

/// The whole text as a [`Json`] value: what a tool reads from it.
fn value_of(text: &str) -> Result<Json, TomlError> {
    Ok(json_of_table(parse(text)?.as_table()))
}

fn json_of(item: &Item) -> Json {
    match item {
        Item::None => Json::Null,
        Item::Value(value) => json_of_value(value),
        Item::Table(table) => json_of_table(table),
        Item::ArrayOfTables(tables) => Json::Array(
            tables
                .iter()
                .map(|table| json_of_table(table as &dyn TableLike))
                .collect(),
        ),
    }
}

fn json_of_table(table: &dyn TableLike) -> Json {
    Json::Object(
        table
            .iter()
            .filter(|(_, item)| !item.is_none())
            .map(|(name, item)| (name.to_owned(), json_of(item)))
            .collect(),
    )
}

fn json_of_value(value: &Value) -> Json {
    match value {
        Value::String(text) => Json::string(text.value()),
        Value::Integer(number) => Json::Number(number.value().to_string()),
        Value::Float(number) => Json::Number(number.value().to_string()),
        Value::Boolean(flag) => Json::Bool(*flag.value()),
        Value::Datetime(date) => Json::string(date.value().to_string()),
        Value::Array(elements) => Json::Array(elements.iter().map(json_of_value).collect()),
        Value::InlineTable(table) => json_of_table(table),
    }
}

/// What makes `entry` another entry than the one that starts `launch`, in
/// words for one line. `None` when it starts `launch`: see the module's
/// documentation for what counts.
///
/// The entry was written by someone else. Its command is shown without
/// control characters, and its variables are not shown at all: a variable
/// of a server is where a token is kept.
pub fn difference(entry: &Json, launch: &Launch) -> Option<String> {
    let command = entry.get("command").and_then(Json::as_str);
    let args: Option<Vec<&str>> = match entry.get("args") {
        None => Some(Vec::new()),
        Some(args) => args
            .as_array()
            .and_then(|args| args.iter().map(Json::as_str).collect()),
    };
    if command != Some(launch.command.as_str()) || args.is_none_or(|args| args != launch.args) {
        return Some(format!("it starts {}", started_by(entry)));
    }
    let same_variables = match entry.get("env") {
        None => launch.env.is_empty(),
        Some(Json::Object(found)) => {
            found.len() == launch.env.len()
                && launch.env.iter().all(|(name, text)| {
                    entry
                        .get("env")
                        .and_then(|found| found.get(name))
                        .and_then(Json::as_str)
                        == Some(text.as_str())
                })
        }
        Some(_) => false,
    };
    if same_variables {
        return None;
    }
    Some(if launch.env.is_empty() {
        "it sets environment variables, and the server needs none".to_owned()
    } else {
        let wanted: Vec<String> = launch
            .env
            .iter()
            .map(|(name, text)| plain(&format!("{name}={text}")))
            .collect();
        format!(
            "its environment variables are not {} and nothing else",
            wanted.join(" ")
        )
    })
}

/// A whole TOML text that holds just the table at `path` with the entry
/// that starts `launch`, in `form`: its `command`, its `args`, and its
/// `env` when there is a variable to carry. Its lines end with a line feed.
/// It is what [`add`] puts at the end of a file, and what a person is given
/// to paste there.
pub fn document(path: &[&str], launch: &Launch, form: Form) -> String {
    let mut entry = Table::new();
    entry.insert("command", value(launch.command.as_str()));
    entry.insert(
        "args",
        value(launch.args.iter().map(String::as_str).collect::<Array>()),
    );
    if !launch.env.is_empty() {
        match form {
            Form::EnvTable => {
                let mut variables = Table::new();
                for (name, text) in &launch.env {
                    variables.insert(name, value(text.as_str()));
                }
                entry.insert("env", Item::Table(variables));
            }
            Form::EnvInline => {
                let mut variables = InlineTable::new();
                for (name, text) in &launch.env {
                    variables.insert(name, text.as_str().into());
                }
                entry.insert("env", value(variables));
            }
        }
    }
    // The tables on the way are not written themselves: the entry's header
    // names them.
    let mut root = entry;
    for name in path.iter().rev() {
        let mut parent = Table::new();
        parent.set_implicit(true);
        parent.insert(name, Item::Table(root));
        root = parent;
    }
    DocumentMut::from(root).to_string()
}

/// The line ending of a text: a carriage return and a line feed when its
/// first line ends so, and a line feed otherwise.
fn line_ending(text: &str) -> &'static str {
    match text.find('\n') {
        Some(end) if text[..end].ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

/// `text` with the entry that starts `launch` added at `path`, and the
/// bytes that were put in, for [`undo`]. The text must hold no entry at
/// `path`.
///
/// The table goes after the last byte of the text, written as [`document`]
/// writes it with the text's line ending, and after a blank line when the
/// text holds anything. Nothing else of the text changes.
pub fn add(
    text: &str,
    path: &[&str],
    launch: &Launch,
    form: Form,
) -> Result<(String, String), TomlError> {
    let old = value_of(text)?;
    if get(text, path)?.is_some() {
        return Err(TomlError::Layout);
    }
    let ending = line_ending(text);
    let block = document(path, launch, form).replace('\n', ending);
    let lead = if text.trim().is_empty() || text.ends_with(&format!("{ending}{ending}")) {
        String::new()
    } else if text.ends_with('\n') {
        ending.to_owned()
    } else {
        format!("{ending}{ending}")
    };
    let inserted = format!("{lead}{block}");
    let new = format!("{text}{inserted}");
    let entry = get(&document(path, launch, form), path)?.ok_or(TomlError::Layout)?;
    check(&new, &with_member(&old, path, &entry), path)?;
    Ok((new, inserted))
}

/// `text` without the bytes [`add`] put in, which were `inserted`. `None`
/// when they are not there in one piece, or are there more than once, or
/// taking them out would change anything but the entry at `path`.
pub fn undo(text: &str, path: &[&str], inserted: &str) -> Result<Option<String>, TomlError> {
    let old = value_of(text)?;
    if inserted.is_empty() || text.matches(inserted).count() != 1 {
        return Ok(None);
    }
    let Some(start) = text.find(inserted) else {
        return Ok(None);
    };
    let new = format!("{}{}", &text[..start], &text[start + inserted.len()..]);
    Ok(check(&new, &without_member(&old, path), path)
        .is_ok()
        .then_some(new))
}

/// `text` without the entry at `path`, whoever wrote it. `None` when there
/// is no such entry.
///
/// Whole lines are cut: for each table of the entry, its header and every
/// line down to the last of its own keys; for a key of the entry that is
/// not in a table of its own, the lines of that key and its value. An
/// entry that shares a line with anything else is refused with
/// [`TomlError::Layout`].
pub fn remove(text: &str, path: &[&str]) -> Result<Option<String>, TomlError> {
    Ok(cut(text, path)?.map(|(new, _)| new))
}

/// One run of lines that [`cut`] took out of a text, for [`put_back`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cut {
    /// Where the lines stood, in bytes from the start of the text that was
    /// left without them.
    pub at: usize,
    /// The same place, in bytes from the end of that text.
    pub end: usize,
    /// The line above them in that text, with its line ending. Empty at the
    /// start of the text.
    pub above: String,
    /// The line below them in that text, with its line ending. Empty at the
    /// end of the text.
    pub below: String,
    /// The lines themselves.
    pub bytes: String,
}

/// [`remove`], with the lines that were cut, each run of them with its
/// place in the text that is left: what [`put_back`] needs to make the text
/// byte for byte what it was.
pub fn cut(text: &str, path: &[&str]) -> Result<Option<(String, Vec<Cut>)>, TomlError> {
    let document = parse(text)?;
    let old = json_of_table(document.as_table());
    let Some((last, parents)) = path.split_last() else {
        return Ok(None);
    };
    let mut table: &dyn TableLike = document.as_table();
    for (depth, name) in parents.iter().enumerate() {
        table = match table.get(name) {
            None => return Ok(None),
            Some(item) => item.as_table_like().ok_or_else(|| TomlError::NotATable {
                what: path[..=depth].join("."),
            })?,
        };
    }
    let Some((key, item)) = table.get_key_value(last) else {
        return Ok(None);
    };
    let mut lines = Lines::new(text);
    match item {
        Item::Table(entry) => lines.cut_table(entry)?,
        Item::Value(found) => lines.cut_key_value(key.span(), found.span())?,
        Item::ArrayOfTables(tables) => {
            for entry in tables.iter() {
                lines.cut_table(entry)?;
            }
        }
        Item::None => return Ok(None),
    }
    let ranges = lines.ranges();
    let mut new = String::with_capacity(text.len());
    let mut at = 0;
    for range in &ranges {
        new.push_str(&text[at..range.start]);
        at = range.end;
    }
    new.push_str(&text[at..]);
    check(&new, &without_member(&old, path), path)?;
    let mut taken = 0;
    let cuts = ranges
        .iter()
        .map(|range| {
            let at = range.start - taken;
            taken += range.len();
            Cut {
                at,
                end: new.len() - at,
                above: line_above(&new, at).to_owned(),
                below: line_below(&new, at).to_owned(),
                bytes: text[range.clone()].to_owned(),
            }
        })
        .collect();
    Ok(Some((new, cuts)))
}

/// The line that ends where byte `at` of `text` starts a line, with its
/// line ending. Empty at the start of the text.
fn line_above(text: &str, at: usize) -> &str {
    let start = text[..at.saturating_sub(1)]
        .rfind('\n')
        .map_or(0, |end| end + 1);
    &text[start..at]
}

/// The line that byte `at` of `text` starts, with its line ending. Empty at
/// the end of the text.
fn line_below(text: &str, at: usize) -> &str {
    let end = text[at..].find('\n').map_or(text.len(), |end| at + end + 1);
    &text[at..end]
}

/// `text` with the lines that a [`cut`] took out back in it: an entry of
/// the person's own at `path`, which the text must not hold now.
///
/// Each run goes where it stood: at its place counted from the start of the
/// text, or else from its end, when the line above and the line below are
/// the ones the cut names. For a text that is what the cut left, that is
/// the text as it was before the cut, byte for byte. Where one of the
/// places is not found any more, every run goes to the end of the text
/// instead, where a table may always stand.
///
/// Either way the text must then read as it did with the entry added and
/// nothing else changed. What cannot be shown sound so is refused with
/// [`TomlError::Layout`].
pub fn put_back(text: &str, path: &[&str], cuts: &[Cut]) -> Result<String, TomlError> {
    let old = value_of(text)?;
    if cuts.is_empty() || get(text, path)?.is_some() {
        return Err(TomlError::Layout);
    }
    // The text reads as it did, with the entry there and nothing else
    // changed.
    let sound = |new: &str| match get(new, path) {
        Ok(Some(entry)) => check(new, &with_member(&old, path, &entry), path).is_ok(),
        _ => false,
    };
    if let Some(new) = where_they_stood(text, cuts)
        && sound(&new)
    {
        return Ok(new);
    }
    let new = at_the_end(text, cuts);
    if sound(&new) {
        Ok(new)
    } else {
        Err(TomlError::Layout)
    }
}

/// `text` with each cut at the place it names. `None` when one of the
/// places is not found, or they are not in their order.
fn where_they_stood(text: &str, cuts: &[Cut]) -> Option<String> {
    let mut new = String::with_capacity(text.len());
    let mut from = 0;
    for cut in cuts {
        let at = [Some(cut.at), text.len().checked_sub(cut.end)]
            .into_iter()
            .flatten()
            .find(|at| stood_at(text, cut, *at))?;
        if at < from {
            return None;
        }
        new.push_str(&text[from..at]);
        new.push_str(&cut.bytes);
        from = at;
    }
    new.push_str(&text[from..]);
    Some(new)
}

/// True when byte `at` of `text` is where `cut` stood: it starts a line,
/// the line above it is the one the cut names, and so is the line below.
fn stood_at(text: &str, cut: &Cut, at: usize) -> bool {
    if at > text.len() || !text.is_char_boundary(at) {
        return false;
    }
    let before = &text[..at];
    let starts_a_line = before.is_empty() || before.ends_with('\n');
    starts_a_line && line_above(text, at) == cut.above && line_below(text, at) == cut.below
}

/// `text` with the cuts after its last byte, each on lines of its own.
fn at_the_end(text: &str, cuts: &[Cut]) -> String {
    let ending = line_ending(text);
    let mut new = text.to_owned();
    for cut in cuts {
        if !new.is_empty() && !new.ends_with('\n') {
            new.push_str(ending);
        }
        new.push_str(&cut.bytes);
    }
    new
}

// ----- Tables of an array of tables (section 10, Notices, item 9) -----
//
// Kimi Code keeps its hooks as the tables of the array `[[hooks]]` of its
// `config.toml`, one table for each hook. A table of such an array has no
// name: the caller reads the array with [`get`] and says which table it
// means by its place, as for an element of a JSON array
// ([`super::json_file::append`]).

/// A whole TOML text that holds just one table of the array of tables
/// `name` at the top of a document: `[[name]]` and a line for each of
/// `members`, a key and its text, in their order. Its lines end with a line
/// feed. It is what [`append_table`] puts at the end of a text, and what a
/// person is given to paste.
pub fn table_document(name: &str, members: &[(&str, &str)]) -> String {
    let mut table = Table::new();
    for (key, text) in members {
        table.insert(key, value(*text));
    }
    let mut tables = ArrayOfTables::new();
    tables.push(table);
    let mut root = Table::new();
    root.insert(name, Item::ArrayOfTables(tables));
    DocumentMut::from(root).to_string()
}

/// `text` with one more table of the array of tables `name`, holding
/// `members`, and the bytes that were put in, for [`undo_append_table`].
///
/// The table goes after the last byte of the text, written as
/// [`table_document`] writes it with the text's line ending, and after a
/// blank line when the text holds anything, as [`add`] puts a table there.
/// TOML adds it to the array however far from the array's other tables it
/// stands. Nothing else of the text changes, which is checked: a text whose
/// `name` is anything but an array of tables, such as an array written on
/// one line, is refused with [`TomlError::Layout`].
pub fn append_table(
    text: &str,
    name: &str,
    members: &[(&str, &str)],
) -> Result<(String, String), TomlError> {
    let old = value_of(text)?;
    let ending = line_ending(text);
    let block = table_document(name, members).replace('\n', ending);
    let lead = if text.trim().is_empty() || text.ends_with(&format!("{ending}{ending}")) {
        String::new()
    } else if text.ends_with('\n') {
        ending.to_owned()
    } else {
        format!("{ending}{ending}")
    };
    let inserted = format!("{lead}{block}");
    let new = format!("{text}{inserted}");
    let table = Json::Object(
        members
            .iter()
            .map(|(key, text)| ((*key).to_owned(), Json::string(*text)))
            .collect(),
    );
    check(&new, &with_table(&old, name, &table), &[name])?;
    Ok((new, inserted))
}

/// `text` without the bytes [`append_table`] put in, which were `inserted`.
/// `None` when they are not there in one piece, or are there more than
/// once, or taking them out would do more than take one table out of the
/// array of tables `name`.
pub fn undo_append_table(
    text: &str,
    name: &str,
    inserted: &str,
) -> Result<Option<String>, TomlError> {
    let old = value_of(text)?;
    if inserted.is_empty() || text.matches(inserted).count() != 1 {
        return Ok(None);
    }
    let Some(start) = text.find(inserted) else {
        return Ok(None);
    };
    let new = format!("{}{}", &text[..start], &text[start + inserted.len()..]);
    let Ok(found) = value_of(&new) else {
        return Ok(None);
    };
    let tables = match old.get(name) {
        Some(Json::Array(tables)) => tables.len(),
        _ => 0,
    };
    let one_less = (0..tables).any(|index| without_table(&old, name, index).same_as(&found));
    Ok(one_less.then_some(new))
}

/// `text` without the table at `index` of the array of tables `name`,
/// whoever wrote it: its header and every line down to its last key, as
/// [`remove`] cuts a table, with the tables below it. `None` when there is
/// no such table.
///
/// A table that shares a line with anything else, and an array written on
/// one line, are refused with [`TomlError::Layout`].
pub fn remove_table(text: &str, name: &str, index: usize) -> Result<Option<String>, TomlError> {
    let document = parse(text)?;
    let old = json_of_table(document.as_table());
    let Some(item) = document.as_table().get(name) else {
        return Ok(None);
    };
    let Item::ArrayOfTables(tables) = item else {
        return match item {
            Item::Value(Value::Array(_)) => Err(TomlError::Layout),
            _ => Err(TomlError::NotATable {
                what: name.to_owned(),
            }),
        };
    };
    let Some(table) = tables.get(index) else {
        return Ok(None);
    };
    let mut lines = Lines::new(text);
    lines.cut_table(table)?;
    let mut new = String::with_capacity(text.len());
    let mut at = 0;
    for range in lines.ranges() {
        new.push_str(&text[at..range.start]);
        at = range.end;
    }
    new.push_str(&text[at..]);
    check(&new, &without_table(&old, name, index), &[name])?;
    Ok(Some(new))
}

/// `json` with `table` after the last table of the array `name`, which is
/// created when it is missing. A `name` that is not an array is left as it
/// is, so that a check against the result fails.
fn with_table(json: &Json, name: &str, table: &Json) -> Json {
    let Json::Object(members) = json else {
        return json.clone();
    };
    let mut members = members.clone();
    match members.iter_mut().find(|(key, _)| key == name) {
        Some((_, Json::Array(tables))) => tables.push(table.clone()),
        Some(_) => {}
        None => members.push((name.to_owned(), Json::Array(vec![table.clone()]))),
    }
    Json::Object(members)
}

/// `json` without the table at `index` of the array `name`, and without the
/// array when it holds nothing else: an array of tables without a table is
/// no key at all.
fn without_table(json: &Json, name: &str, index: usize) -> Json {
    let Json::Object(members) = json else {
        return json.clone();
    };
    Json::Object(
        members
            .iter()
            .filter_map(|(key, member)| match member {
                Json::Array(tables) if key == name => {
                    let left: Vec<Json> = tables
                        .iter()
                        .enumerate()
                        .filter(|(at, _)| *at != index)
                        .map(|(_, table)| table.clone())
                        .collect();
                    (!left.is_empty()).then(|| (key.clone(), Json::Array(left)))
                }
                _ => Some((key.clone(), member.clone())),
            })
            .collect(),
    )
}

/// True for a text that holds nothing: only white space. A file `init`
/// created that is like this again holds nothing but what `init` put
/// there.
pub fn is_empty_document(text: &str) -> bool {
    text.trim().is_empty()
}

/// The lines of a text, and which of them are to be cut.
struct Lines<'t> {
    text: &'t str,
    /// The byte ranges of whole lines to cut, line endings included.
    cuts: Vec<std::ops::Range<usize>>,
}

impl<'t> Lines<'t> {
    fn new(text: &'t str) -> Self {
        Self {
            text,
            cuts: Vec::new(),
        }
    }

    /// Where the line that holds byte `at` starts.
    fn start_of_line(&self, at: usize) -> usize {
        self.text[..at].rfind('\n').map_or(0, |end| end + 1)
    }

    /// Where the line that holds the byte before `at` ends, after its line
    /// ending.
    fn end_of_line(&self, at: usize) -> usize {
        let from = at.saturating_sub(1);
        self.text[from..]
            .find('\n')
            .map_or(self.text.len(), |end| from + end + 1)
    }

    /// Cuts the lines from the one holding `from` to the one holding the
    /// byte before `to`. What else is on those lines must be white space or
    /// a comment at the end of the last one.
    fn cut(&mut self, from: usize, to: usize) -> Result<(), TomlError> {
        let start = self.start_of_line(from);
        let end = self.end_of_line(to);
        let before = &self.text[start..from];
        let after = self.text[to..end].trim_start_matches([' ', '\t']);
        let trivia = after.is_empty() || after.starts_with(['#', '\r', '\n']);
        if !before.trim().is_empty() || !trivia {
            return Err(TomlError::Layout);
        }
        // One blank line that set the cut lines apart goes with them, so
        // that no two blank lines are left where there was one: the one
        // above, when a blank line or the end of the text follows, or else
        // the one below, at the start of the text.
        let blank = |range: std::ops::Range<usize>| self.text[range].trim().is_empty();
        let above = (start > 0).then(|| self.start_of_line(start - 1)..start);
        let below = (end < self.text.len()).then(|| {
            end..self.text[end..]
                .find('\n')
                .map_or(self.text.len(), |at| end + at + 1)
        });
        let above_blank = above.clone().is_some_and(blank);
        let below_blank = below.clone().is_some_and(blank);
        let range = match (above, below) {
            (Some(above), _) if above_blank && (below_blank || end == self.text.len()) => {
                above.start..end
            }
            (None, Some(below)) if below_blank => start..below.end,
            _ => start..end,
        };
        self.cuts.push(range);
        Ok(())
    }

    /// Cuts a key and its value, which may be several lines.
    fn cut_key_value(
        &mut self,
        key: Option<std::ops::Range<usize>>,
        found: Option<std::ops::Range<usize>>,
    ) -> Result<(), TomlError> {
        let (Some(key), Some(found)) = (key, found) else {
            return Err(TomlError::Layout);
        };
        // A dotted key starts before the last part of its name, so the cut
        // starts where the line's text does.
        let start = self.start_of_line(key.start);
        let indent =
            self.text[start..key.start].len() - self.text[start..key.start].trim_start().len();
        self.cut(start + indent, found.end)
    }

    /// Cuts a table: its header down to its last own key, and each table
    /// below it. A table without a header of its own, which another one's
    /// header made, has only the tables below it to cut. A table written as
    /// dotted keys has the lines of those keys.
    fn cut_table(&mut self, table: &Table) -> Result<(), TomlError> {
        if table.is_dotted() {
            let mut spans = Vec::new();
            own_spans(table, &mut spans);
            for (key, found) in spans {
                self.cut_key_value(Some(key), Some(found))?;
            }
            return Ok(());
        }
        if !table.is_implicit() {
            let Some(header) = table.span() else {
                return Err(TomlError::Layout);
            };
            let mut spans = Vec::new();
            own_spans(table, &mut spans);
            let end = spans
                .iter()
                .map(|(_, found)| found.end)
                .chain(std::iter::once(header.end))
                .max()
                .unwrap_or(header.end);
            self.cut(header.start, end)?;
        }
        for (_, item) in table.iter() {
            match item {
                Item::Table(below) if !below.is_dotted() => self.cut_table(below)?,
                Item::ArrayOfTables(tables) => {
                    for below in tables.iter() {
                        self.cut_table(below)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The runs of lines that are cut, in their order, with runs that
    /// touch or overlap made one.
    fn ranges(mut self) -> Vec<Range<usize>> {
        self.cuts.sort_by_key(|range| range.start);
        let mut runs: Vec<Range<usize>> = Vec::new();
        for range in self.cuts {
            match runs.last_mut() {
                Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
                _ => runs.push(range),
            }
        }
        runs
    }
}

/// The spans of the keys and values that are a table's own: its key-value
/// lines, with those of dotted keys under it, and not the tables below it
/// that have headers of their own.
fn own_spans(table: &Table, spans: &mut Vec<(std::ops::Range<usize>, std::ops::Range<usize>)>) {
    for (name, item) in table.iter() {
        match item {
            Item::Value(found) => {
                if let (Some(key), Some(span)) =
                    (table.key(name).and_then(toml_edit::Key::span), found.span())
                {
                    spans.push((key, span));
                }
            }
            Item::Table(below) if below.is_dotted() => own_spans(below, spans),
            _ => {}
        }
    }
}

/// Checks that `text` reads as `expected`. A table on the way to the entry
/// at `path` that is empty counts as not there, on both sides: a table that
/// only the entry's header made goes with that header.
fn check(text: &str, expected: &Json, path: &[&str]) -> Result<(), TomlError> {
    let found = value_of(text).map_err(|_| TomlError::Layout)?;
    let parents = &path[..path.len().saturating_sub(1)];
    if without_empty(&found, parents).same_as(&without_empty(expected, parents)) {
        Ok(())
    } else {
        Err(TomlError::Layout)
    }
}

/// A value without the tables on `path` that hold nothing, the innermost
/// first.
fn without_empty(json: &Json, path: &[&str]) -> Json {
    let (Some((first, rest)), Json::Object(members)) = (path.split_first(), json) else {
        return json.clone();
    };
    Json::Object(
        members
            .iter()
            .map(|(name, member)| {
                if name == first {
                    (name.clone(), without_empty(member, rest))
                } else {
                    (name.clone(), member.clone())
                }
            })
            .filter(|(name, member)| {
                !(name == first && matches!(member, Json::Object(inner) if inner.is_empty()))
            })
            .collect(),
    )
}

/// `json` with `value` at `path`, and the objects on the way created where
/// they are missing.
fn with_member(json: &Json, path: &[&str], value: &Json) -> Json {
    let Some((first, rest)) = path.split_first() else {
        return value.clone();
    };
    let mut members = match json {
        Json::Object(members) => members.clone(),
        _ => Vec::new(),
    };
    let inner = members
        .iter()
        .find(|(name, _)| name == first)
        .map_or_else(|| Json::Object(Vec::new()), |(_, inner)| inner.clone());
    let new = with_member(&inner, rest, value);
    match members.iter_mut().find(|(name, _)| name == first) {
        Some((_, member)) => *member = new,
        None => members.push(((*first).to_owned(), new)),
    }
    Json::Object(members)
}

/// `json` without the member at `path`.
fn without_member(json: &Json, path: &[&str]) -> Json {
    let (Some((first, rest)), Json::Object(members)) = (path.split_first(), json) else {
        return json.clone();
    };
    Json::Object(
        members
            .iter()
            .filter(|(name, _)| !(rest.is_empty() && name == first))
            .map(|(name, member)| {
                if name == first {
                    (name.clone(), without_member(member, rest))
                } else {
                    (name.clone(), member.clone())
                }
            })
            .collect(),
    )
}

/// One server of one TOML file of a tool: the table at `path` in `file`.
///
/// It is what the adapter of such a tool is made of: `register` is
/// [`TomlEntry::register`], `unregister` is [`TomlEntry::unregister`] and
/// `verify` is [`TomlEntry::verify`]. See the module's documentation for
/// what each promises.
#[derive(Clone, Debug)]
pub struct TomlEntry<'a> {
    /// The adapter's name, under which the record is kept.
    pub tool: &'a str,
    /// The file the tool keeps its servers in.
    pub file: PathBuf,
    /// Where the entry is in it: `["mcp_servers", "handoff"]`.
    pub path: &'a [&'a str],
    /// How the tool's documentation writes the server's variables.
    pub form: Form,
}

/// What [`TomlEntry::register`] is about to write.
struct Plan {
    /// The new text of the file.
    text: String,
    /// The bytes that were put in.
    inserted: String,
    /// The lines of an entry of the person's own that the entry takes the
    /// place of, for the record. `None` when there is none.
    replaced: Option<Vec<Cut>>,
    /// What is answered once the file is written.
    change: Change,
}

/// What the record holds of an entry `init` wrote: see
/// [`TomlEntry::remembered`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Remembered {
    /// The bytes that were put in. `None` when the record does not hold
    /// them.
    inserted: Option<String>,
    /// The lines of an entry of the person's own that the entry took the
    /// place of. `None` when there was none, or the record does not hold
    /// them in a form that can be read.
    replaced: Option<Vec<Cut>>,
}

impl TomlEntry<'_> {
    /// Reads the entry. Nothing is changed.
    pub fn lookup(&self, env: &Env) -> Result<Lookup, AdapterError> {
        let Some(bytes) = env.read(&self.file)? else {
            return Ok(Lookup::NoFile);
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(Lookup::Unreadable(NOT_TEXT.to_owned()));
        };
        Ok(match get(&text, self.path) {
            Ok(Some(value)) => Lookup::Entry(value),
            Ok(None) => Lookup::NoEntry,
            Err(error) => Lookup::Unreadable(error.to_string()),
        })
    }

    /// Makes the entry the one that starts `launch`.
    ///
    /// - An entry that starts `launch` already is left as it is, and the
    ///   file is not written: [`Change::AlreadyRight`].
    /// - A file that is missing is created with just the entry.
    /// - An entry that starts something else and that the record says
    ///   `init` wrote here is replaced: [`Change::Replaced`]. The bytes that
    ///   were put in come out first, where they are still found, so that
    ///   taking the new entry out again gives the file as it was before
    ///   `init`.
    /// - An entry that starts something else and that `init` did not write
    ///   is replaced when the file's backup holds it, and the answer names
    ///   the backup: [`Change::ReplacedAfterBackup`]. The record keeps the
    ///   lines that were cut, for [`TomlEntry::unregister`] to put back.
    ///   Where no backup can hold it ([`Env::keeps`]), the file is left
    ///   untouched.
    /// - A file that cannot be read as TOML, or edited soundly, is left
    ///   untouched, and so is one that is no longer what was read, each of
    ///   [`ATTEMPTS`] times.
    ///
    /// Where the file is left untouched the answer is [`Change::Manual`]
    /// with the table to paste.
    pub fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        for _ in 0..ATTEMPTS {
            let read = env.read(&self.file)?;
            let text = match read.as_deref().map(std::str::from_utf8) {
                None => "",
                Some(Ok(text)) => text,
                Some(Err(_)) => return Ok(self.manual(NOT_TEXT.to_owned(), launch, false)),
            };
            let found = match get(text, self.path) {
                Ok(found) => found,
                Err(error) => return Ok(self.manual(error.to_string(), launch, false)),
            };
            if found
                .as_ref()
                .is_some_and(|found| difference(found, launch).is_none())
            {
                return Ok(Change::AlreadyRight);
            }
            let before = env.record().get(self.tool)?;
            let mine = self.remembered_in(before.as_ref());
            let planned = match (&found, &mine) {
                (Some(found), Some(mine)) if self.holds(found, mine.inserted.as_deref()) => {
                    self.replaced(text, launch, Some(mine))
                }
                (Some(_), mine) => {
                    // Not `init`'s: one `init` did not write, or one it
                    // wrote that the person has changed since. It is
                    // replaced only when a backup holds it.
                    let Some(backup) = env.keeps(&self.file, text.as_bytes())? else {
                        let reason = match mine {
                            Some(_) => self.changed_since(),
                            None => self.not_kept(),
                        };
                        return Ok(self.manual(reason, launch, true));
                    };
                    self.replaced(text, launch, None).map(|plan| Plan {
                        change: Change::ReplacedAfterBackup(vec![backup]),
                        ..plan
                    })
                }
                (None, _) => add(text, self.path, launch, self.form).map(|(text, inserted)| Plan {
                    text,
                    inserted,
                    // Nothing is there, so nothing is replaced.
                    replaced: None,
                    change: Change::Added,
                }),
            };
            let plan = match planned {
                Ok(plan) => plan,
                Err(error) => {
                    return Ok(self.manual(error.to_string(), launch, found.is_some()));
                }
            };
            // The record first: what is written is then always known.
            self.remember(env, before.as_ref(), &plan)?;
            if self.write(env, read.as_deref(), &plan.text, before.as_ref())? {
                return Ok(plan.change);
            }
            // The file is no longer what was read: once more, from what it
            // holds now.
        }
        Ok(self.manual(KEEPS_CHANGING.to_owned(), launch, false))
    }

    /// The plan for a text that holds another entry under the name: it
    /// comes out, and the entry is added anew at the end.
    ///
    /// `mine` is what the record holds, for an entry `init` wrote itself.
    /// That one comes out by the bytes that were put in when they are still
    /// there, and by its lines otherwise, and the record goes on keeping
    /// what `mine` holds of the person's entry that the first of `init`'s
    /// took the place of, so that a second `init` does not lose it.
    ///
    /// With no `mine` the entry is the person's own. Its lines are cut, and
    /// they are kept for the record (section 9: "The record keeps what was
    /// replaced").
    fn replaced(
        &self,
        text: &str,
        launch: &Launch,
        mine: Option<&Remembered>,
    ) -> Result<Plan, TomlError> {
        let (without, replaced) = match mine {
            Some(mine) => {
                let undone = match &mine.inserted {
                    Some(inserted) => undo(text, self.path, inserted)?,
                    None => None,
                };
                let without = match undone {
                    Some(without) => without,
                    None => remove(text, self.path)?.ok_or(TomlError::Layout)?,
                };
                (without, mine.replaced.clone())
            }
            None => {
                let (without, cuts) = cut(text, self.path)?.ok_or(TomlError::Layout)?;
                (without, Some(cuts))
            }
        };
        let (text, inserted) = add(&without, self.path, launch, self.form)?;
        Ok(Plan {
            text,
            inserted,
            replaced,
            change: Change::Replaced,
        })
    }

    /// True when `found`, the entry the file holds now, still holds what
    /// `init` wrote: the table in `inserted`, the bytes that were put in
    /// ([`still_inits`]). Where the record does not hold them, nothing
    /// shows that it does.
    fn holds(&self, found: &Json, inserted: Option<&str>) -> bool {
        inserted
            .and_then(|inserted| get(inserted, self.path).ok().flatten())
            .is_some_and(|written| still_inits(found, &written))
    }

    /// Why an entry `init` wrote and the person changed since is left as it
    /// is: nothing would hold what the person put there.
    fn changed_since(&self) -> String {
        format!(
            "the table [{}] was changed since `handoff init` wrote it, and no backup can hold \
             what it holds now: {} holds the file as it was before `handoff init`, and a backup \
             is never replaced. It is left as it is",
            self.path.join("."),
            super::env::backup_of(&self.file).display()
        )
    }

    /// Why an entry of the person's own is not replaced: nothing would hold
    /// it.
    fn not_kept(&self) -> String {
        format!(
            "an entry named {} is there that `handoff init` did not write, and no backup can hold \
             it: {} is from an earlier change, and a backup is never replaced. Move that backup \
             away and run `handoff init` again",
            self.path.last().copied().unwrap_or_default(),
            super::env::backup_of(&self.file).display()
        )
    }

    /// Takes the entry out: exactly the bytes [`TomlEntry::register`] put
    /// in when they are still there, and the entry's lines otherwise.
    ///
    /// Where the record keeps an entry of the person's own that `register`
    /// replaced, its lines go back where they were cut, and the answer is
    /// [`Change::PutBack`] (section 9: "`init --remove` puts it back in the
    /// place of what `init` wrote: the same bytes in a file `init` edits").
    /// A file nobody changed in between is then byte for byte what it was
    /// before `init`: see the module's documentation. Where `init`'s entry
    /// is gone, nothing is put back. Where the lines cannot be put back
    /// soundly, the file is left untouched, with `init`'s entry in it.
    ///
    /// A file that `init` created goes when it holds nothing else
    /// afterwards ([`Env::created`]). Afterwards the backup is deleted when
    /// the file is again what it holds ([`Env::done_with`]). A file that
    /// cannot be read as TOML, or edited soundly, is left untouched:
    /// [`Change::Manual`], with what to delete.
    pub fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        let removal = |reason: String| {
            Change::Manual(Manual {
                place: self.file.display().to_string(),
                reason,
                entry: self.table_to_delete(),
            })
        };
        for _ in 0..ATTEMPTS {
            let Some(bytes) = env.read(&self.file)? else {
                env.done_with(&self.file)?;
                self.forget(env)?;
                return Ok(Change::NothingToRemove);
            };
            let Ok(text) = std::str::from_utf8(&bytes) else {
                return Ok(removal(NOT_TEXT.to_owned()));
            };
            let mine = self.remembered(env)?;
            // Section 9: "a part a person had in place stays". A table
            // `init` wrote here and the person changed since is theirs now:
            // it stays, and the record no longer says it is `init`'s.
            if let Some(mine) = &mine
                && let Ok(Some(found)) = get(text, self.path)
                && !self.holds(&found, mine.inserted.as_deref())
            {
                env.done_with(&self.file)?;
                self.forget(env)?;
                return Ok(removal(format!(
                    "the table [{}] was changed since `handoff init` wrote it, so it is left as \
                     it is: delete it yourself if it is not yours",
                    self.path.join(".")
                )));
            }
            let mine = mine.unwrap_or_default();
            let new = match self.taken_out(text, mine.inserted.as_deref()) {
                Ok(new) => new,
                Err(error) => return Ok(removal(error.to_string())),
            };
            let Some(new) = new else {
                env.done_with(&self.file)?;
                self.forget(env)?;
                return Ok(Change::NothingToRemove);
            };
            // Section 9: what `init` replaced is put back.
            let (new, change) = match &mine.replaced {
                Some(cuts) => match put_back(&new, self.path, cuts) {
                    Ok(new) => (new, Change::PutBack),
                    Err(error) => return Ok(removal(self.not_put_back(&error))),
                },
                None => (new, Change::Removed),
            };
            // Section 9: a file that `init` created and that holds nothing
            // else afterwards goes too.
            let done = if env.created(&self.file)? && is_empty_document(&new) {
                env.remove_over(&self.file, &bytes)?
            } else {
                env.write_over(&self.file, Some(&bytes), new.as_bytes())?
            };
            if done {
                env.done_with(&self.file)?;
                self.forget(env)?;
                return Ok(change);
            }
        }
        Ok(removal(KEEPS_CHANGING.to_owned()))
    }

    /// Why the entry `init` wrote is left where the person's own cannot be
    /// put back in its place.
    fn not_put_back(&self, error: &TomlError) -> String {
        format!(
            "the table [{}] that was there before `handoff init` cannot be put back: {error}. The \
             file is left as it is, and {} holds it as it was before `handoff init`",
            self.path.join("."),
            super::env::backup_of(&self.file).display()
        )
    }

    /// [`TomlEntry::unregister`] for the file the record says `register`
    /// wrote the entry to, when that is another file than this one: the
    /// folder variable of the tool named another folder then (section 9:
    /// "`init --remove` deletes exactly those parts, and a part a person
    /// had in place stays"). This file is then not touched.
    pub fn unregister_where_written(&self, env: &Env) -> Result<Change, AdapterError> {
        let recorded = env
            .record()
            .get(self.tool)?
            .and_then(|note| note.get(&self.note_name("file")).map(PathBuf::from));
        match recorded {
            Some(file) if file != self.file => TomlEntry {
                file,
                ..self.clone()
            }
            .unregister(env),
            _ => self.unregister(env),
        }
    }

    /// `text` without the entry. `None` when there is none.
    fn taken_out(&self, text: &str, inserted: Option<&str>) -> Result<Option<String>, TomlError> {
        if get(text, self.path)?.is_none() {
            return Ok(None);
        }
        if let Some(inserted) = inserted
            && let Some(original) = undo(text, self.path, inserted)?
        {
            return Ok(Some(original));
        }
        remove(text, self.path)
    }

    /// Says whether the file holds the entry that starts `launch`, for
    /// `handoff doctor`. It reads the file. It runs nothing, so it cannot
    /// start the server.
    pub fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        let file = self.file.display();
        match self.lookup(env) {
            Err(error) => Verification::Unknown(error.to_string()),
            Ok(Lookup::NoFile) => Verification::NotRegistered(format!("{file} is not there")),
            Ok(Lookup::Unreadable(reason)) => {
                Verification::Unknown(format!("{file} cannot be read: {reason}"))
            }
            Ok(Lookup::NoEntry) => {
                Verification::NotRegistered(format!("{file} has no server named {SERVER_NAME}"))
            }
            Ok(Lookup::Entry(found)) => match difference(&found, launch) {
                None if found.get(ENABLED) == Some(&Json::Bool(false)) => {
                    Verification::Registered(format!(
                        "{file} starts {}, and has it switched off with `{ENABLED} = false`",
                        launch.command_line()
                    ))
                }
                None => {
                    Verification::Registered(format!("{file} starts {}", launch.command_line()))
                }
                Some(what) => Verification::Different(format!(
                    "the server named {SERVER_NAME} in {file} is not the one `handoff init` \
                     registers: {what}"
                )),
            },
        }
    }

    /// The text a person pastes at the end of the file: the table with the
    /// entry that starts `launch`.
    pub fn snippet(&self, launch: &Launch) -> String {
        document(self.path, launch, self.form)
    }

    /// The answer for a file that is left to the person. `there` says that
    /// a table of that name is in the file, which the one to paste is to
    /// take the place of.
    fn manual(&self, mut reason: String, launch: &Launch, there: bool) -> Change {
        if there {
            // Pasted at the end, the table would be there twice.
            reason.push_str(&format!(
                ". The table [{}] that is there starts something else: put this one in its place",
                self.path.join(".")
            ));
        }
        Change::Manual(Manual {
            place: self.file.display().to_string(),
            reason,
            entry: self.snippet(launch),
        })
    }

    /// What a person deletes to take the entry out by hand.
    fn table_to_delete(&self) -> String {
        format!(
            "the table [{}] and the tables under it",
            self.path.join(".")
        )
    }

    /// The name of one of this entry's texts in the adapter's note.
    fn note_name(&self, what: &str) -> String {
        format!("{}#{what}", self.path.join("."))
    }

    /// Writes the file, after the record was written, when it is still what
    /// was read. When it is not written, the record is made what it was
    /// `before`, so that it never names a tool for which nothing was
    /// registered.
    fn write(
        &self,
        env: &Env,
        read: Option<&[u8]>,
        text: &str,
        before: Option<&Note>,
    ) -> Result<bool, AdapterError> {
        let written = env.write_over(&self.file, read, text.as_bytes());
        if !matches!(written, Ok(true)) && !holds(env, &self.file, text.as_bytes()) {
            // What went wrong with the file is what is reported, whatever
            // becomes of the record here.
            let _ = env.record().restore(self.tool, before);
        }
        written
    }

    /// Records that this entry is written to the file as `plan` says: the
    /// bytes that were put in, and the lines of the person's own entry that
    /// it takes the place of, as one line of JSON. `before` is the note the
    /// tool had.
    fn remember(&self, env: &Env, before: Option<&Note>, plan: &Plan) -> Result<(), AdapterError> {
        let mut note = before.cloned().unwrap_or_default();
        note.set(&self.note_name("file"), self.file.to_string_lossy());
        note.set(&self.note_name("inserted"), &plan.inserted);
        match plan
            .replaced
            .as_ref()
            .and_then(|cuts| serde_json::to_string(cuts).ok())
        {
            Some(line) => note.set(&self.note_name("replaced"), line),
            None => {
                note.remove(&self.note_name("replaced"));
            }
        }
        env.record().put(self.tool, &note)?;
        Ok(())
    }

    /// What the record holds for this entry in this file. `None` when it
    /// holds nothing, or holds it for another file: then `init` did not
    /// write the entry here.
    fn remembered(&self, env: &Env) -> Result<Option<Remembered>, AdapterError> {
        Ok(self.remembered_in(env.record().get(self.tool)?.as_ref()))
    }

    /// [`TomlEntry::remembered`], from the tool's note.
    fn remembered_in(&self, note: Option<&Note>) -> Option<Remembered> {
        let note = note?;
        if note.get(&self.note_name("file")) != Some(&*self.file.to_string_lossy()) {
            return None;
        }
        Some(Remembered {
            inserted: note.get(&self.note_name("inserted")).map(str::to_owned),
            replaced: note
                .get(&self.note_name("replaced"))
                .and_then(|line| serde_json::from_str(line).ok()),
        })
    }

    /// Takes this entry's texts out of the adapter's note, and the adapter
    /// out of the record when nothing is left in its note. Texts that are
    /// about another file stay: they are that file's.
    fn forget(&self, env: &Env) -> Result<(), AdapterError> {
        let Some(mut note) = env.record().get(self.tool)? else {
            return Ok(());
        };
        if note.get(&self.note_name("file")) == Some(&*self.file.to_string_lossy()) {
            for what in ["file", "inserted", "replaced"] {
                note.remove(&self.note_name(what));
            }
        }
        if note.is_empty() {
            env.record().forget(self.tool)?;
        } else {
            env.record().put(self.tool, &note)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the entry of the samples is.
    const PATH: [&str; 2] = ["mcp_servers", "handoff"];

    /// The launch the samples register.
    fn launch() -> Launch {
        Launch {
            command: "/Users/me/.handoff/bin/handoff".to_owned(),
            args: vec!["mcp".to_owned()],
            env: Vec::new(),
        }
    }

    /// The same launch for a handoff folder that is not the default one.
    fn launch_elsewhere() -> Launch {
        Launch {
            env: vec![("HANDOFF_HOME".to_owned(), "/srv/handoff".to_owned())],
            ..launch()
        }
    }

    fn entry(text: &str) -> Json {
        get(text, &PATH)
            .unwrap()
            .unwrap_or_else(|| panic!("no entry in:\n{text}"))
    }

    /// A file of Codex with comments above, inside and after the tables of
    /// other servers.
    const COMMENTED: &str = "# Codex settings.\nmodel = \"gpt-5\"  # the model\n\n# Servers \
                             below.\n[mcp_servers.context7]\ncommand = \"npx\" # pinned\nargs = \
                             [\"-y\", \"@upstash/context7-mcp\"]\n\n[mcp_servers.context7.env]\n# \
                             the token\nTOKEN = \"ghp_sample_token\"\n\n# The end.\n[profiles.fast]\n\
                             model = \"gpt-5-mini\"\n# last words\n";

    // ----- Reading -----

    #[test]
    fn the_table_is_read_as_the_tools_documentation_writes_it() {
        // The example of Codex's documentation, with our server.
        let text = "model = \"gpt-5\"\n\n[mcp_servers.context7]\ncommand = \"npx\"\nargs = [\"-y\", \
                    \"@upstash/context7-mcp\"]\n\n[mcp_servers.handoff]\ncommand = \
                    \"/Users/me/.handoff/bin/handoff\"\nargs = [\"mcp\"]\n\n[mcp_servers.handoff.env]\n\
                    HANDOFF_HOME = \"/srv/handoff\"\n";
        assert_eq!(
            entry(text),
            Json::Object(vec![
                (
                    "command".to_owned(),
                    Json::string("/Users/me/.handoff/bin/handoff")
                ),
                ("args".to_owned(), Json::strings(["mcp"])),
                (
                    "env".to_owned(),
                    Json::Object(vec![(
                        "HANDOFF_HOME".to_owned(),
                        Json::string("/srv/handoff")
                    )])
                ),
            ])
        );
        assert_eq!(
            get(text, &["mcp_servers", "context7"]).unwrap(),
            Some(Json::Object(vec![
                ("command".to_owned(), Json::string("npx")),
                (
                    "args".to_owned(),
                    Json::strings(["-y", "@upstash/context7-mcp"])
                ),
            ]))
        );
        assert_eq!(get(text, &["mcp_servers", "other"]).unwrap(), None);
        assert_eq!(get(text, &["model"]).unwrap(), Some(Json::string("gpt-5")));
        assert_eq!(get(text, &[]).unwrap(), None);
    }

    #[test]
    fn the_same_entry_is_read_however_it_is_written() {
        let expected = entry(&document(&PATH, &launch_elsewhere(), Form::EnvTable));
        for text in [
            // The variables as an inline table, as Grok Build's guide has
            // them, with a comment.
            "[mcp_servers.handoff]\ncommand = \"/Users/me/.handoff/bin/handoff\" # ours\nargs = \
             [\"mcp\"]\nenv = { HANDOFF_HOME = \"/srv/handoff\" }\n",
            // Literal strings, an array over several lines, a quoted name.
            "[mcp_servers.\"handoff\"]\ncommand = '/Users/me/.handoff/bin/handoff'\nargs = [\n  \
             'mcp', # the server\n]\n[mcp_servers.handoff.env]\n\"HANDOFF_HOME\" = \
             '/srv/handoff'\n",
            // Dotted keys under the servers' table.
            "[mcp_servers]\nhandoff.command = \"/Users/me/.handoff/bin/handoff\"\nhandoff.args = \
             [\"mcp\"]\nhandoff.env.HANDOFF_HOME = \"/srv/handoff\"\n",
            // One inline table for everything.
            "mcp_servers = { handoff = { command = \"/Users/me/.handoff/bin/handoff\", args = \
             [\"mcp\"], env = { HANDOFF_HOME = \"/srv/handoff\" } } }\n",
            // Windows line endings and no final line feed.
            "[mcp_servers.handoff]\r\ncommand = \"/Users/me/.handoff/bin/handoff\"\r\nargs = \
             [\"mcp\"]\r\n[mcp_servers.handoff.env]\r\nHANDOFF_HOME = \"/srv/handoff\"",
        ] {
            let found = entry(text);
            assert!(found.same_as(&expected), "{text}\n{found:?}");
            assert_eq!(difference(&found, &launch_elsewhere()), None, "{text}");
        }
    }

    #[test]
    fn the_entry_reads_the_same_in_codexs_form_and_in_grok_builds() {
        let expected = entry(&document(&PATH, &launch_elsewhere(), Form::EnvTable));
        assert!(entry(&document(&PATH, &launch_elsewhere(), Form::EnvInline)).same_as(&expected));
        for text in [
            "[mcp_servers.handoff]\ncommand = \"/Users/me/.handoff/bin/handoff\" # ours\nargs = \
             [\"mcp\"]\nenv = { HANDOFF_HOME = \"/srv/handoff\" }\n",
            "[mcp_servers.\"handoff\"]\ncommand = '/Users/me/.handoff/bin/handoff'\nargs = [\n  \
             'mcp', # the server\n]\n[mcp_servers.handoff.env]\n\"HANDOFF_HOME\" = \
             '/srv/handoff'\n",
            "[mcp_servers]\nhandoff.command = \"/Users/me/.handoff/bin/handoff\"\nhandoff.args = \
             [\"mcp\"]\nhandoff.env.HANDOFF_HOME = \"/srv/handoff\"\n",
            "mcp_servers = { handoff = { command = \"/Users/me/.handoff/bin/handoff\", args = \
             [\"mcp\"], env = { HANDOFF_HOME = \"/srv/handoff\" } } }\n",
            "[mcp_servers.handoff]\r\ncommand = \"/Users/me/.handoff/bin/handoff\"\r\nargs = \
             [\"mcp\"]\r\n[mcp_servers.handoff.env]\r\nHANDOFF_HOME = \"/srv/handoff\"",
        ] {
            let found = entry(text);
            assert!(found.same_as(&expected), "{text}\n{found:?}");
            assert_eq!(difference(&found, &launch_elsewhere()), None, "{text}");
        }
    }

    #[test]
    fn a_text_without_the_entry_has_none() {
        for text in [
            "",
            "\n",
            "# nothing yet\n",
            "model = \"gpt-5\"\n",
            "[mcp_servers]\n",
            "[mcp_servers.github]\ncommand = \"npx\"\n",
            "[other.handoff]\ncommand = \"x\"\n",
        ] {
            assert_eq!(get(text, &PATH).unwrap(), None, "{text:?}");
        }
    }

    #[test]
    fn a_text_that_is_not_toml_is_an_error_that_says_where_and_shows_nothing_of_it() {
        let secret = "ghp_sample_token";
        for (text, line) in [
            ("[mcp_servers.github\ncommand = \"npx\"\n", 1),
            (
                "[mcp_servers.github]\ncommand = \"npx\"\ntoken = ghp_sample_token\n",
                3,
            ),
            ("model = \"gpt-5\"\nmodel = \"ghp_sample_token\"\n", 2),
            (
                "[a]\nx = 1\n\n[mcp_servers.handoff]\ncommand = \"ghp_sample_token\n",
                5,
            ),
            ("{\"mcpServers\": {}}\n", 1),
        ] {
            let error = get(text, &PATH).unwrap_err();
            let said = error.to_string();
            assert!(matches!(error, TomlError::Syntax(_)), "{text:?}: {said}");
            assert!(
                said.starts_with("it is not valid TOML: ")
                    && said.contains(&format!(" at line {line}, column ")),
                "{text:?}: {said}"
            );
            assert!(!said.contains(secret), "{said}");
            assert!(!said.contains('\n'), "one line: {said:?}");
        }
    }

    #[test]
    fn a_text_that_is_not_toml_is_neither_added_to_nor_taken_out_of() {
        let secret = "ghp_sample_token";
        for (text, line) in [
            ("[mcp_servers.github\ncommand = \"npx\"\n", 1),
            (
                "[mcp_servers.github]\ncommand = \"npx\"\ntoken = ghp_sample_token\n",
                3,
            ),
            ("model = \"gpt-5\"\nmodel = \"ghp_sample_token\"\n", 2),
            ("{\"mcpServers\": {}}\n", 1),
        ] {
            let error = get(text, &PATH).unwrap_err();
            let said = error.to_string();
            assert!(matches!(error, TomlError::Syntax(_)), "{text:?}: {said}");
            assert!(
                said.starts_with("it is not valid TOML: ")
                    && said.contains(&format!(" at line {line}, column ")),
                "{text:?}: {said}"
            );
            assert!(!said.contains(secret), "{said}");
            assert!(!said.contains('\n'), "one line: {said:?}");
            assert!(add(text, &PATH, &launch(), Form::EnvTable).is_err());
            assert!(remove(text, &PATH).is_err());
        }
    }

    #[test]
    fn something_on_the_way_that_is_not_a_table_is_an_error() {
        for (text, what) in [
            ("mcp_servers = \"none\"\n", "mcp_servers"),
            ("mcp_servers = [\"handoff\"]\n", "mcp_servers"),
            ("[[mcp_servers]]\nname = \"handoff\"\n", "mcp_servers"),
        ] {
            assert_eq!(
                get(text, &PATH),
                Err(TomlError::NotATable {
                    what: what.to_owned()
                }),
                "{text:?}"
            );
        }
        assert_eq!(
            get("[a]\nb = 1\n", &["a", "b", "c"])
                .unwrap_err()
                .to_string(),
            "a.b is not a table"
        );
        // The entry itself may be anything: it is the adapter that says it
        // starts nothing.
        assert_eq!(
            get("[mcp_servers]\nhandoff = \"x\"\n", &PATH).unwrap(),
            Some(Json::string("x"))
        );
    }

    #[test]
    fn nothing_is_added_where_something_on_the_way_is_not_a_table() {
        for text in [
            "mcp_servers = \"none\"\n",
            "mcp_servers = [\"handoff\"]\n",
            "[[mcp_servers]]\nname = \"handoff\"\n",
        ] {
            assert_eq!(
                get(text, &PATH),
                Err(TomlError::NotATable {
                    what: "mcp_servers".to_owned()
                }),
                "{text:?}"
            );
            assert!(
                add(text, &PATH, &launch(), Form::EnvTable).is_err(),
                "{text:?}"
            );
        }
    }

    // ----- Comparing -----

    #[test]
    fn an_entry_is_right_when_command_arguments_and_variables_are_the_launchs() {
        let right = "[mcp_servers.handoff]\ncommand = \"/Users/me/.handoff/bin/handoff\"\nargs = \
                     [\"mcp\"]\n";
        assert_eq!(difference(&entry(right), &launch()), None);
        // Keys the tool or the person put beside them do not count.
        let with_more = format!(
            "{right}enabled = true\nstartup_timeout_sec = 30\ntool_timeouts = {{ slow = 120 }}\n"
        );
        assert_eq!(difference(&entry(&with_more), &launch()), None);
        // No variables and an empty table of variables are the same.
        assert_eq!(
            difference(&entry(&format!("{right}env = {{}}\n")), &launch()),
            None
        );

        // A launch without arguments is an entry without `args`.
        let bare = Launch {
            args: Vec::new(),
            ..launch()
        };
        let no_args = "[mcp_servers.handoff]\ncommand = \"/Users/me/.handoff/bin/handoff\"\n";
        assert_eq!(difference(&entry(no_args), &bare), None);
        assert_eq!(
            difference(&entry(&format!("{no_args}args = []\n")), &bare),
            None
        );
    }

    #[test]
    fn an_entry_that_starts_something_else_is_said_to_in_one_clean_line() {
        for (text, said) in [
            (
                "[mcp_servers.handoff]\ncommand = \"/old/handoff\"\nargs = [\"mcp\"]\n",
                "it starts /old/handoff mcp",
            ),
            (
                "[mcp_servers.handoff]\ncommand = \"npx\"\nargs = [\"-y\", \"@handoffmd/cli\", \
                 \"mcp\"]\n",
                "it starts npx -y @handoffmd/cli mcp",
            ),
            (
                "[mcp_servers.handoff]\ncommand = \"/Users/me/.handoff/bin/handoff\"\n",
                "it starts /Users/me/.handoff/bin/handoff",
            ),
            (
                "[mcp_servers.handoff]\ncommand = \"/Users/me/.handoff/bin/handoff\"\nargs = \
                 [\"mcp\", \"--verbose\"]\n",
                "it starts /Users/me/.handoff/bin/handoff mcp --verbose",
            ),
            (
                "[mcp_servers.handoff]\ncommand = \"/Users/me/.handoff/bin/handoff\"\nargs = \
                 \"mcp\"\n",
                "it starts /Users/me/.handoff/bin/handoff",
            ),
            (
                "[mcp_servers.handoff]\ncommand = \"evil\\u001b[2J\\ntool\"\nargs = [\"mcp\"]\n",
                "it starts evil [2J tool mcp",
            ),
            (
                "[mcp_servers.handoff]\nurl = \"https://example.com/mcp\"\n",
                "it starts nothing this program can read",
            ),
            (
                "[mcp_servers]\nhandoff = \"handoff mcp\"\n",
                "it starts nothing this program can read",
            ),
        ] {
            assert_eq!(
                difference(&entry(text), &launch()).as_deref(),
                Some(said),
                "{text}"
            );
        }
    }

    #[test]
    fn the_variables_must_be_the_launchs_and_nothing_else_and_are_never_shown() {
        let right = "[mcp_servers.handoff]\ncommand = \"/Users/me/.handoff/bin/handoff\"\nargs = \
                     [\"mcp\"]\n";
        let none_needed = "it sets environment variables, and the server needs none";
        let one_needed = "its environment variables are not HANDOFF_HOME=/srv/handoff and nothing \
                          else";

        // The default folder: an entry with a variable is another entry.
        for env in [
            "env = { HANDOFF_HOME = \"/srv/handoff\" }\n",
            "env = { TOKEN = \"ghp_sample_token\" }\n",
            "env = \"HANDOFF_HOME=/srv/handoff\"\n",
        ] {
            assert_eq!(
                difference(&entry(&format!("{right}{env}")), &launch()).as_deref(),
                Some(none_needed),
                "{env}"
            );
        }

        // Another folder: the entry carries it, and only it.
        let carried = format!("{right}env = {{ HANDOFF_HOME = \"/srv/handoff\" }}\n");
        assert_eq!(difference(&entry(&carried), &launch_elsewhere()), None);
        for env in [
            "",
            "env = {}\n",
            "env = { HANDOFF_HOME = \"/srv/other\" }\n",
            "env = { HANDOFF_HOME = 7 }\n",
            "env = { HANDOFF_HOME = \"/srv/handoff\", TOKEN = \"ghp_sample_token\" }\n",
            "env = { TOKEN = \"ghp_sample_token\" }\n",
            "env = [\"HANDOFF_HOME=/srv/handoff\"]\n",
        ] {
            let said = difference(&entry(&format!("{right}{env}")), &launch_elsewhere());
            assert_eq!(said.as_deref(), Some(one_needed), "{env}");
        }
    }

    // ----- The table to paste -----

    #[test]
    fn the_table_is_written_as_each_tools_documentation_writes_one() {
        let bare = "[mcp_servers.handoff]\ncommand = \"/Users/me/.handoff/bin/handoff\"\nargs = \
                    [\"mcp\"]\n";
        assert_eq!(document(&PATH, &launch(), Form::EnvTable), bare);
        assert_eq!(document(&PATH, &launch(), Form::EnvInline), bare);
        // Codex: "[mcp_servers.context7.env]".
        assert_eq!(
            document(&PATH, &launch_elsewhere(), Form::EnvTable),
            format!("{bare}\n[mcp_servers.handoff.env]\nHANDOFF_HOME = \"/srv/handoff\"\n")
        );
        // Grok Build: "env = { API_KEY = ... }".
        assert_eq!(
            document(&PATH, &launch_elsewhere(), Form::EnvInline),
            format!("{bare}env = {{ HANDOFF_HOME = \"/srv/handoff\" }}\n")
        );
        assert!(
            !document(&PATH, &launch(), Form::EnvTable).contains(ENABLED),
            "neither tool needs enabled = true"
        );
    }

    #[test]
    fn the_table_reads_back_as_the_entry_whatever_the_paths_hold() {
        for (command, folder) in [
            (
                "C:\\Users\\John Smith\\.handoff\\bin\\handoff.exe",
                "D:\\handoff \"data\"",
            ),
            ("/home/zoë/it's here/handoff", "/tmp/a=b/c\td"),
            ("/weird/\u{1b}[2J\nname", "/über/手渡し"),
        ] {
            let launch = Launch {
                command: command.to_owned(),
                args: vec!["mcp".to_owned()],
                env: vec![("HANDOFF_HOME".to_owned(), folder.to_owned())],
            };
            for form in [Form::EnvTable, Form::EnvInline] {
                let text = document(&PATH, &launch, form);
                assert_eq!(difference(&entry(&text), &launch), None, "{text}");
                let (added, _) = add(COMMENTED, &PATH, &launch, form).unwrap();
                assert_eq!(difference(&entry(&added), &launch), None, "{added}");
            }
        }
    }

    // ----- Adding -----

    #[test]
    fn the_table_goes_after_everything_else_and_no_other_byte_changes() {
        for form in [Form::EnvTable, Form::EnvInline] {
            let (new, inserted) = add(COMMENTED, &PATH, &launch_elsewhere(), form).unwrap();
            assert_eq!(new, format!("{COMMENTED}{inserted}"));
            assert_eq!(
                inserted,
                format!("\n{}", document(&PATH, &launch_elsewhere(), form))
            );
            assert_eq!(
                get(&new, &["mcp_servers", "context7"]),
                get(COMMENTED, &["mcp_servers", "context7"])
            );
            assert_eq!(
                undo(&new, &PATH, &inserted).unwrap().as_deref(),
                Some(COMMENTED)
            );
        }
    }

    #[test]
    fn what_is_added_follows_the_files_line_ending_and_its_last_line() {
        let table = document(&PATH, &launch(), Form::EnvTable);
        for (text, lead) in [
            ("", ""),
            ("\n", ""),
            ("model = \"gpt-5\"\n", "\n"),
            ("model = \"gpt-5\"\n\n", ""),
            ("model = \"gpt-5\"", "\n\n"),
            ("# just a comment", "\n\n"),
        ] {
            let (new, inserted) = add(text, &PATH, &launch(), Form::EnvTable).unwrap();
            assert_eq!(inserted, format!("{lead}{table}"), "{text:?}");
            assert_eq!(new, format!("{text}{inserted}"));
            assert_eq!(undo(&new, &PATH, &inserted).unwrap().as_deref(), Some(text));
        }
        let windows = "model = \"gpt-5\"\r\n[mcp_servers.github]\r\ncommand = \"npx\"";
        let (new, inserted) = add(windows, &PATH, &launch_elsewhere(), Form::EnvTable).unwrap();
        assert_eq!(
            inserted,
            format!(
                "\r\n\r\n{}",
                document(&PATH, &launch_elsewhere(), Form::EnvTable)
            )
            .replace("\n[", "\r\n[")
            .replace("\"\n", "\"\r\n")
            .replace("]\n", "]\r\n")
            .replace("\r\r", "\r")
        );
        assert!(!new.replace("\r\n", "").contains('\n'), "{new:?}");
        assert_eq!(
            undo(&new, &PATH, &inserted).unwrap().as_deref(),
            Some(windows)
        );
    }

    #[test]
    fn servers_written_as_dotted_keys_get_a_table_below_them() {
        for text in [
            "mcp_servers.github.command = \"npx\"\n",
            "[mcp_servers]\ngithub.command = \"npx\"\n",
            "[mcp_servers]\n",
        ] {
            let (new, inserted) = add(text, &PATH, &launch(), Form::EnvTable).unwrap();
            assert_eq!(new, format!("{text}{inserted}"));
            assert_eq!(difference(&entry(&new), &launch()), None);
        }
    }

    #[test]
    fn servers_written_as_one_inline_table_are_not_added_to() {
        for text in [
            "mcp_servers = { github = { command = \"npx\" } }\n",
            "mcp_servers = {}\n",
        ] {
            assert_eq!(
                add(text, &PATH, &launch(), Form::EnvTable),
                Err(TomlError::Layout),
                "{text}"
            );
        }
    }

    // ----- Taking it out -----

    #[test]
    fn undoing_keeps_what_the_person_changed_elsewhere_since() {
        let (new, inserted) = add(COMMENTED, &PATH, &launch(), Form::EnvTable).unwrap();
        let changed = format!("# a note of mine\n{new}[mcp_servers.linear]\nurl = \"https://x\"\n");
        let undone = undo(&changed, &PATH, &inserted).unwrap().unwrap();
        assert_eq!(
            undone,
            format!("# a note of mine\n{COMMENTED}[mcp_servers.linear]\nurl = \"https://x\"\n")
        );
    }

    #[test]
    fn undoing_is_refused_when_the_bytes_are_not_there_once_or_not_the_entry() {
        let (new, inserted) = add(COMMENTED, &PATH, &launch(), Form::EnvTable).unwrap();
        // The person changed the entry itself.
        let changed = new.replace("args = [\"mcp\"]", "args = [\"mcp\", \"-v\"]");
        assert_eq!(undo(&changed, &PATH, &inserted).unwrap(), None);
        // The bytes are there twice: once more inside a string.
        let twice = format!("{new}[notes]\ntext = '''{inserted}'''\n");
        assert!(get(&twice, &PATH).unwrap().is_some());
        assert_eq!(undo(&twice, &PATH, &inserted).unwrap(), None);
        assert_eq!(undo(COMMENTED, &PATH, "").unwrap(), None);
    }

    #[test]
    fn a_table_is_taken_out_by_its_lines_and_the_comments_around_it_stay() {
        let mine = "# above\n[mcp_servers.handoff]\n# inside\ncommand = \"/opt/other\" # why\nargs \
                    = [\n  \"serve\",\n]\n\n[mcp_servers.handoff.env]\nTOKEN = \"x\"\n\n# after\n";
        let text = format!("{COMMENTED}{mine}");
        let removed = remove(&text, &PATH).unwrap().unwrap();
        assert_eq!(removed, format!("{COMMENTED}# above\n\n# after\n"));
        assert_eq!(get(&removed, &PATH).unwrap(), None);

        // A table below it that stands elsewhere goes too.
        let apart = "[mcp_servers.handoff]\ncommand = \"/opt/other\"\n\n[other]\nx = \
                     1\n\n[mcp_servers.handoff.env]\nTOKEN = \"x\"\n";
        assert_eq!(remove(apart, &PATH).unwrap().unwrap(), "[other]\nx = 1\n");

        // A table added with a blank line above goes without leaving one,
        // also when it was changed since.
        for form in [Form::EnvTable, Form::EnvInline] {
            let (new, _) = add(COMMENTED, &PATH, &launch_elsewhere(), form).unwrap();
            let changed = new.replace("[\"mcp\"]", "[\"mcp\", \"-v\"]");
            assert_eq!(remove(&changed, &PATH).unwrap().as_deref(), Some(COMMENTED));
        }
        assert_eq!(remove(COMMENTED, &PATH).unwrap(), None);
    }

    #[test]
    fn a_table_is_taken_out_with_windows_line_endings_kept() {
        let text = "a = 1\r\n[mcp_servers.handoff]\r\ncommand = \"/x\"\r\n[b]\r\nc = 2\r\n";
        assert_eq!(
            remove(text, &PATH).unwrap().unwrap(),
            "a = 1\r\n[b]\r\nc = 2\r\n"
        );
    }

    #[test]
    fn an_entry_of_dotted_keys_or_one_line_goes_by_its_lines() {
        for (text, left) in [
            (
                "[mcp_servers]\ngithub.command = \"npx\"\nhandoff.command = \"/x\"\nhandoff.args \
                 = [\"mcp\"]\n",
                "[mcp_servers]\ngithub.command = \"npx\"\n",
            ),
            (
                "[mcp_servers]\nhandoff = { command = \"/x\" } # mine\ngithub = { command = \
                 \"npx\" }\n",
                "[mcp_servers]\ngithub = { command = \"npx\" }\n",
            ),
            (
                "mcp_servers.handoff.command = \"/x\"\nmodel = \"gpt-5\"\n",
                "model = \"gpt-5\"\n",
            ),
        ] {
            assert_eq!(
                remove(text, &PATH).unwrap().as_deref(),
                Some(left),
                "{text}"
            );
        }
    }

    #[test]
    fn an_entry_that_shares_its_line_with_something_else_is_left() {
        for text in [
            "mcp_servers = { handoff = { command = \"/x\" }, github = { command = \"npx\" } }\n",
            "mcp_servers = { handoff = { command = \"/x\" } }\n",
        ] {
            assert_eq!(remove(text, &PATH), Err(TomlError::Layout), "{text}");
        }
    }

    // ----- Putting back what was cut -----

    /// Texts that hold an entry of the person's own at the path, in every
    /// way an entry is cut.
    fn texts_with_an_entry_of_the_persons_own() -> Vec<String> {
        vec![
            // A table in the middle, with comments around and inside it,
            // and its variables in a table below.
            format!(
                "{COMMENTED}# above\n[mcp_servers.handoff]\n# inside\ncommand = \"/opt/other\" # \
                 why\nargs = [\n  \"serve\",\n]\n\n[mcp_servers.handoff.env]\nTOKEN = \"x\"\n\n# \
                 after\n[last]\nx = 1\n"
            ),
            // Its variables stand apart from it: two runs of lines.
            "model = \"gpt-5\"\n\n[mcp_servers.handoff]\ncommand = \"/opt/other\"\n\n[other]\nx = \
             1\n\n[mcp_servers.handoff.env]\nTOKEN = \"x\"\n"
                .to_owned(),
            // The last table of the file, after a blank line.
            format!("{COMMENTED}\n[mcp_servers.handoff]\ncommand = \"/opt/other\"\n"),
            // The same, with no line ending after its last line.
            format!("{COMMENTED}\n[mcp_servers.handoff]\ncommand = \"/opt/other\""),
            // The first thing in the file, and the only one.
            "[mcp_servers.handoff]\ncommand = \"/opt/other\"\n\n[other]\nx = 1\n".to_owned(),
            "[mcp_servers.handoff]\ncommand = \"/opt/other\"\n".to_owned(),
            "\n\n[mcp_servers.handoff]\ncommand = \"/opt/other\"\n\n\n".to_owned(),
            // Windows line endings.
            "a = 1\r\n\r\n[mcp_servers.handoff]\r\ncommand = \"/x\"\r\n\r\n[b]\r\nc = 2\r\n"
                .to_owned(),
            // Keys of the table of all servers.
            "[mcp_servers]\ngithub.command = \"npx\"\nhandoff.command = \"/x\"\nhandoff.args = \
             [\"serve\"]\ndocs.command = \"d\"\n"
                .to_owned(),
            "[mcp_servers]\nhandoff = { command = \"/x\" } # mine\ngithub = { command = \"npx\" \
             }\n"
            .to_owned(),
            "mcp_servers.handoff.command = \"/x\"\nmodel = \"gpt-5\"\n".to_owned(),
        ]
    }

    /// Section 9: "`init --remove` puts it back in the place of what `init`
    /// wrote: the same bytes in a file `init` edits. So acceptance test 17
    /// of section 12 also holds for a person's own entry."
    #[test]
    fn the_lines_that_were_cut_go_back_where_they_stood_byte_for_byte() {
        for text in texts_with_an_entry_of_the_persons_own() {
            let own = get(&text, &PATH).unwrap().unwrap();
            let (without, cuts) = cut(&text, &PATH).unwrap().unwrap();
            assert_eq!(
                remove(&text, &PATH).unwrap().as_deref(),
                Some(without.as_str())
            );
            assert!(!cuts.is_empty(), "{text}");
            assert_eq!(
                cuts.iter().map(|cut| cut.bytes.len()).sum::<usize>(),
                text.len() - without.len(),
                "{text}"
            );
            assert_eq!(
                put_back(&without, &PATH, &cuts).as_deref(),
                Ok(text.as_str()),
                "{text}"
            );

            // As `init` and `init --remove` do it: `init`'s table goes at
            // the end, comes out again, and the person's lines go back.
            for form in [Form::EnvTable, Form::EnvInline] {
                let (registered, inserted) =
                    add(&without, &PATH, &launch_elsewhere(), form).unwrap();
                assert!(registered.starts_with(&without), "{text}");
                let undone = undo(&registered, &PATH, &inserted).unwrap().unwrap();
                assert_eq!(
                    put_back(&undone, &PATH, &cuts).as_deref(),
                    Ok(text.as_str()),
                    "{text}"
                );
            }

            // The record keeps the cuts as one line of JSON.
            let line = serde_json::to_string(&cuts).unwrap();
            assert!(!line.contains('\n'), "{line}");
            let read: Vec<Cut> = serde_json::from_str(&line).unwrap();
            assert_eq!(read, cuts);
            assert_eq!(get(&text, &PATH).unwrap(), Some(own));
        }
    }

    /// What the person changed elsewhere since stays, and the lines still
    /// go back where they stood: counted from the end when something above
    /// them changed, and from the start when something below them did.
    #[test]
    fn the_lines_go_back_where_they_stood_also_after_other_parts_changed() {
        let text = format!(
            "{COMMENTED}# above\n[mcp_servers.handoff]\ncommand = \"/opt/other\"\n\n[last]\nx = \
             1\n"
        );
        let (without, cuts) = cut(&text, &PATH).unwrap().unwrap();
        assert!(without.contains("x = 1\n") && without.starts_with("# Codex"));
        for (from, to) in [
            ("# Codex", "# My own Codex"),
            ("x = 1\n", "x = 1\ny = \"two\"\n"),
            ("x = 1\n", "x = 1\n\n[more]\nz = 3\n"),
        ] {
            let changed = without.replacen(from, to, 1);
            assert_ne!(changed, without, "{from}");
            assert_eq!(
                put_back(&changed, &PATH, &cuts).unwrap(),
                text.replacen(from, to, 1),
                "{from}"
            );
        }
    }

    /// Where the place is no longer found, a table goes to the end of the
    /// file, where `init`'s table stood, and the file reads as it did with
    /// the entry back.
    #[test]
    fn where_the_place_is_no_longer_found_a_table_goes_to_the_end() {
        let text = "model = \"gpt-5\"\n\n[mcp_servers.handoff]\ncommand = \"/opt/other\"\n\n[mcp_servers.handoff.env]\nTOKEN = \"x\"\n\n[other]\nx = 1\n";
        let own = get(text, &PATH).unwrap().unwrap();
        let (without, cuts) = cut(text, &PATH).unwrap().unwrap();
        assert_eq!(without, "model = \"gpt-5\"\n\n[other]\nx = 1\n");
        // The tool wrote its file anew: nothing is where it was.
        for anew in [
            "# written anew\nmodel = \"gpt-5\"\n[other]\nx = 1\ny = 2\n",
            "model=\"gpt-5\"\n[other]\nx=1",
            "",
        ] {
            let new = put_back(anew, &PATH, &cuts).unwrap();
            assert!(new.starts_with(anew), "{anew}");
            assert!(
                new.ends_with(
                    "[mcp_servers.handoff]\ncommand = \"/opt/other\"\n\n[mcp_servers.handoff.env]\nTOKEN = \"x\"\n"
                ),
                "{new}"
            );
            assert_eq!(get(&new, &PATH).unwrap(), Some(own.clone()), "{anew}");
            assert_eq!(
                remove(&new, &PATH).unwrap().as_deref().map(str::trim_end),
                Some(anew.trim_end())
            );
        }
    }

    /// Keys of a table are the keys of whatever table stands above them.
    /// Where that is no longer the table they were cut from, they are not
    /// put back: the file would read otherwise.
    #[test]
    fn lines_that_cannot_be_put_back_soundly_are_refused() {
        let text =
            "[mcp_servers]\ngithub.command = \"npx\"\nhandoff.command = \"/x\"\n\n[other]\nx = 1\n";
        let (without, cuts) = cut(text, &PATH).unwrap().unwrap();
        assert_eq!(put_back(&without, &PATH, &cuts).as_deref(), Ok(text));
        for changed in [
            // The table of all servers is gone, or written another way.
            "[other]\nx = 1\n",
            "[mcp_servers.github]\ncommand = \"npx\"\n\n[other]\nx = 1\n",
            // The place is found, and the table above it is another one.
            "[servers]\ngithub.command = \"npx\"\n\n[other]\nx = 1\n",
        ] {
            assert_eq!(
                put_back(changed, &PATH, &cuts),
                Err(TomlError::Layout),
                "{changed}"
            );
        }
        // An entry is at the path already, or nothing was cut.
        assert_eq!(put_back(text, &PATH, &cuts), Err(TomlError::Layout));
        assert_eq!(put_back(&without, &PATH, &[]), Err(TomlError::Layout));
        assert!(matches!(
            put_back("not toml [", &PATH, &cuts),
            Err(TomlError::Syntax(_))
        ));
        // Lines that are not the entry's are not put in as if they were.
        let other = [Cut {
            bytes: "[mcp_servers.other]\ncommand = \"/y\"\n".to_owned(),
            ..cuts[0].clone()
        }];
        assert_eq!(
            put_back(&without, &PATH, &other),
            Err(TomlError::Layout),
            "nothing is at the path afterwards"
        );
        let more = [Cut {
            bytes: "handoff.command = \"/x\"\ndocs.command = \"/d\"\n".to_owned(),
            ..cuts[0].clone()
        }];
        assert_eq!(
            put_back(&without, &PATH, &more),
            Err(TomlError::Layout),
            "something else would change with it"
        );
    }

    #[test]
    fn a_text_of_white_space_holds_nothing() {
        assert!(is_empty_document(""));
        assert!(is_empty_document("\r\n\n  "));
        assert!(!is_empty_document("# a comment\n"));
        assert!(!is_empty_document("[mcp_servers]\n"));
    }

    #[test]
    fn a_name_is_taken_whole_also_with_a_dot_in_it() {
        let text = "[mcp_servers.\"hand.off\"]\ncommand = \"a\"\n[mcp_servers.hand.off]\ncommand = \
                    \"b\"\n";
        assert_eq!(
            get(text, &["mcp_servers", "hand.off"]).unwrap(),
            Some(Json::Object(vec![(
                "command".to_owned(),
                Json::string("a")
            )]))
        );
        assert_eq!(
            get(text, &["mcp_servers", "hand", "off"]).unwrap(),
            Some(Json::Object(vec![(
                "command".to_owned(),
                Json::string("b")
            )]))
        );
    }

    #[test]
    fn every_kind_of_value_becomes_a_value_that_can_be_compared() {
        let text = "[mcp_servers.handoff]\ncommand = \"x\"\nenabled = true\nstartup_timeout_sec = \
                    30\nratio = 1.5\nsince = 2026-11-26T10:00:00Z\ntool_timeouts = { slow = 120 \
                    }\n[[mcp_servers.handoff.rules]]\nname = \"a\"\n";
        assert_eq!(
            entry(text),
            Json::Object(vec![
                ("command".to_owned(), Json::string("x")),
                ("enabled".to_owned(), Json::Bool(true)),
                ("startup_timeout_sec".to_owned(), Json::Number("30".into())),
                ("ratio".to_owned(), Json::Number("1.5".into())),
                ("since".to_owned(), Json::string("2026-11-26T10:00:00Z")),
                (
                    "tool_timeouts".to_owned(),
                    Json::Object(vec![("slow".to_owned(), Json::Number("120".into()))])
                ),
                (
                    "rules".to_owned(),
                    Json::Array(vec![Json::Object(vec![(
                        "name".to_owned(),
                        Json::string("a")
                    )])])
                ),
            ])
        );
    }

    #[test]
    fn the_text_to_paste_is_the_table_as_the_documentation_writes_one() {
        assert_eq!(
            document(&PATH, &launch(), Form::EnvTable),
            "[mcp_servers.handoff]\ncommand = \"/Users/me/.handoff/bin/handoff\"\nargs = \
             [\"mcp\"]\n"
        );
        assert_eq!(
            document(&PATH, &launch_elsewhere(), Form::EnvTable),
            "[mcp_servers.handoff]\ncommand = \"/Users/me/.handoff/bin/handoff\"\nargs = \
             [\"mcp\"]\n\n[mcp_servers.handoff.env]\nHANDOFF_HOME = \"/srv/handoff\"\n"
        );
        let npx = Launch {
            command: "npx".to_owned(),
            args: vec![
                "-y".to_owned(),
                "@handoffmd/cli".to_owned(),
                "mcp".to_owned(),
            ],
            env: Vec::new(),
        };
        assert_eq!(
            document(&PATH, &npx, Form::EnvTable),
            "[mcp_servers.handoff]\ncommand = \"npx\"\nargs = [\"-y\", \"@handoffmd/cli\", \
             \"mcp\"]\n"
        );
    }

    #[test]
    fn the_text_to_paste_reads_back_as_the_entry_whatever_the_paths_hold() {
        for (command, folder) in [
            ("/Users/me/.handoff/bin/handoff", "/srv/handoff"),
            (
                "C:\\Users\\John Smith\\.handoff\\bin\\handoff.exe",
                "D:\\handoff \"data\"",
            ),
            ("/home/zoë/it's here/handoff", "/tmp/a=b/c\td"),
            ("/weird/\u{1b}[2J\nname", "/über/手渡し"),
        ] {
            let launch = Launch {
                command: command.to_owned(),
                args: vec!["mcp".to_owned()],
                env: vec![("HANDOFF_HOME".to_owned(), folder.to_owned())],
            };
            let text = document(&PATH, &launch, Form::EnvTable);
            let found = entry(&text);
            assert_eq!(found.get("command").and_then(Json::as_str), Some(command));
            assert_eq!(
                found
                    .get("env")
                    .and_then(|env| env.get("HANDOFF_HOME"))
                    .and_then(Json::as_str),
                Some(folder)
            );
            assert_eq!(difference(&found, &launch), None, "{text}");
            // Pasted at the end of a file that holds other things, it is
            // still the entry, and the rest is what it was.
            let pasted =
                format!("model = \"gpt-5\"\n\n[mcp_servers.github]\ncommand = \"npx\"\n\n{text}");
            assert_eq!(difference(&entry(&pasted), &launch), None, "{pasted}");
            assert!(get(&pasted, &["mcp_servers", "github"]).unwrap().is_some());
        }
    }

    // ----- Tables of an array of tables -----

    /// Kimi Code's `config.toml` with settings, a hook of the person's and
    /// comments, as section 10, item 9, finds it.
    const KIMI: &str = "default_model = \"kimi-code/k3\" # mine\n\n[[permission.rules]]\ndecision \
                        = \"allow\"\npattern = \"Read\"\n\n# My hook.\n[[hooks]]\nevent = \
                        \"PreToolUse\"\nmatcher = \"Bash\"\ncommand = \"node check.mjs\"\ntimeout = \
                        5\n\n[thinking]\nenabled = true # last\n";

    const HOOK: [(&str, &str); 2] = [
        ("event", "UserPromptSubmit"),
        ("command", "/home/me/.handoff/bin/handoff notify --for kimi"),
    ];

    fn hooks_of(text: &str) -> Vec<Json> {
        match get(text, &["hooks"]).unwrap() {
            Some(Json::Array(tables)) => tables,
            None => Vec::new(),
            Some(other) => panic!("not an array: {other:?}"),
        }
    }

    fn hook() -> Json {
        Json::Object(
            HOOK.iter()
                .map(|(key, text)| ((*key).to_owned(), Json::string(*text)))
                .collect(),
        )
    }

    #[test]
    fn a_table_of_an_array_is_written_as_its_header_and_its_lines() {
        assert_eq!(
            table_document("hooks", &HOOK),
            "[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"/home/me/.handoff/bin/handoff \
             notify --for kimi\"\n"
        );
        // A text that a shell reads with quotes is written so that TOML
        // gives it back as it was.
        let quoted = "HANDOFF_HOME='/srv/it'\\''s here' '/srv/it'\\''s here/bin/handoff' notify";
        let text = table_document("hooks", &[("command", quoted)]);
        assert_eq!(
            hooks_of(&text),
            [Json::Object(vec![(
                "command".to_owned(),
                Json::string(quoted)
            )])]
        );
    }

    #[test]
    fn a_table_goes_after_the_last_byte_and_comes_out_byte_for_byte() {
        let (new, inserted) = append_table(KIMI, "hooks", &HOOK).unwrap();
        assert_eq!(new, format!("{KIMI}\n{}", table_document("hooks", &HOOK)));
        assert_eq!(inserted, format!("\n{}", table_document("hooks", &HOOK)));
        let hooks = hooks_of(&new);
        assert_eq!(hooks.len(), 2, "the person's hook and this one");
        assert_eq!(hooks[1], hook());
        assert_eq!(
            get(&new, &["thinking", "enabled"]).unwrap(),
            Some(Json::Bool(true)),
            "the table above stays whole: a header below it ends it"
        );
        assert_eq!(
            undo_append_table(&new, "hooks", &inserted).unwrap(),
            Some(KIMI.to_owned())
        );
        // By its lines, it goes with the blank line above it.
        assert_eq!(
            remove_table(&new, "hooks", 1).unwrap(),
            Some(KIMI.to_owned())
        );
        // The person's hook goes by its lines too, and its comment stays.
        let without_theirs = remove_table(KIMI, "hooks", 0).unwrap().unwrap();
        assert!(
            without_theirs.contains("# My hook.\n\n[thinking]"),
            "{without_theirs}"
        );
        assert_eq!(hooks_of(&without_theirs), Vec::<Json>::new());
        assert_eq!(remove_table(KIMI, "hooks", 1).unwrap(), None);
    }

    #[test]
    fn a_table_is_appended_to_any_text_in_its_line_endings() {
        for (text, lead) in [
            ("", ""),
            ("\n", ""),
            ("a = 1\n", "\n"),
            ("a = 1", "\n\n"),
            ("a = 1\n\n", ""),
            ("a = 1\r\nb = 2\r\n", "\r\n"),
        ] {
            let (new, inserted) = append_table(text, "hooks", &HOOK).unwrap();
            let ending = if text.contains('\r') { "\r\n" } else { "\n" };
            assert_eq!(
                inserted,
                format!(
                    "{lead}{}",
                    table_document("hooks", &HOOK).replace('\n', ending)
                ),
                "{text:?}"
            );
            assert_eq!(hooks_of(&new), [hook()], "{text:?}");
            assert_eq!(
                undo_append_table(&new, "hooks", &inserted)
                    .unwrap()
                    .as_deref(),
                Some(text),
                "{text:?}"
            );
        }
    }

    #[test]
    fn what_is_not_an_array_of_tables_is_not_appended_to() {
        for text in [
            "hooks = []\n",
            "hooks = [{ event = \"Stop\", command = \"x\" }]\n",
            "[hooks]\nevent = \"Stop\"\n",
            "hooks = 1\n",
        ] {
            assert!(append_table(text, "hooks", &HOOK).is_err(), "{text:?}");
        }
        assert_eq!(
            remove_table(
                "hooks = [{ event = \"Stop\", command = \"x\" }]\n",
                "hooks",
                0
            ),
            Err(TomlError::Layout)
        );
        assert!(matches!(
            remove_table("[hooks]\nevent = \"Stop\"\n", "hooks", 0),
            Err(TomlError::NotATable { .. })
        ));
        assert_eq!(remove_table("a = 1\n", "hooks", 0).unwrap(), None);
    }

    #[test]
    fn bytes_that_are_not_there_once_or_do_more_than_take_a_table_out_are_not_undone() {
        let (new, inserted) = append_table(KIMI, "hooks", &HOOK).unwrap();
        // Twice: which of them is not known.
        let twice = format!("{new}{inserted}");
        assert_eq!(undo_append_table(&twice, "hooks", &inserted).unwrap(), None);
        // Changed: the bytes are not there in one piece.
        let changed = new.replace("--for kimi", "--for kimi --quiet");
        assert_eq!(
            undo_append_table(&changed, "hooks", &inserted).unwrap(),
            None
        );
        // A key the person added below it is the table's now: taking the
        // bytes out would move it to the table above.
        let more = format!("{new}timeout = 5\n");
        assert_eq!(undo_append_table(&more, "hooks", &inserted).unwrap(), None);
        let without = remove_table(&more, "hooks", 1).unwrap().unwrap();
        assert_eq!(without, KIMI, "by its lines, the key goes with it");
        assert_eq!(undo_append_table(&new, "hooks", "").unwrap(), None);
    }

    #[test]
    fn a_table_goes_with_the_comments_on_its_lines_and_the_one_above_stays() {
        let text = "# above\n[[hooks]] # on the header\nevent = \"Stop\" # on a key\ncommand = \
                    \"x\"\n# below\n";
        assert_eq!(
            remove_table(text, "hooks", 0).unwrap().as_deref(),
            Some("# above\n# below\n")
        );
        let two = "[[hooks]]\nevent = \"Stop\"\ncommand = \"x\"\n\n[[hooks]]\nevent = \
                   \"Stop\"\ncommand = \"\"\"\ny\n\"\"\"\n";
        assert_eq!(
            remove_table(two, "hooks", 1).unwrap().as_deref(),
            Some("[[hooks]]\nevent = \"Stop\"\ncommand = \"x\"\n"),
            "a value over several lines goes whole"
        );
        assert_eq!(
            remove_table(two, "hooks", 0).unwrap().as_deref(),
            Some("[[hooks]]\nevent = \"Stop\"\ncommand = \"\"\"\ny\n\"\"\"\n")
        );
    }
}
