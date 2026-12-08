//! Editing one entry of a JSON or JSONC file without disturbing anything
//! else (section 9, Agent tool adapters).
//!
//! Several agent tools keep their MCP servers in a JSON file that a person
//! also edits by hand. Section 9 asks that `init` change only the `handoff`
//! entry there and keep comments and every other entry. So this module
//! never reads a file into a tree and writes the tree back. It finds the
//! bytes of one member and changes those, and every other byte of the file
//! stays where it is: comments, the order of the members, indentation,
//! commas after a last member, line endings and a missing final line feed.
//!
//! # The two layers
//!
//! The functions [`get`], [`set`], [`remove`], [`undo`] and [`put_back`]
//! work on text and touch nothing. So do [`append`], [`remove_element`] and
//! [`undo_append`], which do the same for one element of an array.
//! [`JsonEntry`] puts the first five together for one entry of one file of
//! a tool: it reads and writes through an [`Env`], backs the file up, and
//! keeps in the record what it needs to take the entry out again.
//!
//! # What is accepted
//!
//! A file is read as [`Dialect::Json`], which is RFC 8259, or as
//! [`Dialect::Jsonc`], which also allows `//` and `/* */` comments and a
//! comma after the last member or element. The parser is strict: anything
//! else is an error, and so is a member that is there twice on the way to
//! the entry. An adapter turns such an error into "left untouched, here is
//! the entry to paste".
//!
//! A file that is empty, or holds only white space, counts as a document
//! with nothing in it. A file with comments and no value does not: it is
//! an error, so that the comments are never lost.
//!
//! # How an entry is added
//!
//! - In an object written one member to a line, the new member goes on a
//!   line of its own after the last member, with that member's
//!   indentation. The last member gets a comma, before any comment that
//!   ends its line. Where the object already has a comma after its last
//!   member, the new member gets one too.
//! - In an object written on one line, the new member is added on that
//!   line.
//! - An object with nothing in it is opened up, one member to a line.
//! - Objects on the way that are missing are created the same way.
//! - Text that is written follows the file: its line ending, and the
//!   indentation step found in it (two spaces when there is none to find).
//!
//! Every edit is checked before it is returned: the new text is parsed
//! again, and it must hold exactly what the old text held with the one
//! member set or removed. An edit that cannot be shown sound this way is
//! refused with [`JsonError::Layout`], and the file stays as it is.
//!
//! # Taking it out again
//!
//! [`set`] returns a [`Splice`] with what it did: the bytes it put in and
//! the bytes they replaced. [`undo`] looks for the bytes that were put in
//! and puts back what was there, which gives the original file byte for
//! byte, also when the person has since changed other parts of the file.
//! When those bytes are no longer there in one piece, because the person
//! changed the entry itself or put a server into an object that was
//! created with it, [`remove`] takes the member out by its structure: its
//! lines, and the comma that went with it. That too gives the original
//! bytes for an entry that was added to servers that were there.
//!
//! [`JsonEntry`] keeps the splice in the record (`state/adapters.json`),
//! under the adapter's name, as texts named after the entry's path:
//! `<path>#file`, `<path>#inserted` and `<path>#removed`. An entry that
//! replaced one that was there has no splice. Where the one that was there
//! was the person's own, the record keeps the bytes of its value instead,
//! as `<path>#replaced`, and taking `init`'s entry out puts them back
//! where its value stands ([`put_back`]; section 9: "`init --remove` puts
//! it back in the place of what `init` wrote: the same bytes in a file
//! `init` edits"). A fourth text, `<path>#value`, is the value that was
//! written, as one line of JSON: a path and `mcp`, never a secret. With it
//! an adapter of a tool that reads one of two files can tell the entry
//! `init` wrote from another of the same name ([`JsonEntry::written`]).
//!
//! A fifth text, `<path>#created`, says which objects on the way to the
//! entry `register` created, as the path of the outermost of them in one
//! line of JSON ([`path_line`]): `["mcpServers"]`, or `[]` when the file
//! held no document. It is left out when every one was there. Section 9:
//! "A file or a container that `init` created and that holds nothing else
//! afterwards goes with them." So when the entry is taken out, those
//! objects go too when they hold nothing else ([`prune`]), and a file that
//! `init` created goes when it holds nothing ([`Env::created`]). An object
//! that was there before stays, also an empty one.
//!
//! # Elements of arrays
//!
//! Claude Code keeps its hooks in arrays (section 10, Notices, item 2), so
//! an element can be added to an array and taken out again. [`append`] puts
//! an element after the last one, by the rules above: on a line of its own
//! in an array written one element to a line, on the line of an array
//! written on one line, and an array with nothing in it is opened up. An
//! array that is missing is created as a member, as [`set`] does it.
//! [`undo_append`] takes the element out by the bytes that were put in, and
//! [`remove_element`] by its structure, as [`undo`] and [`remove`] do for a
//! member. An array that is empty afterwards stays, as `[]`.
//!
//! An element has no name. The caller looks at the array first ([`get`])
//! and says which element it means by its place.
//!
//! # What is not here
//!
//! A path names members only. Nothing here reaches into an element of an
//! array to change a part of it.

#![warn(missing_docs)]

use std::ops::Range;
use std::path::PathBuf;

use super::env::{ATTEMPTS, KEEPS_CHANGING};
use super::{AdapterError, Change, Env, Manual, Note, still_inits};

/// How deep arrays and objects may be nested.
const MAX_DEPTH: usize = 64;

/// The indentation step used where the file shows none.
const DEFAULT_UNIT: &str = "  ";

/// Which grammar a file is read with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// JSON as RFC 8259 defines it. A comment or a comma after a last
    /// member is an error.
    Json,
    /// JSON with `//` and `/* */` comments, and with a comma allowed after
    /// the last member of an object and the last element of an array.
    Jsonc,
}

/// A JSON value. The members of an object keep the order they were written
/// in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Json {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A number, as it is written in the file.
    Number(String),
    /// A string, without its quotes and escapes.
    String(String),
    /// An array.
    Array(Vec<Json>),
    /// An object: its members in order.
    Object(Vec<(String, Json)>),
}

impl Json {
    /// A string value.
    pub fn string(text: impl Into<String>) -> Self {
        Self::String(text.into())
    }

    /// An array of strings.
    pub fn strings<T: AsRef<str>>(texts: impl IntoIterator<Item = T>) -> Self {
        Self::Array(
            texts
                .into_iter()
                .map(|text| Self::String(text.as_ref().to_owned()))
                .collect(),
        )
    }

    /// The member `key` of an object. `None` for anything that is not an
    /// object, and for an object without that member.
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Self::Object(members) => members
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// The text of a string value.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            _ => None,
        }
    }

    /// The elements of an array.
    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Self::Array(elements) => Some(elements),
            _ => None,
        }
    }

    /// True when both values say the same: the order of an object's members
    /// does not count, everything else does. Two numbers are the same when
    /// they are written the same.
    pub fn same_as(&self, other: &Json) -> bool {
        match (self, other) {
            (Self::Array(mine), Self::Array(theirs)) => {
                mine.len() == theirs.len()
                    && mine
                        .iter()
                        .zip(theirs)
                        .all(|(mine, theirs)| mine.same_as(theirs))
            }
            (Self::Object(mine), Self::Object(theirs)) => {
                let sorted = |members: &[(String, Json)]| {
                    let mut members: Vec<(String, Json)> = members.to_vec();
                    members.sort_by(|one, other| one.0.cmp(&other.0));
                    members
                };
                let (mine, theirs) = (sorted(mine), sorted(theirs));
                mine.len() == theirs.len()
                    && mine
                        .iter()
                        .zip(&theirs)
                        .all(|(mine, theirs)| mine.0 == theirs.0 && mine.1.same_as(&theirs.1))
            }
            (mine, theirs) => mine == theirs,
        }
    }
}

/// Why a text could not be read or edited.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum JsonError {
    /// The text is not in the dialect it was read with.
    #[error("it is not valid JSON: {what} at line {line}, column {column}")]
    Syntax {
        /// What was found.
        what: &'static str,
        /// The line, counted from 1.
        line: usize,
        /// The character in the line, counted from 1.
        column: usize,
    },
    /// Something on the way to the entry is not an object, so the entry
    /// cannot be put in it.
    #[error("{what} is not an object")]
    NotAnObject {
        /// What it is that should be an object.
        what: String,
    },
    /// The member an element should go into is not an array.
    #[error("{what} is not an array")]
    NotAnArray {
        /// What it is that should be an array.
        what: String,
    },
    /// A member on the way to the entry is there twice. Which one the tool
    /// reads is not known, so neither is changed.
    #[error("the member {key:?} is there more than once")]
    Duplicate {
        /// The member's name.
        key: String,
    },
    /// The edit could not be shown to change the one member and nothing
    /// else. Nothing is changed.
    #[error("it is written in a way this program does not edit")]
    Layout,
}

/// What [`set`] put into a text, for [`undo`] to take out again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Splice {
    /// The bytes that were put in.
    pub inserted: String,
    /// The bytes they took the place of. Mostly none.
    pub removed: String,
}

/// What [`set`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Set {
    /// The member was there with the same value. Nothing is to be written.
    Unchanged,
    /// The member was not there.
    Added {
        /// The new text.
        text: String,
        /// What was put in.
        splice: Splice,
    },
    /// The member was there with another value, which was replaced.
    Replaced {
        /// The new text.
        text: String,
        /// The bytes of the value that was replaced, for [`put_back`].
        replaced: String,
    },
}

/// The value of the member at `path`, where `path` names a member of the
/// document, then a member of that, and so on. `None` when there is no such
/// member.
pub fn get(text: &str, path: &[&str], dialect: Dialect) -> Result<Option<Json>, JsonError> {
    let tree = parse(text, dialect)?;
    let Some(root) = &tree.root else {
        return Ok(None);
    };
    Ok(find(root, path)?.map(|found| found.member.value.to_json()))
}

/// Makes `value` the value of the member at `path`, creating the member and
/// the objects on the way to it when they are missing. Every other byte of
/// the text stays as it is.
pub fn set(text: &str, path: &[&str], value: &Json, dialect: Dialect) -> Result<Set, JsonError> {
    let Some((last, parents)) = path.split_last() else {
        return Err(JsonError::Layout);
    };
    let tree = parse(text, dialect)?;
    let Some(root) = &tree.root else {
        // A document with nothing in it: the whole of it is written.
        let new = format!("{}{}", &text[..tree.bom], document(path, value));
        check(
            &new,
            dialect,
            &with_member(&Json::Object(Vec::new()), path, value),
        )?;
        return Ok(Set::Added {
            splice: Splice {
                inserted: new.clone(),
                removed: text.to_owned(),
            },
            text: new,
        });
    };
    let layout = Layout::of(text, &tree);
    let expected = with_member(&root.to_json(), path, value);

    let mut node = root;
    let mut what = "the document".to_owned();
    for (depth, key) in parents.iter().enumerate() {
        let Kind::Object(members) = &node.kind else {
            return Err(JsonError::NotAnObject { what });
        };
        match member(members, key)? {
            Some((_, found)) => {
                node = &found.value;
                what = format!("the member {key:?}");
            }
            None => {
                // The objects from here on are missing: they are written
                // around the value, as one new member.
                let nested = with_member(&Json::Object(Vec::new()), &path[depth + 1..], value);
                let (range, inserted) =
                    layout.insert(node, &children_of(members), New::member(key, &nested))?;
                return added(text, range, inserted, dialect, &expected);
            }
        }
    }
    let Kind::Object(members) = &node.kind else {
        return Err(JsonError::NotAnObject { what });
    };
    match member(members, last)? {
        Some((_, found)) if found.value.to_json().same_as(value) => Ok(Set::Unchanged),
        Some((_, found)) => {
            let mut written = String::new();
            if layout.first_on_line(found.start) {
                layout.pretty(value, layout.indent_at(found.start), &mut written);
            } else {
                compact(value, &mut written);
            }
            let span = &found.value.span;
            let new = format!("{}{written}{}", &text[..span.start], &text[span.end..]);
            check(&new, dialect, &expected)?;
            Ok(Set::Replaced {
                text: new,
                replaced: text[span.clone()].to_owned(),
            })
        }
        None => {
            let (range, inserted) =
                layout.insert(node, &children_of(members), New::member(last, value))?;
            added(text, range, inserted, dialect, &expected)
        }
    }
}

/// Takes the member at `path` out of the text, with the comma that went
/// with it. `None` when there is no such member. Objects that are empty
/// afterwards stay.
pub fn remove(text: &str, path: &[&str], dialect: Dialect) -> Result<Option<String>, JsonError> {
    let tree = parse(text, dialect)?;
    let Some(root) = &tree.root else {
        return Ok(None);
    };
    let Some(found) = find(root, path)? else {
        return Ok(None);
    };
    let layout = Layout::of(text, &tree);
    let cuts = layout.cuts(found.object, &children_of(found.members), found.index);
    let new = without(text, cuts)?;
    let expected = without_member(&root.to_json(), path).ok_or(JsonError::Layout)?;
    check(&new, dialect, &expected)?;
    Ok(Some(new))
}

/// Makes `original` the value of the member at `path` again: the bytes of a
/// value that a [`set`] replaced ([`Set::Replaced`]). They go where the
/// member's value stands now, and every other byte of the text stays as it
/// is. So a text nobody changed since that `set` is byte for byte what it
/// was before it.
///
/// `None` when there is no such member: nothing stands where the value
/// would go. Bytes that are not one value of the dialect are refused with
/// [`JsonError::Layout`].
pub fn put_back(
    text: &str,
    path: &[&str],
    original: &str,
    dialect: Dialect,
) -> Result<Option<String>, JsonError> {
    let tree = parse(text, dialect)?;
    let Some(root) = &tree.root else {
        return Ok(None);
    };
    let Some(found) = find(root, path)? else {
        return Ok(None);
    };
    let Ok(Tree {
        root: Some(value), ..
    }) = parse(original, dialect)
    else {
        return Err(JsonError::Layout);
    };
    let span = &found.member.value.span;
    let new = format!("{}{original}{}", &text[..span.start], &text[span.end..]);
    check(
        &new,
        dialect,
        &with_member(&root.to_json(), path, &value.to_json()),
    )?;
    Ok(Some(new))
}

/// Takes back what a [`set`] put in: finds the bytes of `splice.inserted`
/// and puts `splice.removed` in their place.
///
/// The answer is the text as it was before that `set`, with whatever else
/// was changed since still in it. It is `None` when this cannot be done
/// soundly: the inserted bytes are not there exactly once, the member at
/// `path` is not among them, or what would be left is not the document
/// without that member. The caller then uses [`remove`].
pub fn undo(
    text: &str,
    path: &[&str],
    splice: &Splice,
    dialect: Dialect,
) -> Result<Option<String>, JsonError> {
    let tree = parse(text, dialect)?;
    let Some(root) = &tree.root else {
        return Ok(None);
    };
    let Some(found) = find(root, path)? else {
        return Ok(None);
    };
    if splice.inserted.is_empty() {
        return Ok(None);
    }
    let mut places = text.match_indices(splice.inserted.as_str());
    let (Some((at, _)), None) = (places.next(), places.next()) else {
        return Ok(None);
    };
    let end = at + splice.inserted.len();
    if found.member.start < at || found.member.value.span.end > end {
        return Ok(None);
    }
    let new = format!("{}{}{}", &text[..at], splice.removed, &text[end..]);

    // What may be left: the document without the member, or without the
    // objects around it as well, when they are empty without it. Those were
    // created together with the member.
    let mut left = match without_member(&root.to_json(), path) {
        Some(left) => left,
        None => return Ok(None),
    };
    let mut acceptable = vec![left.clone()];
    for depth in (1..path.len()).rev() {
        if !matches!(lookup(&left, &path[..depth]), Some(Json::Object(members)) if members.is_empty())
        {
            break;
        }
        match without_member(&left, &path[..depth]) {
            Some(pruned) => left = pruned,
            None => break,
        }
        acceptable.push(left.clone());
    }
    let Ok(new_tree) = parse(&new, dialect) else {
        return Ok(None);
    };
    let sound = match &new_tree.root {
        // Nothing is left at all: the file held nothing before.
        None => acceptable.len() == path.len() && left == Json::Object(Vec::new()),
        Some(new_root) => {
            let now = new_root.to_json();
            acceptable.iter().any(|json| json.same_as(&now))
        }
    };
    Ok(sound.then_some(new))
}

/// Adds `element` after the last element of the array that is the member at
/// `path`. Every other byte of the text stays as it is.
///
/// The answer is always [`Set::Added`]: an array may hold the same element
/// twice, so a caller that wants it once looks first, with [`get`]. When the
/// member is missing it is created, with the objects on the way to it, as
/// an array that holds just the element: that is [`set`]. A member that is
/// there and is not an array is [`JsonError::NotAnArray`].
pub fn append(
    text: &str,
    path: &[&str],
    element: &Json,
    dialect: Dialect,
) -> Result<Set, JsonError> {
    let tree = parse(text, dialect)?;
    let found = match &tree.root {
        Some(root) => find(root, path)?.map(|found| (root, found)),
        None => None,
    };
    let Some((root, found)) = found else {
        return set(text, path, &Json::Array(vec![element.clone()]), dialect);
    };
    let array = &found.member.value;
    let Kind::Array(elements) = &array.kind else {
        return Err(JsonError::NotAnArray {
            what: format!("the member {:?}", found.member.key),
        });
    };
    let layout = Layout::of(text, &tree);
    let (range, inserted) = layout.insert(array, &children_in(elements), New::element(element))?;
    let expected = with_element(&root.to_json(), path, element).ok_or(JsonError::Layout)?;
    added(text, range, inserted, dialect, &expected)
}

/// Takes the element at `index`, counted from 0, out of the array that is
/// the member at `path`, with the comma that went with it. `None` when
/// there is no such array or no such element. An array that is empty
/// afterwards stays.
pub fn remove_element(
    text: &str,
    path: &[&str],
    index: usize,
    dialect: Dialect,
) -> Result<Option<String>, JsonError> {
    let tree = parse(text, dialect)?;
    let Some(root) = &tree.root else {
        return Ok(None);
    };
    let Some(found) = find(root, path)? else {
        return Ok(None);
    };
    let array = &found.member.value;
    let Kind::Array(elements) = &array.kind else {
        return Ok(None);
    };
    if index >= elements.len() {
        return Ok(None);
    }
    let layout = Layout::of(text, &tree);
    let new = without(text, layout.cuts(array, &children_in(elements), index))?;
    let expected = without_element(&root.to_json(), path, index).ok_or(JsonError::Layout)?;
    check(&new, dialect, &expected)?;
    Ok(Some(new))
}

/// Takes back what an [`append`] put in: finds the bytes of
/// `splice.inserted` and puts `splice.removed` in their place.
///
/// The answer is the text as it was before that `append`, with whatever
/// else was changed since still in it. It is `None` when this cannot be
/// done soundly. The inserted bytes must be there, either once in the whole
/// text with the member at `path` among them, which is how an array that
/// was created with the element goes again ([`undo`]), or once inside the
/// array with exactly one of its elements among them. What is left must be
/// the document without that element. The caller then uses
/// [`remove_element`].
pub fn undo_append(
    text: &str,
    path: &[&str],
    splice: &Splice,
    dialect: Dialect,
) -> Result<Option<String>, JsonError> {
    if let Some(new) = undo(text, path, splice, dialect)? {
        return Ok(Some(new));
    }
    let tree = parse(text, dialect)?;
    let Some(root) = &tree.root else {
        return Ok(None);
    };
    let Some(found) = find(root, path)? else {
        return Ok(None);
    };
    let array = &found.member.value;
    let Kind::Array(elements) = &array.kind else {
        return Ok(None);
    };
    if splice.inserted.is_empty() {
        return Ok(None);
    }
    // The same bytes may be in another array as well, where the same
    // element was added. Only this array counts.
    let length = splice.inserted.len();
    let mut places = text
        .match_indices(splice.inserted.as_str())
        .filter_map(|(at, _)| {
            let end = at + length;
            if at <= array.span.start || end >= array.span.end {
                return None;
            }
            let mut among = elements.iter().enumerate().filter(|(_, element)| {
                at <= element.value.span.start && element.value.span.end <= end
            });
            match (among.next(), among.next()) {
                (Some((index, _)), None) => Some((at, index)),
                _ => None,
            }
        });
    let (Some((at, index)), None) = (places.next(), places.next()) else {
        return Ok(None);
    };
    let new = format!("{}{}{}", &text[..at], splice.removed, &text[at + length..]);
    let Some(expected) = without_element(&root.to_json(), path, index) else {
        return Ok(None);
    };
    Ok(check(&new, dialect, &expected).is_ok().then_some(new))
}

/// How much of the way to the member at `path` is missing in the text:
/// `Some(0)` when the text holds no document at all, `Some(k)` when the
/// member at `path[..k]` is the first that is not there, and `None` when
/// every member on the path is there.
///
/// [`set`] and [`append`] create what is missing. A caller asks this first,
/// to know which objects it created, so that it can take them out again
/// with [`prune`] and never one that was there (section 9: "a container
/// that `init` created").
pub fn first_missing(
    text: &str,
    path: &[&str],
    dialect: Dialect,
) -> Result<Option<usize>, JsonError> {
    let tree = parse(text, dialect)?;
    let Some(root) = &tree.root else {
        return Ok(Some(0));
    };
    let mut node = root;
    let mut what = "the document".to_owned();
    for (depth, key) in path.iter().enumerate() {
        let Kind::Object(members) = &node.kind else {
            return Err(JsonError::NotAnObject { what });
        };
        match member(members, key)? {
            Some((_, found)) => {
                node = &found.value;
                what = format!("the member {key:?}");
            }
            None => return Ok(Some(depth + 1)),
        }
    }
    Ok(None)
}

/// What [`prune`] left of a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pruned {
    /// The text, without what was taken out. It is the text as it was
    /// given when nothing was.
    Text(String),
    /// Nothing: the document itself was created, and holds nothing now.
    Nothing,
}

/// Takes out the objects and arrays that were created around something
/// that is gone again (section 9: "a container that `init` created and that
/// holds nothing else afterwards goes with them").
///
/// `path` names the innermost of them, and `from` says how far out they
/// were created, as [`first_missing`] counts: the member at `path[..from]`
/// is the outermost one, and `0` is the document itself. Starting with the
/// innermost, each goes when it holds nothing, not even a comment, and
/// with the first that holds something this stops. One that is further out
/// than `from` was there before, and stays whatever it holds.
pub fn prune(
    text: &str,
    path: &[&str],
    from: usize,
    dialect: Dialect,
) -> Result<Pruned, JsonError> {
    let mut text = text.to_owned();
    let mut depth = path.len();
    while depth >= from.max(1) {
        let here = &path[..depth];
        if !holds_nothing(&text, here, dialect)? {
            return Ok(Pruned::Text(text));
        }
        text = remove(&text, here, dialect)?.ok_or(JsonError::Layout)?;
        depth -= 1;
    }
    if from == 0 && holds_nothing(&text, &[], dialect)? {
        return Ok(Pruned::Nothing);
    }
    Ok(Pruned::Text(text))
}

/// True for a text whose document holds nothing: only white space, or one
/// object or array without a member, an element or a comment anywhere. A
/// file `init` created that is like this again holds nothing but what
/// `init` put there.
pub fn is_empty_document(text: &str, dialect: Dialect) -> bool {
    match parse(text, dialect) {
        Ok(Tree { root: None, .. }) => true,
        Ok(_) => holds_nothing(text, &[], dialect).unwrap_or(false),
        Err(_) => false,
    }
}

/// True when `text` holds the document `blank` holds, as [`Json::same_as`]
/// compares them, and no comment: a file that `init` created as `blank`
/// ([`JsonEntry::register_with_blank`]) that holds nothing else again,
/// however a tool has laid it out since. A `blank` without a document is
/// like no text.
fn is_blank(text: &str, blank: &str, dialect: Dialect) -> bool {
    let document = |text: &str| match parse(text, dialect) {
        Ok(Tree {
            root: Some(root),
            comments,
            ..
        }) if comments.is_empty() => Some(root.to_json()),
        _ => None,
    };
    match (document(text), document(blank)) {
        (Some(found), Some(blank)) => found.same_as(&blank),
        _ => false,
    }
}

/// True when the value at `path`, which is the document for an empty path,
/// is an object or an array with nothing in it, not even a comment. The
/// document also holds something when a comment stands beside it.
fn holds_nothing(text: &str, path: &[&str], dialect: Dialect) -> Result<bool, JsonError> {
    let tree = parse(text, dialect)?;
    let Some(root) = &tree.root else {
        return Ok(false);
    };
    let node = if path.is_empty() {
        root
    } else {
        match find(root, path)? {
            Some(found) => &found.member.value,
            None => return Ok(false),
        }
    };
    let empty = match &node.kind {
        Kind::Object(members) => members.is_empty(),
        Kind::Array(elements) => elements.is_empty(),
        Kind::Scalar(_) => false,
    };
    let commented = if path.is_empty() {
        !tree.comments.is_empty()
    } else {
        tree.comments
            .iter()
            .any(|comment| node.span.start <= comment.start && comment.end <= node.span.end)
    };
    Ok(empty && !commented)
}

