//! Editing one entry of a YAML file without disturbing anything else
//! (section 9, Agent tool adapters).
//!
//! Hermes Agent keeps its MCP servers, and the switches of its plugins, in
//! `config.yaml`. Its own commands write that whole file again (section 9),
//! so `init` edits it itself, as [`super::toml_file`] does a TOML file: back
//! it up, change only the `handoff` entry, keep comments and every other
//! entry, and write atomically.
//!
//! # No YAML library
//!
//! No library for YAML in Rust writes a document back as it was read: each
//! would lose comments, quotes, indentation or the order of keys. So no text
//! is ever written from a parsed document. This module reads a file line by
//! line, as far as it needs to tell what each line belongs to, and every
//! edit is made on the bytes of the file: lines are put in at one place, or
//! the lines of one entry are taken out.
//!
//! # What it reads
//!
//! The part of YAML that a configuration file is written in, and nothing
//! else. A file is read as a mapping at its top level, each key at the
//! start of a line. A value is one of:
//!
//! - **nothing** after the colon and nothing below, which YAML reads as
//!   null;
//! - **a scalar on the key's line**: plain, in single quotes or in double
//!   quotes, ending on that line;
//! - **a flow collection on the key's line**, `["mcp"]` or `{a: b}`, ending
//!   on that line;
//! - **a mapping or a list below**, in block style: keys or `- ` items, one
//!   to a line, at an indentation deeper than the key's. A list may also
//!   stand at the key's own indentation, as YAML allows;
//! - **lines below that this module does not look into**: a block scalar
//!   (`|` or `>`), a plain scalar that goes on over more lines, and a list
//!   item that holds a mapping or another list. Their lines are all the
//!   lines below that are indented deeper, whatever they look like, so
//!   nothing is ever put in among them.
//!
//! What it does not read, it refuses with [`YamlError::Unsupported`], and the
//! file stays as it is: a byte order mark, a directive, more than one
//! document, a tab in an indentation, a quoted scalar or a flow collection
//! that goes on to another line, a complex key (`? `), a key written twice in
//! one mapping, a merge key (`<<`), a block scalar that keeps its trailing
//! lines (`|+`), and a top level that is indented or is not a mapping. An
//! anchor, an alias or a tag is read as lines not to look into, and is
//! refused where an entry is to be added or replaced: what an alias names
//! elsewhere would change with it.
//!
//! Hermes reads a key written twice as an error, so the module never writes
//! a key that is there already: it finds it first, also when it is written
//! in quotes.
//!
//! # The edits
//!
//! - **Adding an entry** ([`add`]) puts its lines after the last line of
//!   the mapping it belongs to, at the indentation of the keys already
//!   there. A mapping on the way that is missing is added with it, at the
//!   end of the mapping above, and a key with nothing after it gets the
//!   lines below it. A new key of the top level goes after the last byte of
//!   the file. The step of indentation is the file's own: that of its first
//!   mapping or list below a key, and two spaces in a file that has none.
//! - **Adding an item** to a list ([`add_item`]) puts a `- ` line after the
//!   last item, at the items' indentation, or makes the list.
//! - **Replacing an entry** of the person's own ([`replace`]) puts the new
//!   lines where the entry's lines stood, at its indentation. The lines that
//!   were there are kept, to be put back.
//! - **Taking out what was added** looks for exactly the bytes that were
//!   put in and takes them out, or puts back what they took the place of
//!   ([`undo`]). That gives the file as it was, byte for byte, also when the
//!   person has changed other parts of it since.
//! - **Taking out an entry** whose bytes are not there in one piece cuts its
//!   lines: from its key's line to its last line ([`remove`]). Mappings on
//!   the way that `init` created and that hold nothing else then go too.
//!
//! Every edit is checked before it is used: the new text is read again, and
//! it must hold what the old text held, with only the one entry or item
//! added, replaced or taken out. Everything else is compared as it is
//! written, so an edit that moved a line into another entry's block scalar
//! is caught. An edit that cannot be shown sound this way is refused with
//! [`YamlError::Layout`], and the file stays as it is.
//!
//! # The record
//!
//! [`YamlEntry`] keeps in the record, under the adapter's name, texts named
//! after the entry's path: `mcp_servers.handoff#file`, the file;
//! `#inserted`, the bytes that were put in; `#replaced`, the bytes of an
//! entry of the person's own that they took the place of; and `#created`,
//! the path of the outermost mapping `init` created on the way, as one line
//! of JSON. [`YamlItem`] keeps `#file`, `#inserted` and `#created` for the
//! item it added to a list. An entry the record names for the file is
//! `init`'s, while it still holds what `init` wrote ([`still_inits`]).
//! Anything else under the name is the person's.

#![warn(missing_docs)]

use std::path::PathBuf;

use super::env::{ATTEMPTS, KEEPS_CHANGING};
use super::json_file::{Lookup, holds};
use super::{AdapterError, Change, Env, Json, Manual, Note, still_inits};

/// What is said of a file that is not UTF-8.
const NOT_TEXT: &str = "it is not UTF-8 text";

/// The step of indentation in a file that has no mapping or list below a
/// key: Hermes's own writer uses two spaces.
const DEFAULT_STEP: usize = 2;

/// Why a text could not be read or edited.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum YamlError {
    /// The text holds YAML that this module does not read. The text says
    /// what and on which line, and holds nothing of the file itself.
    #[error("it is written in a way this program does not edit: {0}")]
    Unsupported(String),
    /// Something on the way to the entry is not a mapping written one key
    /// to a line, so nothing can be added to it.
    #[error("{what} is not a mapping written one key to a line")]
    NotAMapping {
        /// The path of what should be a mapping, its keys joined with dots.
        what: String,
    },
    /// The list an item is to go in is not a list written one item to a
    /// line.
    #[error("{what} is not a list written one item to a line")]
    NotAList {
        /// The path of the list, its keys joined with dots.
        what: String,
    },
    /// The edit could not be shown to change the one entry and nothing
    /// else. Nothing is changed.
    #[error("it could not be edited without touching other bytes")]
    Layout,
}

/// The error for something this module does not read, on line `index`
/// (counted from 0).
fn unsupported(what: &str, index: usize) -> YamlError {
    YamlError::Unsupported(format!("{what} on line {}", index + 1))
}

// ----- Lines -----

/// What a line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Nothing but spaces and tabs.
    Blank,
    /// A comment, or the one `---` a document may start with.
    Comment,
    /// Something else, which starts after this many spaces.
    Content(usize),
}

/// One line of a text.
#[derive(Clone, Copy, Debug)]
struct Line {
    /// Where it starts.
    start: usize,
    /// Where its text ends, before its line ending.
    text_end: usize,
    /// Where it ends, after its line ending: where the next line starts.
    end: usize,
    /// What it is.
    kind: Kind,
}

/// True when `body` is the marker `marker` (`---` or `...`): those three
/// characters, alone or followed by white space.
fn is_marker(body: &str, marker: &str) -> bool {
    body.strip_prefix(marker)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
}

/// The lines of a text. A line that cannot be read is refused here: see the
/// module's documentation.
fn lines_of(text: &str) -> Result<Vec<Line>, YamlError> {
    if text.starts_with('\u{feff}') {
        return Err(YamlError::Unsupported(
            "a byte order mark at the start".to_owned(),
        ));
    }
    let mut lines = Vec::new();
    let mut start = 0;
    let mut content_seen = false;
    while start < text.len() {
        let index = lines.len();
        let end = text[start..]
            .find('\n')
            .map_or(text.len(), |at| start + at + 1);
        let mut text_end = if text[..end].ends_with('\n') {
            end - 1
        } else {
            end
        };
        if text[start..text_end].ends_with('\r') {
            text_end -= 1;
        }
        let body = &text[start..text_end];
        let trimmed = body.trim_start_matches([' ', '\t']);
        let kind = if trimmed.is_empty() {
            Kind::Blank
        } else if trimmed.starts_with('#') {
            Kind::Comment
        } else {
            let indent = body.len() - body.trim_start_matches(' ').len();
            if body[indent..].starts_with('\t') {
                return Err(unsupported("a tab in the indentation", index));
            }
            if indent == 0 && body.starts_with('%') {
                return Err(unsupported("a directive", index));
            }
            if indent == 0 && is_marker(body, "...") {
                return Err(unsupported("the end of a document", index));
            }
            if indent == 0 && is_marker(body, "---") {
                if content_seen {
                    return Err(unsupported("a second document", index));
                }
                let rest = body[3..].trim_start_matches([' ', '\t']);
                if !rest.is_empty() && !rest.starts_with('#') {
                    return Err(unsupported(
                        "a value on the line that starts the document",
                        index,
                    ));
                }
                Kind::Comment
            } else {
                content_seen = true;
                Kind::Content(indent)
            }
        };
        lines.push(Line {
            start,
            text_end,
            end,
            kind,
        });
        start = end;
    }
    Ok(lines)
}

/// The line ending of a text: a carriage return and a line feed when its
/// first line ends so, and a line feed otherwise.
fn line_ending(text: &str) -> &'static str {
    match text.find('\n') {
        Some(end) if text[..end].ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

// ----- Scalars and keys on one line -----

/// What follows a key's colon, or a list item's dash, on its line.
#[derive(Clone, Debug, PartialEq, Eq)]
enum After {
    /// Nothing, or a comment.
    Nothing,
    /// A scalar or a flow collection that ends on the line.
    Inline(Inline),
    /// A block scalar's header: its lines are below.
    BlockScalar,
    /// An anchor, an alias or a tag.
    Special,
}

/// A value written on one line.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Inline {
    /// A plain scalar, as it is written.
    Plain(String),
    /// A scalar in single quotes: what is between them, as it is written.
    Single(String),
    /// A scalar in double quotes: what is between them, as it is written.
    Double(String),
    /// A flow collection, with its brackets, as it is written.
    Flow(String),
}

impl Inline {
    /// The value as it is written, quotes and brackets included.
    fn written(&self) -> String {
        match self {
            Self::Plain(text) | Self::Flow(text) => text.clone(),
            Self::Single(text) => format!("'{text}'"),
            Self::Double(text) => format!("\"{text}\""),
        }
    }

    /// The value as YAML 1.1 reads it, which is how Hermes reads its file. A
    /// flow collection that holds another one, or anything this module
    /// cannot decode, is given as it is written.
    fn decoded(&self) -> Json {
        match self {
            Self::Plain(text) => plain_value(text),
            Self::Single(text) => Json::String(text.replace("''", "'")),
            Self::Double(text) => {
                decode_double(text).map_or_else(|| Json::String(self.written()), Json::String)
            }
            Self::Flow(text) => decode_flow(text).unwrap_or_else(|| Json::String(text.clone())),
        }
    }
}

/// The index just after the closing quote of a scalar in double quotes that
/// starts at the beginning of `text`. `None` when it does not end there.
fn double_end(text: &str) -> Option<usize> {
    let mut escaped = false;
    for (at, ch) in text.char_indices().skip(1) {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(at + 1);
        }
    }
    None
}

/// The index just after the closing quote of a scalar in single quotes
/// that starts at the beginning of `text`, where `''` is a quote inside it.
fn single_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = 1;
    while at < bytes.len() {
        if bytes[at] == b'\'' {
            if bytes.get(at + 1) == Some(&b'\'') {
                at += 2;
                continue;
            }
            return Some(at + 1);
        }
        at += 1;
    }
    None
}