/// The path of an object or an array as one line of JSON, for the record:
/// `["hooks","SessionStart"]`, and `[]` for the document.
pub fn path_line(path: &[&str]) -> String {
    let mut line = String::new();
    compact(&Json::strings(path), &mut line);
    line
}

/// Reads a line of [`path_line`] back: how many names it holds, when they
/// are the first names of `path`. `None` for a line that is anything else.
pub fn path_depth(line: &str, path: &[&str]) -> Option<usize> {
    let names = get(&format!("{{\"path\":{line}}}"), &["path"], Dialect::Json)
        .ok()
        .flatten()?;
    let names = names.as_array()?;
    let starts = names.len() <= path.len()
        && names
            .iter()
            .zip(path)
            .all(|(name, part)| name.as_str() == Some(*part));
    starts.then_some(names.len())
}

/// A whole document that holds just the member at `path` with `value`, one
/// member to a line, ending with a line feed. It is what a new file gets,
/// and what a person is given to paste.
pub fn document(path: &[&str], value: &Json) -> String {
    let layout = Layout {
        text: "",
        comments: &[],
        newline: "\n",
        unit: DEFAULT_UNIT.to_owned(),
    };
    let mut text = String::new();
    layout.pretty(
        &with_member(&Json::Object(Vec::new()), path, value),
        "",
        &mut text,
    );
    text.push('\n');
    text
}

fn added(
    text: &str,
    range: Range<usize>,
    inserted: String,
    dialect: Dialect,
    expected: &Json,
) -> Result<Set, JsonError> {
    let new = format!("{}{inserted}{}", &text[..range.start], &text[range.end..]);
    check(&new, dialect, expected)?;
    Ok(Set::Added {
        text: new,
        splice: Splice {
            inserted,
            removed: text[range].to_owned(),
        },
    })
}

/// The proof of an edit: the new text parses, and holds exactly `expected`.
fn check(new: &str, dialect: Dialect, expected: &Json) -> Result<(), JsonError> {
    match parse(new, dialect) {
        Ok(Tree {
            root: Some(root), ..
        }) if root.to_json().same_as(expected) => Ok(()),
        _ => Err(JsonError::Layout),
    }
}

/// `json` with the member at `path` set to `value`, and the objects on the
/// way created.
fn with_member(json: &Json, path: &[&str], value: &Json) -> Json {
    let Some((first, rest)) = path.split_first() else {
        return value.clone();
    };
    let mut members = match json {
        Json::Object(members) => members.clone(),
        _ => Vec::new(),
    };
    match members.iter_mut().find(|(name, _)| name == first) {
        Some((_, existing)) => *existing = with_member(existing, rest, value),
        None => members.push((
            (*first).to_owned(),
            with_member(&Json::Object(Vec::new()), rest, value),
        )),
    }
    Json::Object(members)
}

/// `json` without the member at `path`. `None` when there is none.
fn without_member(json: &Json, path: &[&str]) -> Option<Json> {
    let (first, rest) = path.split_first()?;
    let Json::Object(members) = json else {
        return None;
    };
    let index = members.iter().position(|(name, _)| name == first)?;
    let mut members = members.clone();
    if rest.is_empty() {
        members.remove(index);
    } else {
        members[index].1 = without_member(&members[index].1, rest)?;
    }
    Some(Json::Object(members))
}

/// The value at `path` in `json`.
fn lookup<'j>(json: &'j Json, path: &[&str]) -> Option<&'j Json> {
    path.iter().try_fold(json, |json, key| json.get(key))
}

/// `json` with `element` after the last element of the array at `path`.
/// `None` when there is no array there.
fn with_element(json: &Json, path: &[&str], element: &Json) -> Option<Json> {
    let Some(Json::Array(elements)) = lookup(json, path) else {
        return None;
    };
    let mut elements = elements.clone();
    elements.push(element.clone());
    Some(with_member(json, path, &Json::Array(elements)))
}

/// `json` without the element at `index` of the array at `path`. `None`
/// when there is none.
fn without_element(json: &Json, path: &[&str], index: usize) -> Option<Json> {
    let Some(Json::Array(elements)) = lookup(json, path) else {
        return None;
    };
    if index >= elements.len() {
        return None;
    }
    let mut elements = elements.clone();
    elements.remove(index);
    Some(with_member(json, path, &Json::Array(elements)))
}

/// `text` without the bytes of one or two cuts, which are in their order.
fn without(
    text: &str,
    (first, second): (Option<Range<usize>>, Range<usize>),
) -> Result<String, JsonError> {
    let mut new = String::with_capacity(text.len());
    let mut kept_from = 0;
    for cut in first.into_iter().chain([second]) {
        if cut.start < kept_from {
            return Err(JsonError::Layout);
        }
        new.push_str(&text[kept_from..cut.start]);
        kept_from = cut.end;
    }
    new.push_str(&text[kept_from..]);
    Ok(new)
}

// ----- The syntax tree -----

/// A parsed text: the value, and where its comments are.
struct Tree {
    /// The value. `None` for a text that holds only white space.
    root: Option<Node>,
    /// Where each comment is. A line comment ends before its line break.
    comments: Vec<Range<usize>>,
    /// How many bytes a byte order mark takes at the start.
    bom: usize,
}

/// One value, and the bytes it is written in.
struct Node {
    span: Range<usize>,
    kind: Kind,
}

enum Kind {
    Scalar(Json),
    Array(Vec<Element>),
    Object(Vec<Member>),
}

/// One element of an array.
struct Element {
    value: Node,
    /// Where the comma after it is, when there is one.
    comma: Option<usize>,
}

/// One member of an object.
struct Member {
    key: String,
    /// Where its name starts.
    start: usize,
    value: Node,
    /// Where the comma after it is, when there is one.
    comma: Option<usize>,
}

impl Node {
    fn to_json(&self) -> Json {
        match &self.kind {
            Kind::Scalar(json) => json.clone(),
            Kind::Array(elements) => Json::Array(
                elements
                    .iter()
                    .map(|element| element.value.to_json())
                    .collect(),
            ),
            Kind::Object(members) => Json::Object(
                members
                    .iter()
                    .map(|member| (member.key.clone(), member.value.to_json()))
                    .collect(),
            ),
        }
    }
}

/// The member `key` among `members`, with its place. A name that is there
/// twice is an error.
fn member<'t>(members: &'t [Member], key: &str) -> Result<Option<(usize, &'t Member)>, JsonError> {
    let mut found = None;
    for (index, member) in members.iter().enumerate() {
        if member.key == key {
            if found.is_some() {
                return Err(JsonError::Duplicate {
                    key: key.to_owned(),
                });
            }
            found = Some((index, member));
        }
    }
    Ok(found)
}

/// One thing in an object or an array, as the layout sees it: a member
/// with its name, or an element.
#[derive(Clone, Copy, Debug)]
struct Child {
    /// Where it starts: a member's name, or an element's value.
    start: usize,
    /// Where its value ends.
    end: usize,
    /// Where the comma after it is, when there is one.
    comma: Option<usize>,
}

/// The members of an object, as the layout sees them.
fn children_of(members: &[Member]) -> Vec<Child> {
    members
        .iter()
        .map(|member| Child {
            start: member.start,
            end: member.value.span.end,
            comma: member.comma,
        })
        .collect()
}

/// The elements of an array, as the layout sees them.
fn children_in(elements: &[Element]) -> Vec<Child> {
    elements
        .iter()
        .map(|element| Child {
            start: element.value.span.start,
            end: element.value.span.end,
            comma: element.comma,
        })
        .collect()
}

/// What is put into an object or an array: a member with its name, or an
/// element.
#[derive(Clone, Copy)]
struct New<'v> {
    key: Option<&'v str>,
    value: &'v Json,
}

impl<'v> New<'v> {
    fn member(key: &'v str, value: &'v Json) -> Self {
        Self {
            key: Some(key),
            value,
        }
    }

    fn element(value: &'v Json) -> Self {
        Self { key: None, value }
    }
}

/// A member that was found, and the object it is in.
struct Found<'t> {
    object: &'t Node,
    members: &'t [Member],
    index: usize,
    member: &'t Member,
}

/// The member at `path` under `root`. `None` when it, or anything on the
/// way to it, is not there or is not an object.
fn find<'t>(root: &'t Node, path: &[&str]) -> Result<Option<Found<'t>>, JsonError> {
    let Some((last, parents)) = path.split_last() else {
        return Ok(None);
    };
    let mut node = root;
    for key in parents {
        let Kind::Object(members) = &node.kind else {
            return Ok(None);
        };
        match member(members, key)? {
            Some((_, found)) => node = &found.value,
            None => return Ok(None),
        }
    }
    let Kind::Object(members) = &node.kind else {
        return Ok(None);
    };
    Ok(member(members, last)?.map(|(index, member)| Found {
        object: node,
        members,
        index,
        member,
    }))
}

struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    dialect: Dialect,
    comments: Vec<Range<usize>>,
}

fn parse(text: &str, dialect: Dialect) -> Result<Tree, JsonError> {
    let bom = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let mut parser = Parser {
        text,
        bytes: text.as_bytes(),
        pos: bom,
        dialect,
        comments: Vec::new(),
    };
    parser.skip_trivia()?;
    if parser.pos == text.len() {
        if !parser.comments.is_empty() {
            // Writing a document here would lose the comments.
            return Err(parser.error("comments and no value"));
        }
        return Ok(Tree {
            root: None,
            comments: Vec::new(),
            bom,
        });
    }
    let root = parser.value(0)?;
    parser.skip_trivia()?;
    if parser.pos != text.len() {
        return Err(parser.error("something after the end of the document"));
    }
    Ok(Tree {
        root: Some(root),
        comments: parser.comments,
        bom,
    })
}

impl Parser<'_> {
    fn error(&self, what: &'static str) -> JsonError {
        let before = &self.text[..self.pos.min(self.text.len())];
        let line_start = before.rfind('\n').map_or(0, |at| at + 1);
        JsonError::Syntax {
            what,
            line: before.matches('\n').count() + 1,
            column: before[line_start..].chars().count() + 1,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    /// Passes over white space and, in JSONC, comments.
    fn skip_trivia(&mut self) -> Result<(), JsonError> {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\n' | b'\r') => self.pos += 1,
                Some(b'/') if self.dialect == Dialect::Jsonc => {
                    let start = self.pos;
                    match self.bytes.get(self.pos + 1) {
                        Some(b'/') => {
                            let end = self.text[start..]
                                .find('\n')
                                .map_or(self.text.len(), |at| start + at);
                            self.pos = end;
                            let end = if self.bytes[end - 1] == b'\r' {
                                end - 1
                            } else {
                                end
                            };
                            self.comments.push(start..end);
                        }
                        Some(b'*') => {
                            let Some(at) = self.text[start + 2..].find("*/") else {
                                return Err(self.error("a comment that does not end"));
                            };
                            self.pos = start + 2 + at + 2;
                            self.comments.push(start..self.pos);
                        }
                        _ => return Err(self.error("a character that does not belong")),
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Node, JsonError> {
        if depth > MAX_DEPTH {
            return Err(self.error("nesting that is too deep"));
        }
        let start = self.pos;
        let scalar = match self.peek() {
            Some(b'{') => return self.object(depth),
            Some(b'[') => return self.array(depth),
            Some(b'"') => Json::String(self.string()?),
            Some(b'-' | b'0'..=b'9') => {
                self.number()?;
                Json::Number(self.text[start..self.pos].to_owned())
            }
            Some(b't') => self.word("true", Json::Bool(true))?,
            Some(b'f') => self.word("false", Json::Bool(false))?,
            Some(b'n') => self.word("null", Json::Null)?,
            Some(_) => return Err(self.error("a character where a value should be")),
            None => return Err(self.error("the end of the text where a value should be")),
        };
        Ok(Node {
            span: start..self.pos,
            kind: Kind::Scalar(scalar),
        })
    }

    fn word(&mut self, word: &str, json: Json) -> Result<Json, JsonError> {
        if self.text[self.pos..].starts_with(word) {
            self.pos += word.len();
            Ok(json)
        } else {
            Err(self.error("a word that is not true, false or null"))
        }
    }

    fn object(&mut self, depth: usize) -> Result<Node, JsonError> {
        let start = self.pos;
        self.pos += 1;
        let mut members: Vec<Member> = Vec::new();
        loop {
            self.skip_trivia()?;
            let after_comma = members.last().is_some_and(|last| last.comma.is_some());
            match self.peek() {
                Some(b'}') => {
                    if after_comma && self.dialect == Dialect::Json {
                        return Err(self.error("a comma before the closing brace"));
                    }
                    self.pos += 1;
                    return Ok(Node {
                        span: start..self.pos,
                        kind: Kind::Object(members),
                    });
                }
                Some(b'"') => {
                    if !members.is_empty() && !after_comma {
                        return Err(self.error("a member where a comma should be"));
                    }
                    let key_start = self.pos;
                    let key = self.string()?;
                    self.skip_trivia()?;
                    if self.peek() != Some(b':') {
                        return Err(self.error("no colon after a member's name"));
                    }
                    self.pos += 1;
                    self.skip_trivia()?;
                    let value = self.value(depth + 1)?;
                    self.skip_trivia()?;
                    let comma = (self.peek() == Some(b',')).then_some(self.pos);
                    if comma.is_some() {
                        self.pos += 1;
                    }
                    members.push(Member {
                        key,
                        start: key_start,
                        value,
                        comma,
                    });
                }
                Some(_) => {
                    return Err(self.error("a character where a member or a brace should be"));
                }
                None => return Err(self.error("the end of the text inside an object")),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Node, JsonError> {
        let start = self.pos;
        self.pos += 1;
        let mut elements: Vec<Element> = Vec::new();
        loop {
            self.skip_trivia()?;
            let after_comma = elements.last().is_some_and(|last| last.comma.is_some());
            match self.peek() {
                Some(b']') => {
                    if after_comma && self.dialect == Dialect::Json {
                        return Err(self.error("a comma before the closing bracket"));
                    }
                    self.pos += 1;
                    return Ok(Node {
                        span: start..self.pos,
                        kind: Kind::Array(elements),
                    });
                }
                Some(_) => {
                    if !elements.is_empty() && !after_comma {
                        return Err(self.error("an element where a comma should be"));
                    }
                    let value = self.value(depth + 1)?;
                    self.skip_trivia()?;
                    let comma = (self.peek() == Some(b',')).then_some(self.pos);
                    if comma.is_some() {
                        self.pos += 1;
                    }
                    elements.push(Element { value, comma });
                }
                None => return Err(self.error("the end of the text inside an array")),
            }
        }
    }

    /// Reads a string, from its opening quote to its closing one.
    fn string(&mut self) -> Result<String, JsonError> {
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(ch) = self.text[self.pos..].chars().next() else {
                return Err(self.error("a string that does not end"));
            };
            match ch {
                '"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                '\\' => {
                    self.pos += 1;
                    out.push(self.escape()?);
                }
                ch if u32::from(ch) < 0x20 => {
                    return Err(self.error("a control character inside a string"));
                }
                ch => {
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
    }

    /// Reads what follows a backslash.
    fn escape(&mut self) -> Result<char, JsonError> {
        let Some(byte) = self.peek() else {
            return Err(self.error("a string that does not end"));
        };
        let ch = match byte {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => {
                self.pos += 1;
                let first = self.hex4()?;
                let code = match first {
                    0xD800..0xDC00 => {
                        // The first half of a pair: the second must follow.
                        if !self.text[self.pos..].starts_with("\\u") {
                            return Err(self.error("half of a surrogate pair"));
                        }
                        self.pos += 2;
                        let second = self.hex4()?;
                        if !(0xDC00..0xE000).contains(&second) {
                            return Err(self.error("half of a surrogate pair"));
                        }
                        0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
                    }
                    0xDC00..0xE000 => return Err(self.error("half of a surrogate pair")),
                    other => other,
                };
                return char::from_u32(code).ok_or_else(|| self.error("half of a surrogate pair"));
            }
            _ => return Err(self.error("an escape that JSON does not have")),
        };
        self.pos += 1;
        Ok(ch)
    }

    fn hex4(&mut self) -> Result<u32, JsonError> {
        let digits = self
            .text
            .get(self.pos..self.pos + 4)
            .filter(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .and_then(|digits| u32::from_str_radix(digits, 16).ok());
        match digits {
            Some(code) => {
                self.pos += 4;
                Ok(code)
            }
            None => Err(self.error("a \\u escape without four hex digits")),
        }
    }

    fn digits(&mut self) -> Result<(), JsonError> {
        if !matches!(self.peek(), Some(b'0'..=b'9')) {
            return Err(self.error("a number that is not written as JSON writes one"));
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        Ok(())
    }

    fn number(&mut self) -> Result<(), JsonError> {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        if self.peek() == Some(b'0') {
            self.pos += 1;
        } else {
            self.digits()?;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.digits()?;
        }
        Ok(())
    }
}

// ----- Writing -----

/// A string as JSON writes it, in quotes.
fn quote(text: &str) -> String {
    serde_json::Value::String(text.to_owned()).to_string()
}

/// A value on one line: `{"a": 1, "b": ["x", "y"]}`.
fn compact(value: &Json, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Number(number) => out.push_str(number),
        Json::String(text) => out.push_str(&quote(text)),
        Json::Array(elements) => {
            out.push('[');
            for (index, element) in elements.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                compact(element, out);
            }
            out.push(']');
        }
        Json::Object(members) => {
            out.push('{');
            for (index, (key, member)) in members.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                out.push_str(&quote(key));
                out.push_str(": ");
                compact(member, out);
            }
            out.push('}');
        }
    }
}

/// What is known of how a text is laid out, for writing into it.
struct Layout<'a> {
    text: &'a str,
    comments: &'a [Range<usize>],
    /// The line ending the text uses.
    newline: &'static str,
    /// One step of indentation.
    unit: String,
}

impl<'a> Layout<'a> {
    fn of(text: &'a str, tree: &'a Tree) -> Self {
        let newline = match text.find('\n') {
            Some(at) if at > 0 && text.as_bytes()[at - 1] == b'\r' => "\r\n",
            _ => "\n",
        };
        let mut layout = Self {
            text,
            comments: &tree.comments,
            newline,
            unit: DEFAULT_UNIT.to_owned(),
        };
        if let Some(unit) = tree.root.as_ref().and_then(|root| layout.unit_under(root)) {
            layout.unit = unit;
        }
        layout
    }

    /// The indentation step the text shows: by how much the first thing in
    /// an object or an array, when it starts its line, is indented more
    /// than the line that opens it.
    fn unit_under(&self, node: &Node) -> Option<String> {
        let children: Vec<(usize, &Node)> = match &node.kind {
            Kind::Scalar(_) => return None,
            Kind::Array(elements) => elements
                .iter()
                .map(|element| (element.value.span.start, &element.value))
                .collect(),
            Kind::Object(members) => members
                .iter()
                .map(|member| (member.start, &member.value))
                .collect(),
        };
        if let Some((start, _)) = children.first()
            && self.first_on_line(*start)
        {
            let outer = self.indent_at(node.span.start);
            let inner = self.indent_at(*start);
            if inner.len() > outer.len() && inner.starts_with(outer) {
                return Some(inner[outer.len()..].to_owned());
            }
        }
        children
            .iter()
            .find_map(|(_, child)| self.unit_under(child))
    }

    fn line_start(&self, pos: usize) -> usize {
        self.text[..pos].rfind('\n').map_or(0, |at| at + 1)
    }

    /// The spaces and tabs the line of `pos` starts with.
    fn indent_at(&self, pos: usize) -> &'a str {
        let start = self.line_start(pos);
        let length = self.text[start..]
            .bytes()
            .take_while(|byte| matches!(byte, b' ' | b'\t'))
            .count();
        &self.text[start..start + length]
    }

    /// True when nothing but spaces and tabs comes before `pos` on its line.
    fn first_on_line(&self, pos: usize) -> bool {
        self.text[self.line_start(pos)..pos]
            .bytes()
            .all(|byte| matches!(byte, b' ' | b'\t'))
    }

    fn in_comment(&self, pos: usize) -> bool {
        self.comments.iter().any(|comment| comment.contains(&pos))
    }

    /// The first line break in `from..limit` that is not inside a comment:
    /// where it starts, and where the next line starts.
    fn line_break(&self, from: usize, limit: usize) -> Option<(usize, usize)> {
        let bytes = self.text.as_bytes();
        (from..limit)
            .find(|at| bytes[*at] == b'\n' && !self.in_comment(*at))
            .map(|at| {
                let start = if at > from && bytes[at - 1] == b'\r' {
                    at - 1
                } else {
                    at
                };
                (start, at + 1)
            })
    }

    /// True when `range` holds only white space, apart from the one byte at
    /// `but`.
    fn only_space(&self, range: Range<usize>, but: Option<usize>) -> bool {
        let bytes = self.text.as_bytes();
        range
            .into_iter()
            .all(|at| Some(at) == but || matches!(bytes[at], b' ' | b'\t' | b'\n' | b'\r'))
    }

    /// A value written one member to a line, as it stands after `indent`.
    /// An array of plain values stays on one line.
    fn pretty(&self, value: &Json, indent: &str, out: &mut String) {
        let nested = |element: &Json| matches!(element, Json::Array(_) | Json::Object(_));
        let inner = format!("{indent}{}", self.unit);
        match value {
            Json::Object(members) if !members.is_empty() => {
                out.push('{');
                for (index, (key, member)) in members.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(self.newline);
                    out.push_str(&inner);
                    out.push_str(&quote(key));
                    out.push_str(": ");
                    self.pretty(member, &inner, out);
                }
                out.push_str(self.newline);
                out.push_str(indent);
                out.push('}');
            }
            Json::Array(elements) if elements.iter().any(nested) => {
                out.push('[');
                for (index, element) in elements.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(self.newline);
                    out.push_str(&inner);
                    self.pretty(element, &inner, out);
                }
                out.push_str(self.newline);
                out.push_str(indent);
                out.push(']');
            }
            plain => compact(plain, out),
        }
    }

    /// A member or an element on a line of its own: the line break, the
    /// indentation, the name when it has one, and the value.
    fn child_line(&self, indent: &str, new: New<'_>) -> String {
        let mut line = format!("{}{indent}", self.newline);
        if let Some(key) = new.key {
            line.push_str(&quote(key));
            line.push_str(": ");
        }
        self.pretty(new.value, indent, &mut line);
        line
    }

    /// Where to put a new member into an object, or a new element into an
    /// array, and what to put there: the bytes to replace and the bytes
    /// that replace them. `children` are the members or elements that are
    /// there.
    fn insert(
        &self,
        container: &Node,
        children: &[Child],
        new: New<'_>,
    ) -> Result<(Range<usize>, String), JsonError> {
        let open = container.span.start;
        let close = container.span.end - 1;
        let Some(last) = children.last() else {
            return self.insert_into_empty(open, close, new);
        };
        let end = last.end;
        match self.line_break(end, close) {
            // One member to a line: the new one follows the last one's line.
            Some((line_end, _)) => {
                let indent = if self.first_on_line(last.start) {
                    self.indent_at(last.start).to_owned()
                } else {
                    format!("{}{}", self.indent_at(open), self.unit)
                };
                let line = self.child_line(&indent, new);
                match last.comma {
                    // The object has a comma after its last member, and
                    // keeps having one.
                    Some(comma) if comma < line_end => Ok((line_end..line_end, format!("{line},"))),
                    // A comma on a line of its own is not written around.
                    Some(_) => Err(JsonError::Layout),
                    // The last member gets its comma, before whatever
                    // comment ends its line.
                    None => {
                        let tail = &self.text[end..line_end];
                        Ok((end..line_end, format!(",{tail}{line}")))
                    }
                }
            }
            // Everything on one line: the new member joins it.
            None => {
                let mut written = String::new();
                if let Some(key) = new.key {
                    written.push_str(&quote(key));
                    written.push_str(": ");
                }
                compact(new.value, &mut written);
                match last.comma {
                    Some(comma) => Ok((comma + 1..comma + 1, format!(" {written},"))),
                    None => Ok((end..end, format!(", {written}"))),
                }
            }
        }
    }

    /// [`Layout::insert`] for an object without members, or an array
    /// without elements.
    fn insert_into_empty(
        &self,
        open: usize,
        close: usize,
        new: New<'_>,
    ) -> Result<(Range<usize>, String), JsonError> {
        if self.line_break(open + 1, close).is_none() {
            // `{}`, or with spaces or a comment in it: it is opened up.
            let outer = self.indent_at(open);
            let mut written = self.child_line(&format!("{outer}{}", self.unit), new);
            written.push_str(self.newline);
            written.push_str(outer);
            return if self.only_space(open + 1..close, None) {
                Ok((open + 1..close, written))
            } else {
                Ok((close..close, written))
            };
        }
        // The braces are on lines of their own already, perhaps with
        // comments between them: the member goes on a new line before the
        // closing brace.
        if !self.first_on_line(close) {
            return Err(JsonError::Layout);
        }
        let bytes = self.text.as_bytes();
        let line = self.line_start(close);
        let at = if line >= 2 && bytes[line - 2] == b'\r' {
            line - 2
        } else {
            line - 1
        };
        let indent = format!("{}{}", self.indent_at(close), self.unit);
        Ok((at..at, self.child_line(&indent, new)))
    }

    /// The bytes to cut to take the member at `index` out of an object, or
    /// the element at `index` out of an array: one run of them, or two, in
    /// their order. `members` are the members or elements that are there.
    fn cuts(
        &self,
        container: &Node,
        members: &[Child],
        index: usize,
    ) -> (Option<Range<usize>>, Range<usize>) {
        let bytes = self.text.as_bytes();
        let open = container.span.start;
        let close = container.span.end - 1;
        let member = &members[index];
        let end = member.end;
        let previous = index.checked_sub(1).map(|before| &members[before]);
        let is_last = index + 1 == members.len();

        // The only member, with nothing but white space around it: the
        // object closes up to `{}`.
        if members.len() == 1
            && self.only_space(open + 1..member.start, None)
            && self.only_space(end..close, member.comma)
        {
            return (None, open + 1..close);
        }

        // A member that has its lines to itself goes with its lines. When
        // it is the last one and has no comma, the comma of the member
        // before it goes too.
        if self.first_on_line(member.start)
            && let Some((line_end, next_line)) = self.line_break(end, close)
            && self.only_space(end..line_end, member.comma)
            && member.comma.is_none_or(|comma| comma < line_end)
        {
            let comma_before = match member.comma {
                Some(_) => None,
                None => previous.and_then(|previous| previous.comma),
            };
            return (
                comma_before.map(|comma| comma..comma + 1),
                self.line_start(member.start)..next_line,
            );
        }

        // A member that shares its line: the member, and one comma.
        let spaces_before = |mut at: usize, floor: usize| {
            while at > floor && matches!(bytes[at - 1], b' ' | b'\t') {
                at -= 1;
            }
            at
        };
        match (member.comma, previous.and_then(|previous| previous.comma)) {
            // Its own comma goes with it. For a last member the space
            // before it goes, and for any other the space after it.
            (Some(comma), before) if self.only_space(end..comma, None) => {
                if is_last {
                    let floor = before.map_or(open + 1, |before| before + 1);
                    (None, spaces_before(member.start, floor)..comma + 1)
                } else {
                    let mut stop = comma + 1;
                    while stop < close && matches!(bytes[stop], b' ' | b'\t') {
                        stop += 1;
                    }
                    (None, member.start..stop)
                }
            }
            (Some(comma), _) => (Some(member.start..end), comma..comma + 1),
            // The last member, without a comma: the comma before it goes.
            (None, Some(before)) if self.only_space(before + 1..member.start, None) => {
                (None, before..end)
            }
            (None, Some(before)) => (Some(before..before + 1), member.start..end),
            (None, None) => (None, member.start..end),
        }
    }
}

// ----- One entry of one file -----

/// One entry of one JSON file of a tool: the member at `path` in `file`.
///
/// It is what an adapter that edits a JSON file is made of: `register` is
/// [`JsonEntry::register`] with the entry's value, `unregister` is
/// [`JsonEntry::unregister`], and `verify` reads with
/// [`JsonEntry::lookup`].
#[derive(Clone, Debug)]
pub struct JsonEntry<'a> {
    /// The adapter's name, under which the record is kept.
    pub tool: &'a str,
    /// The file.
    pub file: PathBuf,
    /// Where the entry is: a member of the document, a member of that, and
    /// so on. A name is taken whole, also when it holds a dot.
    pub path: &'a [&'a str],
    /// The grammar the file is read with.
    pub dialect: Dialect,
}

/// What the record says [`JsonEntry::register`] wrote: see
/// [`JsonEntry::written`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    /// The file the entry was written to.
    pub file: PathBuf,
    /// The value that was written. `None` when the record does not hold it
    /// in a form that can be read.
    pub value: Option<Json>,
}