/// The index just after the closing bracket of a flow collection that
/// starts at the beginning of `text`. An error when it does not end on the
/// line: a comment inside it, or the end of the line, says it goes on.
fn flow_end(text: &str) -> Result<usize, &'static str> {
    let mut depth = 0usize;
    let mut at = 0;
    let mut space_before = false;
    while at < text.len() {
        let rest = &text[at..];
        let ch = rest.chars().next().unwrap_or(' ');
        match ch {
            '[' | '{' => depth += 1,
            ']' | '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Ok(at + 1);
                }
            }
            '"' => {
                let end = double_end(rest).ok_or("a quoted scalar that goes on to another line")?;
                at += end;
                space_before = false;
                continue;
            }
            '\'' => {
                let end = single_end(rest).ok_or("a quoted scalar that goes on to another line")?;
                at += end;
                space_before = false;
                continue;
            }
            '#' if space_before => return Err("a flow collection that goes on to another line"),
            _ => {}
        }
        space_before = ch == ' ' || ch == '\t';
        at += ch.len_utf8();
    }
    Err("a flow collection that goes on to another line")
}

/// True when what is left of a line after a value is nothing but white
/// space and a comment.
fn only_comment(rest: &str) -> bool {
    let trimmed = rest.trim_start_matches([' ', '\t']);
    trimmed.is_empty() || (trimmed.starts_with('#') && trimmed.len() < rest.len())
}

/// What follows a colon or a dash on a line: `rest` is the text after it.
fn after_of(rest: &str) -> Result<After, &'static str> {
    let value = rest.trim_start_matches([' ', '\t']);
    let Some(first) = value.chars().next() else {
        return Ok(After::Nothing);
    };
    // A comment needs white space before it, or the start of the line.
    if first == '#' && (value.len() < rest.len() || rest.is_empty()) {
        return Ok(After::Nothing);
    }
    match first {
        '|' | '>' => {
            let header = value[1..].split([' ', '\t']).next().unwrap_or("");
            if !header
                .chars()
                .all(|ch| ch == '+' || ch == '-' || ch.is_ascii_digit())
            {
                return Err("a block scalar with a header this program does not read");
            }
            if header.contains('+') {
                return Err("a block scalar that keeps its trailing lines");
            }
            if !only_comment(&value[1 + header.len()..]) {
                return Err("something after the header of a block scalar");
            }
            Ok(After::BlockScalar)
        }
        '&' | '*' | '!' => Ok(After::Special),
        '"' => {
            let end = double_end(value).ok_or("a quoted scalar that goes on to another line")?;
            if !only_comment(&value[end..]) {
                return Err("something after a quoted scalar");
            }
            Ok(After::Inline(Inline::Double(value[1..end - 1].to_owned())))
        }
        '\'' => {
            let end = single_end(value).ok_or("a quoted scalar that goes on to another line")?;
            if !only_comment(&value[end..]) {
                return Err("something after a quoted scalar");
            }
            Ok(After::Inline(Inline::Single(value[1..end - 1].to_owned())))
        }
        '[' | '{' => {
            let end = flow_end(value)?;
            if !only_comment(&value[end..]) {
                return Err("something after a flow collection");
            }
            Ok(After::Inline(Inline::Flow(value[..end].to_owned())))
        }
        ']' | '}' | ',' | '%' | '@' | '`' => Err("a value that starts with a reserved character"),
        _ => {
            // A plain scalar ends where a comment starts: a `#` after white
            // space.
            let mut end = value.len();
            let mut space_before = false;
            for (at, ch) in value.char_indices() {
                if ch == '#' && space_before {
                    end = at;
                    break;
                }
                space_before = ch == ' ' || ch == '\t';
            }
            Ok(After::Inline(Inline::Plain(
                value[..end].trim_end_matches([' ', '\t']).to_owned(),
            )))
        }
    }
}

/// What a line's text, from its indentation on, starts with.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Head<'t> {
    /// A key, and the text after its colon.
    Key(String, &'t str),
    /// A list item: the text after its dash.
    Item(&'t str),
    /// Neither.
    Other,
}

/// What a line's text starts with. `body` starts after the indentation.
fn head_of(body: &str) -> Result<Head<'_>, &'static str> {
    let Some(first) = body.chars().next() else {
        return Ok(Head::Other);
    };
    let blank_after = |at: usize| body[at..].is_empty() || body[at..].starts_with([' ', '\t']);
    match first {
        '-' if blank_after(1) => Ok(Head::Item(&body[1..])),
        '?' if blank_after(1) => Err("a complex key"),
        '"' => {
            let end = double_end(body).ok_or("a quoted scalar that goes on to another line")?;
            let key = &body[1..end - 1];
            if key.contains('\\') {
                return Err("a key in double quotes with an escape");
            }
            Ok(colon_after(body, end).map_or(Head::Other, |rest| Head::Key(key.to_owned(), rest)))
        }
        '\'' => {
            let end = single_end(body).ok_or("a quoted scalar that goes on to another line")?;
            let key = body[1..end - 1].replace("''", "'");
            Ok(colon_after(body, end).map_or(Head::Other, |rest| Head::Key(key, rest)))
        }
        '[' | '{' | ']' | '}' | ',' | '#' | '&' | '*' | '!' | '|' | '>' | '%' | '@' | '`' => {
            Ok(Head::Other)
        }
        _ => {
            let mut space_before = false;
            for (at, ch) in body.char_indices() {
                if ch == '#' && space_before {
                    return Ok(Head::Other);
                }
                if ch == ':' && blank_after(at + 1) {
                    let key = body[..at].trim_end_matches([' ', '\t']);
                    if key.is_empty() {
                        return Ok(Head::Other);
                    }
                    return Ok(Head::Key(key.to_owned(), &body[at + 1..]));
                }
                space_before = ch == ' ' || ch == '\t';
            }
            Ok(Head::Other)
        }
    }
}

/// The text after the colon that follows a quoted key ending at `end`, when
/// one follows: white space, a colon, and white space or the end.
fn colon_after(body: &str, end: usize) -> Option<&str> {
    let after = body[end..].trim_start_matches([' ', '\t']);
    let rest = after.strip_prefix(':')?;
    (rest.is_empty() || rest.starts_with([' ', '\t'])).then_some(rest)
}

/// A plain scalar as YAML 1.1 reads it: null, a boolean, a whole number, or
/// a string.
fn plain_value(text: &str) -> Json {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => Json::Null,
        "y" | "Y" | "yes" | "Yes" | "YES" | "true" | "True" | "TRUE" | "on" | "On" | "ON" => {
            Json::Bool(true)
        }
        "n" | "N" | "no" | "No" | "NO" | "false" | "False" | "FALSE" | "off" | "Off" | "OFF" => {
            Json::Bool(false)
        }
        _ => {
            let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
            if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
                Json::Number(text.to_owned())
            } else {
                Json::String(text.to_owned())
            }
        }
    }
}

/// What is between the quotes of a scalar in double quotes, with its
/// escapes read. `None` for an escape YAML does not have.
fn decode_double(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let escape = chars.next()?;
        let hex = |chars: &mut std::str::Chars<'_>, count: usize| -> Option<char> {
            let digits: String = chars.by_ref().take(count).collect();
            if digits.len() != count {
                return None;
            }
            char::from_u32(u32::from_str_radix(&digits, 16).ok()?)
        };
        out.push(match escape {
            '0' => '\0',
            'a' => '\u{7}',
            'b' => '\u{8}',
            't' | '\t' => '\t',
            'n' => '\n',
            'v' => '\u{b}',
            'f' => '\u{c}',
            'r' => '\r',
            'e' => '\u{1b}',
            ' ' => ' ',
            '"' => '"',
            '/' => '/',
            '\\' => '\\',
            'N' => '\u{85}',
            '_' => '\u{a0}',
            'L' => '\u{2028}',
            'P' => '\u{2029}',
            'x' => hex(&mut chars, 2)?,
            'u' => hex(&mut chars, 4)?,
            'U' => hex(&mut chars, 8)?,
            _ => return None,
        });
    }
    Some(out)
}

/// A flow collection on one line, as YAML 1.1 reads it: a list or a
/// mapping of scalars and of other flow collections. `None` for one this
/// module cannot read: an anchor, an alias, a tag or a complex key in it.
fn decode_flow(text: &str) -> Option<Json> {
    let mut flow = Flow { text, at: 0 };
    let value = flow.value()?;
    flow.blank();
    (flow.at == text.len()).then_some(value)
}

/// A reader of one flow collection.
struct Flow<'t> {
    text: &'t str,
    at: usize,
}

impl<'t> Flow<'t> {
    /// What is left to read.
    fn rest(&self) -> &'t str {
        let text: &'t str = self.text;
        &text[self.at..]
    }

    /// Skips white space.
    fn blank(&mut self) {
        let rest = self.rest();
        self.at += rest.len() - rest.trim_start_matches([' ', '\t']).len();
    }

    /// Takes `ch` when it comes next.
    fn take(&mut self, ch: char) -> bool {
        self.blank();
        if self.rest().starts_with(ch) {
            self.at += ch.len_utf8();
            true
        } else {
            false
        }
    }

    /// One value: a collection, a quoted scalar or a plain one.
    fn value(&mut self) -> Option<Json> {
        self.blank();
        let rest = self.rest();
        match rest.chars().next()? {
            '[' => self.list(),
            '{' => self.mapping(),
            '"' => {
                let end = double_end(rest)?;
                let decoded = decode_double(&rest[1..end - 1])?;
                self.at += end;
                Some(Json::String(decoded))
            }
            '\'' => {
                let end = single_end(rest)?;
                let decoded = rest[1..end - 1].replace("''", "'");
                self.at += end;
                Some(Json::String(decoded))
            }
            '&' | '*' | '!' | '?' | '|' | '>' | '%' | '@' | '`' => None,
            _ => {
                let end = self.plain_end();
                let plain = rest[..end].trim_end_matches([' ', '\t']);
                self.at += end;
                Some(plain_value(plain))
            }
        }
    }

    /// Where a plain scalar in a flow collection ends: at a comma, a
    /// bracket, or a colon that a blank follows.
    fn plain_end(&self) -> usize {
        let rest = self.rest();
        let mut chars = rest.char_indices().peekable();
        while let Some((at, ch)) = chars.next() {
            match ch {
                ',' | '[' | ']' | '{' | '}' => return at,
                ':' if chars
                    .peek()
                    .is_none_or(|(_, next)| matches!(next, ' ' | '\t' | ',' | ']' | '}')) =>
                {
                    return at;
                }
                _ => {}
            }
        }
        rest.len()
    }

    /// A list: `[` values `]`.
    fn list(&mut self) -> Option<Json> {
        self.at += 1;
        let mut items = Vec::new();
        loop {
            if self.take(']') {
                return Some(Json::Array(items));
            }
            items.push(self.value()?);
            if !self.take(',') {
                return self.take(']').then_some(Json::Array(items));
            }
        }
    }

    /// A mapping: `{` keys, colons and values `}`.
    fn mapping(&mut self) -> Option<Json> {
        self.at += 1;
        let mut members: Vec<(String, Json)> = Vec::new();
        loop {
            if self.take('}') {
                return Some(Json::Object(members));
            }
            // A key that is not a string, such as `yes`, is not read here.
            let Json::String(key) = self.value()? else {
                return None;
            };
            if members.iter().any(|(name, _)| *name == key) {
                return None;
            }
            let value = if self.take(':') {
                self.value()?
            } else {
                Json::Null
            };
            members.push((key, value));
            if !self.take(',') {
                return self.take('}').then_some(Json::Object(members));
            }
        }
    }
}