/// What [`JsonEntry::lookup`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// The file is not there.
    NoFile,
    /// The file is there and cannot be read as its dialect. The text says
    /// why.
    Unreadable(String),
    /// The file has no such member.
    NoEntry,
    /// The member's value.
    Entry(Json),
}

impl JsonEntry<'_> {
    /// Reads the entry. Nothing is changed.
    pub fn lookup(&self, env: &Env) -> Result<Lookup, AdapterError> {
        let Some(bytes) = env.read(&self.file)? else {
            return Ok(Lookup::NoFile);
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(Lookup::Unreadable(NOT_TEXT.to_owned()));
        };
        Ok(match get(&text, self.path, self.dialect) {
            Ok(Some(value)) => Lookup::Entry(value),
            Ok(None) => Lookup::NoEntry,
            Err(error) => Lookup::Unreadable(error.to_string()),
        })
    }

    /// Makes `value` the entry.
    ///
    /// - An entry that says the same already is left as it is, and the file
    ///   is not written.
    /// - A file that is missing is created with just the entry.
    /// - An entry that says something else and that the record says `init`
    ///   wrote here, and that still holds what `init` wrote
    ///   ([`still_inits`]), is replaced: [`Change::Replaced`]. The file is first
    ///   taken back to what it was before that entry, where the bytes that
    ///   were put in are still found, so that taking the new entry out
    ///   again gives the file as it was before `init`.
    /// - An entry that says something else and that `init` did not write,
    ///   or wrote and the person changed since, is replaced when the file's
    ///   backup holds it, and the answer names the backup:
    ///   [`Change::ReplacedAfterBackup`]. The record keeps the bytes of its
    ///   value, for [`JsonEntry::unregister`] to put back. Where no backup
    ///   can hold it ([`Env::keeps`]), the file is left untouched.
    /// - A file that cannot be read as its dialect is left untouched, and so
    ///   is one that is no longer what was read, each of [`ATTEMPTS`] times.
    ///
    /// Where the file is left untouched the answer is [`Change::Manual`]
    /// with the entry to paste.
    pub fn register(&self, env: &Env, value: &Json) -> Result<Change, AdapterError> {
        self.register_with_blank(env, value, "")
    }

    /// [`JsonEntry::register`] for a tool that reads a file of its own only
    /// when it holds more than the entry: a file that is missing is created
    /// as `blank`, with the entry added to it. Muse Code fails while its
    /// settings do not hold `"schema_version": 1` (section 9).
    ///
    /// `blank` is a whole document. [`JsonEntry::unregister_with_blank`]
    /// takes a file that `init` created away again when it holds nothing
    /// else than `blank`.
    pub fn register_with_blank(
        &self,
        env: &Env,
        value: &Json,
        blank: &str,
    ) -> Result<Change, AdapterError> {
        for _ in 0..ATTEMPTS {
            let read = env.read(&self.file)?;
            let text = match read.as_deref().map(std::str::from_utf8) {
                None => blank,
                Some(Ok(text)) => text,
                Some(Err(_)) => return Ok(self.manual(NOT_TEXT.to_owned(), value)),
            };
            let before = env.record().get(self.tool)?;
            let mine = self.remembered_in(before.as_ref());
            let found = match get(text, self.path, self.dialect) {
                Ok(found) => found,
                Err(error) => return Ok(self.manual(error.to_string(), value)),
            };
            let planned = match (&found, &mine) {
                (Some(found), _) if found.same_as(value) => return Ok(Change::AlreadyRight),
                (Some(found), Some(mine)) if mine.holds(found) => {
                    self.replaced(text, value, mine, false)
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
                        return Ok(self.manual(reason, value));
                    };
                    self.replaced(text, value, &Remembered::default(), true)
                        .map(|plan| Plan {
                            change: Change::ReplacedAfterBackup(vec![backup]),
                            ..plan
                        })
                }
                (None, mine) => self.added(text, value, mine.as_ref()),
            };
            let plan = match planned {
                Ok(plan) => plan,
                Err(error) => return Ok(self.manual(error.to_string(), value)),
            };
            // The record first: what is written is then always known.
            self.remember(env, before.as_ref(), &plan, value)?;
            if self.write(env, read.as_deref(), &plan.text, before.as_ref())? {
                return Ok(plan.change);
            }
            // The file is no longer what was read: once more, from what it
            // holds now.
        }
        Ok(self.manual(KEEPS_CHANGING.to_owned(), value))
    }

    /// The plan for a text that does not hold the entry: it is added, and
    /// what is created around it is noted. `mine` is what the record holds
    /// of an entry `init` wrote here before and that is gone.
    fn added(
        &self,
        text: &str,
        value: &Json,
        mine: Option<&Remembered>,
    ) -> Result<Plan, JsonError> {
        // An object that is missing now is created now. One that `init`
        // created before and that is still there is still `init`'s.
        let missing =
            first_missing(text, self.path, self.dialect)?.filter(|depth| *depth < self.path.len());
        let earlier = mine.and_then(|mine| mine.created);
        let created = match (missing, earlier) {
            (Some(now), Some(then)) => Some(now.min(then)),
            (now, then) => now.or(then),
        };
        match set(text, self.path, value, self.dialect)? {
            Set::Added { text, splice } => Ok(Plan {
                text,
                splice: Some(splice),
                created,
                replaced: None,
                change: Change::Added,
            }),
            Set::Unchanged | Set::Replaced { .. } => Err(JsonError::Layout),
        }
    }

    /// The plan for a text that holds another entry under the name. Where
    /// the bytes `mine` says were put in are still there, they come out
    /// first and the entry is added anew. Otherwise the value is replaced
    /// where it stands.
    ///
    /// `persons` says that the entry is the person's own. The bytes of its
    /// value are then kept for the record (section 9: "The record keeps
    /// what was replaced"). An entry `init` wrote itself is not kept: the
    /// record goes on keeping what `mine` holds, the person's entry that
    /// the first of `init`'s took the place of, so that a second `init`
    /// does not lose it.
    fn replaced(
        &self,
        text: &str,
        value: &Json,
        mine: &Remembered,
        persons: bool,
    ) -> Result<Plan, JsonError> {
        let original = match &mine.splice {
            Some(splice) => undo(text, self.path, splice, self.dialect)?,
            None => None,
        };
        if let Some(original) = original
            && let Ok(plan) = self.added(&original, value, None)
        {
            return Ok(Plan {
                change: Change::Replaced,
                ..plan
            });
        }
        match set(text, self.path, value, self.dialect)? {
            Set::Replaced { text, replaced } => Ok(Plan {
                text,
                // An entry that replaced one that was there has no bytes
                // that were put in beside the others.
                splice: None,
                created: mine.created,
                replaced: if persons {
                    Some(replaced)
                } else {
                    mine.replaced.clone()
                },
                change: Change::Replaced,
            }),
            Set::Unchanged | Set::Added { .. } => Err(JsonError::Layout),
        }
    }

    /// Why an entry `init` wrote and the person changed since is left as it
    /// is: nothing would hold what the person put there.
    fn changed_since(&self) -> String {
        format!(
            "the entry named {} was changed since `handoff init` wrote it, and no backup can hold \
             what it holds now: {} holds the file as it was before `handoff init`, and a backup \
             is never replaced. It is left as it is: put this entry in its place yourself, or \
             delete it and run `handoff init` again",
            self.path.last().copied().unwrap_or_default(),
            super::env::backup_of(&self.file).display()
        )
    }

    /// Why an entry of the person's own is not replaced: nothing would hold
    /// it.
    fn not_kept(&self) -> String {
        format!(
            "an entry named {} is there that `handoff init` did not write, and no backup can hold \
             it: {} is from an earlier change, and a backup is never replaced. Move that backup \
             away and run `handoff init` again, or put this entry in the place of the other one \
             yourself",
            self.path.last().copied().unwrap_or_default(),
            super::env::backup_of(&self.file).display()
        )
    }

    /// Takes the entry out: exactly the bytes [`JsonEntry::register`] put
    /// in when they are still there, and the member with its comma
    /// otherwise.
    ///
    /// Where the record keeps an entry of the person's own that `register`
    /// replaced, its bytes go back where the value of `init`'s entry
    /// stands, and the answer is [`Change::PutBack`] (section 9: "`init
    /// --remove` puts it back in the place of what `init` wrote: the same
    /// bytes in a file `init` edits"). A file nobody changed in between is
    /// then byte for byte what it was before `init`. Where `init`'s entry
    /// is gone, nothing is put back: nothing stands in its place.
    ///
    /// What `register` created around the entry goes with it when it holds
    /// nothing else: an object that the record says was created, and the
    /// file itself when `init` created it ([`Env::created`]). An object
    /// that was there before stays, also when it is empty. Afterwards the
    /// backup is deleted when the file is again what it holds
    /// ([`Env::done_with`]).
    ///
    /// An entry the record says `init` wrote here, and that the person has
    /// changed since so that it no longer holds what `init` wrote
    /// ([`still_inits`]), is the person's: it is left as it is, the record
    /// no longer names it, and the answer is [`Change::Manual`], which says
    /// so (section 9: "a part a person had in place stays").
    pub fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        self.unregister_with_blank(env, "")
    }

    /// [`JsonEntry::unregister`] for an entry that
    /// [`JsonEntry::register_with_blank`] wrote: a file that `init` created
    /// goes when it holds nothing but `blank` again, as well as when it
    /// holds nothing at all (section 9: "a file that did not exist does not
    /// exist").
    pub fn unregister_with_blank(&self, env: &Env, blank: &str) -> Result<Change, AdapterError> {
        let removal = |reason: String| {
            Change::Manual(Manual {
                place: self.file.display().to_string(),
                reason,
                entry: format!("the member {}", self.path.join(" > ")),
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
            // Section 9: "a part a person had in place stays". An entry
            // `init` wrote here and the person changed since is theirs now:
            // it stays, and the record no longer says it is `init`'s.
            if let Some(mine) = &mine
                && let Ok(Some(found)) = get(text, self.path, self.dialect)
                && !mine.holds(&found)
            {
                env.done_with(&self.file)?;
                self.forget(env)?;
                return Ok(removal(format!(
                    "the entry named {} was changed since `handoff init` wrote it, so it is left \
                     as it is: delete it yourself if it is not yours",
                    self.path.last().copied().unwrap_or_default()
                )));
            }
            let mine = mine.unwrap_or_default();
            // Section 9: what `init` replaced is put back in the place of
            // what `init` wrote.
            let put_back = match &mine.replaced {
                Some(original) => put_back(text, self.path, original, self.dialect),
                None => Ok(None),
            };
            let planned = match put_back {
                Ok(Some(new)) => Ok(Some((new, Change::PutBack))),
                Ok(None) => self
                    .taken_out(text, &mine)
                    .map(|new| new.map(|new| (new, Change::Removed)))
                    .map_err(|error| error.to_string()),
                // The file is left as it is, with `init`'s entry in it.
                Err(error) => Err(format!(
                    "the entry named {} that was there before `handoff init` cannot be put \
                     back: {error}. The file is left as it is, and {} holds it as it was before \
                     `handoff init`",
                    self.path.last().copied().unwrap_or_default(),
                    super::env::backup_of(&self.file).display()
                )),
            };
            let (new, change) = match planned {
                Ok(Some(planned)) => planned,
                Ok(None) => {
                    env.done_with(&self.file)?;
                    self.forget(env)?;
                    return Ok(Change::NothingToRemove);
                }
                Err(reason) => return Ok(removal(reason)),
            };
            // Section 9: a file that `init` created and that holds nothing
            // else afterwards goes too.
            let left_blank =
                is_empty_document(&new, self.dialect) || is_blank(&new, blank, self.dialect);
            let done = if env.created(&self.file)? && left_blank {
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

    /// [`JsonEntry::unregister`] for the file the record says `register`
    /// wrote the entry to, when that is another file than this one: a
    /// variable of the tool, such as `GEMINI_CLI_HOME`, named another
    /// folder then (section 9: "`init --remove` deletes exactly those
    /// parts, and a part a person had in place stays"). This file is then
    /// not touched.
    ///
    /// It is for a tool that reads one file. Amp's adapter, which looks at
    /// two, decides for each by [`JsonEntry::written`] itself.
    pub fn unregister_where_written(&self, env: &Env) -> Result<Change, AdapterError> {
        self.unregister_where_written_with_blank(env, "")
    }

    /// [`JsonEntry::unregister_where_written`] for an entry that
    /// [`JsonEntry::register_with_blank`] wrote: see
    /// [`JsonEntry::unregister_with_blank`].
    pub fn unregister_where_written_with_blank(
        &self,
        env: &Env,
        blank: &str,
    ) -> Result<Change, AdapterError> {
        match self.written(env)? {
            Some(written) if written.file != self.file => JsonEntry {
                file: written.file,
                ..self.clone()
            }
            .unregister_with_blank(env, blank),
            _ => self.unregister_with_blank(env, blank),
        }
    }

    /// `text` without the entry and without what was created around it and
    /// holds nothing else. `None` when there is nothing of that to take
    /// out.
    fn taken_out(&self, text: &str, mine: &Remembered) -> Result<Option<String>, JsonError> {
        if let Some(splice) = &mine.splice
            && let Some(original) = undo(text, self.path, splice, self.dialect)?
        {
            return Ok(Some(original));
        }
        let without = remove(text, self.path, self.dialect)?;
        let Some(from) = mine.created else {
            return Ok(without);
        };
        let parents = &self.path[..self.path.len().saturating_sub(1)];
        let pruned = prune(
            without.as_deref().unwrap_or(text),
            parents,
            from,
            self.dialect,
        )?;
        Ok(match pruned {
            // The document itself was created in a file that held nothing:
            // the file holds what it held then.
            Pruned::Nothing => Some(
                mine.splice
                    .as_ref()
                    .map(|splice| splice.removed.clone())
                    .filter(|removed| is_empty_document(removed, self.dialect))
                    .unwrap_or_default(),
            ),
            Pruned::Text(pruned) if pruned == text => None,
            Pruned::Text(pruned) => Some(pruned),
        })
    }

    /// The text a person pastes: a whole document with just the entry.
    pub fn snippet(&self, value: &Json) -> String {
        document(self.path, value)
    }

    fn manual(&self, reason: String, value: &Json) -> Change {
        Change::Manual(Manual {
            place: self.file.display().to_string(),
            reason,
            entry: self.snippet(value),
        })
    }

    /// The name of one of this entry's texts in the adapter's note.
    fn note_name(&self, what: &str) -> String {
        format!("{}#{what}", self.path.join("."))
    }

    /// What the record says [`JsonEntry::register`] wrote at this entry's
    /// path: the file, and the value. `None` when the record holds nothing
    /// for the path.
    ///
    /// The file may be another than this entry's: the note of a tool holds
    /// one file for a path, the one that was written last. An adapter of a
    /// tool that reads one of two files asks this to know which of them
    /// `register` wrote, and what, so that it takes out exactly that
    /// (section 9: `init --remove` "deletes every entry it added").
    pub fn written(&self, env: &Env) -> Result<Option<Written>, AdapterError> {
        let Some(note) = env.record().get(self.tool)? else {
            return Ok(None);
        };
        let Some(file) = note.get(&self.note_name("file")) else {
            return Ok(None);
        };
        let value = note.get(&self.note_name("value")).and_then(value_of_line);
        Ok(Some(Written {
            file: PathBuf::from(file),
            value,
        }))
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

    /// Records that this entry is written as `plan` says, with which value.
    /// `before` is the note the tool had.
    fn remember(
        &self,
        env: &Env,
        before: Option<&Note>,
        plan: &Plan,
        value: &Json,
    ) -> Result<(), AdapterError> {
        let mut note = before.cloned().unwrap_or_default();
        note.set(&self.note_name("file"), self.file.to_string_lossy());
        let mut line = String::new();
        compact(value, &mut line);
        note.set(&self.note_name("value"), line);
        match &plan.splice {
            Some(splice) => {
                note.set(&self.note_name("inserted"), &splice.inserted);
                note.set(&self.note_name("removed"), &splice.removed);
            }
            None => {
                note.remove(&self.note_name("inserted"));
                note.remove(&self.note_name("removed"));
            }
        }
        match plan.created {
            Some(depth) => note.set(
                &self.note_name("created"),
                path_line(&self.path[..depth.min(self.path.len())]),
            ),
            None => {
                note.remove(&self.note_name("created"));
            }
        }
        match &plan.replaced {
            Some(replaced) => note.set(&self.note_name("replaced"), replaced),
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

    /// [`JsonEntry::remembered`], from the tool's note.
    fn remembered_in(&self, note: Option<&Note>) -> Option<Remembered> {
        let note = note?;
        if note.get(&self.note_name("file")) != Some(&*self.file.to_string_lossy()) {
            return None;
        }
        let text = |what: &str| note.get(&self.note_name(what)).map(str::to_owned);
        Some(Remembered {
            value: note.get(&self.note_name("value")).and_then(value_of_line),
            splice: text("inserted")
                .zip(text("removed"))
                .map(|(inserted, removed)| Splice { inserted, removed }),
            created: note
                .get(&self.note_name("created"))
                .and_then(|line| path_depth(line, self.path))
                .filter(|depth| *depth < self.path.len()),
            replaced: text("replaced"),
        })
    }

    /// Takes this entry's texts out of the adapter's note, and the adapter
    /// out of the record when nothing is left in its note. Texts that are
    /// about another file stay: they are that file's.
    fn forget(&self, env: &Env) -> Result<(), AdapterError> {
        let Some(mut note) = env.record().get(self.tool)? else {
            return Ok(());
        };
        if note.get(&self.note_name("file")) != Some(&*self.file.to_string_lossy()) {
            return Ok(());
        }
        for what in [
            "file", "inserted", "removed", "value", "created", "replaced",
        ] {
            note.remove(&self.note_name(what));
        }
        if note.is_empty() {
            env.record().forget(self.tool)?;
        } else {
            env.record().put(self.tool, &note)?;
        }
        Ok(())
    }
}

/// What the record holds of an entry `init` wrote: see
/// [`JsonEntry::remembered`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Remembered {
    /// The bytes that were put in and the bytes they took the place of.
    /// `None` for an entry that replaced one that was there.
    splice: Option<Splice>,
    /// How far out the objects around the entry were created, as
    /// [`first_missing`] counts. `None` when all of them were there.
    created: Option<usize>,
    /// The value that was written. `None` when the record does not hold it
    /// in a form that can be read.
    value: Option<Json>,
    /// The bytes of the value of an entry of the person's own that the
    /// entry took the place of. `None` when there was none.
    replaced: Option<String>,
}

impl Remembered {
    /// True when `found`, the entry the file holds now, is still the one
    /// that was written: see [`still_inits`]. Where the record does not
    /// say what was written, nothing shows that it is.
    fn holds(&self, found: &Json) -> bool {
        self.value
            .as_ref()
            .is_some_and(|written| still_inits(found, written))
    }
}

/// What [`JsonEntry::register`] is about to write.
#[derive(Clone, Debug)]
struct Plan {
    /// The new text of the file.
    text: String,
    /// What goes into the record with it: see [`Remembered`].
    splice: Option<Splice>,
    /// See [`Remembered`].
    created: Option<usize>,
    /// See [`Remembered`].
    replaced: Option<String>,
    /// What is answered once the file is written.
    change: Change,
}

/// What is said of a file that is not UTF-8.
const NOT_TEXT: &str = "it is not UTF-8 text";

/// A value as one line of JSON, as the record keeps it: see
/// [`value_of_line`].
pub(super) fn line_of(value: &Json) -> String {
    let mut line = String::new();
    compact(value, &mut line);
    line
}

/// A value kept in the record as one line of JSON. `None` when the line is
/// not one value.
pub(super) fn value_of_line(line: &str) -> Option<Json> {
    // The line is one value. It is read as the member of an object, which
    // is what this module reads.
    get(&format!("{{\"value\":{line}}}"), &["value"], Dialect::Json)
        .ok()
        .flatten()
}

/// True when the file `path` holds exactly `bytes`. A write that reported a
/// failure may have put the new content in place all the same: the rename
/// was done, and what failed came after it. Then the change is there, and
/// the record of it must stay.
pub(super) fn holds(env: &Env, path: &std::path::Path, bytes: &[u8]) -> bool {
    matches!(env.read(path), Ok(Some(found)) if found == bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the entry of the samples is.
    const PATH: [&str; 2] = ["mcpServers", "handoff"];

    /// The entry the samples register.
    fn entry() -> Json {
        Json::Object(vec![
            ("type".to_owned(), Json::string("stdio")),
            (
                "command".to_owned(),
                Json::string("/Users/me/.handoff/bin/handoff"),
            ),
            ("args".to_owned(), Json::strings(["mcp"])),
        ])
    }

    /// Another entry, as an older `init` might have written.
    fn other_entry() -> Json {
        Json::Object(vec![
            ("command".to_owned(), Json::string("npx")),
            (
                "args".to_owned(),
                Json::strings(["-y", "@handoffmd/cli", "mcp"]),
            ),
        ])
    }

    fn added(text: &str, path: &[&str], dialect: Dialect) -> (String, Splice) {
        match set(text, path, &entry(), dialect) {
            Ok(Set::Added { text, splice }) => (text, splice),
            other => panic!("{text:?} should get the entry added: {other:?}"),
        }
    }

    fn json_of(text: &str, dialect: Dialect) -> Json {
        parse(text, dialect).unwrap().root.unwrap().to_json()
    }

    // ----- Reading -----

    #[test]
    fn a_member_is_found_by_its_path() {
        let text = r#"{"a": {"b": {"c": [1, "two", null, true, false, -3.5e+2]}}, "x.y": "dot"}"#;
        assert_eq!(
            get(text, &["a", "b", "c"], Dialect::Json).unwrap(),
            Some(Json::Array(vec![
                Json::Number("1".to_owned()),
                Json::string("two"),
                Json::Null,
                Json::Bool(true),
                Json::Bool(false),
                Json::Number("-3.5e+2".to_owned()),
            ]))
        );
        // A name is taken whole: a dot in it does not split it.
        assert_eq!(
            get(text, &["x.y"], Dialect::Json).unwrap(),
            Some(Json::string("dot"))
        );
        assert_eq!(get(text, &["x", "y"], Dialect::Json).unwrap(), None);
        assert_eq!(get(text, &["a", "missing"], Dialect::Json).unwrap(), None);
        assert_eq!(get(text, &["missing", "b"], Dialect::Json).unwrap(), None);
        // Something on the way that is not an object holds no member.
        assert_eq!(
            get(text, &["a", "b", "c", "d"], Dialect::Json).unwrap(),
            None
        );
        assert_eq!(get(text, &[], Dialect::Json).unwrap(), None);
    }

    #[test]
    fn a_text_with_nothing_in_it_holds_no_member() {
        for blank in ["", " ", "\n", "\r\n\t  \n", "\u{feff}", "\u{feff}\n"] {
            for dialect in [Dialect::Json, Dialect::Jsonc] {
                assert_eq!(get(blank, &PATH, dialect).unwrap(), None, "{blank:?}");
                assert_eq!(remove(blank, &PATH, dialect).unwrap(), None, "{blank:?}");
            }
        }
    }

    #[test]
    fn strings_are_read_with_their_escapes() {
        let text = r#"{"k": "quote \" slash \\ \/ \b\f\n\r\t é \u00e9 \ud83d\ude00 😀"}"#;
        assert_eq!(
            get(text, &["k"], Dialect::Json).unwrap(),
            Some(Json::string(
                "quote \" slash \\ / \u{8}\u{c}\n\r\t é é 😀 😀"
            ))
        );
        // A name is compared as what it says, not as how it is written.
        assert_eq!(
            get(r#"{"hand\u006fff": 1}"#, &["handoff"], Dialect::Json).unwrap(),
            Some(Json::Number("1".to_owned()))
        );
    }

    #[test]
    fn json_allows_no_comment_and_no_comma_after_a_last_member() {
        for text in [
            "{\"a\": 1, // note\n\"b\": 2}",
            "{\"a\": 1, /* note */ \"b\": 2}",
            "// note\n{\"a\": 1}",
            "{\"a\": 1,}",
            "{\"a\": [1, 2,]}",
        ] {
            assert!(
                matches!(
                    get(text, &["a"], Dialect::Json),
                    Err(JsonError::Syntax { .. })
                ),
                "{text:?}"
            );
            assert!(
                get(text, &["a"], Dialect::Jsonc).unwrap().is_some(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn what_is_not_json_is_refused_in_both_dialects() {
        for text in [
            "{",
            "}",
            "{\"a\"}",
            "{\"a\": }",
            "{\"a\": 1 \"b\": 2}",
            "{\"a\": 1,, \"b\": 2}",
            "{,}",
            "{\"a\": 1} x",
            "{\"a\": 1}{}",
            "{a: 1}",
            "{'a': 1}",
            "{\"a\": 'x'}",
            "{\"a\": 01}",
            "{\"a\": 1.}",
            "{\"a\": .5}",
            "{\"a\": +1}",
            "{\"a\": 1e}",
            "{\"a\": -}",
            "{\"a\": tru}",
            "{\"a\": nul}",
            "{\"a\": NaN}",
            "{\"a\": \"unfinished}",
            "{\"a\": \"line\nbreak\"}",
            "{\"a\": \"tab\there\"}",
            "{\"a\": \"\\x41\"}",
            "{\"a\": \"\\u12\"}",
            "{\"a\": \"\\u12g4\"}",
            "{\"a\": \"\\ud83d\"}",
            "{\"a\": \"\\ud83d\\u0041\"}",
            "{\"a\": \"\\ude00\"}",
            "{\"a\": [1 2]}",
            "{\"a\": [1,,2]}",
            "{\"a\": [,]}",
            "{\"a\": [1}",
            "[1, 2",
            "\"a\": 1",
            "{\"a\": 1} /* open",
            "{\"a\": 1} /",
        ] {
            for dialect in [Dialect::Json, Dialect::Jsonc] {
                let result = get(text, &["a"], dialect);
                assert!(
                    matches!(result, Err(JsonError::Syntax { .. })),
                    "{text:?} as {dialect:?}: {result:?}"
                );
                assert!(set(text, &PATH, &entry(), dialect).is_err(), "{text:?}");
                assert!(remove(text, &PATH, dialect).is_err(), "{text:?}");
            }
        }
    }

    #[test]
    fn a_syntax_error_says_where_it_is() {
        let error = get("{\n  \"a\": 1,\n  \"é\": ]\n}", &["a"], Dialect::Json).unwrap_err();
        assert_eq!(
            error,
            JsonError::Syntax {
                what: "a character where a value should be",
                line: 3,
                column: 8
            }
        );
        assert_eq!(
            error.to_string(),
            "it is not valid JSON: a character where a value should be at line 3, column 8"
        );
    }

    #[test]
    fn a_file_of_comments_and_no_value_is_an_error_so_the_comments_are_never_lost() {
        for text in ["// my servers\n", "/* none yet */", "\n// a\n// b\n"] {
            assert!(
                matches!(
                    set(text, &PATH, &entry(), Dialect::Jsonc),
                    Err(JsonError::Syntax {
                        what: "comments and no value",
                        ..
                    })
                ),
                "{text:?}"
            );
        }
    }

    #[test]
    fn nesting_has_a_limit() {
        let deep = format!("{}1{}", "[".repeat(200), "]".repeat(200));
        assert!(matches!(
            get(&deep, &["a"], Dialect::Json),
            Err(JsonError::Syntax {
                what: "nesting that is too deep",
                ..
            })
        ));
        let fine = format!("{}1{}", "[".repeat(60), "]".repeat(60));
        assert_eq!(get(&fine, &["a"], Dialect::Json).unwrap(), None);
    }

    #[test]
    fn a_member_that_is_there_twice_on_the_way_is_refused() {
        let twice = r#"{"mcpServers": {}, "mcpServers": {"handoff": {}}}"#;
        let duplicate = JsonError::Duplicate {
            key: "mcpServers".to_owned(),
        };
        assert_eq!(get(twice, &PATH, Dialect::Json), Err(duplicate.clone()));
        assert_eq!(
            set(twice, &PATH, &entry(), Dialect::Json),
            Err(duplicate.clone())
        );
        assert_eq!(remove(twice, &PATH, Dialect::Json), Err(duplicate));
        let entry_twice = r#"{"mcpServers": {"handoff": 1, "handoff": 2}}"#;
        assert!(matches!(
            set(entry_twice, &PATH, &entry(), Dialect::Json),
            Err(JsonError::Duplicate { key }) if key == "handoff"
        ));
        // A name that is there twice elsewhere is none of this editor's
        // business, and stays as it is.
        let elsewhere = r#"{"x": 1, "x": 2, "mcpServers": {}}"#;
        let (text, _) = added(elsewhere, &PATH, Dialect::Json);
        assert!(
            text.starts_with(r#"{"x": 1, "x": 2, "mcpServers": {"#),
            "{text}"
        );
    }

    #[test]
    fn values_say_the_same_whatever_the_order_of_their_members() {
        let one = json_of(r#"{"a": 1, "b": {"c": [1, 2], "d": "x"}}"#, Dialect::Json);
        let other = json_of(r#"{"b": {"d": "x", "c": [1, 2]}, "a": 1}"#, Dialect::Json);
        assert!(one.same_as(&other));
        assert_ne!(one, other, "as written, they differ");
        for different in [
            r#"{"a": 1, "b": {"c": [2, 1], "d": "x"}}"#,
            r#"{"a": 1, "b": {"c": [1, 2], "d": "y"}}"#,
            r#"{"a": 1, "b": {"c": [1, 2]}}"#,
            r#"{"a": 1, "b": {"c": [1, 2], "d": "x"}, "e": null}"#,
            r#"{"a": 1.0, "b": {"c": [1, 2], "d": "x"}}"#,
            r#"[]"#,
        ] {
            assert!(
                !one.same_as(&json_of(different, Dialect::Json)),
                "{different}"
            );
        }
        assert_eq!(one.get("a"), Some(&Json::Number("1".to_owned())));
        assert_eq!(one.get("missing"), None);
        assert_eq!(Json::Null.get("a"), None);
        assert_eq!(Json::string("x").as_str(), Some("x"));
        assert_eq!(Json::Null.as_str(), None);
        assert_eq!(
            Json::strings(["a", "b"]).as_array().map(<[Json]>::len),
            Some(2)
        );
        assert_eq!(Json::string("x").as_array(), None);
    }

    // ----- Adding: what the text looks like -----

    const DOCUMENT: &str = r#"{
  "mcpServers": {
    "handoff": {
      "type": "stdio",
      "command": "/Users/me/.handoff/bin/handoff",
      "args": ["mcp"]
    }
  }
}
"#;

    #[test]
    fn a_text_with_nothing_in_it_becomes_a_document_with_just_the_entry() {
        assert_eq!(document(&PATH, &entry()), DOCUMENT);
        for blank in ["", "\n", "  \r\n"] {
            let (text, splice) = added(blank, &PATH, Dialect::Json);
            assert_eq!(text, DOCUMENT, "{blank:?}");
            assert_eq!(splice.removed, blank);
            assert_eq!(
                undo(&text, &PATH, &splice, Dialect::Json)
                    .unwrap()
                    .as_deref(),
                Some(blank),
                "the blank file comes back as it was"
            );
        }
        // A byte order mark stays where it is.
        let (text, _) = added("\u{feff}", &PATH, Dialect::Json);
        assert_eq!(text, format!("\u{feff}{DOCUMENT}"));
    }

    #[test]
    fn an_empty_object_is_opened_up() {
        let (text, splice) = added("{}", &PATH, Dialect::Json);
        assert_eq!(
            text,
            DOCUMENT.trim_end(),
            "no line feed is added at the end"
        );
        assert_eq!(splice.removed, "");
        let (text, _) = added("{}\n", &PATH, Dialect::Json);
        assert_eq!(text, DOCUMENT);
        let (text, splice) = added("{ }\n", &PATH, Dialect::Json);
        assert_eq!(text, DOCUMENT);
        assert_eq!(splice.removed, " ");
        let (text, _) = added("{\n}\n", &PATH, Dialect::Json);
        assert_eq!(text, DOCUMENT);
    }

    #[test]
    fn the_entry_follows_the_last_server_which_gets_its_comma() {
        let before = r#"{
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-github"],
      "env": {
        "GITHUB_TOKEN": "ghp_example"
      }
    }
  }
}
"#;
        let after = r#"{
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-github"],
      "env": {
        "GITHUB_TOKEN": "ghp_example"
      }
    },
    "handoff": {
      "type": "stdio",
      "command": "/Users/me/.handoff/bin/handoff",
      "args": ["mcp"]
    }
  }
}
"#;
        let (text, splice) = added(before, &PATH, Dialect::Json);
        assert_eq!(text, after);
        assert_eq!(splice.removed, "");
        assert_eq!(
            splice.inserted,
            ",\n    \"handoff\": {\n      \"type\": \"stdio\",\n      \"command\": \
             \"/Users/me/.handoff/bin/handoff\",\n      \"args\": [\"mcp\"]\n    }"
        );
        assert_eq!(
            remove(&text, &PATH, Dialect::Json).unwrap().as_deref(),
            Some(before)
        );
    }

    #[test]
    fn what_is_written_follows_the_tabs_and_line_endings_of_the_file() {
        let before = "{\r\n\t\"mcpServers\": {\r\n\t\t\"a\": {\r\n\t\t\t\"command\": \
                      \"a\"\r\n\t\t}\r\n\t}\r\n}";
        let after = "{\r\n\t\"mcpServers\": {\r\n\t\t\"a\": {\r\n\t\t\t\"command\": \
                     \"a\"\r\n\t\t},\r\n\t\t\"handoff\": {\r\n\t\t\t\"type\": \
                     \"stdio\",\r\n\t\t\t\"command\": \
                     \"/Users/me/.handoff/bin/handoff\",\r\n\t\t\t\"args\": \
                     [\"mcp\"]\r\n\t\t}\r\n\t}\r\n}";
        let (text, _) = added(before, &PATH, Dialect::Json);
        assert_eq!(text, after);
        assert!(
            !text.ends_with('\n'),
            "a missing final line feed stays missing"
        );
        assert_eq!(
            remove(&text, &PATH, Dialect::Json).unwrap().as_deref(),
            Some(before)
        );
    }

    #[test]
    fn an_object_on_one_line_gets_the_entry_on_that_line() {
        let before = r#"{"mcpServers":{"a":{"command":"a"}},"other":true}"#;
        let (text, _) = added(before, &PATH, Dialect::Json);
        assert_eq!(
            text,
            r#"{"mcpServers":{"a":{"command":"a"}, "handoff": {"type": "stdio", "command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"]}},"other":true}"#
        );
        assert_eq!(
            remove(&text, &PATH, Dialect::Json).unwrap().as_deref(),
            Some(before)
        );
    }

    #[test]
    fn objects_that_are_missing_on_the_way_are_created() {
        // Amp keeps its servers under one key with a dot in it.
        let path = ["amp.mcpServers", "handoff"];
        let before = "{\n    \"amp.theme\": \"dark\",\n    \"amp.notifications\": true\n}\n";
        let (text, splice) = added(before, &path, Dialect::Json);
        assert_eq!(
            text,
            "{\n    \"amp.theme\": \"dark\",\n    \"amp.notifications\": true,\n    \
             \"amp.mcpServers\": {\n        \"handoff\": {\n            \"type\": \
             \"stdio\",\n            \"command\": \
             \"/Users/me/.handoff/bin/handoff\",\n            \"args\": [\"mcp\"]\n        \
             }\n    }\n}\n"
        );
        // Taking the member out by its structure leaves the object that
        // was created. Undoing the splice takes that away too.
        assert_eq!(
            remove(&text, &path, Dialect::Json).unwrap().unwrap(),
            "{\n    \"amp.theme\": \"dark\",\n    \"amp.notifications\": true,\n    \
             \"amp.mcpServers\": {}\n}\n"
        );
        assert_eq!(
            undo(&text, &path, &splice, Dialect::Json)
                .unwrap()
                .as_deref(),
            Some(before)
        );
    }

    #[test]
    fn comments_and_commas_after_last_members_stay_where_they_are() {
        let before = r#"// Servers for every project.
{
  /* The token is read from the environment. */
  "mcpServers": {
    "github": { "command": "npx", "args": ["-y", "server-github"] }, // pinned
  },
}
"#;
        let after = r#"// Servers for every project.
{
  /* The token is read from the environment. */
  "mcpServers": {
    "github": { "command": "npx", "args": ["-y", "server-github"] }, // pinned
    "handoff": {
      "type": "stdio",
      "command": "/Users/me/.handoff/bin/handoff",
      "args": ["mcp"]
    },
  },
}
"#;
        let (text, splice) = added(before, &PATH, Dialect::Jsonc);
        assert_eq!(text, after);
        assert_eq!(
            remove(&text, &PATH, Dialect::Jsonc).unwrap().as_deref(),
            Some(before)
        );
        assert_eq!(
            undo(&text, &PATH, &splice, Dialect::Jsonc)
                .unwrap()
                .as_deref(),
            Some(before)
        );
        assert!(set(before, &PATH, &entry(), Dialect::Json).is_err());
    }

    #[test]
    fn the_comma_of_the_last_server_goes_before_the_comment_that_ends_its_line() {
        let before =
            "{\n  \"mcpServers\": {\n    \"a\": {\"command\": \"a\"} // the only one\n  }\n}\n";
        let (text, splice) = added(before, &PATH, Dialect::Jsonc);
        assert_eq!(
            text,
            "{\n  \"mcpServers\": {\n    \"a\": {\"command\": \"a\"}, // the only one\n    \
             \"handoff\": {\n      \"type\": \"stdio\",\n      \"command\": \
             \"/Users/me/.handoff/bin/handoff\",\n      \"args\": [\"mcp\"]\n    }\n  }\n}\n"
        );
        assert_eq!(splice.removed, " // the only one");
        assert_eq!(
            remove(&text, &PATH, Dialect::Jsonc).unwrap().as_deref(),
            Some(before)
        );
    }

    #[test]
    fn an_object_that_holds_only_comments_keeps_them() {
        let before = "{\n  \"mcpServers\": {\n    // none yet\n  }\n}\n";
        let (text, splice) = added(before, &PATH, Dialect::Jsonc);
        assert_eq!(
            text,
            "{\n  \"mcpServers\": {\n    // none yet\n    \"handoff\": {\n      \"type\": \
             \"stdio\",\n      \"command\": \"/Users/me/.handoff/bin/handoff\",\n      \"args\": \
             [\"mcp\"]\n    }\n  }\n}\n"
        );
        assert_eq!(
            remove(&text, &PATH, Dialect::Jsonc).unwrap().as_deref(),
            Some(before)
        );
        assert_eq!(
            undo(&text, &PATH, &splice, Dialect::Jsonc)
                .unwrap()
                .as_deref(),
            Some(before)
        );

        let inline = "{\"mcpServers\": { /* none yet */ }}";
        let (text, splice) = added(inline, &PATH, Dialect::Jsonc);
        assert!(text.contains("/* none yet */"), "{text}");
        assert_eq!(get(&text, &PATH, Dialect::Jsonc).unwrap(), Some(entry()));
        assert_eq!(
            undo(&text, &PATH, &splice, Dialect::Jsonc)
                .unwrap()
                .as_deref(),
            Some(inline)
        );
    }

    #[test]
    fn a_layout_that_cannot_be_written_into_soundly_is_refused() {
        for text in [
            // A comma on a line of its own.
            "{\n  \"mcpServers\": {\n    \"a\": 1\n    ,\n  }\n}",
            // A closing brace that shares its line with a comment.
            "{\"mcpServers\": { // none\n /* yet */ }}",
        ] {
            assert_eq!(
                set(text, &PATH, &entry(), Dialect::Jsonc),
                Err(JsonError::Layout),
                "{text:?}"
            );
        }
        // An empty path names nothing.
        assert_eq!(
            set("{}", &[], &entry(), Dialect::Json),
            Err(JsonError::Layout)
        );
        // A number that JSON could not read back is not written.
        assert_eq!(
            set("{}", &["n"], &Json::Number("1.".to_owned()), Dialect::Json),
            Err(JsonError::Layout)
        );
    }

    #[test]
    fn what_is_on_the_way_must_be_an_object() {
        for (text, what) in [
            ("[]", "the document"),
            ("\"text\"", "the document"),
            ("{\"mcpServers\": []}", "the member \"mcpServers\""),
            ("{\"mcpServers\": null}", "the member \"mcpServers\""),
            ("{\"mcpServers\": \"x\"}", "the member \"mcpServers\""),
        ] {
            assert_eq!(
                set(text, &PATH, &entry(), Dialect::Json),
                Err(JsonError::NotAnObject {
                    what: what.to_owned()
                }),
                "{text}"
            );
            // There is nothing to take out of it either.
            assert_eq!(remove(text, &PATH, Dialect::Json).unwrap(), None);
            assert_eq!(get(text, &PATH, Dialect::Json).unwrap(), None);
        }
    }

    // ----- An entry that is there -----

    #[test]
    fn an_entry_that_says_the_same_is_left_alone_however_it_is_written() {
        for text in [
            DOCUMENT.to_owned(),
            r#"{"mcpServers":{"handoff":{"args":["mcp"],"command":"/Users/me/.handoff/bin/handoff","type":"stdio"}}}"#
                .to_owned(),
            "{\"mcpServers\": {\"handoff\": {\n\"type\"\n:\n\"stdio\", \"command\": \
             \"\\/Users\\/me/.handoff/bin/hand\\u006fff\", \"args\": [ \"mcp\" ]}}}"
                .to_owned(),
        ] {
            assert_eq!(
                set(&text, &PATH, &entry(), Dialect::Json),
                Ok(Set::Unchanged),
                "{text}"
            );
        }
    }

    #[test]
    fn an_entry_that_says_something_else_has_its_value_replaced_and_nothing_else() {
        let head = "{\n  \"mcpServers\": {\n    \"a\": {\"command\": \"a\"},\n    \"handoff\": ";
        let tail = ",\n    \"z\": {\"command\": \"z\"}\n  }\n}\n";
        let old = "{\n      \"command\": \"npx\",\n      \"args\": [\"-y\", \"@handoffmd/cli\", \
                   \"mcp\"]\n    }";
        let new = "{\n      \"type\": \"stdio\",\n      \"command\": \
                   \"/Users/me/.handoff/bin/handoff\",\n      \"args\": [\"mcp\"]\n    }";
        let before = format!("{head}{old}{tail}");
        assert_eq!(
            get(&before, &PATH, Dialect::Json).unwrap(),
            Some(other_entry())
        );
        assert_eq!(
            set(&before, &PATH, &entry(), Dialect::Json),
            Ok(Set::Replaced {
                text: format!("{head}{new}{tail}"),
                replaced: old.to_owned(),
            })
        );
        // A value of another kind is replaced as well.
        for odd in ["null", "\"text\"", "[1, 2]", "{}"] {
            let before = format!("{head}{odd}{tail}");
            assert_eq!(
                set(&before, &PATH, &entry(), Dialect::Json),
                Ok(Set::Replaced {
                    text: format!("{head}{new}{tail}"),
                    replaced: odd.to_owned(),
                }),
                "{odd}"
            );
        }
        // On a shared line the new value is written on one line.
        let inline = r#"{"mcpServers": {"handoff": {"command": "npx"}, "z": 1}}"#;
        assert_eq!(
            set(inline, &PATH, &entry(), Dialect::Json),
            Ok(Set::Replaced {
                text: r#"{"mcpServers": {"handoff": {"type": "stdio", "command": "/Users/me/.handoff/bin/handoff", "args": ["mcp"]}, "z": 1}}"#.to_owned(),
                replaced: r#"{"command": "npx"}"#.to_owned(),
            })
        );
    }

    /// Section 9: what `init` replaced is put back "in the place of what
    /// `init` wrote: the same bytes in a file `init` edits".
    #[test]
    fn a_value_that_was_replaced_is_put_back_where_the_new_one_stands() {
        let head = "{\n  \"mcpServers\": {\n    \"a\": {\"command\": \"a\"},\n    \"handoff\": ";
        let tail = ",\n    \"z\": {\"command\": \"z\"}\n  }\n}\n";
        for (old, dialect) in [
            // Laid out by hand, with a comment inside it and a comma after
            // its last member.
            (
                "{ \"command\":\"npx\",\n   // mine\n\t\"args\": [ \"-y\",\"notes\" ] , }",
                Dialect::Jsonc,
            ),
            ("{\"url\": \"https://mine.example/mcp\"}", Dialect::Json),
            ("null", Dialect::Json),
            ("\"text\"", Dialect::Json),
            ("[1, 2]", Dialect::Json),
            ("{}", Dialect::Json),
        ] {
            let before = format!("{head}{old}{tail}");
            let Ok(Set::Replaced { text, replaced }) = set(&before, &PATH, &entry(), dialect)
            else {
                panic!("{old}");
            };
            assert_eq!(replaced, old);
            assert_eq!(
                put_back(&text, &PATH, &replaced, dialect).unwrap(),
                Some(before.clone()),
                "{old}"
            );
            // Also after the person changed other parts of the file, and
            // after `init`'s value was written anew in another layout.
            let changed = text
                .replace("\"a\": {\"command\": \"a\"}", "\"a\": {\"command\": \"b\"}")
                .replace("\"args\": [\"mcp\"]", "\"args\":[ \"mcp\" ]");
            assert_ne!(changed, text);
            assert_eq!(
                put_back(&changed, &PATH, &replaced, dialect).unwrap(),
                Some(before.replace("\"a\": {\"command\": \"a\"}", "\"a\": {\"command\": \"b\"}")),
                "{old}"
            );
        }
    }

    #[test]
    fn nothing_is_put_back_where_no_member_stands_and_what_is_not_one_value_is_refused() {
        let text = "{\n  \"mcpServers\": {\n    \"handoff\": {\"command\": \"x\"}\n  }\n}\n";
        for without in [
            "",
            "{}",
            "{\"mcpServers\": {}}",
            "{\"mcpServers\": {\"z\": 1}}",
        ] {
            assert_eq!(
                put_back(without, &PATH, "{\"command\": \"npx\"}", Dialect::Json).unwrap(),
                None,
                "{without}"
            );
        }
        for bad in [
            "",
            " ",
            "{\"command\": \"npx\"",
            "1, \"more\": 2",
            "{\"command\": \"npx\"}, \"more\": {}",
            "// only a comment",
        ] {
            for dialect in [Dialect::Json, Dialect::Jsonc] {
                assert_eq!(
                    put_back(text, &PATH, bad, dialect),
                    Err(JsonError::Layout),
                    "{bad}"
                );
            }
        }
        // A comment is one value's only where the file may hold comments.
        let commented = "{/* mine */ \"command\": \"npx\"}";
        assert_eq!(
            put_back(text, &PATH, commented, Dialect::Json),
            Err(JsonError::Layout)
        );
        assert!(
            put_back(text, &PATH, commented, Dialect::Jsonc)
                .unwrap()
                .is_some()
        );
        assert!(matches!(
            put_back("not json", &PATH, "1", Dialect::Json),
            Err(JsonError::Syntax { .. })
        ));
    }

    // ----- Taking out -----

    #[test]
    fn a_member_goes_with_its_lines_and_one_comma() {
        let first =
            "{\n  \"handoff\": {\n    \"command\": \"x\"\n  },\n  \"b\": 2,\n  \"c\": 3\n}\n";
        assert_eq!(
            remove(first, &["handoff"], Dialect::Json).unwrap().unwrap(),
            "{\n  \"b\": 2,\n  \"c\": 3\n}\n"
        );
        let middle =
            "{\n  \"a\": 1,\n  \"handoff\": {\n    \"command\": \"x\"\n  },\n  \"c\": 3\n}\n";
        assert_eq!(
            remove(middle, &["handoff"], Dialect::Json)
                .unwrap()
                .unwrap(),
            "{\n  \"a\": 1,\n  \"c\": 3\n}\n"
        );
        let last =
            "{\n  \"a\": 1,\n  \"b\": 2,\n  \"handoff\": {\n    \"command\": \"x\"\n  }\n}\n";
        assert_eq!(
            remove(last, &["handoff"], Dialect::Json).unwrap().unwrap(),
            "{\n  \"a\": 1,\n  \"b\": 2\n}\n"
        );
        let only =
            "{\n  \"mcpServers\": {\n    \"handoff\": {\n      \"command\": \"x\"\n    }\n  }\n}\n";
        assert_eq!(
            remove(only, &PATH, Dialect::Json).unwrap().unwrap(),
            "{\n  \"mcpServers\": {}\n}\n"
        );
        assert_eq!(remove(first, &["missing"], Dialect::Json).unwrap(), None);
    }

    #[test]
    fn a_member_that_shares_its_line_goes_alone() {
        for (before, after) in [
            (r#"{"handoff": 1, "b": 2}"#, r#"{"b": 2}"#),
            (r#"{"a": 1, "handoff": 1, "b": 2}"#, r#"{"a": 1, "b": 2}"#),
            (r#"{"a": 1, "handoff": 1}"#, r#"{"a": 1}"#),
            (r#"{"a":1,"handoff":1}"#, r#"{"a":1}"#),
            (r#"{ "handoff": 1 }"#, r#"{}"#),
            (r#"{"handoff": {"x": [1, {"y": 2}]}}"#, r#"{}"#),
        ] {
            assert_eq!(
                remove(before, &["handoff"], Dialect::Json)
                    .unwrap()
                    .as_deref(),
                Some(after),
                "{before}"
            );
        }
        for (before, after) in [
            (r#"{"a": 1, "handoff": 1,}"#, r#"{"a": 1,}"#),
            (r#"{ "a": 1, "handoff": 1, }"#, r#"{ "a": 1, }"#),
            (r#"{"handoff": 1,}"#, r#"{}"#),
            (
                r#"{"a": 1, /* kept */ "handoff": 1}"#,
                r#"{"a": 1 /* kept */ }"#,
            ),
            (
                r#"{"handoff": 1 /* kept */, "b": 2}"#,
                r#"{ /* kept */ "b": 2}"#,
            ),
            (
                "{\n  \"a\": 1,\n  \"handoff\": 1 // kept\n}",
                "{\n  \"a\": 1 // kept\n}",
            ),
        ] {
            let removed = remove(before, &["handoff"], Dialect::Jsonc).unwrap();
            assert_eq!(removed.as_deref(), Some(after), "{before}");
        }
    }

    // ----- Undoing -----

    #[test]
    fn what_is_missing_on_the_way_to_a_member_is_counted_from_the_document() {
        let path = ["mcpServers", "handoff"];
        for (text, missing) in [
            ("", Some(0)),
            (" \n", Some(0)),
            ("{}", Some(1)),
            ("{\"theme\": 1}", Some(1)),
            ("{\"mcpServers\": {}}", Some(2)),
            ("{\"mcpServers\": {\"github\": {}}}", Some(2)),
            ("{\"mcpServers\": {\"handoff\": 1}}", None),
        ] {
            assert_eq!(
                first_missing(text, &path, Dialect::Json).unwrap(),
                missing,
                "{text:?}"
            );
        }
        assert_eq!(first_missing("{}", &[], Dialect::Json).unwrap(), None);
        // What is on the way must be an object, as for `set`.
        assert_eq!(
            first_missing("{\"mcpServers\": []}", &path, Dialect::Json),
            Err(JsonError::NotAnObject {
                what: "the member \"mcpServers\"".to_owned()
            })
        );
        assert!(first_missing("[1", &path, Dialect::Json).is_err());
        assert_eq!(
            first_missing(
                "{\"mcpServers\": {}, \"mcpServers\": {}}",
                &path,
                Dialect::Json
            ),
            Err(JsonError::Duplicate {
                key: "mcpServers".to_owned()
            })
        );
    }

    /// Section 9: "A file or a container that `init` created and that holds
    /// nothing else afterwards goes with them."
    #[test]
    fn what_was_created_goes_when_it_is_empty_and_what_was_there_stays() {
        let path = ["hooks", "SessionStart"];
        let pruned = |text: &str, from: usize| prune(text, &path, from, Dialect::Jsonc).unwrap();
        let text = |text: &str| Pruned::Text(text.to_owned());

        // The array alone was created.
        let one = "{\"hooks\": {\"SessionStart\": []}, \"model\": \"opus\"}";
        assert_eq!(pruned(one, 2), text("{\"hooks\": {}, \"model\": \"opus\"}"));
        // The object around it too.
        assert_eq!(pruned(one, 1), text("{\"model\": \"opus\"}"));
        // And the document: it holds another setting, and stays.
        assert_eq!(pruned(one, 0), text("{\"model\": \"opus\"}"));
        assert_eq!(
            pruned("{\"hooks\": {\"SessionStart\": []}}", 0),
            Pruned::Nothing
        );
        assert_eq!(pruned("{\"hooks\": {\"SessionStart\": []}}", 1), text("{}"));

        // What a tool wrote anew in its own layout.
        assert_eq!(
            pruned(
                "{\n  \"hooks\": {\n    \"SessionStart\": []\n  },\n  \"model\": \"opus\"\n}\n",
                1
            ),
            text("{\n  \"model\": \"opus\"\n}\n")
        );

        // Something is in it: it stays, and so does everything around it.
        for kept in [
            "{\"hooks\": {\"SessionStart\": [{\"matcher\": \"\"}]}}",
            "{\"hooks\": {\"SessionStart\": [], \"Stop\": []}}",
            "{\"hooks\": {\"SessionStart\": [ /* mine */ ]}}",
            "{\"hooks\": {\"SessionStart\": 7}}",
            "{\"model\": \"opus\"}",
            "",
        ] {
            let from = if kept.contains("Stop") { 2 } else { 0 };
            let expected = if kept.contains("Stop") {
                "{\"hooks\": {\"Stop\": []}}"
            } else {
                kept
            };
            assert_eq!(pruned(kept, from), text(expected), "{kept}");
        }
        // A comment in an object that would go keeps the object.
        assert_eq!(
            pruned("{\"hooks\": { // mine\n \"SessionStart\": []}}", 0),
            text("{\"hooks\": { // mine\n }}")
        );
        // A comment beside the document keeps the document.
        assert_eq!(
            pruned("// mine\n{\"hooks\": {\"SessionStart\": []}}", 0),
            text("// mine\n{}")
        );
        // An object of the path, for the entry of a server.
        assert_eq!(
            prune(
                "{\"mcpServers\": {}, \"z\": 1}",
                &["mcpServers"],
                1,
                Dialect::Json
            )
            .unwrap(),
            text("{\"z\": 1}")
        );
        assert_eq!(
            prune("{}", &[], 0, Dialect::Json).unwrap(),
            Pruned::Nothing,
            "an entry of the document itself"
        );
        assert_eq!(prune("{}", &[], 1, Dialect::Json).unwrap(), text("{}"));
    }

    #[test]
    fn a_document_holds_nothing_when_it_is_blank_or_one_empty_object() {
        for empty in [
            "",
            "\n",
            " \r\n",
            "{}",
            "{}\n",
            " { \n } ",
            "[]",
            "\u{feff}{}",
        ] {
            assert!(is_empty_document(empty, Dialect::Jsonc), "{empty:?}");
            assert!(is_empty_document(empty, Dialect::Json), "{empty:?}");
        }
        for holds in [
            "{\"a\": 1}",
            "{\"mcpServers\": {}}",
            "[0]",
            "0",
            "null",
            "{ // mine\n}",
            "/* mine */ {}",
            "{} // mine",
            "{",
            "// only a comment",
        ] {
            assert!(!is_empty_document(holds, Dialect::Jsonc), "{holds:?}");
        }
    }

    #[test]
    fn the_path_of_a_container_is_one_line_that_is_read_back() {
        let path = ["amp.mcpServers", "handoff"];
        assert_eq!(path_line(&[]), "[]");
        assert_eq!(path_line(&path[..1]), "[\"amp.mcpServers\"]");
        assert_eq!(
            path_line(&["hooks", "Session\"Start"]),
            "[\"hooks\", \"Session\\\"Start\"]"
        );
        assert_eq!(path_depth("[]", &path), Some(0));
        assert_eq!(path_depth("[\"amp.mcpServers\"]", &path), Some(1));
        assert_eq!(path_depth(&path_line(&path), &path), Some(2));
        for other in [
            "[\"mcpServers\"]",
            "[\"amp.mcpServers\", \"handoff\", \"more\"]",
            "[1]",
            "\"amp.mcpServers\"",
            "1",
            "",
            "[",
        ] {
            assert_eq!(path_depth(other, &path), None, "{other:?}");
        }
    }

    #[test]
    fn undoing_gives_the_original_also_after_other_parts_were_changed() {
        let before = "{\n  \"theme\": \"dark\"\n}\n";
        let (once, splice) = added(before, &PATH, Dialect::Json);
        // The person changes a setting before the entry and adds one after
        // it.
        let changed = once
            .replace("\"theme\": \"dark\"", "\"theme\": \"light\"")
            .replace("\n}\n", ",\n  \"zoom\": 2\n}\n");
        assert_ne!(changed, once);
        assert_eq!(
            undo(&changed, &PATH, &splice, Dialect::Json)
                .unwrap()
                .unwrap(),
            "{\n  \"theme\": \"light\",\n  \"zoom\": 2\n}\n"
        );
    }

    #[test]
    fn undoing_keeps_a_server_the_person_added_beside_the_entry() {
        let before = "{\n  \"theme\": \"dark\"\n}\n";
        let (once, splice) = added(before, &PATH, Dialect::Json);
        // The object that was created with the entry now holds another
        // server: taking the inserted bytes out would take that along.
        let changed = match set(
            &once,
            &["mcpServers", "mine"],
            &other_entry(),
            Dialect::Json,
        ) {
            Ok(Set::Added { text, .. }) => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(undo(&changed, &PATH, &splice, Dialect::Json).unwrap(), None);
        // The structure still gives the right answer.
        let removed = remove(&changed, &PATH, Dialect::Json).unwrap().unwrap();
        assert_eq!(
            get(&removed, &["mcpServers", "mine"], Dialect::Json).unwrap(),
            Some(other_entry())
        );
        assert_eq!(get(&removed, &PATH, Dialect::Json).unwrap(), None);
    }

    #[test]
    fn undoing_is_refused_when_the_inserted_bytes_are_not_there_in_one_piece() {
        let before = "{\n  \"mcpServers\": {\n    \"a\": {\"command\": \"a\"}\n  }\n}\n";
        let (once, splice) = added(before, &PATH, Dialect::Json);

        // The person changed the entry itself.
        let edited = once.replace("\"args\": [\"mcp\"]", "\"args\": [\"mcp\", \"--verbose\"]");
        assert_eq!(undo(&edited, &PATH, &splice, Dialect::Json).unwrap(), None);
        // The entry is gone.
        assert_eq!(undo(before, &PATH, &splice, Dialect::Json).unwrap(), None);
        // The same bytes are there twice.
        let twice = format!(
            "{{\"x\": {},\n\"y\": {}}}",
            once.trim_end(),
            once.trim_end()
        );
        assert_eq!(
            undo(
                &twice,
                &["x", "mcpServers", "handoff"],
                &splice,
                Dialect::Json
            )
            .unwrap(),
            None
        );
        // A splice that holds nothing, and one for another place.
        let nothing = Splice {
            inserted: String::new(),
            removed: String::new(),
        };
        assert_eq!(undo(&once, &PATH, &nothing, Dialect::Json).unwrap(), None);
        let elsewhere = Splice {
            inserted: "\"a\": {\"command\": \"a\"}".to_owned(),
            removed: String::new(),
        };
        assert_eq!(undo(&once, &PATH, &elsewhere, Dialect::Json).unwrap(), None);
        // A splice that would put back something that changes the rest.
        let lying = Splice {
            inserted: splice.inserted.clone(),
            removed: ",\n    \"extra\": 1".to_owned(),
        };
        assert_eq!(undo(&once, &PATH, &lying, Dialect::Json).unwrap(), None);
        // A text that is not JSON is an error, not a quiet refusal.
        assert!(undo("{", &PATH, &splice, Dialect::Json).is_err());
        // And the real one still works.
        assert_eq!(
            undo(&once, &PATH, &splice, Dialect::Json)
                .unwrap()
                .as_deref(),
            Some(before)
        );
    }

    // ----- Every shape -----

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Servers {
        Absent,
        Empty,
        Spaced,
        Open,
        One,
        Two,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Around {
        Neither,
        Before,
        After,
        Both,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Comments {
        None,
        Lines,
        Blocks,
        Tails,
    }

    /// How one sample document is written.
    #[derive(Clone, Copy, Debug)]
    struct Shape {
        /// One step of indentation. Empty for a document on one line.
        unit: &'static str,
        newline: &'static str,
        final_newline: bool,
        servers: Servers,
        around: Around,
        comments: Comments,
        /// A comma after every last member.
        trailing: bool,
    }

    enum Sample {
        Raw(&'static str),
        Hollow(Servers),
        Object(Vec<(&'static str, Sample)>),
    }

    impl Shape {
        fn write(&self, sample: &Sample, indent: &str, out: &mut String) {
            let members = match sample {
                Sample::Raw(text) => return out.push_str(text),
                Sample::Hollow(Servers::Spaced) => return out.push_str("{ }"),
                Sample::Hollow(Servers::Open) if !self.unit.is_empty() => {
                    return out.push_str(&format!("{{{}{indent}}}", self.newline));
                }
                Sample::Hollow(_) => return out.push_str("{}"),
                Sample::Object(members) => members,
            };
            out.push('{');
            let inner = format!("{indent}{}", self.unit);
            for (index, (key, member)) in members.iter().enumerate() {
                let last = index + 1 == members.len();
                if self.unit.is_empty() {
                    out.push_str(&format!("\"{key}\":"));
                    self.write(member, "", out);
                    if !last || self.trailing {
                        out.push(',');
                    }
                    continue;
                }
                out.push_str(self.newline);
                match self.comments {
                    Comments::Lines => {
                        out.push_str(&format!("{inner}// note {key}{}", self.newline));
                    }
                    Comments::Blocks => {
                        out.push_str(&format!(
                            "{inner}/* note{}{inner}   {key} */{}",
                            self.newline, self.newline
                        ));
                    }
                    Comments::None | Comments::Tails => {}
                }
                out.push_str(&format!("{inner}\"{key}\": "));
                self.write(member, &inner, out);
                if !last || self.trailing {
                    out.push(',');
                }
                if self.comments == Comments::Tails {
                    out.push_str(&format!(" // tail {key}"));
                }
            }
            if !self.unit.is_empty() {
                match self.comments {
                    Comments::Lines => out.push_str(&format!("{}{inner}// end", self.newline)),
                    Comments::Blocks => out.push_str(&format!("{}{inner}/* end */", self.newline)),
                    Comments::None | Comments::Tails => {}
                }
                out.push_str(self.newline);
                out.push_str(indent);
            }
            out.push('}');
        }

        fn text(&self) -> String {
            let mut root = Vec::new();
            if matches!(self.around, Around::Before | Around::Both) {
                root.push(("theme", Sample::Raw("\"dark // not a comment\"")));
            }
            let alpha = || Sample::Object(vec![("command", Sample::Raw("\"a\""))]);
            let beta = || {
                Sample::Object(vec![
                    ("command", Sample::Raw("\"b\"")),
                    ("args", Sample::Raw("[\"x\", \"/* y */\"]")),
                ])
            };
            match self.servers {
                Servers::Absent => {}
                Servers::One => root.push(("mcpServers", Sample::Object(vec![("alpha", alpha())]))),
                Servers::Two => root.push((
                    "mcpServers",
                    Sample::Object(vec![("alpha", alpha()), ("beta", beta())]),
                )),
                hollow => root.push(("mcpServers", Sample::Hollow(hollow))),
            }
            if matches!(self.around, Around::After | Around::Both) {
                root.push(("limits", Sample::Raw("[1, 2.5e3, true, null]")));
            }
            let mut text = String::new();
            if root.is_empty() {
                text.push_str("{}");
            } else {
                self.write(&Sample::Object(root), "", &mut text);
            }
            if self.final_newline {
                text.push_str(self.newline);
            }
            text
        }
    }

    /// Every sample: each way of writing a document, combined with each
    /// other.
    fn shapes() -> Vec<Shape> {
        let mut shapes = Vec::new();
        for unit in ["  ", "    ", "\t", ""] {
            for newline in ["\n", "\r\n"] {
                for final_newline in [true, false] {
                    for servers in [
                        Servers::Absent,
                        Servers::Empty,
                        Servers::Spaced,
                        Servers::Open,
                        Servers::One,
                        Servers::Two,
                    ] {
                        for around in [Around::Neither, Around::Before, Around::After, Around::Both]
                        {
                            for comments in [
                                Comments::None,
                                Comments::Lines,
                                Comments::Blocks,
                                Comments::Tails,
                            ] {
                                for trailing in [false, true] {
                                    // A document on one line has no room
                                    // for these comments.
                                    if unit.is_empty() && comments != Comments::None {
                                        continue;
                                    }
                                    shapes.push(Shape {
                                        unit,
                                        newline,
                                        final_newline,
                                        servers,
                                        around,
                                        comments,
                                        trailing,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        shapes
    }

    /// The comments of a text, as the parser finds them.
    fn comments_of(text: &str) -> Vec<&str> {
        parse(text, Dialect::Jsonc)
            .unwrap()
            .comments
            .iter()
            .map(|comment| &text[comment.clone()])
            .collect()
    }

    /// Section 12, acceptance test 17, for the editor: setting twice is
    /// setting once, every other entry and comment is unchanged, and taking
    /// the entry out again gives the original bytes.
    #[test]
    fn for_every_shape_setting_twice_is_setting_once_and_undoing_gives_the_original_bytes() {
        let shapes = shapes();
        assert_eq!(shapes.len(), 3 * 2 * 2 * 6 * 4 * 4 * 2 + 2 * 2 * 6 * 4 * 2);
        let mut exact_removals = 0;
        let mut strict_refusals = 0;
        for shape in shapes {
            let original = shape.text();
            let dialects: &[Dialect] = if parse(&original, Dialect::Json).is_ok() {
                &[Dialect::Json, Dialect::Jsonc]
            } else {
                // Comments and commas after last members: JSON refuses the
                // text, and nothing is written into it.
                assert!(shape.comments != Comments::None || shape.trailing);
                assert!(
                    matches!(
                        set(&original, &PATH, &entry(), Dialect::Json),
                        Err(JsonError::Syntax { .. })
                    ),
                    "{shape:?}\n{original}"
                );
                strict_refusals += 1;
                &[Dialect::Jsonc]
            };
            for dialect in dialects.iter().copied() {
                let context = format!("{shape:?} as {dialect:?}\n{original}");
                let before = json_of(&original, dialect);

                // Once.
                let (once, splice) = match set(&original, &PATH, &entry(), dialect) {
                    Ok(Set::Added { text, splice }) => (text, splice),
                    other => panic!("{other:?}\n{context}"),
                };
                assert_eq!(
                    get(&once, &PATH, dialect).unwrap(),
                    Some(entry()),
                    "{context}"
                );
                assert_eq!(
                    once.matches(&splice.inserted).count(),
                    1,
                    "the inserted bytes are in the text once\n{context}"
                );
                assert_eq!(
                    once.len(),
                    original.len() + splice.inserted.len() - splice.removed.len(),
                    "{context}"
                );

                // Twice is once.
                assert_eq!(
                    set(&once, &PATH, &entry(), dialect),
                    Ok(Set::Unchanged),
                    "{context}\n{once}"
                );

                // Every other entry is unchanged.
                let without = without_member(&json_of(&once, dialect), &PATH).unwrap();
                let pruned = match shape.servers {
                    Servers::Absent => without_member(&without, &["mcpServers"]).unwrap(),
                    _ => without.clone(),
                };
                assert!(pruned.same_as(&before), "{context}\n{once}");

                // Every comment is unchanged, and in its order.
                assert_eq!(
                    comments_of(&once),
                    comments_of(&original),
                    "{context}\n{once}"
                );
                // The line ending of the file is the only one in it.
                if shape.newline == "\r\n" && original.contains('\n') {
                    assert_eq!(
                        once.matches('\n').count(),
                        once.matches("\r\n").count(),
                        "{context}\n{once:?}"
                    );
                } else {
                    assert!(!once.contains('\r'), "{context}\n{once:?}");
                }
                assert_eq!(once.ends_with('\n'), original.ends_with('\n'), "{context}");

                // Undoing gives the original bytes.
                assert_eq!(
                    undo(&once, &PATH, &splice, dialect).unwrap().as_deref(),
                    Some(original.as_str()),
                    "{context}\n{once}"
                );

                // Taking the member out by its structure, as is done when
                // the record is lost, gives a document with everything else
                // in it, and the original bytes wherever the object the
                // entry went into was there and written closed or filled.
                let removed = remove(&once, &PATH, dialect).unwrap().unwrap();
                assert_eq!(get(&removed, &PATH, dialect).unwrap(), None, "{context}");
                assert!(
                    json_of(&removed, dialect).same_as(&without),
                    "{context}\n{removed}"
                );
                assert_eq!(comments_of(&removed), comments_of(&original), "{context}");
                if matches!(shape.servers, Servers::Empty | Servers::One | Servers::Two) {
                    assert_eq!(removed, original, "{context}");
                    exact_removals += 1;
                }
                assert_eq!(remove(&removed, &PATH, dialect).unwrap(), None, "{context}");

                // Another value replaces the bytes of the value and no
                // others.
                let (replaced, was) = match set(&once, &PATH, &other_entry(), dialect) {
                    Ok(Set::Replaced { text, replaced }) => (text, replaced),
                    other => panic!("{other:?}\n{context}"),
                };
                // What was replaced goes back, and the text is what it was.
                assert_eq!(
                    put_back(&replaced, &PATH, &was, dialect)
                        .unwrap()
                        .as_deref(),
                    Some(once.as_str()),
                    "{context}"
                );
                assert_eq!(
                    get(&replaced, &PATH, dialect).unwrap(),
                    Some(other_entry()),
                    "{context}"
                );
                let tree = parse(&once, dialect).unwrap();
                let span = find(tree.root.as_ref().unwrap(), &PATH)
                    .unwrap()
                    .unwrap()
                    .member
                    .value
                    .span
                    .clone();
                assert!(replaced.starts_with(&once[..span.start]), "{context}");
                assert!(replaced.ends_with(&once[span.end..]), "{context}");
            }
        }
        assert!(exact_removals > 1000, "{exact_removals}");
        assert!(strict_refusals > 1000, "{strict_refusals}");
    }
}

#[cfg(test)]
mod entry_tests {
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::adapters::env::testing::env_in;
    use crate::adapters::env::{KEEPS_CHANGING, backup_of};
    use crate::paths::testing::names_in;

    const PATH: [&str; 2] = ["mcpServers", "handoff"];
    const TOOL: &str = "Example";

    const OTHERS: &str = "{\n  \"mcpServers\": {\n    \"github\": {\n      \"command\": \
                          \"npx\",\n      \"args\": [\"-y\", \"server-github\"]\n    }\n  }\n}\n";

    fn value() -> Json {
        Json::Object(vec![
            (
                "command".to_owned(),
                Json::string("/Users/me/.handoff/bin/handoff"),
            ),
            ("args".to_owned(), Json::strings(["mcp"])),
        ])
    }

    /// An `Env` in `dir` and the entry `mcpServers.handoff` of
    /// `.tool/mcp.json` in its home, which holds `content` when given.
    fn sandbox(dir: &Path, content: Option<&[u8]>) -> (Env, JsonEntry<'static>) {
        let env = env_in(dir);
        let file = env.home().join(".tool").join("mcp.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        if let Some(content) = content {
            fs::write(&file, content).unwrap();
        }
        let entry = JsonEntry {
            tool: TOOL,
            file,
            path: &PATH,
            dialect: Dialect::Jsonc,
        };
        (env, entry)
    }

    fn text_of(entry: &JsonEntry<'_>) -> String {
        fs::read_to_string(&entry.file).unwrap()
    }

    #[test]
    fn the_entry_is_added_to_a_file_with_other_servers_and_taken_out_again_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OTHERS.as_bytes()));
        assert_eq!(entry.lookup(&env).unwrap(), Lookup::NoEntry);

        assert_eq!(entry.register(&env, &value()).unwrap(), Change::Added);
        let once = text_of(&entry);
        assert!(once.contains("\"github\""), "{once}");
        assert_eq!(entry.lookup(&env).unwrap(), Lookup::Entry(value()));
        assert_eq!(
            fs::read_to_string(backup_of(&entry.file)).unwrap(),
            OTHERS,
            "the file was backed up before it was changed"
        );
        assert_eq!(env.record().tools().unwrap(), [TOOL]);

        // Registering twice is registering once.
        assert_eq!(
            entry.register(&env, &value()).unwrap(),
            Change::AlreadyRight
        );
        assert_eq!(text_of(&entry), once);

        assert_eq!(entry.unregister(&env).unwrap(), Change::Removed);
        assert_eq!(text_of(&entry), OTHERS);
        assert_eq!(env.record().tools().unwrap(), Vec::<String>::new());
        assert_eq!(
            names_in(entry.file.parent().unwrap()),
            ["mcp.json"],
            "the file is again what the backup held, so the backup is gone, and no temporary \
             file is left"
        );
        assert!(!env.record().file().exists(), "no record is left");

        assert_eq!(
            entry.unregister(&env).unwrap(),
            Change::NothingToRemove,
            "there is nothing left to take out"
        );
        assert_eq!(text_of(&entry), OTHERS);
    }

    #[cfg(unix)]
    #[test]
    fn an_entry_that_is_right_is_not_written_again() {
        use crate::paths::testing::inode_of;
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OTHERS.as_bytes()));
        entry.register(&env, &value()).unwrap();
        let inode = inode_of(&entry.file);
        // A new run, as `init` run again is.
        let again = env_in(dir.path());
        fs::remove_file(backup_of(&entry.file)).unwrap();
        assert_eq!(
            entry.register(&again, &value()).unwrap(),
            Change::AlreadyRight
        );
        assert_eq!(inode_of(&entry.file), inode, "the file was not replaced");
        assert!(!backup_of(&entry.file).exists(), "and not backed up");
    }

    #[test]
    fn a_file_that_is_missing_is_created_with_just_the_entry() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), None);
        assert_eq!(entry.lookup(&env).unwrap(), Lookup::NoFile);
        assert_eq!(entry.unregister(&env).unwrap(), Change::NothingToRemove);
        assert!(!entry.file.exists());

        assert_eq!(entry.register(&env, &value()).unwrap(), Change::Added);
        assert_eq!(text_of(&entry), entry.snippet(&value()));
        assert_eq!(
            text_of(&entry),
            "{\n  \"mcpServers\": {\n    \"handoff\": {\n      \"command\": \
             \"/Users/me/.handoff/bin/handoff\",\n      \"args\": [\"mcp\"]\n    }\n  }\n}\n"
        );
        assert!(
            !backup_of(&entry.file).exists(),
            "there was nothing to back up"
        );

        // Section 9: "a file that did not exist does not exist".
        let later = env_in(dir.path());
        assert_eq!(entry.unregister(&later).unwrap(), Change::Removed);
        assert!(!entry.file.exists());
        assert_eq!(
            names_in(entry.file.parent().unwrap()),
            Vec::<String>::new(),
            "the folder was there before, and stays, with nothing in it"
        );
        assert_eq!(later.record().tools().unwrap(), Vec::<String>::new());
        assert!(!later.record().file().exists(), "no record is left");
    }

    /// Section 9, Muse Code: "A file that `init` creates holds it beside
    /// the entry, and `init --remove` deletes that file again when it holds
    /// nothing else."
    #[test]
    fn a_file_created_from_a_blank_holds_it_and_goes_when_nothing_else_is_left() {
        const BLANK: &str = "{\n  \"schema_version\": 1\n}\n";
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), None);
        assert_eq!(
            entry.register_with_blank(&env, &value(), BLANK).unwrap(),
            Change::Added
        );
        assert_eq!(
            text_of(&entry),
            "{\n  \"schema_version\": 1,\n  \"mcpServers\": {\n    \"handoff\": {\n      \
             \"command\": \"/Users/me/.handoff/bin/handoff\",\n      \"args\": [\"mcp\"]\n    \
             }\n  }\n}\n"
        );
        assert_eq!(
            entry.register_with_blank(&env, &value(), BLANK).unwrap(),
            Change::AlreadyRight
        );

        // Nobody changed it: the bytes come out, and the file goes.
        let later = env_in(dir.path());
        assert_eq!(
            entry.unregister_with_blank(&later, BLANK).unwrap(),
            Change::Removed
        );
        assert!(!entry.file.exists());
        assert!(!later.record().file().exists(), "no record is left");

        // The tool wrote it anew: what is left says what the blank says.
        assert_eq!(
            entry.register_with_blank(&env, &value(), BLANK).unwrap(),
            Change::Added
        );
        written_anew(&entry);
        let later = env_in(dir.path());
        assert_eq!(
            entry
                .unregister_where_written_with_blank(&later, BLANK)
                .unwrap(),
            Change::Removed
        );
        assert!(!entry.file.exists());

        // Without the blank, the same file stays, holding it.
        assert_eq!(
            entry.register_with_blank(&env, &value(), BLANK).unwrap(),
            Change::Added
        );
        assert_eq!(
            entry.unregister(&env_in(dir.path())).unwrap(),
            Change::Removed
        );
        assert_eq!(text_of(&entry), BLANK);
    }

    #[test]
    fn a_file_created_from_a_blank_stays_when_the_person_put_more_in_it() {
        const BLANK: &str = "{\n  \"schema_version\": 1\n}\n";
        for (at, more, kept) in [
            ("{\n", "{\n  \"theme\": \"dark\",\n", "\"theme\": \"dark\""),
            ("{\n", "{\n  // mine\n", "// mine"),
            (
                "\"mcpServers\": {\n",
                "\"mcpServers\": {\n    \"docs\": { \"url\": \"https://example.com/mcp\" },\n",
                "\"docs\": { \"url\": \"https://example.com/mcp\" }",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (env, entry) = sandbox(dir.path(), None);
            assert_eq!(
                entry.register_with_blank(&env, &value(), BLANK).unwrap(),
                Change::Added
            );
            let with_more = text_of(&entry).replacen(at, more, 1);
            fs::write(&entry.file, &with_more).unwrap();

            let later = env_in(dir.path());
            assert_eq!(
                entry.unregister_with_blank(&later, BLANK).unwrap(),
                Change::Removed,
                "{more:?}"
            );
            let left = text_of(&entry);
            assert!(left.contains(kept), "{more:?}: {left}");
            assert!(left.contains("\"schema_version\": 1"), "{left}");
            assert!(!left.contains("handoff"), "{more:?}: {left}");
        }
    }

    #[test]
    fn a_blank_is_a_document_without_a_comment_whatever_its_layout() {
        let blank = "{\n  \"schema_version\": 1\n}\n";
        for (text, same) in [
            ("{\"schema_version\":1}", true),
            ("{ \"schema_version\" : 1 }\n\n", true),
            ("{\"schema_version\": 1, \"mcpServers\": {}}", false),
            ("{\"schema_version\": 1} // kept", false),
            ("{\"schema_version\": 2}", false),
            ("{}", false),
            ("", false),
            ("not json", false),
        ] {
            assert_eq!(is_blank(text, blank, Dialect::Jsonc), same, "{text:?}");
        }
        assert!(!is_blank("", "", Dialect::Jsonc), "an empty blank is none");
    }

    #[test]
    fn a_file_init_created_stays_when_it_holds_something_else_afterwards() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), None);
        assert_eq!(entry.register(&env, &value()).unwrap(), Change::Added);
        // The person adds a setting of their own to the file.
        let with_more = text_of(&entry).replacen("{\n", "{\n  \"theme\": \"dark\",\n", 1);
        fs::write(&entry.file, &with_more).unwrap();

        let later = env_in(dir.path());
        assert_eq!(entry.unregister(&later).unwrap(), Change::Removed);
        assert_eq!(
            text_of(&entry),
            "{\n  \"theme\": \"dark\"\n}\n",
            "the object `init` created is gone, and what the person added stays"
        );
        assert_eq!(names_in(entry.file.parent().unwrap()), ["mcp.json"]);
        assert!(!later.record().file().exists(), "no record is left");
    }

    /// What a tool does when a setting is saved: it writes its file again in
    /// its own layout, and the bytes `init` put in are not found any more.
    fn written_anew(entry: &JsonEntry<'_>) {
        let json: serde_json::Value = serde_json::from_str(&text_of(entry)).unwrap();
        fs::write(&entry.file, serde_json::to_string(&json).unwrap()).unwrap();
    }

    /// Section 9: "A file or a container that `init` created and that holds
    /// nothing else afterwards goes with them."
    #[test]
    fn what_init_created_goes_also_after_the_tool_wrote_the_file_anew() {
        // A file, an object in a file, and the document of a blank file.
        for (before, after) in [
            (None, None),
            (
                Some("{\n  \"theme\": \"dark\"\n}\n"),
                Some("{\"theme\":\"dark\"}"),
            ),
            (Some("{}\n"), Some("{}")),
            (Some("\n"), Some("\n")),
            (Some(""), Some("")),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (env, entry) = sandbox(dir.path(), before.map(str::as_bytes));
            assert_eq!(entry.register(&env, &value()).unwrap(), Change::Added);
            written_anew(&entry);

            let later = env_in(dir.path());
            assert_eq!(
                entry.unregister(&later).unwrap(),
                Change::Removed,
                "{before:?}"
            );
            assert_eq!(
                fs::read_to_string(&entry.file).ok().as_deref(),
                after,
                "{before:?}"
            );
            assert!(!later.record().file().exists(), "{before:?}");
        }
    }

    #[test]
    fn an_object_the_person_had_stays_also_when_it_is_empty() {
        for before in ["{\"mcpServers\": {}}", "{\n  \"mcpServers\": { }\n}\n"] {
            // Nobody changed the file in between: byte for byte.
            let dir = tempfile::tempdir().unwrap();
            let (env, entry) = sandbox(dir.path(), Some(before.as_bytes()));
            assert_eq!(entry.register(&env, &value()).unwrap(), Change::Added);
            assert_eq!(
                entry.unregister(&env_in(dir.path())).unwrap(),
                Change::Removed
            );
            assert_eq!(text_of(&entry), before);
            assert_eq!(names_in(entry.file.parent().unwrap()), ["mcp.json"]);

            // The tool wrote the file anew in between: the object is still
            // there, as the tool writes it.
            assert_eq!(entry.register(&env, &value()).unwrap(), Change::Added);
            written_anew(&entry);
            assert_eq!(
                entry.unregister(&env_in(dir.path())).unwrap(),
                Change::Removed
            );
            assert_eq!(text_of(&entry), "{\"mcpServers\":{}}", "{before:?}");
        }
    }

    #[test]
    fn an_object_init_created_stays_when_the_person_put_a_server_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(b"{}\n"));
        assert_eq!(entry.register(&env, &value()).unwrap(), Change::Added);
        let mut json: serde_json::Value = serde_json::from_str(&text_of(&entry)).unwrap();
        json["mcpServers"]["mine"] = serde_json::json!({ "command": "mine" });
        fs::write(&entry.file, serde_json::to_string(&json).unwrap()).unwrap();
        assert_eq!(
            entry.unregister(&env_in(dir.path())).unwrap(),
            Change::Removed
        );
        assert_eq!(
            text_of(&entry),
            "{\"mcpServers\":{\"mine\":{\"command\":\"mine\"}}}"
        );
    }

    /// An object `init` created that the person emptied by hand, entry and
    /// all, still goes: it holds nothing else.
    #[test]
    fn an_object_init_created_goes_also_when_the_entry_is_gone_already() {
        let dir = tempfile::tempdir().unwrap();
        let before = "{\n  \"theme\": \"dark\"\n}\n";
        let (env, entry) = sandbox(dir.path(), Some(before.as_bytes()));
        assert_eq!(entry.register(&env, &value()).unwrap(), Change::Added);
        fs::write(
            &entry.file,
            "{\n  \"theme\": \"dark\",\n  \"mcpServers\": {}\n}\n",
        )
        .unwrap();
        let later = env_in(dir.path());
        assert_eq!(entry.unregister(&later).unwrap(), Change::Removed);
        assert_eq!(text_of(&entry), before);
        assert_eq!(names_in(entry.file.parent().unwrap()), ["mcp.json"]);
        assert_eq!(entry.unregister(&later).unwrap(), Change::NothingToRemove);
    }

    #[test]
    fn a_file_that_is_empty_gets_the_entry_and_is_empty_again_afterwards() {
        for blank in ["", "\n", " \r\n"] {
            let dir = tempfile::tempdir().unwrap();
            let (env, entry) = sandbox(dir.path(), Some(blank.as_bytes()));
            assert_eq!(entry.lookup(&env).unwrap(), Lookup::NoEntry);
            assert_eq!(entry.register(&env, &value()).unwrap(), Change::Added);
            assert_eq!(text_of(&entry), entry.snippet(&value()));
            assert_eq!(entry.unregister(&env).unwrap(), Change::Removed);
            assert_eq!(text_of(&entry), blank, "{blank:?}");
        }
    }

    #[test]
    fn what_the_person_changed_since_is_kept_when_the_entry_is_taken_out() {
        let dir = tempfile::tempdir().unwrap();
        let before = "{\n  \"theme\": \"dark\"\n}\n";
        let (env, entry) = sandbox(dir.path(), Some(before.as_bytes()));
        assert_eq!(entry.register(&env, &value()).unwrap(), Change::Added);
        let changed = text_of(&entry).replace("\"dark\"", "\"light\"");
        fs::write(&entry.file, &changed).unwrap();

        // A later run of `init --remove`.
        let later = env_in(dir.path());
        assert_eq!(entry.unregister(&later).unwrap(), Change::Removed);
        assert_eq!(text_of(&entry), "{\n  \"theme\": \"light\"\n}\n");
        assert_eq!(
            fs::read_to_string(backup_of(&entry.file)).unwrap(),
            before,
            "the backup is never replaced, and it stays: the file is not what it holds"
        );
        assert!(!later.record().file().exists(), "no record is left");
    }

    #[test]
    fn without_the_record_the_entry_is_still_taken_out() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OTHERS.as_bytes()));
        entry.register(&env, &value()).unwrap();
        fs::remove_file(env.record().file()).unwrap();
        assert_eq!(entry.unregister(&env).unwrap(), Change::Removed);
        assert_eq!(text_of(&entry), OTHERS);

        // An entry a person wrote by hand, in a file the record never
        // knew.
        let by_hand = "{\"mcpServers\": {\"handoff\": {\"command\": \"x\"}, \"z\": 1}}";
        fs::write(&entry.file, by_hand).unwrap();
        assert_eq!(entry.unregister(&env).unwrap(), Change::Removed);
        assert_eq!(text_of(&entry), "{\"mcpServers\": {\"z\": 1}}");
    }

    #[test]
    fn a_record_for_another_file_is_not_used_for_this_one() {
        let dir = tempfile::tempdir().unwrap();
        let before = "{\n  \"theme\": \"dark\"\n}\n";
        let (env, entry) = sandbox(dir.path(), Some(before.as_bytes()));
        entry.register(&env, &value()).unwrap();
        let registered = text_of(&entry);

        // The same entry in another file of the same tool, as when a tool
        // reads `settings.json` or `settings.jsonc`.
        let other = JsonEntry {
            file: entry.file.with_file_name("mcp.jsonc"),
            ..entry.clone()
        };
        fs::write(&other.file, &registered).unwrap();
        assert_eq!(other.unregister(&env).unwrap(), Change::Removed);
        assert_eq!(
            fs::read_to_string(&other.file).unwrap(),
            "{\n  \"theme\": \"dark\",\n  \"mcpServers\": {}\n}\n",
            "taken out by its structure, not by another file's record"
        );
        // What the record holds for the first file is still there for it.
        assert_eq!(entry.unregister(&env).unwrap(), Change::Removed);
        assert_eq!(text_of(&entry), before);
        assert_eq!(env.record().tools().unwrap(), Vec::<String>::new());
    }

    /// The record says which file was written and with which value, so
    /// that an adapter of a tool with two files takes out exactly the entry
    /// `init` wrote (section 9: "deletes every entry it added").
    #[test]
    fn the_record_says_which_file_was_written_and_with_which_value() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OTHERS.as_bytes()));
        let other = JsonEntry {
            file: entry.file.with_file_name("mcp.jsonc"),
            ..entry.clone()
        };
        assert_eq!(entry.written(&env).unwrap(), None);

        // A value with every kind of thing a JSON value holds.
        let odd = Json::Object(vec![
            ("command".to_owned(), Json::string("C:\\Program \"x\"\n")),
            ("args".to_owned(), Json::strings(["mcp"])),
            (
                "more".to_owned(),
                Json::Array(vec![
                    Json::Null,
                    Json::Bool(true),
                    Json::Number("1e3".into()),
                ]),
            ),
            ("env".to_owned(), Json::Object(Vec::new())),
        ]);
        for value in [value(), odd] {
            assert!(matches!(
                entry.register(&env, &value).unwrap(),
                Change::Added | Change::Replaced
            ));
            let written = Written {
                file: entry.file.clone(),
                value: Some(value),
            };
            assert_eq!(entry.written(&env).unwrap(), Some(written.clone()));
            // It is the tool's note for the path, whichever file asks.
            assert_eq!(other.written(&env).unwrap(), Some(written));
        }

        // What was written is out of the record with the entry.
        assert_eq!(entry.unregister(&env).unwrap(), Change::Removed);
        assert_eq!(entry.written(&env).unwrap(), None);
        assert_eq!(env.record().tools().unwrap(), Vec::<String>::new());

        // A note whose value cannot be read still names the file.
        let mut note = Note::new();
        note.set("mcpServers.handoff#file", "/somewhere/mcp.json");
        note.set("mcpServers.handoff#value", "{not json");
        env.record().put(TOOL, &note).unwrap();
        assert_eq!(
            entry.written(&env).unwrap(),
            Some(Written {
                file: PathBuf::from("/somewhere/mcp.json"),
                value: None,
            })
        );
    }

    /// A file with a server of the person's own under the name, laid out by
    /// hand, with a comment and a token in it.
    const OWN: &str = "{\n  \"mcpServers\": {\n    \"handoff\": { \"command\":\"/opt/other/handoff-notes\",\n        // mine\n        \"env\": {\"TOKEN\": \"mine\"} },\n    \"z\": 1\n  }\n}\n";

    /// The same file with the entry `init` writes in the place of that
    /// server.
    const OWN_REPLACED: &str = "{\n  \"mcpServers\": {\n    \"handoff\": {\n      \"command\": \
                                \"/Users/me/.handoff/bin/handoff\",\n      \"args\": \
                                [\"mcp\"]\n    },\n    \"z\": 1\n  }\n}\n";

    /// Section 9: "An entry or a skill named `handoff` that `init` did not
    /// write is replaced. `init` says so and names the backup that holds it.
    /// The record keeps what was replaced, and `init --remove` puts it back
    /// in the place of what `init` wrote: the same bytes in a file `init`
    /// edits."
    #[test]
    fn an_entry_init_did_not_write_is_replaced_and_put_back_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OWN.as_bytes()));
        let backup = backup_of(&entry.file);
        assert_eq!(
            entry.register(&env, &value()).unwrap(),
            Change::ReplacedAfterBackup(vec![backup.clone()])
        );
        assert_eq!(text_of(&entry), OWN_REPLACED);
        assert_eq!(fs::read_to_string(&backup).unwrap(), OWN);
        assert_eq!(env.record().tools().unwrap(), [TOOL]);
        // The record keeps the bytes of the value that was replaced.
        let note = env.record().get(TOOL).unwrap().unwrap();
        assert_eq!(
            note.get("mcpServers.handoff#replaced"),
            Some(
                "{ \"command\":\"/opt/other/handoff-notes\",\n        // mine\n        \"env\": \
                 {\"TOKEN\": \"mine\"} }"
            )
        );
        assert_eq!(note.get("mcpServers.handoff#inserted"), None);

        // Registering twice is registering once: the record is not touched.
        let recorded = fs::read(env.record().file()).unwrap();
        assert_eq!(
            entry.register(&env_in(dir.path()), &value()).unwrap(),
            Change::AlreadyRight
        );
        assert_eq!(fs::read(env.record().file()).unwrap(), recorded);

        // A later run of `init --remove`: the person's entry is in the place
        // of the one `init` wrote, and the file is what it was.
        let later = env_in(dir.path());
        assert_eq!(entry.unregister(&later).unwrap(), Change::PutBack);
        assert_eq!(text_of(&entry), OWN, "byte for byte");
        assert!(
            !backup.exists(),
            "the file is again what the backup holds, so the backup goes"
        );
        assert_eq!(later.record().tools().unwrap(), Vec::<String>::new());
        assert!(!later.record().file().exists(), "no record is left");
        assert_eq!(names_in(entry.file.parent().unwrap()), ["mcp.json"]);
    }

    /// Registering twice does not lose what the first one replaced, also
    /// when the second writes another entry over the one `init` wrote.
    #[test]
    fn the_persons_entry_is_put_back_also_after_init_replaced_its_own_entry() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OWN.as_bytes()));
        let backup = backup_of(&entry.file);
        let earlier = Json::Object(vec![
            ("command".to_owned(), Json::string("npx")),
            (
                "args".to_owned(),
                Json::strings(["-y", "@handoffmd/cli", "mcp"]),
            ),
        ]);
        assert_eq!(
            entry.register(&env, &earlier).unwrap(),
            Change::ReplacedAfterBackup(vec![backup.clone()])
        );
        assert_eq!(
            entry.register(&env_in(dir.path()), &value()).unwrap(),
            Change::Replaced,
            "the entry `init` wrote itself needs no backup"
        );
        assert_eq!(text_of(&entry), OWN_REPLACED);
        assert_eq!(fs::read_to_string(&backup).unwrap(), OWN);
        assert_eq!(
            entry.register(&env_in(dir.path()), &value()).unwrap(),
            Change::AlreadyRight
        );

        let later = env_in(dir.path());
        assert_eq!(entry.unregister(&later).unwrap(), Change::PutBack);
        assert_eq!(text_of(&entry), OWN, "byte for byte");
        assert!(!backup.exists());
        assert!(!later.record().file().exists());
    }

    /// What the person changed elsewhere in the file since stays, and so do
    /// members they added beside what `init` wrote: the entry is still
    /// `init`'s, and the person's own goes back in its place.
    #[test]
    fn the_persons_entry_is_put_back_into_a_file_that_was_changed_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OWN.as_bytes()));
        let backup = backup_of(&entry.file);
        entry.register(&env, &value()).unwrap();
        let changed = OWN_REPLACED
            .replace("\"z\": 1", "\"z\": 2, // changed\n    \"more\": {}")
            .replace("[\"mcp\"]\n", "[\"mcp\"],\n      \"timeout\": 5\n");
        assert_ne!(changed, OWN_REPLACED);
        fs::write(&entry.file, &changed).unwrap();

        let later = env_in(dir.path());
        assert_eq!(entry.unregister(&later).unwrap(), Change::PutBack);
        assert_eq!(
            text_of(&entry),
            OWN.replace("\"z\": 1", "\"z\": 2, // changed\n    \"more\": {}")
        );
        assert_eq!(
            fs::read_to_string(&backup).unwrap(),
            OWN,
            "the file is not what the backup holds, so the backup stays"
        );
        assert!(!later.record().file().exists());
    }

    /// Section 9: "A part the person has changed otherwise is theirs", and
    /// "`init --remove` leaves it, says so, and forgets it". Nothing is put
    /// back over it.
    #[test]
    fn the_persons_entry_is_not_put_back_over_an_entry_the_person_changed_since() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OWN.as_bytes()));
        let backup = backup_of(&entry.file);
        entry.register(&env, &value()).unwrap();
        let theirs = OWN_REPLACED.replace("/Users/me/.handoff/bin/handoff", "/opt/newer/notes");
        assert_ne!(theirs, OWN_REPLACED);
        fs::write(&entry.file, &theirs).unwrap();

        let later = env_in(dir.path());
        let change = entry.unregister(&later).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{change:?}");
        };
        assert!(
            manual.reason.contains("was changed since"),
            "{}",
            manual.reason
        );
        assert_eq!(text_of(&entry), theirs, "it is left as it is");
        assert_eq!(fs::read_to_string(&backup).unwrap(), OWN);
        assert!(
            !later.record().file().exists(),
            "the record forgets the entry, and what it replaced with it"
        );
        // And nothing is put back later either.
        assert_eq!(
            entry.unregister(&env_in(dir.path())).unwrap(),
            Change::Removed,
            "without a record, what bears the name goes"
        );
        assert!(!text_of(&entry).contains("handoff"));
    }

    /// Where the person took `init`'s entry out, nothing stands in its
    /// place, and nothing is put back.
    #[test]
    fn the_persons_entry_is_not_put_back_where_inits_entry_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OWN.as_bytes()));
        let backup = backup_of(&entry.file);
        entry.register(&env, &value()).unwrap();
        let without = "{\n  \"mcpServers\": {\n    \"z\": 1\n  }\n}\n";
        fs::write(&entry.file, without).unwrap();

        let later = env_in(dir.path());
        assert_eq!(entry.unregister(&later).unwrap(), Change::NothingToRemove);
        assert_eq!(text_of(&entry), without);
        assert_eq!(fs::read_to_string(&backup).unwrap(), OWN);
        assert!(!later.record().file().exists());

        // A later `init` adds the entry anew, and keeps nothing to put back.
        let again = env_in(dir.path());
        assert_eq!(entry.register(&again, &value()).unwrap(), Change::Added);
        let note = again.record().get(TOOL).unwrap().unwrap();
        assert_eq!(note.get("mcpServers.handoff#replaced"), None);
        assert_eq!(
            entry.unregister(&env_in(dir.path())).unwrap(),
            Change::Removed
        );
        assert_eq!(text_of(&entry), without);
    }

    /// Bytes that cannot be shown to be the one value are not put into the
    /// file: it is left as it is, with `init`'s entry, and the answer names
    /// the backup.
    #[test]
    fn what_cannot_be_put_back_soundly_leaves_the_file_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OWN.as_bytes()));
        let backup = backup_of(&entry.file);
        entry.register(&env, &value()).unwrap();
        // A record that was damaged: what it keeps is not one value.
        let mut note = env.record().get(TOOL).unwrap().unwrap();
        note.set(
            "mcpServers.handoff#replaced",
            "{\"command\": \"x\"}, \"more\": {}",
        );
        env.record().put(TOOL, &note).unwrap();

        let later = env_in(dir.path());
        let change = entry.unregister(&later).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{change:?}");
        };
        assert!(
            manual.reason.contains("cannot be put back")
                && manual.reason.contains(&backup.display().to_string()),
            "{}",
            manual.reason
        );
        assert_eq!(text_of(&entry), OWN_REPLACED, "left as it is");
        assert_eq!(fs::read_to_string(&backup).unwrap(), OWN);
        assert_eq!(later.record().tools().unwrap(), [TOOL]);
    }

    /// The file is put back only while it is still what was read (section
    /// 9: "it reads it again before the rename and starts over").
    #[test]
    fn the_persons_entry_is_put_back_into_what_the_file_holds_at_the_last_moment() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OWN.as_bytes()));
        entry.register(&env, &value()).unwrap();
        let saved = OWN_REPLACED.replace("\"z\": 1", "\"z\": 2");
        let file = entry.file.clone();
        let once = std::sync::atomic::AtomicBool::new(false);
        let pausing = {
            let saved = saved.clone();
            env_in(dir.path()).pausing(move |path| {
                if path == file && !once.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    fs::write(path, &saved).unwrap();
                }
            })
        };
        assert_eq!(entry.unregister(&pausing).unwrap(), Change::PutBack);
        assert_eq!(text_of(&entry), OWN.replace("\"z\": 1", "\"z\": 2"));
    }

    /// The record that keeps a person's entry is as closed as the handoff
    /// folder (section 9: "The record may hold bytes of the tool's file
    /// around an entry, and is mode 0600").
    #[cfg(unix)]
    #[test]
    fn the_record_that_keeps_a_persons_entry_is_closed_to_other_users() {
        use crate::paths::testing::mode_of;
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OWN.as_bytes()));
        entry.register(&env, &value()).unwrap();
        assert!(
            fs::read_to_string(env.record().file())
                .unwrap()
                .contains("TOKEN"),
            "the record holds the person's entry"
        );
        assert_eq!(mode_of(env.record().file()), 0o600);
    }

    /// An entry that `init` wrote in an earlier run, for another path of the
    /// binary, is `init`'s own to replace. No backup is written for it, and
    /// taking it out still gives the file as it was before `init`.
    #[test]
    fn an_entry_init_wrote_earlier_is_replaced_and_removal_still_gives_the_original() {
        let earlier = Json::Object(vec![
            ("command".to_owned(), Json::string("npx")),
            (
                "args".to_owned(),
                Json::strings(["-y", "@handoffmd/cli", "mcp"]),
            ),
        ]);
        for before in [Some(OTHERS), Some("{\n  \"theme\": \"dark\"\n}\n"), None] {
            let dir = tempfile::tempdir().unwrap();
            let (env, entry) = sandbox(dir.path(), before.map(str::as_bytes));
            assert_eq!(entry.register(&env, &earlier).unwrap(), Change::Added);

            let second = env_in(dir.path());
            assert_eq!(
                entry.register(&second, &value()).unwrap(),
                Change::Replaced,
                "{before:?}"
            );
            assert_eq!(entry.lookup(&second).unwrap(), Lookup::Entry(value()));
            assert_eq!(
                fs::read_to_string(backup_of(&entry.file)).ok().as_deref(),
                before,
                "the backup holds the file as it was before `init`, or is not there"
            );

            let third = env_in(dir.path());
            assert_eq!(entry.unregister(&third).unwrap(), Change::Removed);
            assert_eq!(
                fs::read_to_string(&entry.file).ok().as_deref(),
                before,
                "byte for byte, or no file where there was none"
            );
            assert!(!backup_of(&entry.file).exists(), "{before:?}");
            assert!(!third.record().file().exists(), "{before:?}");
        }
    }

    /// The same when the bytes of the earlier entry are no longer found:
    /// the value is replaced where it stands, and what `init` created is
    /// still known to be `init`'s.
    #[test]
    fn an_entry_init_wrote_earlier_is_replaced_also_after_the_tool_wrote_the_file_anew() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(b"{\"theme\":\"dark\"}"));
        let earlier = Json::Object(vec![("command".to_owned(), Json::string("/old/handoff"))]);
        assert_eq!(entry.register(&env, &earlier).unwrap(), Change::Added);
        written_anew(&entry);
        assert_eq!(
            entry.register(&env_in(dir.path()), &value()).unwrap(),
            Change::Replaced
        );
        assert_eq!(
            entry.unregister(&env_in(dir.path())).unwrap(),
            Change::Removed
        );
        assert_eq!(text_of(&entry), "{\"theme\":\"dark\"}");
        assert!(!backup_of(&entry.file).exists());
    }

    /// The backup is never replaced. Where an older one is there, nothing
    /// would hold an entry of the person's own, so it is not replaced.
    #[test]
    fn an_entry_init_did_not_write_stays_when_no_backup_can_hold_it() {
        let dir = tempfile::tempdir().unwrap();
        let own = "{\"mcpServers\": {\"handoff\": {\"command\": \"/opt/mine\"}}}";
        let (env, entry) = sandbox(dir.path(), Some(own.as_bytes()));
        let backup = backup_of(&entry.file);
        fs::write(&backup, "from an earlier init").unwrap();

        let change = entry.register(&env, &value()).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{change:?}");
        };
        assert_eq!(manual.place, entry.file.display().to_string());
        assert_eq!(manual.entry, entry.snippet(&value()));
        assert!(
            manual.reason.contains(&backup.display().to_string()),
            "the reason names the backup that is in the way: {}",
            manual.reason
        );
        assert!(!manual.reason.contains('\n'));
        assert_eq!(text_of(&entry), own, "untouched");
        assert_eq!(fs::read_to_string(&backup).unwrap(), "from an earlier init");
        assert!(!env.record().file().exists(), "nothing was recorded");

        // A backup that holds exactly this file is the backup of it.
        fs::write(&backup, own).unwrap();
        assert_eq!(
            entry.register(&env, &value()).unwrap(),
            Change::ReplacedAfterBackup(vec![backup.clone()])
        );
        assert_eq!(fs::read_to_string(&backup).unwrap(), own);
    }

    /// A tool that saves its settings while `init` edits the file keeps
    /// what it saved: the edit starts over from the new content.
    #[test]
    fn a_file_that_changes_while_it_is_edited_is_edited_again_from_what_it_holds_then() {
        let saved = OTHERS.replace("server-github", "server-github@2");
        let dir = tempfile::tempdir().unwrap();
        let (_, entry) = sandbox(dir.path(), Some(OTHERS.as_bytes()));

        // Once, at the moment the file is about to be replaced.
        let once = |saved: String| {
            let done = std::sync::atomic::AtomicBool::new(false);
            env_in(dir.path()).pausing(move |path| {
                if !done.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    fs::write(path, &saved).unwrap();
                }
            })
        };
        let env = once(saved.clone());
        assert_eq!(entry.register(&env, &value()).unwrap(), Change::Added);
        let registered = text_of(&entry);
        assert!(registered.contains("server-github@2"), "{registered}");
        assert_eq!(entry.lookup(&env).unwrap(), Lookup::Entry(value()));
        assert_eq!(
            fs::read_to_string(backup_of(&entry.file)).unwrap(),
            saved,
            "the backup holds the file as it was when `init` changed it"
        );

        // The same when the entry is taken out.
        let saved_again = registered.replace("server-github@2", "server-github@3");
        let env = once(saved_again);
        assert_eq!(entry.unregister(&env).unwrap(), Change::Removed);
        assert_eq!(
            text_of(&entry),
            OTHERS.replace("server-github", "server-github@3")
        );
        assert!(!env.record().file().exists(), "no record is left");
    }

    #[test]
    fn a_file_that_keeps_changing_is_left_as_it_is_and_the_entry_is_given_to_paste() {
        let dir = tempfile::tempdir().unwrap();
        let (_, entry) = sandbox(dir.path(), Some(OTHERS.as_bytes()));
        let saves = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let always = || {
            let saves = std::sync::Arc::clone(&saves);
            env_in(dir.path()).pausing(move |path| {
                let number = saves.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let text = fs::read_to_string(path).unwrap();
                fs::write(
                    path,
                    text.replacen("{", &format!("{{\n  \"n{number}\": 0,"), 1),
                )
                .unwrap();
            })
        };

        let env = always();
        let change = entry.register(&env, &value()).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{change:?}");
        };
        assert_eq!(manual.reason, KEEPS_CHANGING);
        assert_eq!(manual.entry, entry.snippet(&value()));
        assert_eq!(
            saves.load(std::sync::atomic::Ordering::SeqCst),
            crate::adapters::env::ATTEMPTS,
            "a few times, and then no more"
        );
        assert_eq!(entry.lookup(&env).unwrap(), Lookup::NoEntry);
        assert_eq!(
            names_in(entry.file.parent().unwrap()),
            ["mcp.json"],
            "no backup and no temporary file"
        );
        assert!(!env.record().file().exists(), "nothing was recorded");

        // Taking the entry out of such a file is left to the person too,
        // and the record is kept until it is out.
        assert_eq!(
            entry.register(&env_in(dir.path()), &value()).unwrap(),
            Change::Added
        );
        let change = entry.unregister(&always()).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{change:?}");
        };
        assert_eq!(manual.reason, KEEPS_CHANGING);
        assert_eq!(manual.entry, "the member mcpServers > handoff");
        assert_eq!(
            entry.lookup(&env_in(dir.path())).unwrap(),
            Lookup::Entry(value())
        );
        assert_eq!(env_in(dir.path()).record().tools().unwrap(), [TOOL]);
    }

    #[test]
    fn a_file_that_cannot_be_parsed_is_left_untouched_and_the_entry_is_given_to_paste() {
        for bad in [
            &b"{\n  \"mcpServers\": {\n"[..],
            b"{\"mcpServers\": []}",
            b"[]",
            b"{\"mcpServers\": {\"a\": 1 \"b\": 2}}",
            b"{\"mcpServers\": {}, \"mcpServers\": {}}",
            b"\xff\xfe{}",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (env, entry) = sandbox(dir.path(), Some(bad));
            let change = entry.register(&env, &value()).unwrap();
            let Change::Manual(manual) = change else {
                panic!("{change:?} for {:?}", String::from_utf8_lossy(bad));
            };
            assert_eq!(manual.place, entry.file.display().to_string());
            assert_eq!(manual.entry, entry.snippet(&value()));
            assert!(!manual.reason.is_empty() && !manual.reason.contains('\n'));
            assert_eq!(fs::read(&entry.file).unwrap(), bad, "untouched");
            assert_eq!(
                names_in(entry.file.parent().unwrap()),
                ["mcp.json"],
                "no backup, no temporary file"
            );
            assert_eq!(env.record().tools().unwrap(), Vec::<String>::new());
            assert!(!env.record().file().exists(), "nothing was recorded");
        }
    }

    #[test]
    fn a_file_that_cannot_be_parsed_is_not_unregistered_from_and_says_what_to_delete() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OTHERS.as_bytes()));
        entry.register(&env, &value()).unwrap();
        // The person breaks the file afterwards.
        let broken = format!("{}}}", text_of(&entry));
        fs::write(&entry.file, &broken).unwrap();

        assert!(matches!(
            entry.lookup(&env).unwrap(),
            Lookup::Unreadable(reason)
                if reason.contains("something after the end of the document")
        ));
        let change = entry.unregister(&env).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{change:?}");
        };
        assert_eq!(manual.entry, "the member mcpServers > handoff");
        assert_eq!(text_of(&entry), broken, "untouched");
        assert_eq!(
            env.record().tools().unwrap(),
            [TOOL],
            "the record is kept until the entry is out"
        );

        let not_text = b"\xff";
        fs::write(&entry.file, not_text).unwrap();
        assert_eq!(
            entry.lookup(&env).unwrap(),
            Lookup::Unreadable("it is not UTF-8 text".to_owned())
        );
        assert!(matches!(entry.unregister(&env).unwrap(), Change::Manual(_)));
        assert_eq!(fs::read(&entry.file).unwrap(), not_text);
    }

    #[test]
    fn a_file_without_the_entry_is_not_written_when_nothing_is_to_be_taken_out() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OTHERS.as_bytes()));
        assert_eq!(entry.unregister(&env).unwrap(), Change::NothingToRemove);
        assert_eq!(text_of(&entry), OTHERS);
        assert_eq!(names_in(entry.file.parent().unwrap()), ["mcp.json"]);
    }

    #[test]
    fn a_strict_file_with_a_comment_is_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let commented = "{\n  // mine\n  \"mcpServers\": {}\n}\n";
        let (env, entry) = sandbox(dir.path(), Some(commented.as_bytes()));
        let strict = JsonEntry {
            dialect: Dialect::Json,
            ..entry.clone()
        };
        assert!(matches!(
            strict.register(&env, &value()).unwrap(),
            Change::Manual(_)
        ));
        assert_eq!(text_of(&entry), commented);
        // Read as JSONC, the same file takes the entry and keeps its
        // comment.
        assert_eq!(entry.register(&env, &value()).unwrap(), Change::Added);
        assert!(text_of(&entry).contains("  // mine\n"));
        assert_eq!(entry.unregister(&env).unwrap(), Change::Removed);
        assert_eq!(text_of(&entry), commented);
    }

    #[test]
    fn two_entries_of_one_tool_keep_their_own_parts_of_its_note() {
        let dir = tempfile::tempdir().unwrap();
        let before = "{\n  \"theme\": \"dark\"\n}\n";
        let (env, servers) = sandbox(dir.path(), Some(before.as_bytes()));
        let hooks = JsonEntry {
            file: servers.file.with_file_name("settings.json"),
            path: &["hooks", "handoff"],
            ..servers.clone()
        };
        fs::write(&hooks.file, before).unwrap();

        assert_eq!(servers.register(&env, &value()).unwrap(), Change::Added);
        assert_eq!(
            hooks.register(&env, &Json::Bool(true)).unwrap(),
            Change::Added
        );
        let note = env.record().get(TOOL).unwrap().unwrap();
        assert_eq!(
            note.get("mcpServers.handoff#file"),
            Some(servers.file.to_str().unwrap())
        );
        assert_eq!(
            note.get("hooks.handoff#file"),
            Some(hooks.file.to_str().unwrap())
        );
        assert_eq!(note.get("hooks.handoff#removed"), Some(""));
        assert_eq!(
            note.get("hooks.handoff#inserted"),
            Some(",\n  \"hooks\": {\n    \"handoff\": true\n  }")
        );
        // The object that was created around each entry, by its path.
        assert_eq!(note.get("hooks.handoff#created"), Some("[\"hooks\"]"));
        assert_eq!(
            note.get("mcpServers.handoff#created"),
            Some("[\"mcpServers\"]")
        );

        assert_eq!(servers.unregister(&env).unwrap(), Change::Removed);
        assert_eq!(text_of(&servers), before);
        assert_eq!(
            env.record().tools().unwrap(),
            [TOOL],
            "the other entry is still recorded"
        );
        assert_eq!(hooks.unregister(&env).unwrap(), Change::Removed);
        assert_eq!(text_of(&hooks), before);
        assert_eq!(env.record().tools().unwrap(), Vec::<String>::new());
    }

    /// The record is written before the file, so that what is written is
    /// always known. When the file then cannot be written, the record is
    /// made what it was: a tool for which nothing was registered is not in
    /// it, and what an earlier run noted is still there.
    #[test]
    fn a_file_that_cannot_be_written_leaves_the_record_as_it_was() {
        let stale = "{\"mcpServers\": {\"handoff\": {\"command\": \"/old/handoff\"}}}";
        for before in [OTHERS, stale] {
            let dir = tempfile::tempdir().unwrap();
            let (env, entry) = sandbox(dir.path(), Some(before.as_bytes()));
            // The backup cannot be made: a folder has its name.
            fs::create_dir(backup_of(&entry.file)).unwrap();
            let error = entry.register(&env, &value()).unwrap_err();
            assert!(matches!(error, AdapterError::Io { .. }), "{error:?}");
            assert_eq!(text_of(&entry), before, "untouched");
            assert_eq!(env.record().tools().unwrap(), Vec::<String>::new());
            assert!(!env.record().file().exists(), "no record is left behind");

            // With a note from before, of another entry of the same tool.
            let mut earlier = Note::new();
            earlier.set("hooks.handoff#file", "/somewhere/settings.json");
            env.record().put(TOOL, &earlier).unwrap();
            assert!(entry.register(&env, &value()).is_err());
            assert_eq!(env.record().get(TOOL).unwrap(), Some(earlier));
        }
    }

    #[test]
    fn a_record_that_cannot_be_read_stops_a_registration_before_the_file_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let (env, entry) = sandbox(dir.path(), Some(OTHERS.as_bytes()));
        fs::create_dir_all(env.record().file().parent().unwrap()).unwrap();
        fs::write(env.record().file(), "not a record").unwrap();
        let error = entry.register(&env, &value()).unwrap_err();
        assert!(matches!(error, AdapterError::Record(_)), "{error:?}");
        assert_eq!(text_of(&entry), OTHERS);
        assert_eq!(names_in(entry.file.parent().unwrap()), ["mcp.json"]);
    }
}

#[cfg(test)]
mod element_tests {
    use super::*;

    /// Where the array of the samples is: the hooks of one event in Claude
    /// Code's settings (section 10, Notices, item 2).
    const PATH: [&str; 2] = ["hooks", "SessionStart"];

    /// The element the samples add: a group with one hook.
    fn group() -> Json {
        Json::Object(vec![(
            "hooks".to_owned(),
            Json::Array(vec![Json::Object(vec![
                ("type".to_owned(), Json::string("command")),
                (
                    "command".to_owned(),
                    Json::string("/Users/me/.handoff/bin/handoff notify"),
                ),
            ])]),
        )])
    }

    /// The group as it is written one member to a line, after `indent`.
    fn written(indent: &str, unit: &str, newline: &str) -> String {
        let at = |depth: usize| format!("{indent}{}", unit.repeat(depth));
        [
            "{".to_owned(),
            format!("{}\"hooks\": [", at(1)),
            format!("{}{{", at(2)),
            format!("{}\"type\": \"command\",", at(3)),
            format!(
                "{}\"command\": \"/Users/me/.handoff/bin/handoff notify\"",
                at(3)
            ),
            format!("{}}}", at(2)),
            format!("{}]", at(1)),
            format!("{}}}", at(0)),
        ]
        .join(newline)
    }