// ----- The outline of a document -----

/// A key of a mapping with its value, or an item of a list.
#[derive(Clone, Debug)]
struct Node {
    /// The key, for an entry of a mapping. `None` for an item of a list.
    key: Option<String>,
    /// The column of the key or of the dash.
    indent: usize,
    /// The index of its first line: the key's or the dash's.
    first: usize,
    /// The index of its last line that is not blank.
    last: usize,
    /// Its value.
    value: Value,
}

/// The value of a [`Node`].
#[derive(Clone, Debug)]
enum Value {
    /// Nothing after the colon, and nothing below.
    Null,
    /// A value on the node's own line.
    Inline(Inline),
    /// Lines below that this module does not look into. See the module's
    /// documentation.
    Opaque,
    /// An anchor, an alias or a tag, and what goes with it.
    Special,
    /// A mapping below.
    Map(Block),
    /// A list below.
    Seq(Block),
}

/// The keys of a mapping, or the items of a list, at one indentation.
#[derive(Clone, Debug)]
struct Block {
    /// The column of its keys or dashes.
    indent: usize,
    /// Its keys or items, in order.
    nodes: Vec<Node>,
}

impl Block {
    /// The entry of this mapping under `key`.
    fn get(&self, key: &str) -> Option<&Node> {
        self.nodes
            .iter()
            .find(|node| node.key.as_deref() == Some(key))
    }
}

/// A text, read into lines and an outline.
struct Outline<'t> {
    text: &'t str,
    lines: Vec<Line>,
    /// The mapping at the top level.
    root: Block,
}

impl<'t> Outline<'t> {
    /// Reads a text. See the module's documentation for what is refused.
    fn read(text: &'t str) -> Result<Self, YamlError> {
        let mut outline = Self {
            text,
            lines: lines_of(text)?,
            root: Block {
                indent: 0,
                nodes: Vec::new(),
            },
        };
        if let Some(first) = outline.next_content(0) {
            if outline.indent(first) != 0 {
                return Err(unsupported("a top level that is indented", first));
            }
            let (root, next) = outline.block(first, 0, false)?;
            if let Some(next) = next {
                return Err(unsupported("a line this program does not read", next));
            }
            outline.root = root;
        }
        Ok(outline)
    }

    /// The text of a line, without its indentation's end or line ending.
    fn body(&self, index: usize) -> &'t str {
        let line = self.lines[index];
        &self.text[line.start..line.text_end]
    }

    /// The indentation of a content line.
    fn indent(&self, index: usize) -> usize {
        match self.lines[index].kind {
            Kind::Content(indent) => indent,
            _ => 0,
        }
    }

    /// The first content line at or after `from`.
    fn next_content(&self, from: usize) -> Option<usize> {
        (from..self.lines.len()).find(|&index| matches!(self.lines[index].kind, Kind::Content(_)))
    }

    /// The keys of a mapping, or the items of a list, that start at content
    /// line `from` at `indent`. It ends at the first content line that is
    /// indented less, and for a list also at a line at `indent` that is not
    /// an item. Returns the block and the content line after it.
    fn block(
        &self,
        from: usize,
        indent: usize,
        list: bool,
    ) -> Result<(Block, Option<usize>), YamlError> {
        let mut nodes: Vec<Node> = Vec::new();
        let mut at = Some(from);
        while let Some(index) = at {
            let here = self.indent(index);
            if here < indent {
                break;
            }
            if here > indent {
                return Err(unsupported(
                    "a line indented deeper than the lines above it",
                    index,
                ));
            }
            let head =
                head_of(&self.body(index)[here..]).map_err(|what| unsupported(what, index))?;
            let (node, next) = match (head, list) {
                (Head::Item(rest), true) => self.item(index, here, rest)?,
                (_, true) => break,
                (Head::Key(key, rest), false) => {
                    if key == "<<" {
                        return Err(unsupported("a merge key", index));
                    }
                    if nodes
                        .iter()
                        .any(|node| node.key.as_deref() == Some(key.as_str()))
                    {
                        return Err(unsupported("a key written twice in one mapping", index));
                    }
                    self.entry(index, here, key, rest)?
                }
                (Head::Item(_), false) => {
                    return Err(unsupported("a list item where a key belongs", index));
                }
                (Head::Other, false) => {
                    return Err(unsupported(
                        "a line that is neither a key nor a list item",
                        index,
                    ));
                }
            };
            nodes.push(node);
            at = next;
        }
        Ok((Block { indent, nodes }, at))
    }

    /// The entry of a mapping whose key is on line `index` at `indent`.
    fn entry(
        &self,
        index: usize,
        indent: usize,
        key: String,
        rest: &str,
    ) -> Result<(Node, Option<usize>), YamlError> {
        let (value, last, next) = self.value_after(index, indent, rest, true)?;
        Ok((
            Node {
                key: Some(key),
                indent,
                first: index,
                last,
                value,
            },
            next,
        ))
    }

    /// An item of a list whose dash is on line `index` at `indent`.
    fn item(
        &self,
        index: usize,
        indent: usize,
        rest: &str,
    ) -> Result<(Node, Option<usize>), YamlError> {
        let content = rest.trim_start_matches([' ', '\t']);
        let nested = match head_of(content).map_err(|what| unsupported(what, index))? {
            // A mapping or a list in the item: not looked into.
            Head::Key(..) | Head::Item(_) => true,
            Head::Other => false,
        };
        let (value, last, next) = if nested {
            let (last, next) = self.span_below(index, indent);
            (Value::Opaque, last, next)
        } else {
            self.value_after(index, indent, rest, false)?
        };
        Ok((
            Node {
                key: None,
                indent,
                first: index,
                last,
                value,
            },
            next,
        ))
    }

    /// The value after a key's colon or an item's dash on line `index`,
    /// whose key or dash is at `indent`: from `rest` on that line and the
    /// lines below. Returns the value, the node's last line and the content
    /// line after it. `compact` says a list may stand at `indent` itself,
    /// which YAML allows for the value of a key.
    fn value_after(
        &self,
        index: usize,
        indent: usize,
        rest: &str,
        compact: bool,
    ) -> Result<(Value, usize, Option<usize>), YamlError> {
        let below = self.next_content(index + 1);
        let deeper = below.filter(|&next| self.indent(next) > indent);
        match after_of(rest).map_err(|what| unsupported(what, index))? {
            After::Nothing => {
                if let Some(next) = deeper {
                    let here = self.indent(next);
                    let list = matches!(head_of(&self.body(next)[here..]), Ok(Head::Item(_)));
                    let (block, after) = self.block(next, here, list)?;
                    let last = block.nodes.last().map_or(index, |node| node.last);
                    let value = if list {
                        Value::Seq(block)
                    } else {
                        Value::Map(block)
                    };
                    return Ok((value, last, after));
                }
                if compact
                    && let Some(next) = below
                    && self.indent(next) == indent
                    && matches!(head_of(&self.body(next)[indent..]), Ok(Head::Item(_)))
                {
                    let (block, after) = self.block(next, indent, true)?;
                    let last = block.nodes.last().map_or(index, |node| node.last);
                    return Ok((Value::Seq(block), last, after));
                }
                Ok((Value::Null, index, below))
            }
            After::Special => {
                let (last, next) = self.span_below(index, indent);
                Ok((Value::Special, last, next))
            }
            After::BlockScalar => {
                let (last, next) = self.span_below(index, indent);
                Ok((Value::Opaque, last, next))
            }
            After::Inline(Inline::Plain(text)) => {
                if deeper.is_some() {
                    // A plain scalar that goes on over more lines.
                    let (last, next) = self.span_below(index, indent);
                    return Ok((Value::Opaque, last, next));
                }
                Ok((Value::Inline(Inline::Plain(text)), index, below))
            }
            After::Inline(inline) => {
                if let Some(next) = deeper {
                    return Err(unsupported(
                        "a line below a value that ended on its own line",
                        next,
                    ));
                }
                Ok((Value::Inline(inline), index, below))
            }
        }
    }

    /// The lines below line `index` that belong to a node at `indent` whose
    /// value this module does not look into: every line that is not blank
    /// and is indented deeper, a comment's too, since in a block scalar it
    /// is text. Returns the last of them, or `index`, and the content line
    /// after them.
    fn span_below(&self, index: usize, indent: usize) -> (usize, Option<usize>) {
        let mut last = index;
        for (at, line) in self.lines.iter().enumerate().skip(index + 1) {
            if line.kind == Kind::Blank {
                continue;
            }
            let body = &self.text[line.start..line.text_end];
            let spaces = body.len() - body.trim_start_matches(' ').len();
            if spaces <= indent {
                break;
            }
            last = at;
        }
        (last, self.next_content(last + 1))
    }

    /// The node at `path`. `None` when a key on the way is missing, or has
    /// nothing below it. An error when something on the way is not a
    /// mapping.
    fn find(&self, path: &[&str]) -> Result<Option<&Node>, YamlError> {
        let mut block = &self.root;
        for (depth, key) in path.iter().enumerate() {
            let Some(node) = block.get(key) else {
                return Ok(None);
            };
            if depth + 1 == path.len() {
                return Ok(Some(node));
            }
            match &node.value {
                Value::Map(inner) => block = inner,
                Value::Null => return Ok(None),
                _ => {
                    return Err(YamlError::NotAMapping {
                        what: path[..=depth].join("."),
                    });
                }
            }
        }
        Ok(None)
    }

    /// The bytes of a node's lines: from the start of its first line to the
    /// end of the text of its last.
    fn written(&self, node: &Node) -> &'t str {
        &self.text[self.lines[node.first].start..self.lines[node.last].text_end]
    }

    /// The value of a node. Decoded, it is what Hermes reads. Not decoded,
    /// every value is as it is written, so that two texts compare equal
    /// only where nothing in them was changed.
    fn json(&self, node: &Node, decoded: bool) -> Json {
        match &node.value {
            Value::Null => Json::Null,
            Value::Inline(inline) if decoded => inline.decoded(),
            Value::Inline(inline) => Json::String(inline.written()),
            Value::Opaque | Value::Special => Json::String(self.written(node).to_owned()),
            Value::Map(block) => self.json_of_block(block, decoded),
            Value::Seq(block) => Json::Array(
                block
                    .nodes
                    .iter()
                    .map(|node| self.json(node, decoded))
                    .collect(),
            ),
        }
    }

    /// The value of a mapping.
    fn json_of_block(&self, block: &Block, decoded: bool) -> Json {
        Json::Object(
            block
                .nodes
                .iter()
                .map(|node| {
                    (
                        node.key.clone().unwrap_or_default(),
                        self.json(node, decoded),
                    )
                })
                .collect(),
        )
    }

    /// The step of indentation of the file: that of its first mapping or
    /// list below a key of the top level.
    fn step(&self) -> usize {
        self.root
            .nodes
            .iter()
            .find_map(|node| match &node.value {
                Value::Map(block) | Value::Seq(block) if block.indent > node.indent => {
                    Some(block.indent - node.indent)
                }
                _ => None,
            })
            .unwrap_or(DEFAULT_STEP)
    }
}

// ----- What is written -----

/// A value `init` writes into a YAML file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    /// A string, written in double quotes.
    Text(String),
    /// A word written as it is, such as `true`. It must read as itself.
    Word(&'static str),
    /// A list of strings on one line, each in double quotes: `["mcp"]`.
    Texts(Vec<String>),
    /// A mapping, one key to a line below.
    Map(Vec<(String, Shape)>),
}

impl Shape {
    /// What the value reads as.
    pub fn json(&self) -> Json {
        match self {
            Self::Text(text) => Json::string(text),
            Self::Word(word) => plain_value(word),
            Self::Texts(texts) => Json::strings(texts),
            Self::Map(members) => Json::Object(
                members
                    .iter()
                    .map(|(key, value)| (key.clone(), value.json()))
                    .collect(),
            ),
        }
    }
}

/// A string in double quotes, as YAML reads it back: a quote and a
/// backslash escaped, and every character YAML does not print, a tab and a
/// line break among them, as an escape of its code point.
pub fn quoted(text: &str) -> String {
    let printable = |ch: char| {
        matches!(ch, '\u{20}'..='\u{7e}' | '\u{a0}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)
            && ch != '\u{feff}'
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            ch if printable(ch) => out.push(ch),
            ch if u32::from(ch) <= 0xff => out.push_str(&format!("\\x{:02X}", u32::from(ch))),
            ch if u32::from(ch) <= 0xffff => out.push_str(&format!("\\u{:04X}", u32::from(ch))),
            ch => out.push_str(&format!("\\U{:08X}", u32::from(ch))),
        }
    }
    out.push('"');
    out
}

/// Appends the lines of `key` with `value` at `indent` to `out`.
fn render(out: &mut String, key: &str, value: &Shape, indent: usize, step: usize, ending: &str) {
    let pad = " ".repeat(indent);
    match value {
        Shape::Text(text) => out.push_str(&format!("{pad}{key}: {}{ending}", quoted(text))),
        Shape::Word(word) => out.push_str(&format!("{pad}{key}: {word}{ending}")),
        Shape::Texts(texts) => {
            let items: Vec<String> = texts.iter().map(|text| quoted(text)).collect();
            out.push_str(&format!("{pad}{key}: [{}]{ending}", items.join(", ")));
        }
        Shape::Map(members) => {
            out.push_str(&format!("{pad}{key}:{ending}"));
            for (name, member) in members {
                render(out, name, member, indent + step, step, ending);
            }
        }
    }
}

/// What goes at the end of a path: an entry of a mapping, or an item of a
/// list.
#[derive(Clone, Copy, Debug)]
enum Leaf<'v> {
    /// The path's last key, with this value.
    Entry(&'v Shape),
    /// An item of the list at the path, written as this plain word.
    Item(&'v str),
}

/// The lines of the keys of `path` from its first, each below the one
/// before, ending with `leaf`, at `indent`.
fn chain(path: &[&str], leaf: Leaf<'_>, indent: usize, step: usize, ending: &str) -> String {
    let mut out = String::new();
    let mut at = indent;
    let (last, parents) = path.split_last().expect("a path has a key");
    for key in parents {
        out.push_str(&format!("{}{key}:{ending}", " ".repeat(at)));
        at += step;
    }
    match leaf {
        Leaf::Entry(value) => render(&mut out, last, value, at, step, ending),
        Leaf::Item(word) => {
            out.push_str(&format!("{}{last}:{ending}", " ".repeat(at)));
            out.push_str(&format!("{}- {word}{ending}", " ".repeat(at + step)));
        }
    }
    out
}

/// A whole text that holds just `value` at `path`: what a person is given
/// to paste.
pub fn document(path: &[&str], value: &Shape) -> String {
    chain(path, Leaf::Entry(value), 0, DEFAULT_STEP, "\n")
}

/// A whole text that holds just the item `word` in the list at `path`.
pub fn item_document(path: &[&str], word: &str) -> String {
    chain(path, Leaf::Item(word), 0, DEFAULT_STEP, "\n")
}

// ----- Reading -----

/// The value at `path` in a text, as Hermes reads it. `None` when there is
/// none. An error for a text this module does not read, or a path through
/// something that is not a mapping.
pub fn get(text: &str, path: &[&str]) -> Result<Option<Json>, YamlError> {
    let outline = Outline::read(text)?;
    Ok(outline.find(path)?.map(|node| outline.json(node, true)))
}

/// The items of the list at `path`, as Hermes reads them. `None` when there
/// is no list there, or nothing at the path. An error when the path goes
/// through something that is not a mapping.
pub fn list(text: &str, path: &[&str]) -> Result<Option<Vec<Json>>, YamlError> {
    Ok(match get(text, path)? {
        Some(Json::Array(items)) => Some(items),
        _ => None,
    })
}

/// True for a text that holds nothing: only white space. A file `init`
/// created that is like this again holds nothing but what `init` put
/// there. A comment is something a person put there.
pub fn is_empty_document(text: &str) -> bool {
    text.trim().is_empty()
}

// ----- Checking an edit -----

/// The whole text, every value as it is written.
fn written_value(text: &str) -> Result<Json, YamlError> {
    let outline = Outline::read(text).map_err(|_| YamlError::Layout)?;
    Ok(outline.json_of_block(&outline.root, false))
}

/// `json` without the member at `path`, and without the mappings on the
/// way that are left empty or are null: a mapping that only the entry
/// made goes with it.
fn without(json: &Json, path: &[&str]) -> Json {
    let (Some((first, rest)), Json::Object(members)) = (path.split_first(), json) else {
        return json.clone();
    };
    Json::Object(
        members
            .iter()
            .filter(|(name, _)| !(rest.is_empty() && name == first))
            .map(|(name, member)| {
                if name == first {
                    (name.clone(), without(member, rest))
                } else {
                    (name.clone(), member.clone())
                }
            })
            .filter(|(name, member)| {
                !(name == first
                    && (matches!(member, Json::Null)
                        || matches!(member, Json::Object(inner) if inner.is_empty())))
            })
            .collect(),
    )
}

/// Checks that `new` holds what `old` held, apart from the value at `path`,
/// and that the value at `path` in `new` is `expected` as Hermes reads it.
fn check(old: &str, new: &str, path: &[&str], expected: Option<&Json>) -> Result<(), YamlError> {
    let (before, after) = (written_value(old)?, written_value(new)?);
    if !without(&before, path).same_as(&without(&after, path)) {
        return Err(YamlError::Layout);
    }
    let found = get(new, path).map_err(|_| YamlError::Layout)?;
    match (found, expected) {
        (None, None) => Ok(()),
        (Some(found), Some(expected)) if found.same_as(expected) => Ok(()),
        _ => Err(YamlError::Layout),
    }
}

// ----- Editing -----

/// What an edit made of a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    /// The new text.
    pub text: String,
    /// The bytes that were put in.
    pub inserted: String,
    /// The bytes they took the place of: an entry of the person's own.
    /// Empty when nothing was there.
    pub removed: String,
    /// The path of the outermost mapping or list that was created on the
    /// way, when one was.
    pub created: Option<Vec<String>>,
}

/// `text` with `inserted` put in at byte `at`, after a line ending when
/// what is before `at` does not end a line.
fn put_in(text: &str, at: usize, chunk: &str, ending: &str) -> (String, String) {
    let lead = if at > 0 && !text[..at].ends_with('\n') {
        ending
    } else {
        ""
    };
    let inserted = format!("{lead}{chunk}");
    (
        format!("{}{inserted}{}", &text[..at], &text[at..]),
        inserted,
    )
}

/// `text` with `leaf` added at `path`, the mappings on the way that are
/// missing included. Where the last key of `path` is there already, an
/// entry is not added: [`YamlError::Layout`]. See the module's
/// documentation for where the lines go.
fn add_leaf(text: &str, path: &[&str], leaf: Leaf<'_>) -> Result<Edit, YamlError> {
    let outline = Outline::read(text)?;
    let ending = line_ending(text);
    let step = outline.step();
    let mut block = &outline.root;
    for (depth, key) in path.iter().enumerate() {
        let at_leaf = depth + 1 == path.len();
        let Some(node) = block.get(key) else {
            // Missing: the rest of the path goes after the last line of
            // this mapping, and a key of the top level after the last byte
            // of the file.
            let at = match block.nodes.last() {
                Some(last) if depth > 0 => outline.lines[last.last].end,
                _ => text.len(),
            };
            let place = Place {
                at,
                indent: block.indent,
                depth,
                step,
                ending,
            };
            return add_chain(text, path, leaf, &place);
        };
        if matches!(node.value, Value::Special) {
            return Err(YamlError::Unsupported(format!(
                "an anchor, an alias or a tag at {}",
                path[..=depth].join(".")
            )));
        }
        match (&node.value, leaf, at_leaf) {
            (_, Leaf::Entry(_), true) => return Err(YamlError::Layout),
            (Value::Null, Leaf::Item(word), true) => {
                let chunk = format!("{}- {word}{ending}", " ".repeat(node.indent + step));
                let (new, inserted) = put_in(text, outline.lines[node.first].end, &chunk, ending);
                return finish_item(text, new, inserted, path, word, None);
            }
            (Value::Seq(items), Leaf::Item(word), true) => {
                let last = items.nodes.last().map_or(node.first, |item| item.last);
                let chunk = format!("{}- {word}{ending}", " ".repeat(items.indent));
                let (new, inserted) = put_in(text, outline.lines[last].end, &chunk, ending);
                return finish_item(text, new, inserted, path, word, None);
            }
            (_, Leaf::Item(_), true) => {
                return Err(YamlError::NotAList {
                    what: path.join("."),
                });
            }
            (Value::Null, _, false) => {
                // A key with nothing after it: the rest of the path goes
                // below it.
                let place = Place {
                    at: outline.lines[node.first].end,
                    indent: node.indent + step,
                    depth: depth + 1,
                    step,
                    ending,
                };
                return add_chain(text, path, leaf, &place);
            }
            (Value::Map(inner), _, false) => block = inner,
            (_, _, false) => {
                return Err(YamlError::NotAMapping {
                    what: path[..=depth].join("."),
                });
            }
        }
    }
    Err(YamlError::Layout)
}

/// Where the keys of a path that are missing go.
struct Place {
    /// The byte they go in at.
    at: usize,
    /// The indentation of the first of them.
    indent: usize,
    /// The index in the path of the first of them.
    depth: usize,
    /// The file's step of indentation.
    step: usize,
    /// The file's line ending.
    ending: &'static str,
}

/// `text` with the keys of `path` from `place.depth` on, and `leaf` at its
/// end, put in at `place`, once the edit is checked.
fn add_chain(text: &str, path: &[&str], leaf: Leaf<'_>, place: &Place) -> Result<Edit, YamlError> {
    let rest = &path[place.depth..];
    let chunk = chain(rest, leaf, place.indent, place.step, place.ending);
    let (new, inserted) = put_in(text, place.at, &chunk, place.ending);
    // The outermost mapping or list that is new, where the lines are more
    // than the entry: for an item, the list is new with it.
    let new_containers = match leaf {
        Leaf::Item(_) => rest.len(),
        Leaf::Entry(_) => rest.len() - 1,
    };
    let created = (new_containers > 0).then(|| {
        path[..=place.depth]
            .iter()
            .map(|key| (*key).to_owned())
            .collect()
    });
    match leaf {
        Leaf::Entry(value) => {
            check(text, &new, path, Some(&value.json()))?;
            Ok(Edit {
                text: new,
                inserted,
                removed: String::new(),
                created,
            })
        }
        Leaf::Item(word) => finish_item(text, new, inserted, path, word, created),
    }
}