    /// The group as it is written on one line.
    const INLINE: &str =
        r#"{"hooks": [{"type": "command", "command": "/Users/me/.handoff/bin/handoff notify"}]}"#;

    /// Settings with one group of hooks at each of two events.
    const OTHERS: &str = "{\n  \"model\": \"opus\",\n  \"hooks\": {\n    \"SessionStart\": [\n      \
                          {\n        \"matcher\": \"startup\",\n        \"hooks\": [\n          {\n            \
                          \"type\": \"command\",\n            \"command\": \"echo hi\"\n          }\n        \
                          ]\n      }\n    ],\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \
                          \"type\": \"command\",\n            \"command\": \"say done\"\n          }\n        \
                          ]\n      }\n    ]\n  }\n}\n";

    fn appended(text: &str, path: &[&str], dialect: Dialect) -> (String, Splice) {
        match append(text, path, &group(), dialect) {
            Ok(Set::Added { text, splice }) => (text, splice),
            other => panic!("{text:?} should get the element: {other:?}"),
        }
    }

    fn elements_at(text: &str, path: &[&str], dialect: Dialect) -> Vec<Json> {
        match get(text, path, dialect).unwrap() {
            Some(Json::Array(elements)) => elements,
            other => panic!("{text:?} has no array at {path:?}: {other:?}"),
        }
    }

    fn json_of(text: &str, dialect: Dialect) -> Json {
        parse(text, dialect).unwrap().root.unwrap().to_json()
    }

    // ----- Adding -----

    #[test]
    fn an_element_follows_the_last_one_which_gets_its_comma() {
        let before = elements_at(OTHERS, &PATH, Dialect::Json);
        let (once, splice) = appended(OTHERS, &PATH, Dialect::Json);
        let expected = OTHERS.replace(
            "        ]\n      }\n    ],\n    \"Stop\"",
            &format!(
                "        ]\n      }},\n      {}\n    ],\n    \"Stop\"",
                written("      ", "  ", "\n")
            ),
        );
        assert_ne!(expected, OTHERS);
        assert_eq!(once, expected);
        assert_eq!(splice.removed, "");
        assert_eq!(
            splice.inserted,
            format!(",\n      {}", written("      ", "  ", "\n"))
        );
        let after = elements_at(&once, &PATH, Dialect::Json);
        assert_eq!(after.len(), 2);
        assert_eq!(after[0], before[0]);
        assert_eq!(after[1], group());
        // The other array is what it was.
        assert_eq!(
            elements_at(&once, &["hooks", "Stop"], Dialect::Json),
            elements_at(OTHERS, &["hooks", "Stop"], Dialect::Json)
        );
    }