/// The edit that added the item `word` to the list at `path`, once it is
/// checked: the list holds what it held and `word` after it, and nothing
/// else changed.
fn finish_item(
    old: &str,
    new: String,
    inserted: String,
    path: &[&str],
    word: &str,
    created: Option<Vec<String>>,
) -> Result<Edit, YamlError> {
    let mut expected = list(old, path)
        .map_err(|_| YamlError::Layout)?
        .unwrap_or_default();
    expected.push(plain_value(word));
    check(old, &new, path, Some(&Json::Array(expected)))?;
    Ok(Edit {
        text: new,
        inserted,
        removed: String::new(),
        created,
    })
}

/// `text` with `value` added at `path`. The last key of `path` must not be
/// there: see [`replace`] for that.
pub fn add(text: &str, path: &[&str], value: &Shape) -> Result<Edit, YamlError> {
    add_leaf(text, path, Leaf::Entry(value))
}

/// `text` with the plain word `word` added as the last item of the list at
/// `path`, which is made when it is missing or holds nothing.
pub fn add_item(text: &str, path: &[&str], word: &str) -> Result<Edit, YamlError> {
    add_leaf(text, path, Leaf::Item(word))
}

/// `text` with the entry at `path` replaced by `value`, written where the
/// entry's lines stood and at their indentation. The lines that were there
/// are in [`Edit::removed`].
pub fn replace(text: &str, path: &[&str], value: &Shape) -> Result<Edit, YamlError> {
    let outline = Outline::read(text)?;
    let node = outline.find(path)?.ok_or(YamlError::Layout)?;
    let removed = &text[outline.lines[node.first].start..outline.lines[node.last].end];
    // An anchor in what goes may be named by an alias elsewhere.
    if matches!(node.value, Value::Special) || removed.contains(['&', '*']) {
        return Err(YamlError::Unsupported(format!(
            "an anchor, an alias or a tag at {}",
            path.join(".")
        )));
    }
    let ending = line_ending(text);
    let last = path.last().copied().unwrap_or_default();
    let mut chunk = String::new();
    render(&mut chunk, last, value, node.indent, outline.step(), ending);
    let start = outline.lines[node.first].start;
    let new = format!(
        "{}{chunk}{}",
        &text[..start],
        &text[start + removed.len()..]
    );
    check(text, &new, path, Some(&value.json()))?;
    Ok(Edit {
        text: new,
        inserted: chunk,
        removed: removed.to_owned(),
        created: None,
    })
}

/// `text` with the bytes an edit put in, `inserted`, taken out again, and
/// the bytes they took the place of, `removed`, put back. `None` when they
/// are not there in one piece, or are there more than once.
pub fn undo(text: &str, inserted: &str, removed: &str) -> Option<String> {
    if inserted.is_empty() || text.matches(inserted).count() != 1 {
        return None;
    }
    let at = text.find(inserted)?;
    Some(format!(
        "{}{removed}{}",
        &text[..at],
        &text[at + inserted.len()..]
    ))
}

/// `text` without the lines of the node at `path`, and with `removed` in
/// their place. Then the mappings of `created` and below it on the way to
/// `path` that hold nothing any more go too, the innermost first. `None`
/// when there is no node at `path`.
pub fn cut(
    text: &str,
    path: &[&str],
    removed: &str,
    created: Option<&[String]>,
) -> Result<Option<String>, YamlError> {
    let outline = Outline::read(text)?;
    let Some(node) = outline.find(path)? else {
        return Ok(None);
    };
    let start = outline.lines[node.first].start;
    let end = outline.lines[node.last].end;
    let mut new = format!("{}{removed}{}", &text[..start], &text[end..]);
    if removed.is_empty() {
        new = prune(&new, &path[..path.len() - 1], created)?;
    }
    Ok(Some(new))
}

/// `text` without the mappings of `created` and below it on the way to
/// `parents`, each when it holds nothing: the innermost first.
fn prune(text: &str, parents: &[&str], created: Option<&[String]>) -> Result<String, YamlError> {
    let Some(created) = created else {
        return Ok(text.to_owned());
    };
    let mut new = text.to_owned();
    let mut depth = parents.len();
    while depth >= created.len() && depth > 0 {
        let outline = Outline::read(&new)?;
        let path = &parents[..depth];
        if path.iter().zip(created).any(|(key, made)| key != made) {
            break;
        }
        match outline.find(path)? {
            Some(node) if matches!(node.value, Value::Null) => {
                let line = outline.lines[node.first];
                new = format!("{}{}", &new[..line.start], &new[line.end..]);
            }
            _ => break,
        }
        depth -= 1;
    }
    Ok(new)
}

/// `text` without the last item of the list at `path` that reads as
/// `word`, and without the list and the mappings above it that `created`
/// names when they hold nothing afterwards. `None` when the list holds no
/// such item.
pub fn cut_item(
    text: &str,
    path: &[&str],
    word: &str,
    created: Option<&[String]>,
) -> Result<Option<String>, YamlError> {
    let outline = Outline::read(text)?;
    let Some(node) = outline.find(path)? else {
        return Ok(None);
    };
    let Value::Seq(items) = &node.value else {
        return Ok(None);
    };
    let wanted = plain_value(word);
    let Some(item) = items
        .nodes
        .iter()
        .rev()
        .find(|item| outline.json(item, true) == wanted)
    else {
        return Ok(None);
    };
    let start = outline.lines[item.first].start;
    let end = outline.lines[item.last].end;
    let new = format!("{}{}", &text[..start], &text[end..]);
    prune(&new, path, created).map(Some)
}

/// Checks that `new`, which a removal made of `old`, holds what `old` held
/// apart from the value at `path`, and that this is now `expected`.
pub fn check_removed(
    old: &str,
    new: &str,
    path: &[&str],
    expected: Option<&Json>,
) -> Result<(), YamlError> {
    check(old, new, path, expected)
}

// ----- An entry of a tool's file -----

/// One entry of one YAML file of a tool: the mapping entry at `path` in
/// `file`.
#[derive(Clone, Debug)]
pub struct YamlEntry<'a> {
    /// The name under which the record is kept.
    pub tool: &'a str,
    /// The file.
    pub file: PathBuf,
    /// Where the entry is in it: `["mcp_servers", "handoff"]`.
    pub path: &'a [&'a str],
}

/// What the record holds of an entry `init` wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Remembered {
    /// The bytes that were put in.
    inserted: Option<String>,
    /// The bytes of an entry of the person's own that they took the place
    /// of. Empty when there was none.
    replaced: String,
    /// The outermost mapping created on the way.
    created: Option<Vec<String>>,
}

/// What [`YamlEntry::register`] is about to write.
struct Plan {
    edit: Edit,
    change: Change,
}

impl YamlEntry<'_> {
    /// The name of one of this entry's texts in the note.
    fn note_name(&self, what: &str) -> String {
        format!("{}#{what}", self.path.join("."))
    }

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

    /// The text a person pastes: the entry with the mappings it is in.
    pub fn snippet(&self, value: &Shape) -> String {
        document(self.path, value)
    }

    /// Makes the entry `value`, unless the one there is right already by
    /// `right`.
    ///
    /// - An entry that is right is left as it is, byte for byte:
    ///   [`Change::AlreadyRight`].
    /// - An entry `init` wrote earlier, by the record, is taken out as it
    ///   was put in, and `value` goes in anew: [`Change::Replaced`].
    /// - An entry of the person's own is replaced where it stands when the
    ///   file's backup holds it: [`Change::ReplacedAfterBackup`]. The record
    ///   keeps its lines, for [`YamlEntry::unregister`] to put back.
    /// - Otherwise the entry is added: [`Change::Added`].
    ///
    /// A file that cannot be read or edited soundly, or that keeps changing
    /// while it is written, is left untouched: [`Change::Manual`], with the
    /// entry to paste.
    pub fn register(
        &self,
        env: &Env,
        value: &Shape,
        right: &dyn Fn(&Json) -> bool,
    ) -> Result<Change, AdapterError> {
        for _ in 0..ATTEMPTS {
            let read = env.read(&self.file)?;
            let text = match read.as_deref().map(std::str::from_utf8) {
                None => "",
                Some(Ok(text)) => text,
                Some(Err(_)) => return Ok(self.manual(NOT_TEXT.to_owned(), value, false)),
            };
            let found = match get(text, self.path) {
                Ok(found) => found,
                Err(error) => return Ok(self.manual(error.to_string(), value, false)),
            };
            if found.as_ref().is_some_and(right) {
                return Ok(Change::AlreadyRight);
            }
            let before = env.record().get(self.tool)?;
            let mine = self.remembered_in(before.as_ref());
            let planned = match (&found, &mine) {
                (Some(found), Some(mine)) if self.holds(found, mine) => self
                    .restored(text, mine)
                    .and_then(|restored| self.planned(&restored, value))
                    .map(|mut plan| {
                        // What the person had there before the first `init`
                        // stays what the record keeps.
                        plan.edit.removed = mine.replaced.clone();
                        if plan.edit.created.is_none() {
                            plan.edit.created = mine.created.clone();
                        }
                        plan.change = Change::Replaced;
                        plan
                    }),
                (Some(_), mine) => {
                    // Not `init`'s: replaced only when a backup holds it.
                    match replace(text, self.path, value) {
                        Ok(edit) => {
                            let Some(backup) = holding(env, &self.file, text, &edit.removed)?
                            else {
                                let reason = match mine {
                                    Some(_) => self.changed_since(),
                                    None => self.not_kept(),
                                };
                                return Ok(self.manual(reason, value, true));
                            };
                            Ok(Plan {
                                edit,
                                change: Change::ReplacedAfterBackup(vec![backup]),
                            })
                        }
                        Err(error) => Err(error),
                    }
                }
                (None, _) => add(text, self.path, value).map(|edit| Plan {
                    edit,
                    change: Change::Added,
                }),
            };
            let plan = match planned {
                Ok(plan) => plan,
                Err(error) => return Ok(self.manual(error.to_string(), value, found.is_some())),
            };
            self.remember(env, before.as_ref(), &plan.edit)?;
            if write(
                env,
                self.tool,
                &self.file,
                read.as_deref(),
                &plan.edit.text,
                before.as_ref(),
            )? {
                return Ok(plan.change);
            }
        }
        Ok(self.manual(KEEPS_CHANGING.to_owned(), value, false))
    }

    /// The plan for a text as it was before `init`: `value` in the place of
    /// the person's entry when one is there, and added otherwise.
    fn planned(&self, text: &str, value: &Shape) -> Result<Plan, YamlError> {
        Ok(match get(text, self.path)? {
            Some(_) => Plan {
                edit: replace(text, self.path, value)?,
                change: Change::Replaced,
            },
            None => Plan {
                edit: add(text, self.path, value)?,
                change: Change::Added,
            },
        })
    }

    /// `text`, which holds the entry `init` wrote, as it was before `init`
    /// wrote it: the bytes that were put in taken out, and what they took
    /// the place of put back. Where those bytes are not there in one piece,
    /// the entry's lines are cut instead, and the person's own lines go in
    /// their place. Either way the result must read as `text` did, with the
    /// person's entry, or none, at the path.
    fn restored(&self, text: &str, mine: &Remembered) -> Result<String, YamlError> {
        let expected = if mine.replaced.is_empty() {
            None
        } else {
            Some(own_value(&mine.replaced, self.path).ok_or(YamlError::Layout)?)
        };
        if let Some(inserted) = &mine.inserted
            && let Some(new) = undo(text, inserted, &mine.replaced)
            && check(text, &new, self.path, expected.as_ref()).is_ok()
        {
            return Ok(new);
        }
        let new = cut(text, self.path, &mine.replaced, mine.created.as_deref())?
            .ok_or(YamlError::Layout)?;
        check(text, &new, self.path, expected.as_ref())?;
        Ok(new)
    }

    /// True when `found` still holds what `init` wrote, by the record.
    fn holds(&self, found: &Json, mine: &Remembered) -> bool {
        mine.inserted
            .as_deref()
            .and_then(|inserted| own_value(inserted, self.path))
            .is_some_and(|written| still_inits(found, &written))
    }

    /// Takes the entry out: exactly the bytes [`YamlEntry::register`] put in
    /// when they are still there, and the entry's lines otherwise. An entry
    /// of the person's own that `register` replaced is put back where it
    /// stood ([`Change::PutBack`]). An entry `init` wrote that the person
    /// has changed since is theirs: it stays, and the record forgets it. A
    /// file `init` created goes when it holds nothing else afterwards.
    pub fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        let removal = |reason: String| {
            Change::Manual(Manual {
                place: self.file.display().to_string(),
                reason,
                entry: format!("the key {} and the lines below it", self.path.join(".")),
            })
        };
        for _ in 0..ATTEMPTS {
            let Some(bytes) = env.read(&self.file)? else {
                done_with(env, self.tool, &self.path.join("."), &self.file)?;
                self.forget(env)?;
                return Ok(Change::NothingToRemove);
            };
            let Ok(text) = std::str::from_utf8(&bytes) else {
                return Ok(removal(NOT_TEXT.to_owned()));
            };
            let found = match get(text, self.path) {
                Ok(found) => found,
                Err(error) => return Ok(removal(error.to_string())),
            };
            let mine = self.remembered(env)?;
            if let (Some(mine), Some(found)) = (&mine, &found)
                && !self.holds(found, mine)
            {
                done_with(env, self.tool, &self.path.join("."), &self.file)?;
                self.forget(env)?;
                return Ok(removal(format!(
                    "the key {} was changed since `handoff init` wrote it, so it is left as it is: \
                     delete it yourself if it is not yours",
                    self.path.join(".")
                )));
            }
            if found.is_none() {
                done_with(env, self.tool, &self.path.join("."), &self.file)?;
                self.forget(env)?;
                return Ok(Change::NothingToRemove);
            }
            let (new, change) = match &mine {
                Some(mine) => match self.restored(text, mine) {
                    Ok(new) if mine.replaced.is_empty() => (new, Change::Removed),
                    Ok(new) => (new, Change::PutBack),
                    Err(error) => return Ok(removal(error.to_string())),
                },
                None => match cut(text, self.path, "", None) {
                    Ok(Some(new)) if check(text, &new, self.path, None).is_ok() => {
                        (new, Change::Removed)
                    }
                    Ok(_) => return Ok(removal(YamlError::Layout.to_string())),
                    Err(error) => return Ok(removal(error.to_string())),
                },
            };
            let done = if env.created(&self.file)? && is_empty_document(&new) {
                env.remove_over(&self.file, &bytes)?
            } else {
                env.write_over(&self.file, Some(&bytes), new.as_bytes())?
            };
            if done {
                done_with(env, self.tool, &self.path.join("."), &self.file)?;
                self.forget(env)?;
                return Ok(change);
            }
        }
        Ok(removal(KEEPS_CHANGING.to_owned()))
    }

    /// [`YamlEntry::unregister`] for the file the record says the entry was
    /// written to, when that is another file than this one: the folder
    /// variable named another folder then.
    pub fn unregister_where_written(&self, env: &Env) -> Result<Change, AdapterError> {
        match self.written_to(env)? {
            Some(file) if file != self.file => YamlEntry {
                file,
                ..self.clone()
            }
            .unregister(env),
            _ => self.unregister(env),
        }
    }

    /// The file the record says the entry was written to.
    pub fn written_to(&self, env: &Env) -> Result<Option<PathBuf>, AdapterError> {
        Ok(env
            .record()
            .get(self.tool)?
            .and_then(|note| note.get(&self.note_name("file")).map(PathBuf::from)))
    }

    /// Why an entry `init` wrote and the person changed since is left as it
    /// is: nothing would hold what the person put there.
    fn changed_since(&self) -> String {
        format!(
            "the key {} was changed since `handoff init` wrote it, and no backup can hold what it \
             holds now: {} holds the file as it was before `handoff init`, and a backup is never \
             replaced. It is left as it is",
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

    /// The answer for a file that is left to the person.
    fn manual(&self, mut reason: String, value: &Shape, there: bool) -> Change {
        if there {
            reason.push_str(&format!(
                ". The key {} that is there is another: put this in its place",
                self.path.join(".")
            ));
        }
        Change::Manual(Manual {
            place: self.file.display().to_string(),
            reason,
            entry: self.snippet(value),
        })
    }

    /// Records the edit: the file, the bytes put in, the person's bytes
    /// they took the place of, and the mapping created on the way.
    fn remember(&self, env: &Env, before: Option<&Note>, edit: &Edit) -> Result<(), AdapterError> {
        let mut note = before.cloned().unwrap_or_default();
        note.set(&self.note_name("file"), self.file.to_string_lossy());
        note.set(&self.note_name("inserted"), &edit.inserted);
        if edit.removed.is_empty() {
            note.remove(&self.note_name("replaced"));
        } else {
            note.set(&self.note_name("replaced"), &edit.removed);
        }
        match edit
            .created
            .as_ref()
            .and_then(|created| serde_json::to_string(created).ok())
        {
            Some(line) => note.set(&self.note_name("created"), line),
            None => {
                note.remove(&self.note_name("created"));
            }
        }
        env.record().put(self.tool, &note)?;
        Ok(())
    }

    /// What the record holds for this entry in this file.
    fn remembered(&self, env: &Env) -> Result<Option<Remembered>, AdapterError> {
        Ok(self.remembered_in(env.record().get(self.tool)?.as_ref()))
    }

    /// [`YamlEntry::remembered`], from the note.
    fn remembered_in(&self, note: Option<&Note>) -> Option<Remembered> {
        let note = note?;
        if note.get(&self.note_name("file")) != Some(&*self.file.to_string_lossy()) {
            return None;
        }
        Some(Remembered {
            inserted: note.get(&self.note_name("inserted")).map(str::to_owned),
            replaced: note
                .get(&self.note_name("replaced"))
                .unwrap_or_default()
                .to_owned(),
            created: note
                .get(&self.note_name("created"))
                .and_then(|line| serde_json::from_str(line).ok()),
        })
    }

    /// Takes this entry's texts out of the note, and the tool out of the
    /// record when nothing is left in its note.
    fn forget(&self, env: &Env) -> Result<(), AdapterError> {
        forget_texts(
            env,
            self.tool,
            &self.file,
            &self.path.join("."),
            &["file", "inserted", "replaced", "created"],
        )
    }
}

/// The value of the entry at the end of `path` in `lines`, the lines an
/// edit put into a file: the entry, after the keys on the way that were
/// created with it, if any. They are read moved to the top level, each
/// line losing the indentation of the first. `None` when they cannot be
/// read so.
fn own_value(lines: &str, path: &[&str]) -> Option<Json> {
    let trimmed = lines.trim_start_matches(['\r', '\n']);
    let indent = trimmed.len() - trimmed.trim_start_matches(' ').len();
    let mut text = String::new();
    for line in trimmed.split_inclusive('\n') {
        let spaces = line.len() - line.trim_start_matches(' ').len();
        text.push_str(&line[spaces.min(indent)..]);
    }
    (0..path.len()).find_map(|first| get(&text, &path[first..]).ok().flatten())
}

/// The backup that holds the lines of an entry of the person's own,
/// `removed`, which an edit of `file` is about to replace: the backup that
/// [`Env::keeps`] names, or else the backup that is there already when it
/// holds those lines. That is the case where another part of `init`'s was
/// written to the same file before, and the backup holds the file as it
/// was then, the person's entry in it. `None` when nothing holds them.
fn holding(
    env: &Env,
    file: &std::path::Path,
    text: &str,
    removed: &str,
) -> Result<Option<PathBuf>, AdapterError> {
    if let Some(backup) = env.keeps(file, text.as_bytes())? {
        return Ok(Some(backup));
    }
    let backup = super::env::backup_of(file);
    Ok(match env.read(&backup)? {
        Some(kept) if !removed.is_empty() && String::from_utf8_lossy(&kept).contains(removed) => {
            Some(backup)
        }
        _ => None,
    })
}

/// Says that the part `part` of `tool` is out of `file` ([`Env::done_with`]),
/// unless another part the record names is still in the file: everything
/// of `init`'s is out of it only when the last part is.
fn done_with(
    env: &Env,
    tool: &str,
    part: &str,
    file: &std::path::Path,
) -> Result<(), AdapterError> {
    if !env.record().names_file(file, tool, part)? {
        env.done_with(file)?;
    }
    Ok(())
}

/// Takes the texts `whats` of `name` out of the note of `tool`, when the
/// note names `file` for it, and the tool out of the record when nothing is
/// left in its note.
fn forget_texts(
    env: &Env,
    tool: &str,
    file: &std::path::Path,
    name: &str,
    whats: &[&str],
) -> Result<(), AdapterError> {
    let Some(mut note) = env.record().get(tool)? else {
        return Ok(());
    };
    if note.get(&format!("{name}#file")) == Some(&*file.to_string_lossy()) {
        for what in whats {
            note.remove(&format!("{name}#{what}"));
        }
    }
    if note.is_empty() {
        env.record().forget(tool)?;
    } else {
        env.record().put(tool, &note)?;
    }
    Ok(())
}

/// Writes `text` to `file`, after the record was written, when the file is
/// still what was read. When it is not written, the record of `tool` is
/// made what it was `before`.
fn write(
    env: &Env,
    tool: &str,
    file: &std::path::Path,
    read: Option<&[u8]>,
    text: &str,
    before: Option<&Note>,
) -> Result<bool, AdapterError> {
    let written = env.write_over(file, read, text.as_bytes());
    if !matches!(written, Ok(true)) && !holds(env, file, text.as_bytes()) {
        let _ = env.record().restore(tool, before);
    }
    written
}

// ----- An item of a list in a tool's file -----

/// One item of one list of one YAML file of a tool: `word` in the list at
/// `path` in `file`, such as `handoff` in `plugins.enabled`.
#[derive(Clone, Debug)]
pub struct YamlItem<'a> {
    /// The name under which the record is kept.
    pub tool: &'a str,
    /// The file.
    pub file: PathBuf,
    /// The list's path: `["plugins", "enabled"]`.
    pub path: &'a [&'a str],
    /// The item, a plain word.
    pub word: &'a str,
}