    #[test]
    fn an_array_may_hold_the_same_element_twice_so_the_caller_looks_first() {
        let (once, _) = appended(OTHERS, &PATH, Dialect::Json);
        let (twice, _) = appended(&once, &PATH, Dialect::Json);
        let elements = elements_at(&twice, &PATH, Dialect::Json);
        assert_eq!(elements.len(), 3);
        assert_eq!(elements[1], elements[2]);
    }

    #[test]
    fn what_is_written_follows_the_tabs_and_line_endings_of_the_file() {
        let tabs = "{\r\n\t\"hooks\": {\r\n\t\t\"SessionStart\": [\r\n\t\t\t{ \"hooks\": [] }\r\n\t\t]\r\n\t}\r\n}";
        let (once, _) = appended(tabs, &PATH, Dialect::Json);
        assert_eq!(
            once,
            format!(
                "{{\r\n\t\"hooks\": {{\r\n\t\t\"SessionStart\": [\r\n\t\t\t{{ \"hooks\": [] \
                 }},\r\n\t\t\t{}\r\n\t\t]\r\n\t}}\r\n}}",
                written("\t\t\t", "\t", "\r\n")
            )
        );
    }

    #[test]
    fn an_array_on_one_line_gets_the_element_on_that_line() {
        for (before, after) in [
            (
                r#"{"hooks":{"SessionStart":[{"hooks":[]}]}}"#.to_owned(),
                format!(r#"{{"hooks":{{"SessionStart":[{{"hooks":[]}}, {INLINE}]}}}}"#),
            ),
            (
                r#"{"hooks": {"SessionStart": [1, "two"], "Stop": []}}"#.to_owned(),
                format!(r#"{{"hooks": {{"SessionStart": [1, "two", {INLINE}], "Stop": []}}}}"#),
            ),
            // The array is on one line of a document that is not.
            (
                "{\n  \"hooks\": {\n    \"SessionStart\": [{\"hooks\": []}]\n  }\n}\n".to_owned(),
                format!(
                    "{{\n  \"hooks\": {{\n    \"SessionStart\": [{{\"hooks\": []}}, {INLINE}]\n  \
                     }}\n}}\n"
                ),
            ),
        ] {
            let (once, _) = appended(&before, &PATH, Dialect::Json);
            assert_eq!(once, after, "{before}");
        }
        // A comma after the last element stays the last thing in the array.
        let trailing = r#"{"hooks": {"SessionStart": [1, 2,]}}"#;
        let (once, _) = appended(trailing, &PATH, Dialect::Jsonc);
        assert_eq!(
            once,
            format!(r#"{{"hooks": {{"SessionStart": [1, 2, {INLINE},]}}}}"#)
        );
    }

    #[test]
    fn an_empty_array_is_opened_up() {
        let expected = format!(
            "{{\n  \"hooks\": {{\n    \"SessionStart\": [\n      {}\n    ]\n  }}\n}}\n",
            written("      ", "  ", "\n")
        );
        for empty in ["[]", "[ ]", "[\n    ]"] {
            let before = format!("{{\n  \"hooks\": {{\n    \"SessionStart\": {empty}\n  }}\n}}\n");
            let (once, splice) = appended(&before, &PATH, Dialect::Json);
            assert_eq!(once, expected, "{before}");
            assert_eq!(
                undo_append(&once, &PATH, &splice, Dialect::Json)
                    .unwrap()
                    .as_deref(),
                Some(before.as_str())
            );
        }
        // An array that holds only a comment keeps it.
        let commented =
            "{\n  \"hooks\": {\n    \"SessionStart\": [\n      // none yet\n    ]\n  }\n}\n";
        let (once, _) = appended(commented, &PATH, Dialect::Jsonc);
        assert_eq!(
            once,
            format!(
                "{{\n  \"hooks\": {{\n    \"SessionStart\": [\n      // none yet\n      {}\n    ]\n  \
                 }}\n}}\n",
                written("      ", "  ", "\n")
            )
        );
    }

    #[test]
    fn an_array_that_is_missing_is_created_with_the_element() {
        let array = |indent: &str| {
            format!(
                "[\n{indent}  {}\n{indent}]",
                written(&format!("{indent}  "), "  ", "\n")
            )
        };
        for (before, after) in [
            // The member is missing.
            (
                "{\n  \"hooks\": {\n    \"Stop\": []\n  }\n}\n".to_owned(),
                format!(
                    "{{\n  \"hooks\": {{\n    \"Stop\": [],\n    \"SessionStart\": {}\n  }}\n}}\n",
                    array("    ")
                ),
            ),
            // The object on the way is missing too.
            (
                "{\n  \"model\": \"opus\"\n}\n".to_owned(),
                format!(
                    "{{\n  \"model\": \"opus\",\n  \"hooks\": {{\n    \"SessionStart\": {}\n  \
                     }}\n}}\n",
                    array("    ")
                ),
            ),
            // There is no document at all.
            (
                String::new(),
                format!(
                    "{{\n  \"hooks\": {{\n    \"SessionStart\": {}\n  }}\n}}\n",
                    array("    ")
                ),
            ),
        ] {
            let (once, splice) = appended(&before, &PATH, Dialect::Json);
            assert_eq!(once, after, "{before:?}");
            assert_eq!(elements_at(&once, &PATH, Dialect::Json), [group()]);
            // The array goes again with the element it was created for.
            assert_eq!(
                undo_append(&once, &PATH, &splice, Dialect::Json)
                    .unwrap()
                    .as_deref(),
                Some(before.as_str()),
                "{before:?}"
            );
        }
    }

    #[test]
    fn what_is_not_an_array_is_refused() {
        for other in ["{}", "\"x\"", "null", "7"] {
            let text = format!("{{\"hooks\": {{\"SessionStart\": {other}}}}}");
            assert_eq!(
                append(&text, &PATH, &group(), Dialect::Json),
                Err(JsonError::NotAnArray {
                    what: "the member \"SessionStart\"".to_owned()
                }),
                "{text}"
            );
            assert_eq!(remove_element(&text, &PATH, 0, Dialect::Json), Ok(None));
        }
        assert_eq!(
            JsonError::NotAnArray {
                what: "the member \"SessionStart\"".to_owned()
            }
            .to_string(),
            "the member \"SessionStart\" is not an array"
        );
        // Something on the way that is not an object.
        assert_eq!(
            append("{\"hooks\": []}", &PATH, &group(), Dialect::Json),
            Err(JsonError::NotAnObject {
                what: "the member \"hooks\"".to_owned()
            })
        );
        assert_eq!(
            append("[]", &PATH, &group(), Dialect::Json),
            Err(JsonError::NotAnObject {
                what: "the document".to_owned()
            })
        );
        // The array is there twice: which one would a tool read?
        assert_eq!(
            append(
                "{\"hooks\": {\"SessionStart\": [], \"SessionStart\": []}}",
                &PATH,
                &group(),
                Dialect::Json
            ),
            Err(JsonError::Duplicate {
                key: "SessionStart".to_owned()
            })
        );
        // What is not JSON.
        assert!(matches!(
            append("{\"hooks\": {", &PATH, &group(), Dialect::Json),
            Err(JsonError::Syntax { .. })
        ));
        assert!(matches!(
            append(
                "{\"hooks\": {\"SessionStart\": [1,]}}",
                &PATH,
                &group(),
                Dialect::Json
            ),
            Err(JsonError::Syntax { .. })
        ));
    }

    // ----- Taking out -----

    #[test]
    fn an_element_goes_with_its_lines_and_one_comma() {
        let three = "{\n  \"hooks\": {\n    \"SessionStart\": [\n      {\n        \"a\": 1\n      \
                     },\n      {\n        \"b\": 2\n      },\n      {\n        \"c\": 3\n      }\n    \
                     ]\n  }\n}\n";
        assert_eq!(
            remove_element(three, &PATH, 0, Dialect::Json)
                .unwrap()
                .unwrap(),
            three.replace("      {\n        \"a\": 1\n      },\n", "")
        );
        assert_eq!(
            remove_element(three, &PATH, 1, Dialect::Json)
                .unwrap()
                .unwrap(),
            three.replace("      {\n        \"b\": 2\n      },\n", "")
        );
        assert_eq!(
            remove_element(three, &PATH, 2, Dialect::Json)
                .unwrap()
                .unwrap(),
            three.replace(
                "      },\n      {\n        \"c\": 3\n      }\n",
                "      }\n"
            )
        );
        assert_eq!(remove_element(three, &PATH, 3, Dialect::Json), Ok(None));

        let only = "{\n  \"hooks\": {\n    \"SessionStart\": [\n      {\n        \"a\": 1\n      }\n    \
                    ]\n  }\n}\n";
        assert_eq!(
            remove_element(only, &PATH, 0, Dialect::Json)
                .unwrap()
                .unwrap(),
            "{\n  \"hooks\": {\n    \"SessionStart\": []\n  }\n}\n"
        );
        assert_eq!(remove_element(only, &PATH, 1, Dialect::Json), Ok(None));
        assert_eq!(
            remove_element(only, &["hooks", "Stop"], 0, Dialect::Json),
            Ok(None)
        );
        assert_eq!(remove_element("", &PATH, 0, Dialect::Json), Ok(None));
        assert!(remove_element("{", &PATH, 0, Dialect::Json).is_err());
    }

    #[test]
    fn an_element_that_shares_its_line_goes_alone() {
        for (index, before, after) in [
            (
                0,
                r#"{"hooks": {"SessionStart": [1, 2, 3]}}"#,
                r#"{"hooks": {"SessionStart": [2, 3]}}"#,
            ),
            (
                1,
                r#"{"hooks": {"SessionStart": [1, 2, 3]}}"#,
                r#"{"hooks": {"SessionStart": [1, 3]}}"#,
            ),
            (
                2,
                r#"{"hooks": {"SessionStart": [1, 2, 3]}}"#,
                r#"{"hooks": {"SessionStart": [1, 2]}}"#,
            ),
            (
                1,
                r#"{"hooks":{"SessionStart":[{"a":1},{"b":[2]}]}}"#,
                r#"{"hooks":{"SessionStart":[{"a":1}]}}"#,
            ),
            (
                0,
                r#"{"hooks": {"SessionStart": [ {"a": 1} ]}}"#,
                r#"{"hooks": {"SessionStart": []}}"#,
            ),
        ] {
            assert_eq!(
                remove_element(before, &PATH, index, Dialect::Json)
                    .unwrap()
                    .as_deref(),
                Some(after),
                "{before} without {index}"
            );
        }
        for (index, before, after) in [
            (
                1,
                r#"{"hooks": {"SessionStart": [1, 2,]}}"#,
                r#"{"hooks": {"SessionStart": [1,]}}"#,
            ),
            (
                0,
                r#"{"hooks": {"SessionStart": [1,]}}"#,
                r#"{"hooks": {"SessionStart": []}}"#,
            ),
            (
                1,
                r#"{"hooks": {"SessionStart": [1, /* kept */ 2]}}"#,
                r#"{"hooks": {"SessionStart": [1 /* kept */ ]}}"#,
            ),
        ] {
            assert_eq!(
                remove_element(before, &PATH, index, Dialect::Jsonc)
                    .unwrap()
                    .as_deref(),
                Some(after),
                "{before} without {index}"
            );
        }
    }

    // ----- Undoing -----

    #[test]
    fn undoing_gives_the_original_also_after_other_parts_were_changed() {
        let (once, splice) = appended(OTHERS, &PATH, Dialect::Json);
        // The person changes a setting, a hook before the element, and adds
        // an event after the array.
        let changed = once
            .replace("\"model\": \"opus\"", "\"model\": \"sonnet\"")
            .replace("echo hi", "echo hello")
            .replace("\n  }\n}\n", ",\n    \"PreCompact\": []\n  }\n}\n");
        assert_eq!(changed.matches("sonnet").count(), 1);
        assert_eq!(changed.matches("PreCompact").count(), 1);
        assert_eq!(
            undo_append(&changed, &PATH, &splice, Dialect::Json)
                .unwrap()
                .unwrap(),
            OTHERS
                .replace("\"model\": \"opus\"", "\"model\": \"sonnet\"")
                .replace("echo hi", "echo hello")
                .replace("\n  }\n}\n", ",\n    \"PreCompact\": []\n  }\n}\n")
        );
    }

    #[test]
    fn the_same_bytes_in_two_arrays_are_each_undone_in_their_own() {
        let stop = ["hooks", "Stop"];
        let (first, first_splice) = appended(OTHERS, &PATH, Dialect::Json);
        let (both, second_splice) = appended(&first, &stop, Dialect::Json);
        assert_eq!(
            first_splice.inserted, second_splice.inserted,
            "the two arrays are indented alike, so the same bytes went into both"
        );
        assert_eq!(both.matches(&first_splice.inserted).count(), 2);

        // In either order.
        let without_first = undo_append(&both, &PATH, &first_splice, Dialect::Json)
            .unwrap()
            .unwrap();
        assert_eq!(elements_at(&without_first, &PATH, Dialect::Json).len(), 1);
        assert_eq!(elements_at(&without_first, &stop, Dialect::Json).len(), 2);
        assert_eq!(
            undo_append(&without_first, &stop, &second_splice, Dialect::Json)
                .unwrap()
                .as_deref(),
            Some(OTHERS)
        );
        let without_second = undo_append(&both, &stop, &second_splice, Dialect::Json)
            .unwrap()
            .unwrap();
        assert_eq!(without_second, first);
        assert_eq!(
            undo_append(&without_second, &PATH, &first_splice, Dialect::Json)
                .unwrap()
                .as_deref(),
            Some(OTHERS)
        );
    }

    #[test]
    fn an_array_that_was_created_stays_when_the_person_put_an_element_in_it() {
        let before = "{\n  \"model\": \"opus\"\n}\n";
        let (once, splice) = appended(before, &PATH, Dialect::Json);
        // The array that was created with the element now holds another
        // one: taking the inserted bytes out would take that along.
        let changed = match append(
            &once,
            &PATH,
            &Json::Object(vec![("mine".to_owned(), Json::Bool(true))]),
            Dialect::Json,
        ) {
            Ok(Set::Added { text, .. }) => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            undo_append(&changed, &PATH, &splice, Dialect::Json).unwrap(),
            None
        );
        // The structure still gives the right answer.
        let removed = remove_element(&changed, &PATH, 0, Dialect::Json)
            .unwrap()
            .unwrap();
        assert_eq!(
            elements_at(&removed, &PATH, Dialect::Json),
            [Json::Object(vec![("mine".to_owned(), Json::Bool(true))])]
        );
    }

    #[test]
    fn undoing_is_refused_when_the_inserted_bytes_are_not_there_in_one_piece() {
        let (once, splice) = appended(OTHERS, &PATH, Dialect::Json);

        // The person changed the element itself.
        let edited = once.replace(
            "handoff notify\"",
            "handoff notify\",\n            \"timeout\": 5",
        );
        assert_ne!(edited, once);
        assert_eq!(
            undo_append(&edited, &PATH, &splice, Dialect::Json).unwrap(),
            None
        );
        // The element is gone.
        assert_eq!(
            undo_append(OTHERS, &PATH, &splice, Dialect::Json).unwrap(),
            None
        );
        // The same element is in the array twice.
        let (twice, _) = appended(&once, &PATH, Dialect::Json);
        assert_eq!(
            undo_append(&twice, &PATH, &splice, Dialect::Json).unwrap(),
            None
        );
        // The bytes are in another array, and not in this one.
        assert_eq!(
            undo_append(&once, &["hooks", "Stop"], &splice, Dialect::Json).unwrap(),
            None
        );
        // No array, a splice that holds nothing, and one for another place.
        assert_eq!(
            undo_append(&once, &["hooks", "Missing"], &splice, Dialect::Json).unwrap(),
            None
        );
        assert_eq!(
            undo_append(&once, &["model"], &splice, Dialect::Json).unwrap(),
            None
        );
        let nothing = Splice {
            inserted: String::new(),
            removed: String::new(),
        };
        assert_eq!(
            undo_append(&once, &PATH, &nothing, Dialect::Json).unwrap(),
            None
        );
        let elsewhere = Splice {
            inserted: "\"matcher\": \"startup\"".to_owned(),
            removed: String::new(),
        };
        assert_eq!(
            undo_append(&once, &PATH, &elsewhere, Dialect::Json).unwrap(),
            None
        );
        // A splice that would put back something that changes the rest.
        let lying = Splice {
            inserted: splice.inserted.clone(),
            removed: ",\n      7".to_owned(),
        };
        assert_eq!(
            undo_append(&once, &PATH, &lying, Dialect::Json).unwrap(),
            None
        );
        // A text that is not JSON is an error, not a quiet refusal.
        assert!(undo_append("{", &PATH, &splice, Dialect::Json).is_err());
        // And the real one still works.
        assert_eq!(
            undo_append(&once, &PATH, &splice, Dialect::Json)
                .unwrap()
                .as_deref(),
            Some(OTHERS)
        );
    }

    // ----- Every shape -----

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Filled {
        Absent,
        Empty,
        Spaced,
        Open,
        One,
        Two,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Comments {
        None,
        Lines,
        Tails,
    }

    /// How one sample document is written.
    #[derive(Clone, Copy, Debug)]
    struct Shape {
        /// One step of indentation. Empty for a document on one line.
        unit: &'static str,
        newline: &'static str,
        final_newline: bool,
        filled: Filled,
        /// Another array after the one of the samples.
        sibling: bool,
        comments: Comments,
        /// A comma after every last element.
        trailing: bool,
    }

    impl Shape {
        /// An array of groups, as it stands after `indent`.
        fn array(&self, names: &[&str], hollow: Filled, indent: &str) -> String {
            let (unit, newline) = (self.unit, self.newline);
            if names.is_empty() {
                return match hollow {
                    Filled::Spaced => "[ ]".to_owned(),
                    Filled::Open if !unit.is_empty() => format!("[{newline}{indent}]"),
                    _ => "[]".to_owned(),
                };
            }
            let mut out = String::from("[");
            let inner = format!("{indent}{unit}");
            for (index, name) in names.iter().enumerate() {
                let last = index + 1 == names.len();
                let comma = if !last || self.trailing { "," } else { "" };
                if unit.is_empty() {
                    out.push_str(&format!(
                        "{{\"matcher\":\"{name}\",\"hooks\":[{{\"type\":\"command\",\"command\":\"echo \
                         {name}\"}}]}}{comma}"
                    ));
                    continue;
                }
                out.push_str(newline);
                if self.comments == Comments::Lines {
                    out.push_str(&format!("{inner}// about {name}{newline}"));
                }
                out.push_str(&format!(
                    "{inner}{{{newline}{inner}{unit}\"matcher\": \"{name}\",{newline}{inner}{unit}\"hooks\": \
                     [{{\"type\": \"command\", \"command\": \"echo {name} // not a \
                     comment\"}}]{newline}{inner}}}{comma}"
                ));
                if self.comments == Comments::Tails {
                    out.push_str(&format!(" // tail {name}"));
                }
            }
            if !unit.is_empty() {
                if self.comments == Comments::Lines {
                    out.push_str(&format!("{newline}{inner}/* end */"));
                }
                out.push_str(newline);
                out.push_str(indent);
            }
            out.push(']');
            out
        }

        fn text(&self) -> String {
            let (unit, newline) = (self.unit, self.newline);
            let inner = unit.repeat(2);
            let mut events = Vec::new();
            match self.filled {
                Filled::Absent => {}
                Filled::One => {
                    events.push(("SessionStart", self.array(&["alpha"], Filled::One, &inner)))
                }
                Filled::Two => events.push((
                    "SessionStart",
                    self.array(&["alpha", "beta"], Filled::Two, &inner),
                )),
                hollow => events.push(("SessionStart", self.array(&[], hollow, &inner))),
            }
            if self.sibling {
                events.push(("Stop", self.array(&["omega"], Filled::One, &inner)));
            }
            let mut text = String::new();
            if unit.is_empty() {
                let events: Vec<String> = events
                    .iter()
                    .map(|(name, array)| format!("\"{name}\":{array}"))
                    .collect();
                text.push_str(&format!(
                    "{{\"model\":\"opus\",\"hooks\":{{{}}}}}",
                    events.join(",")
                ));
            } else {
                text.push_str(&format!(
                    "{{{newline}{unit}\"model\": \"opus\",{newline}{unit}\"hooks\": {{"
                ));
                for (index, (name, array)) in events.iter().enumerate() {
                    let comma = if index + 1 < events.len() || self.trailing {
                        ","
                    } else {
                        ""
                    };
                    text.push_str(&format!("{newline}{inner}\"{name}\": {array}{comma}"));
                }
                if events.is_empty() {
                    text.push('}');
                } else {
                    text.push_str(&format!("{newline}{unit}}}"));
                }
                if self.trailing {
                    text.push(',');
                }
                text.push_str(&format!("{newline}}}"));
            }
            if self.final_newline {
                text.push_str(newline);
            }
            text
        }
    }

    fn shapes() -> Vec<Shape> {
        let mut shapes = Vec::new();
        for unit in ["  ", "    ", "\t", ""] {
            for newline in ["\n", "\r\n"] {
                for final_newline in [true, false] {
                    for filled in [
                        Filled::Absent,
                        Filled::Empty,
                        Filled::Spaced,
                        Filled::Open,
                        Filled::One,
                        Filled::Two,
                    ] {
                        for sibling in [false, true] {
                            for comments in [Comments::None, Comments::Lines, Comments::Tails] {
                                for trailing in [false, true] {
                                    // A document on one line has no room
                                    // for these comments.
                                    if unit.is_empty() && comments != Comments::None {
                                        continue;
                                    }
                                    shapes.push(Shape {
                                        unit,
                                        newline,
                                        final_newline,
                                        filled,
                                        sibling,
                                        comments,
                                        trailing,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        shapes
    }

    fn comments_of(text: &str) -> Vec<&str> {
        parse(text, Dialect::Jsonc)
            .unwrap()
            .comments
            .iter()
            .map(|comment| &text[comment.clone()])
            .collect()
    }

    /// Section 12, acceptance test 17, for an element of an array: every
    /// other element and comment is unchanged, and taking the element out
    /// again gives the original bytes.
    #[test]
    fn for_every_shape_an_element_is_added_and_undoing_gives_the_original_bytes() {
        let shapes = shapes();
        assert_eq!(shapes.len(), 3 * 2 * 2 * 6 * 2 * 3 * 2 + 2 * 2 * 6 * 2 * 2);
        let mut exact_removals = 0;
        let mut strict_refusals = 0;
        for shape in shapes {
            let original = shape.text();
            let dialects: &[Dialect] = if parse(&original, Dialect::Json).is_ok() {
                &[Dialect::Json, Dialect::Jsonc]
            } else {
                assert!(shape.comments != Comments::None || shape.trailing);
                assert!(
                    matches!(
                        append(&original, &PATH, &group(), Dialect::Json),
                        Err(JsonError::Syntax { .. })
                    ),
                    "{shape:?}\n{original}"
                );
                strict_refusals += 1;
                &[Dialect::Jsonc]
            };
            for dialect in dialects.iter().copied() {
                let context = format!("{shape:?} as {dialect:?}\n{original}");
                let before = match get(&original, &PATH, dialect).unwrap() {
                    Some(Json::Array(elements)) => elements,
                    None => Vec::new(),
                    other => panic!("{other:?}\n{context}"),
                };

                // Once.
                let (once, splice) = match append(&original, &PATH, &group(), dialect) {
                    Ok(Set::Added { text, splice }) => (text, splice),
                    other => panic!("{other:?}\n{context}"),
                };
                let after = elements_at(&once, &PATH, dialect);
                assert_eq!(after.len(), before.len() + 1, "{context}\n{once}");
                assert_eq!(after[..before.len()], before[..], "{context}\n{once}");
                assert_eq!(after[before.len()], group(), "{context}\n{once}");
                assert_eq!(
                    once.len(),
                    original.len() + splice.inserted.len() - splice.removed.len(),
                    "{context}"
                );

                // Every other part of the document is unchanged.
                let with_array = match shape.filled {
                    Filled::Absent => with_member(
                        &json_of(&original, dialect),
                        &PATH,
                        &Json::Array(Vec::new()),
                    ),
                    _ => json_of(&original, dialect),
                };
                assert!(
                    without_element(&json_of(&once, dialect), &PATH, before.len())
                        .unwrap()
                        .same_as(&with_array),
                    "{context}\n{once}"
                );

                // Every comment is unchanged, and in its order.
                assert_eq!(
                    comments_of(&once),
                    comments_of(&original),
                    "{context}\n{once}"
                );
                // The line ending of the file is the only one in it.
                if shape.newline == "\r\n" && original.contains('\n') {
                    assert_eq!(
                        once.matches('\n').count(),
                        once.matches("\r\n").count(),
                        "{context}\n{once:?}"
                    );
                } else {
                    assert!(!once.contains('\r'), "{context}\n{once:?}");
                }
                assert_eq!(once.ends_with('\n'), original.ends_with('\n'), "{context}");

                // Undoing gives the original bytes.
                assert_eq!(
                    undo_append(&once, &PATH, &splice, dialect)
                        .unwrap()
                        .as_deref(),
                    Some(original.as_str()),
                    "{context}\n{once}"
                );

                // Taking the element out by its structure, as is done when
                // the record is lost, gives a document with everything else
                // in it, and the original bytes wherever the array was
                // there and written closed or filled.
                let removed = remove_element(&once, &PATH, before.len(), dialect)
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    elements_at(&removed, &PATH, dialect),
                    before,
                    "{context}\n{removed}"
                );
                assert!(
                    json_of(&removed, dialect).same_as(&with_array),
                    "{context}\n{removed}"
                );
                assert_eq!(comments_of(&removed), comments_of(&original), "{context}");
                if matches!(shape.filled, Filled::Empty | Filled::One | Filled::Two) {
                    assert_eq!(removed, original, "{context}");
                    exact_removals += 1;
                }
                assert_eq!(
                    remove_element(&removed, &PATH, before.len(), dialect).unwrap(),
                    None,
                    "{context}"
                );

                // The first element goes too, and leaves the new one.
                if !before.is_empty() {
                    let headless = remove_element(&once, &PATH, 0, dialect).unwrap().unwrap();
                    let left = elements_at(&headless, &PATH, dialect);
                    assert_eq!(left.len(), before.len(), "{context}\n{headless}");
                    assert_eq!(left.last(), Some(&group()), "{context}\n{headless}");
                }
            }
        }
        assert!(exact_removals > 300, "{exact_removals}");
        assert!(strict_refusals > 300, "{strict_refusals}");
    }
}