impl YamlItem<'_> {
    /// The name of one of this item's texts in the note.
    fn note_name(&self, what: &str) -> String {
        format!("{}#{what}", self.path.join("."))
    }

    /// Whether the list holds the item. `None` when the file is not there.
    /// An error, in words, when it cannot be read.
    pub fn holds(&self, env: &Env) -> Result<Option<bool>, AdapterError> {
        let Some(bytes) = env.read(&self.file)? else {
            return Ok(None);
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(Some(false));
        };
        Ok(Some(self.in_text(&text).unwrap_or(false)))
    }

    /// Whether the list in `text` holds the item.
    pub fn in_text(&self, text: &str) -> Result<bool, YamlError> {
        let wanted = plain_value(self.word);
        Ok(list(text, self.path)?.is_some_and(|items| items.contains(&wanted)))
    }

    /// The text a person pastes.
    pub fn snippet(&self) -> String {
        item_document(self.path, self.word)
    }

    /// Adds the item, unless the list holds it already: then nothing is
    /// changed, and an item the record does not say `init` added is the
    /// person's ([`Change::AlreadyRight`]).
    pub fn register(&self, env: &Env) -> Result<Change, AdapterError> {
        for _ in 0..ATTEMPTS {
            let read = env.read(&self.file)?;
            let text = match read.as_deref().map(std::str::from_utf8) {
                None => "",
                Some(Ok(text)) => text,
                Some(Err(_)) => return Ok(self.manual(NOT_TEXT.to_owned())),
            };
            match self.in_text(text) {
                Ok(true) => return Ok(Change::AlreadyRight),
                Ok(false) => {}
                Err(error) => return Ok(self.manual(error.to_string())),
            }
            let edit = match add_item(text, self.path, self.word) {
                Ok(edit) => edit,
                Err(error) => return Ok(self.manual(error.to_string())),
            };
            let before = env.record().get(self.tool)?;
            let mut note = before.clone().unwrap_or_default();
            note.set(&self.note_name("file"), self.file.to_string_lossy());
            note.set(&self.note_name("inserted"), &edit.inserted);
            match edit
                .created
                .as_ref()
                .and_then(|created| serde_json::to_string(created).ok())
            {
                Some(line) => note.set(&self.note_name("created"), line),
                None => {
                    note.remove(&self.note_name("created"));
                }
            }
            env.record().put(self.tool, &note)?;
            if write(
                env,
                self.tool,
                &self.file,
                read.as_deref(),
                &edit.text,
                before.as_ref(),
            )? {
                return Ok(Change::Added);
            }
        }
        Ok(self.manual(KEEPS_CHANGING.to_owned()))
    }

    /// True when the record says `init` added the item to this file.
    pub fn is_inits(&self, env: &Env) -> Result<bool, AdapterError> {
        Ok(env.record().get(self.tool)?.is_some_and(|note| {
            note.get(&self.note_name("file")) == Some(&*self.file.to_string_lossy())
        }))
    }

    /// Takes out the item `init` added, by the record: exactly the bytes
    /// that were put in when they are still there, and one item of that word
    /// otherwise. An item `init` did not add is the person's, and stays.
    pub fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        let removal = |reason: String| {
            Change::Manual(Manual {
                place: self.file.display().to_string(),
                reason,
                entry: format!("the item {} of the list {}", self.word, self.path.join(".")),
            })
        };
        let Some(note) = env.record().get(self.tool)? else {
            return Ok(Change::NothingToRemove);
        };
        if note.get(&self.note_name("file")) != Some(&*self.file.to_string_lossy()) {
            return Ok(Change::NothingToRemove);
        }
        let inserted = note
            .get(&self.note_name("inserted"))
            .unwrap_or_default()
            .to_owned();
        let created: Option<Vec<String>> = note
            .get(&self.note_name("created"))
            .and_then(|line| serde_json::from_str(line).ok());
        for _ in 0..ATTEMPTS {
            let Some(bytes) = env.read(&self.file)? else {
                done_with(env, self.tool, &self.path.join("."), &self.file)?;
                self.forget(env)?;
                return Ok(Change::NothingToRemove);
            };
            let Ok(text) = std::str::from_utf8(&bytes) else {
                return Ok(removal(NOT_TEXT.to_owned()));
            };
            let items = match list(text, self.path) {
                Ok(items) => items.unwrap_or_default(),
                Err(error) => return Ok(removal(error.to_string())),
            };
            let wanted = plain_value(self.word);
            let Some(position) = items.iter().rposition(|item| *item == wanted) else {
                done_with(env, self.tool, &self.path.join("."), &self.file)?;
                self.forget(env)?;
                return Ok(Change::NothingToRemove);
            };
            let mut expected = items.clone();
            expected.remove(position);
            let sound = |new: &str| {
                let rest = if expected.is_empty() {
                    None
                } else {
                    Some(Json::Array(expected.clone()))
                };
                // A list that is left empty reads as nothing there.
                check(text, new, self.path, rest.as_ref()).is_ok()
                    || (expected.is_empty()
                        && check(text, new, self.path, Some(&Json::Null)).is_ok())
            };
            let new = match undo(text, &inserted, "") {
                Some(new) if sound(&new) => new,
                _ => match cut_item(text, self.path, self.word, created.as_deref()) {
                    Ok(Some(new)) if sound(&new) => new,
                    Ok(_) => return Ok(removal(YamlError::Layout.to_string())),
                    Err(error) => return Ok(removal(error.to_string())),
                },
            };
            let done = if env.created(&self.file)? && is_empty_document(&new) {
                env.remove_over(&self.file, &bytes)?
            } else {
                env.write_over(&self.file, Some(&bytes), new.as_bytes())?
            };
            if done {
                done_with(env, self.tool, &self.path.join("."), &self.file)?;
                self.forget(env)?;
                return Ok(Change::Removed);
            }
        }
        Ok(removal(KEEPS_CHANGING.to_owned()))
    }

    /// The answer for a file that is left to the person.
    fn manual(&self, reason: String) -> Change {
        Change::Manual(Manual {
            place: self.file.display().to_string(),
            reason,
            entry: self.snippet(),
        })
    }

    /// Takes this item's texts out of the note.
    fn forget(&self, env: &Env) -> Result<(), AdapterError> {
        forget_texts(
            env,
            self.tool,
            &self.file,
            &self.path.join("."),
            &["file", "inserted", "created"],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVERS: [&str; 2] = ["mcp_servers", "handoff"];

    fn entry() -> Shape {
        Shape::Map(vec![
            (
                "command".to_owned(),
                Shape::Text("/h/bin/handoff".to_owned()),
            ),
            ("args".to_owned(), Shape::Texts(vec!["mcp".to_owned()])),
        ])
    }

    fn entry_json() -> Json {
        entry().json()
    }

    /// Adds the entry, and checks that undoing gives the text back.
    #[track_caller]
    fn added(text: &str) -> String {
        let edit = add(text, &SERVERS, &entry()).unwrap();
        assert_eq!(get(&edit.text, &SERVERS).unwrap(), Some(entry_json()));
        assert_eq!(undo(&edit.text, &edit.inserted, "").as_deref(), Some(text));
        edit.text
    }

    #[test]
    fn an_entry_goes_after_the_last_server_at_their_indentation() {
        let text = "# My config\nmodel:\n  default: gpt   # spaced\n\nmcp_servers:\n  github:\n    command: \"npx\"\n    args: [\"-y\", \"@modelcontextprotocol/server-github\"]\n  # notion:\n  #   url: x\n\nplugins:\n  enabled:\n    - foo\n";
        assert_eq!(
            added(text),
            "# My config\nmodel:\n  default: gpt   # spaced\n\nmcp_servers:\n  github:\n    command: \"npx\"\n    args: [\"-y\", \"@modelcontextprotocol/server-github\"]\n  handoff:\n    command: \"/h/bin/handoff\"\n    args: [\"mcp\"]\n  # notion:\n  #   url: x\n\nplugins:\n  enabled:\n    - foo\n"
        );
    }

    #[test]
    fn the_indentation_is_the_files_own() {
        let text = "mcp_servers:\n    github:\n        command: npx\n";
        assert_eq!(
            added(text),
            "mcp_servers:\n    github:\n        command: npx\n    handoff:\n        command: \"/h/bin/handoff\"\n        args: [\"mcp\"]\n"
        );
    }

    #[test]
    fn a_missing_mapping_goes_at_the_end_of_the_file() {
        assert_eq!(
            added("model: x\n# the end\n"),
            "model: x\n# the end\nmcp_servers:\n  handoff:\n    command: \"/h/bin/handoff\"\n    args: [\"mcp\"]\n"
        );
        // Without a final line feed, one comes first.
        assert_eq!(
            added("model: x"),
            "model: x\nmcp_servers:\n  handoff:\n    command: \"/h/bin/handoff\"\n    args: [\"mcp\"]\n"
        );
        assert_eq!(
            added(""),
            "mcp_servers:\n  handoff:\n    command: \"/h/bin/handoff\"\n    args: [\"mcp\"]\n"
        );
        let edit = add("model: x\n", &SERVERS, &entry()).unwrap();
        assert_eq!(edit.created, Some(vec!["mcp_servers".to_owned()]));
    }

    #[test]
    fn a_key_with_nothing_after_it_gets_the_entry_below_it() {
        let text = "mcp_servers:\n# none yet\nmodel: x\n";
        assert_eq!(
            added(text),
            "mcp_servers:\n  handoff:\n    command: \"/h/bin/handoff\"\n    args: [\"mcp\"]\n# none yet\nmodel: x\n"
        );
        assert_eq!(add(text, &SERVERS, &entry()).unwrap().created, None);
    }

    #[test]
    fn windows_line_endings_are_kept() {
        let text = "mcp_servers:\r\n  github:\r\n    command: npx\r\n";
        let new = added(text);
        assert_eq!(new.matches('\n').count(), new.matches("\r\n").count());
    }

    #[test]
    fn a_quoted_key_is_the_same_key() {
        let text = "\"mcp_servers\":\n  'github':\n    command: npx\n";
        let new = added(text);
        assert!(new.contains("  handoff:\n"), "{new}");
        assert_eq!(new.matches("mcp_servers").count(), 1);
    }

    #[test]
    fn a_list_at_the_keys_own_indentation_is_read() {
        let text = "plugins:\n  enabled:\n  - foo\n  - bar\nmodel: x\n";
        assert_eq!(
            list(text, &["plugins", "enabled"]).unwrap(),
            Some(vec![Json::string("foo"), Json::string("bar")])
        );
        let edit = add_item(text, &["plugins", "enabled"], "handoff").unwrap();
        assert_eq!(
            edit.text,
            "plugins:\n  enabled:\n  - foo\n  - bar\n  - handoff\nmodel: x\n"
        );
        assert_eq!(undo(&edit.text, &edit.inserted, "").as_deref(), Some(text));
    }

    #[test]
    fn an_item_goes_after_the_last_one_or_makes_the_list() {
        let path = ["plugins", "enabled"];
        let edit = add_item("plugins:\n  enabled:\n    - foo\n", &path, "handoff").unwrap();
        assert_eq!(
            edit.text,
            "plugins:\n  enabled:\n    - foo\n    - handoff\n"
        );
        assert_eq!(edit.created, None);

        let edit = add_item("plugins:\n  clone_timeout_seconds: 300\n", &path, "handoff").unwrap();
        assert_eq!(
            edit.text,
            "plugins:\n  clone_timeout_seconds: 300\n  enabled:\n    - handoff\n"
        );
        assert_eq!(
            edit.created,
            Some(vec!["plugins".to_owned(), "enabled".to_owned()])
        );

        let edit = add_item("model: x\n", &path, "handoff").unwrap();
        assert_eq!(edit.text, "model: x\nplugins:\n  enabled:\n    - handoff\n");
        assert_eq!(edit.created, Some(vec!["plugins".to_owned()]));

        let edit = add_item("plugins:\n  enabled:\n", &path, "handoff").unwrap();
        assert_eq!(edit.text, "plugins:\n  enabled:\n    - handoff\n");
        assert_eq!(edit.created, None);

        assert_eq!(
            add_item("plugins:\n  enabled: [foo]\n", &path, "handoff"),
            Err(YamlError::NotAList {
                what: "plugins.enabled".to_owned()
            })
        );
    }

    #[test]
    fn a_line_in_a_block_scalar_that_looks_like_a_comment_stays_in_it() {
        let text =
            "mcp_servers:\n  github:\n    note: |\n      first\n      # still the note\nmodel: x\n";
        let new = added(text);
        assert!(
            new.contains("      # still the note\n  handoff:\n"),
            "the entry goes after the whole block scalar: {new}"
        );
    }

    #[test]
    fn an_entry_of_the_persons_own_is_replaced_where_it_stands_and_put_back() {
        let text = "mcp_servers:\n  handoff:\n    url: \"https://mine.example/mcp\" # mine\n  github:\n    command: npx\n";
        let edit = replace(text, &SERVERS, &entry()).unwrap();
        assert_eq!(
            edit.text,
            "mcp_servers:\n  handoff:\n    command: \"/h/bin/handoff\"\n    args: [\"mcp\"]\n  github:\n    command: npx\n"
        );
        assert_eq!(
            edit.removed,
            "  handoff:\n    url: \"https://mine.example/mcp\" # mine\n"
        );
        assert_eq!(
            undo(&edit.text, &edit.inserted, &edit.removed).as_deref(),
            Some(text)
        );
        // Cut by its lines, it goes back in the same place.
        assert_eq!(
            cut(&edit.text, &SERVERS, &edit.removed, None)
                .unwrap()
                .as_deref(),
            Some(text)
        );
    }

    #[test]
    fn an_entry_is_cut_with_its_lines_and_a_mapping_init_made_goes_with_it() {
        let text = "model: x\n";
        let edit = add(text, &SERVERS, &entry()).unwrap();
        // The person adds a member beside what `init` wrote.
        let changed = edit.text.replace(
            "    args: [\"mcp\"]\n",
            "    args: [\"mcp\"]\n    timeout: 30\n",
        );
        // The bytes that were put in are still there, and taking them out
        // would leave the person's line behind: the check refuses that.
        let undone = undo(&changed, &edit.inserted, "").unwrap();
        assert_eq!(undone, "model: x\n    timeout: 30\n");
        assert_eq!(
            check(&changed, &undone, &SERVERS, None),
            Err(YamlError::Layout)
        );
        assert_eq!(
            cut(&changed, &SERVERS, "", edit.created.as_deref())
                .unwrap()
                .as_deref(),
            Some(text)
        );
        // Where another server came beside it, the mapping stays.
        let more = format!("{}  other:\n    command: x\n", edit.text);
        assert_eq!(
            cut(&more, &SERVERS, "", edit.created.as_deref())
                .unwrap()
                .as_deref(),
            Some("model: x\nmcp_servers:\n  other:\n    command: x\n")
        );
    }

    #[test]
    fn what_this_module_does_not_read_is_refused() {
        for (text, what) in [
            ("\u{feff}a: 1\n", "a byte order mark"),
            ("%YAML 1.1\n---\na: 1\n", "a directive"),
            ("a: 1\n---\nb: 2\n", "a second document"),
            ("a: 1\n...\n", "the end of a document"),
            ("a:\n\tb: 1\n", "a tab in the indentation"),
            ("a: \"one\n  two\"\n", "a quoted scalar that goes on"),
            ("a: [1,\n  2]\n", "a flow collection that goes on"),
            ("? a\n: 1\n", "a complex key"),
            ("a: 1\na: 2\n", "a key written twice"),
            ("<<: *base\n", "a merge key"),
            ("a: |+\n  x\n", "a block scalar that keeps"),
            ("  a: 1\n", "a top level that is indented"),
            ("- a\n", "a list item where a key belongs"),
            ("{a: 1}\n", "a line that is neither a key nor a list item"),
            ("a: \"1\"\n  b: 2\n", "a line below a value"),
            ("a: \"x\"#y\n", "something after a quoted scalar"),
            ("a: [x]#y\n", "something after a flow collection"),
        ] {
            let found = get(text, &SERVERS);
            assert!(
                matches!(&found, Err(YamlError::Unsupported(said)) if said.starts_with(what)),
                "{text:?}: {found:?}"
            );
        }
        // An anchor or a tag on the way is refused where the entry goes.
        assert!(matches!(
            add(
                "mcp_servers: &s\n  a:\n    command: x\n",
                &SERVERS,
                &entry()
            ),
            Err(YamlError::Unsupported(_))
        ));
        assert_eq!(
            add("mcp_servers: {}\n", &SERVERS, &entry()),
            Err(YamlError::NotAMapping {
                what: "mcp_servers".to_owned()
            })
        );
        assert!(matches!(
            replace(
                "mcp_servers:\n  handoff: &h\n    command: x\n",
                &SERVERS,
                &entry()
            ),
            Err(YamlError::Unsupported(_))
        ));
    }

    #[test]
    fn values_are_read_as_yaml_one_one_reads_them() {
        let text = "a:\n  plain: /usr/bin/x\n  single: 'it''s'\n  double: \"t\\tab \\u00e9\"\n  flow: [\"mcp\", x, 'y']\n  map: {A: \"b\"}\n  off: no\n  on: true\n  none: ~\n  number: 30\n";
        assert_eq!(
            get(text, &["a"]).unwrap(),
            Some(Json::Object(vec![
                ("plain".to_owned(), Json::string("/usr/bin/x")),
                ("single".to_owned(), Json::string("it's")),
                ("double".to_owned(), Json::string("t\tab \u{e9}")),
                ("flow".to_owned(), Json::strings(["mcp", "x", "y"])),
                (
                    "map".to_owned(),
                    Json::Object(vec![("A".to_owned(), Json::string("b"))])
                ),
                ("off".to_owned(), Json::Bool(false)),
                ("on".to_owned(), Json::Bool(true)),
                ("none".to_owned(), Json::Null),
                ("number".to_owned(), Json::Number("30".to_owned())),
            ]))
        );
    }

    #[test]
    fn a_string_is_quoted_so_that_it_reads_back_the_same() {
        for text in [
            "/Users/John Smith/.handoff/bin/handoff",
            "quote \" and \\ back",
            "tab\tand\nline",
            "del\u{7f} bom\u{feff} nel\u{85} far\u{1f600}",
            "no: colon # hash",
        ] {
            let line = format!("a: {}\n", quoted(text));
            assert_eq!(
                get(&line, &["a"]).unwrap(),
                Some(Json::string(text)),
                "{line}"
            );
        }
    }

    #[test]
    fn a_document_to_paste_holds_the_entry_with_its_mappings() {
        assert_eq!(
            document(&SERVERS, &entry()),
            "mcp_servers:\n  handoff:\n    command: \"/h/bin/handoff\"\n    args: [\"mcp\"]\n"
        );
        assert_eq!(
            item_document(&["plugins", "enabled"], "handoff"),
            "plugins:\n  enabled:\n    - handoff\n"
        );
    }

    #[test]
    fn an_empty_document_holds_white_space_alone() {
        assert!(is_empty_document(""));
        assert!(is_empty_document("\n \r\n\t\n"));
        assert!(!is_empty_document("# a comment of the person's\n"));
        assert!(!is_empty_document("a: 1\n"));
        assert!(!is_empty_document("---\n"));
    }

    #[test]
    fn an_item_is_cut_and_a_list_init_made_goes_with_it() {
        let path = ["plugins", "enabled"];
        let text = "plugins:\n  clone_timeout_seconds: 300\n";
        let edit = add_item(text, &path, "handoff").unwrap();
        assert_eq!(
            cut_item(&edit.text, &path, "handoff", edit.created.as_deref())
                .unwrap()
                .as_deref(),
            Some(text)
        );
        let text = "plugins:\n  enabled:\n    - foo\n";
        let edit = add_item(text, &path, "handoff").unwrap();
        assert_eq!(
            cut_item(&edit.text, &path, "handoff", None)
                .unwrap()
                .as_deref(),
            Some(text)
        );
    }

    #[test]
    fn a_flow_collection_with_another_in_it_is_read() {
        assert_eq!(
            get(
                "a: {command: '/h', args: [mcp, \"x y\"], env: {}}\n",
                &["a"]
            )
            .unwrap(),
            Some(Json::Object(vec![
                ("command".to_owned(), Json::string("/h")),
                ("args".to_owned(), Json::strings(["mcp", "x y"])),
                ("env".to_owned(), Json::Object(Vec::new())),
            ]))
        );
        assert_eq!(
            get("a: [[1, 2], {b: c}, ]\n", &["a"]).unwrap(),
            Some(Json::Array(vec![
                Json::Array(vec![
                    Json::Number("1".to_owned()),
                    Json::Number("2".to_owned())
                ]),
                Json::Object(vec![("b".to_owned(), Json::string("c"))]),
            ]))
        );
        assert_eq!(
            get("a: {url: http://x:8080/mcp}\n", &["a"]).unwrap(),
            Some(Json::Object(vec![(
                "url".to_owned(),
                Json::string("http://x:8080/mcp")
            )]))
        );
        // What it cannot read is kept as it is written.
        for written in ["[*x]", "{a: 1, a: 2}", "[!!str x]", "{yes: 1}"] {
            assert_eq!(
                get(&format!("a: {written}\n"), &["a"]).unwrap(),
                Some(Json::string(written)),
                "{written}"
            );
        }
    }

    #[test]
    fn what_an_edit_put_in_is_read_back_with_the_keys_created_with_it() {
        let edit = add("model: x\n", &SERVERS, &entry()).unwrap();
        assert!(edit.inserted.starts_with("mcp_servers:\n"));
        assert_eq!(own_value(&edit.inserted, &SERVERS), Some(entry_json()));
        let path = ["plugins", "entries", "handoff"];
        let allow = Shape::Map(vec![(
            "allow_gateway_injection".to_owned(),
            Shape::Word("true"),
        )]);
        let edit = add("plugins:\n  clone_timeout_seconds: 300\n", &path, &allow).unwrap();
        assert!(edit.inserted.starts_with("  entries:\n"));
        assert_eq!(own_value(&edit.inserted, &path), Some(allow.json()));
        assert_eq!(
            edit.created,
            Some(vec!["plugins".to_owned(), "entries".to_owned()])
        );
    }

    #[test]
    fn the_value_of_an_entry_as_it_was_written_is_read_back() {
        let edit = replace(
            "mcp_servers:\n    handoff:\n        url: x\n",
            &SERVERS,
            &entry(),
        )
        .unwrap();
        assert_eq!(own_value(&edit.inserted, &SERVERS), Some(entry_json()));
        assert_eq!(
            own_value(&edit.removed, &SERVERS),
            Some(Json::Object(vec![("url".to_owned(), Json::string("x"))]))
        );
    }
}
