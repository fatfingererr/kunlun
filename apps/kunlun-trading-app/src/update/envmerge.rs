//! Line-by-line edits of `.env` text and their atomic write.
//!
//! The text is handled as lines that keep their own line endings, so an edit changes only the line
//! it is about and leaves every other byte as it was: comments, blank lines, the order of the keys,
//! quoting, `export ` prefixes, a UTF-8 byte order mark, CRLF or LF endings. A line assigns a key the
//! way common's [`parse_dotenv`] reads it: after leading whitespace and an optional `export `, the
//! text before the first `=`, trimmed at its end, is a valid name; a line whose first non-blank
//! character is `#` is a comment, even when the rest looks like an assignment. When a key is assigned
//! more than once the last assignment wins, as in `parse_dotenv`.
//!
//! A line added to the text ends with the line ending most lines of the text end with, LF when there
//! are as many LF as CRLF or no line ending at all.
//!
//! [`write_env`] refuses text that `parse_dotenv` rejects, writes it to `<file>.update-tmp` in the
//! same directory, flushes it to the disk and renames it over the file, so a reader finds the old
//! file or the new one and never a part of either. On Unix the new file keeps the permission bits of
//! the old one.
//!
//! # Merging after an update
//!
//! [`merge`] brings the `.env` of an installation up to the `.env.example` of the version an update
//! installs. It is a function of text only; the apply step reads the files and writes the result.
//!
//! | Rule | |
//! |---|---|
//! | Keep | Every byte of the old text stays where it was: comments, blank lines, order, quoting, `export `, the byte order mark, the line endings |
//! | Known keys | A key the old text assigns, or names in a commented-out assignment (`# KEY=…`), is known and never added |
//! | Add | The keys the new template assigns and the old template did not (every key of the new template when the old template is unknown), unless known; each with the comment lines directly above it in the template and an empty value, which means the default, in template order, in one block at the end after a marker line `# --- Added by the update to X.Y.Z on YYYY-MM-DD; an empty value means the default ---` |
//! | Keys no longer used | Stay as they are, without a note |
//! | Values | Never change. A rename migration ([`EnvMigration::Rename`]) changes only the name on the lines assigning `from`, when `to` is not assigned, and puts `# renamed from FROM by the update to X.Y.Z` above each |
//! | Line endings | Added lines end like most lines of the old text (LF on a tie); a last line without an ending gets one first |
//! | Check | The result must parse, and give every old key (or its new name) the value it had and every added key the empty value; otherwise [`MergeError::Unsafe`] |
//! | Old text | Text that does not parse is not merged ([`MergeError::Invalid`]) |
//!
//! Merging a merged text again changes nothing. Errors name line numbers and keys, never values, so
//! they can be logged.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use kunlun_common::client_update::AppVersion;
use kunlun_common::config::env::{is_valid_name, parse_dotenv, EnvError};

/// Suffix of the temporary file [`write_env`] writes next to the file it replaces.
pub const TMP_SUFFIX: &str = ".update-tmp";

/// UTF-8 byte order mark; [`parse_dotenv`] skips it at the start of the text.
const BOM: char = '\u{feff}';

/// One line of `.env` text and the line ending after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Line<'a> {
    /// The line without its ending
    text: &'a str,
    /// `"\r\n"`, `"\n"`, or `""` for a last line without an ending
    ending: &'a str,
}

/// `text` (without a byte order mark) as lines; joining every line with its ending gives `text`
/// back.
fn split_lines(text: &str) -> Vec<Line<'_>> {
    text.split_inclusive('\n')
        .map(|raw| {
            let len = raw
                .strip_suffix("\r\n")
                .or_else(|| raw.strip_suffix('\n'))
                .unwrap_or(raw)
                .len();
            Line {
                text: &raw[..len],
                ending: &raw[len..],
            }
        })
        .collect()
}

/// The line ending most of `lines` end with: CRLF when more lines end with it than with LF, else LF.
fn majority_ending(lines: &[Line<'_>]) -> &'static str {
    let crlf = lines.iter().filter(|l| l.ending == "\r\n").count();
    let lf = lines.iter().filter(|l| l.ending == "\n").count();
    if crlf > lf {
        "\r\n"
    } else {
        "\n"
    }
}

/// `line` without a leading `export` keyword and the blanks after it.
fn strip_export(line: &str) -> &str {
    match line.strip_prefix("export") {
        Some(rest) if rest.starts_with([' ', '\t']) => rest.trim_start(),
        _ => line,
    }
}

/// The key `line` assigns; `None` for a blank line, a comment, or a line that is not an assignment.
pub fn assigned_key(line: &str) -> Option<&str> {
    let line = line.trim_start();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (key, _) = strip_export(line).split_once('=')?;
    let key = key.trim_end();
    is_valid_name(key).then_some(key)
}

/// How a value is written on its line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quoting {
    /// `KEY=value`, which ends where ` #` starts an inline comment
    Bare,
    /// `KEY='value'`: literal, no escapes
    Single,
    /// `KEY="value"`: `\n \r \t \" \\ \$` escapes
    Double,
}

/// Byte range of the value on the assignment line `line`, quotes included, and how it is quoted.
/// What surrounds the range stays when the value is replaced: the indentation, `export `, the key,
/// the blanks around `=`, and the blanks and comment after the value. An empty bare value is the
/// empty range right after `=`.
fn value_span(line: &str) -> (usize, usize, Quoting) {
    let eq = line.find('=').map_or(line.len(), |i| i + 1);
    let raw = &line[eq..];
    let start = eq + (raw.len() - raw.trim_start_matches([' ', '\t']).len());
    let rest = &line[start..];
    if let Some(body) = rest.strip_prefix('\'') {
        let end = body.find('\'').map_or(line.len(), |i| start + 1 + i + 1);
        return (start, end, Quoting::Single);
    }
    if let Some(body) = rest.strip_prefix('"') {
        let mut chars = body.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => {
                    chars.next();
                }
                '"' => {
                    return (start, start + 1 + i + 1, Quoting::Double);
                }
                _ => {}
            }
        }
        return (start, line.len(), Quoting::Double);
    }
    // As common's parser: an unquoted value ends at a `#` that follows a blank, and is trimmed.
    let bytes = raw.as_bytes();
    let comment = (1..bytes.len())
        .find(|&i| bytes[i] == b'#' && (bytes[i - 1] == b' ' || bytes[i - 1] == b'\t'))
        .unwrap_or(bytes.len());
    let value = &raw[..comment];
    if value.trim().is_empty() {
        return (eq, eq, Quoting::Bare);
    }
    let lead = value.len() - value.trim_start().len();
    (eq + lead, eq + value.trim_end().len(), Quoting::Bare)
}

/// Whether `value` reads back unchanged when written without quotes.
fn bare_safe(value: &str) -> bool {
    value.trim() == value
        && !value.starts_with(['\'', '"'])
        && !value.contains(['\n', '\r'])
        && !value.contains(" #")
        && !value.contains("\t#")
}

/// `value` in double quotes with the escapes common's parser reads back.
fn double_quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '$' => out.push_str("\\$"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `value` written in the quoting of the value it replaces, when that quoting can carry it: bare
/// when that is safe, single quotes when the value has no `'` or line break, else double quotes.
fn encode(value: &str, quoting: Quoting) -> String {
    match quoting {
        Quoting::Bare if bare_safe(value) => value.to_string(),
        Quoting::Single if !value.contains(['\'', '\n', '\r']) => format!("'{value}'"),
        _ => double_quoted(value),
    }
}

/// `contents` with `key` set to `value`.
///
/// When a line assigns `key`, the value on the last such line (the one that wins) is replaced and
/// every other byte stays; otherwise `KEY=value` is added as the last line. The value keeps the
/// quoting of the one it replaces when it can, and is bare or double-quoted otherwise, so that
/// [`parse_dotenv`] reads `value` back. Setting a value the line already holds gives `contents`
/// back unchanged. `key` must be a valid name.
pub fn set_key(contents: &str, key: &str, value: &str) -> String {
    debug_assert!(is_valid_name(key), "{key:?} is not a variable name");
    let (bom, text) = match contents.strip_prefix(BOM) {
        Some(rest) => (&contents[..BOM.len_utf8()], rest),
        None => ("", contents),
    };
    let lines = split_lines(text);
    let mut out = String::with_capacity(contents.len() + key.len() + value.len() + 4);
    out.push_str(bom);
    match lines.iter().rposition(|l| assigned_key(l.text) == Some(key)) {
        Some(target) => {
            for (i, line) in lines.iter().enumerate() {
                if i == target {
                    let (start, end, quoting) = value_span(line.text);
                    let old = &line.text[start..end];
                    let new = if parsed_value(old, quoting).as_deref() == Some(value) {
                        old.to_string()
                    } else {
                        encode(value, quoting)
                    };
                    out.push_str(&line.text[..start]);
                    out.push_str(&new);
                    out.push_str(&line.text[end..]);
                } else {
                    out.push_str(line.text);
                }
                out.push_str(line.ending);
            }
        }
        None => {
            let ending = majority_ending(&lines);
            out.push_str(text);
            if lines.last().is_some_and(|l| l.ending.is_empty()) {
                out.push_str(ending);
            }
            out.push_str(key);
            out.push('=');
            out.push_str(&encode(value, Quoting::Bare));
            out.push_str(ending);
        }
    }
    out
}

/// The value `token` (a value span of [`value_span`]) stands for, as common's parser reads it; a
/// bare token, already trimmed and cut before its comment, is its own value.
fn parsed_value(token: &str, quoting: Quoting) -> Option<String> {
    match quoting {
        Quoting::Bare => Some(token.to_string()),
        Quoting::Single | Quoting::Double => parse_dotenv(&format!("K={token}"), "value").ok()?.pop().map(|(_, v)| v),
    }
}

/// The value the last assignment of `key` in `contents` gives it, as common's parser reads it;
/// `None` when no line assigns it or the text is not valid.
pub fn value_of(contents: &str, key: &str) -> Option<String> {
    parse_dotenv(contents, "value")
        .ok()?
        .into_iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
}

/// Why a `.env` file was not written.
#[derive(Debug)]
pub enum WriteError {
    /// The new text is not valid `.env` text, or does not give the key the value it was set to;
    /// nothing was written
    Invalid(String),
    /// The file is a symbolic link, which a rename would replace with a file; nothing was written
    Link,
    /// Reading, writing or renaming failed; the file is as it was
    Io(std::io::Error),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::Invalid(e) => write!(f, "invalid .env text: {e}"),
            WriteError::Link => f.write_str("the file is a symbolic link; it is not replaced"),
            WriteError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for WriteError {}

/// `<file>.update-tmp` next to `path`.
pub fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(OsString::from).unwrap_or_default();
    name.push(TMP_SUFFIX);
    path.with_file_name(name)
}

/// Replaces the `.env` file at `path` with `contents`, or creates it: `contents` must be text that
/// [`parse_dotenv`] accepts; it is written to [`tmp_path`], flushed to the disk and renamed over
/// `path`. On failure the temporary file is removed and `path` is as it was.
pub fn write_env(path: &Path, contents: &str) -> Result<(), WriteError> {
    parse_dotenv(contents, &path.display().to_string()).map_err(|e| WriteError::Invalid(e.to_string()))?;
    let old = match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(WriteError::Link);
        }
        Ok(m) => Some(m),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(WriteError::Io(e));
        }
    };
    let tmp = tmp_path(path);
    let result = write_tmp(&tmp, contents, old.as_ref()).and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(WriteError::Io)
}

/// Writes `contents` to the new file `tmp` and flushes it; on Unix the file gets the permission bits
/// of `like`, the file it is going to replace.
fn write_tmp(tmp: &Path, contents: &str, like: Option<&std::fs::Metadata>) -> std::io::Result<()> {
    // A file left by an interrupted write is replaced, and created afresh so that it takes the mode.
    match std::fs::remove_file(tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(e);
        }
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(m) = like {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(m.permissions().mode() & 0o7777);
    }
    #[cfg(not(unix))]
    let _ = like;
    let mut file: File = options.open(tmp)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()
}

/// `contents` with each `(key, value)` of `pairs` set in turn ([`set_key`]).
pub fn set_keys(contents: &str, pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .fold(contents.to_string(), |text, (key, value)| set_key(&text, key, value))
}

/// Sets every `(key, value)` of `pairs` in the `.env` file at `path` ([`set_keys`]) and writes it
/// back once ([`write_env`]), so the file never holds some of the new values without the others.
/// Returns whether the file changed: a file that already gives every key its value on its last
/// assignment is left alone. Nothing is written when one of the keys would not read back as its
/// value.
pub fn set_keys_in_file(path: &Path, pairs: &[(&str, &str)]) -> Result<bool, WriteError> {
    let old = std::fs::read_to_string(path).map_err(WriteError::Io)?;
    let new = set_keys(&old, pairs);
    if new == old {
        return Ok(false);
    }
    for (key, value) in pairs {
        if value_of(&new, key).as_deref() != Some(*value) {
            return Err(WriteError::Invalid(format!(
                "{key} would not read back as the value set"
            )));
        }
    }
    write_env(path, &new)?;
    Ok(true)
}

/// A change of a key name that this version makes in `.env` when an update installs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// Built only by the migration table of a version that renames a key; this version's is empty.
#[cfg_attr(not(test), allow(dead_code))]
pub enum EnvMigration {
    /// The lines assigning `from` assign `to` instead, with the same value; only when the file
    /// assigns `from` and does not assign `to`.
    Rename {
        /// The old name
        from: &'static str,
        /// The new name
        to: &'static str,
    },
}

/// The migrations this version applies to the `.env` of the installation it is installed into.
pub const MIGRATIONS: &[EnvMigration] = &[];

/// What [`merge`] made of a `.env` text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    /// The merged text; the old text itself when nothing changed
    pub text: String,
    /// Keys added at the end, in template order
    pub added: Vec<String>,
    /// Keys renamed by a migration, `(from, to)`
    pub renamed: Vec<(String, String)>,
}

impl Merged {
    /// Whether the text changed.
    pub fn changed(&self) -> bool {
        !self.added.is_empty() || !self.renamed.is_empty()
    }
}

/// Why a `.env` text was not merged. Names line numbers and keys, never values.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MergeError {
    /// The old text is not valid `.env` text; it is left as it is.
    #[error("the .env text is not valid at line {line}")]
    Invalid {
        /// 1-based line number of the first invalid line (0 when unknown)
        line: usize,
    },
    /// The merged text would not keep what the old one says; nothing is written.
    #[error("the merged text {0}")]
    Unsafe(String),
}

/// The marker line above the keys an update adds.
pub fn marker(to: AppVersion, date: &str) -> String {
    format!("# --- Added by the update to {to} on {date}; an empty value means the default ---")
}

/// The comment line above a line a migration renamed.
fn renamed_note(from: &str, to: AppVersion) -> String {
    format!("# renamed from {from} by the update to {to}")
}

/// `text` split into the byte order mark (or nothing) and the rest.
fn split_bom(text: &str) -> (&str, &str) {
    match text.strip_prefix(BOM) {
        Some(rest) => (&text[..BOM.len_utf8()], rest),
        None => ("", text),
    }
}

/// The key a commented-out assignment names: `# KEY=…`, `#KEY=…`, `## export KEY=…`; `None` for
/// any other line.
pub fn commented_key(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix('#')?;
    let rest = rest.trim_start_matches(['#', ' ', '\t']);
    let (key, _) = strip_export(rest).split_once('=')?;
    let key = key.trim_end();
    is_valid_name(key).then_some(key)
}

/// Byte range of the key on the assignment line `line`.
fn key_span(line: &str) -> Option<(usize, usize)> {
    let lead = line.len() - line.trim_start().len();
    let rest = &line[lead..];
    let unexported = strip_export(rest);
    let start = lead + (rest.len() - unexported.len());
    let (key, _) = unexported.split_once('=')?;
    let key = key.trim_end();
    is_valid_name(key).then_some((start, start + key.len()))
}

/// The keys `template` assigns, in order of their first assignment, each with the comment lines
/// directly above that line (a blank line or any other line ends a run of comments).
fn template_entries(template: &str) -> Vec<(&str, Vec<&str>)> {
    let (_, text) = split_bom(template);
    let mut entries: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut comments: Vec<&str> = Vec::new();
    for line in split_lines(text) {
        if line.text.trim_start().starts_with('#') {
            comments.push(line.text);
            continue;
        }
        if let Some(key) = assigned_key(line.text) {
            if !entries.iter().any(|(k, _)| *k == key) {
                entries.push((key, std::mem::take(&mut comments)));
            }
        }
        comments.clear();
    }
    entries
}

/// The values `text` gives its keys, the last assignment winning; the line of the first error.
fn values(text: &str) -> Result<HashMap<String, String>, usize> {
    match parse_dotenv(text, ".env") {
        Ok(pairs) => Ok(pairs.into_iter().collect()),
        Err(EnvError::Syntax { line, .. }) => Err(line),
        Err(_) => Err(0),
    }
}

/// Merges the old `.env` text `old` with `template`, the `.env.example` of version `to`, as the
/// module documentation describes. `old_template` is the `.env.example` of the version installed
/// before, when it is known; `date` (`YYYY-MM-DD`) goes into the marker line.
pub fn merge(
    old: &str,
    template: &str,
    old_template: Option<&str>,
    migrations: &[EnvMigration],
    to: AppVersion,
    date: &str,
) -> Result<Merged, MergeError> {
    let old_values = values(old).map_err(|line| MergeError::Invalid { line })?;
    let (bom, body) = split_bom(old);
    let lines = split_lines(body);
    let ending = majority_ending(&lines);

    // The name each line assigns once the migrations ran, and the notes above renamed lines.
    let mut names: Vec<Option<String>> = lines.iter().map(|l| assigned_key(l.text).map(str::to_string)).collect();
    let mut notes: Vec<Vec<String>> = vec![Vec::new(); lines.len()];
    let mut renamed: Vec<(String, String)> = Vec::new();
    for migration in migrations {
        let EnvMigration::Rename { from, to: new_name } = *migration;
        let assigns = |names: &[Option<String>], key: &str| names.iter().any(|n| n.as_deref() == Some(key));
        if from == new_name || !assigns(&names, from) || assigns(&names, new_name) {
            continue;
        }
        for (name, note) in names.iter_mut().zip(notes.iter_mut()) {
            if name.as_deref() == Some(from) {
                *name = Some(new_name.to_string());
                note.push(renamed_note(from, to));
            }
        }
        renamed.push((from.to_string(), new_name.to_string()));
    }

    let mut known: HashSet<&str> = names.iter().flatten().map(String::as_str).collect();
    known.extend(lines.iter().filter_map(|l| commented_key(l.text)));
    let old_template_keys: Option<HashSet<&str>> = old_template.map(|t| {
        split_lines(split_bom(t).1)
            .into_iter()
            .filter_map(|l| assigned_key(l.text))
            .collect()
    });
    let added: Vec<(&str, Vec<&str>)> = template_entries(template)
        .into_iter()
        .filter(|(key, _)| !old_template_keys.as_ref().is_some_and(|k| k.contains(key)) && !known.contains(key))
        .collect();

    if added.is_empty() && renamed.is_empty() {
        return Ok(Merged {
            text: old.to_string(),
            added: Vec::new(),
            renamed,
        });
    }
    let mut out = String::with_capacity(old.len() + 256);
    out.push_str(bom);
    for ((line, name), note) in lines.iter().zip(&names).zip(&notes) {
        for n in note {
            out.push_str(n);
            out.push_str(ending);
        }
        match (note.is_empty(), name, key_span(line.text)) {
            (false, Some(name), Some((start, end))) => {
                out.push_str(&line.text[..start]);
                out.push_str(name);
                out.push_str(&line.text[end..]);
            }
            _ => out.push_str(line.text),
        }
        out.push_str(line.ending);
    }
    if !added.is_empty() {
        if let Some(last) = lines.last() {
            if last.ending.is_empty() {
                out.push_str(ending);
            }
            if !last.text.trim().is_empty() {
                out.push_str(ending);
            }
        }
        out.push_str(&marker(to, date));
        out.push_str(ending);
        for (i, (key, comments)) in added.iter().enumerate() {
            if i > 0 && !comments.is_empty() {
                out.push_str(ending);
            }
            for comment in comments {
                out.push_str(comment);
                out.push_str(ending);
            }
            out.push_str(key);
            out.push('=');
            out.push_str(ending);
        }
    }
    let merged = Merged {
        text: out,
        added: added.iter().map(|(k, _)| k.to_string()).collect(),
        renamed,
    };
    check_merged(&old_values, &merged)?;
    Ok(merged)
}

/// Whether `merged` gives every old key, under its new name when renamed, the value it had, every
/// added key the empty value, and no other key a value.
fn check_merged(old: &HashMap<String, String>, merged: &Merged) -> Result<(), MergeError> {
    let new = values(&merged.text).map_err(|line| MergeError::Unsafe(format!("would not parse at line {line}")))?;
    let renamed: HashMap<&str, &str> = merged.renamed.iter().map(|(f, t)| (f.as_str(), t.as_str())).collect();
    for (key, value) in old {
        let name = renamed.get(key.as_str()).copied().unwrap_or(key);
        if new.get(name) != Some(value) {
            return Err(MergeError::Unsafe(format!("would change the value of {name}")));
        }
        if name != key && new.contains_key(key) {
            return Err(MergeError::Unsafe(format!("would keep {key} beside {name}")));
        }
    }
    for key in &merged.added {
        if new.get(key).is_none_or(|v| !v.is_empty()) {
            return Err(MergeError::Unsafe(format!("would not add {key} with an empty value")));
        }
    }
    // A rename replaces one key with another, so only the added keys change the count.
    let expected = old.len() + merged.added.len();
    if new.len() != expected {
        return Err(MergeError::Unsafe(format!(
            "would assign {} keys instead of {expected}",
            new.len()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "KUNLUN_GUI_LANG";

    /// `set_key` result for `contents`, checked to give `KEY` the value `zh-CN` and to leave every
    /// other assignment as it was.
    fn set_zh(contents: &str) -> String {
        let out = set_key(contents, KEY, "zh-CN");
        assert_eq!(value_of(&out, KEY).as_deref(), Some("zh-CN"), "{out:?}");
        let others = |text: &str| -> Vec<(String, String)> {
            parse_dotenv(text, "t")
                .unwrap()
                .into_iter()
                .filter(|(k, _)| k != KEY)
                .collect()
        };
        assert_eq!(others(&out), others(contents), "other keys keep their values");
        out
    }

    #[test]
    fn only_the_value_of_the_assignment_changes() {
        let before = "# settings\nKUNLUN_GATEWAY_ADDR=gw.example.com:8888\nKUNLUN_GUI_LANG=en\nKUNLUN_GUI_TZ=UTC\n";
        assert_eq!(
            set_zh(before),
            "# settings\nKUNLUN_GATEWAY_ADDR=gw.example.com:8888\nKUNLUN_GUI_LANG=zh-CN\nKUNLUN_GUI_TZ=UTC\n"
        );
        // An empty value, as copied from .env.example.
        assert_eq!(
            set_zh("KUNLUN_GUI_LANG=\nKUNLUN_GUI_TZ=\n"),
            "KUNLUN_GUI_LANG=zh-CN\nKUNLUN_GUI_TZ=\n"
        );
    }

    #[test]
    fn crlf_bom_export_spacing_and_comments_are_kept() {
        let before = "\u{feff}# first\r\nexport  KUNLUN_GUI_LANG = en   # picked in the menu\r\n\r\nKUNLUN_PASSWORD=\"p#1 \\\"x\\\"\"\r\n";
        let after = set_zh(before);
        assert_eq!(after, "\u{feff}# first\r\nexport  KUNLUN_GUI_LANG = zh-CN   # picked in the menu\r\n\r\nKUNLUN_PASSWORD=\"p#1 \\\"x\\\"\"\r\n");
        // An empty value followed by a comment gets the value in front of the comment.
        assert_eq!(
            set_zh("KUNLUN_GUI_LANG= # en or zh-CN\n"),
            "KUNLUN_GUI_LANG=zh-CN # en or zh-CN\n"
        );
        // A comment that looks like an assignment is not one.
        assert_eq!(
            set_zh("# KUNLUN_GUI_LANG=en\n"),
            "# KUNLUN_GUI_LANG=en\nKUNLUN_GUI_LANG=zh-CN\n"
        );
    }

    #[test]
    fn quoted_values_keep_their_quotes() {
        assert_eq!(set_zh("KUNLUN_GUI_LANG='en'\n"), "KUNLUN_GUI_LANG='zh-CN'\n");
        assert_eq!(
            set_zh("KUNLUN_GUI_LANG=\"en\" # note\n"),
            "KUNLUN_GUI_LANG=\"zh-CN\" # note\n"
        );
        // A value a bare or single-quoted token cannot carry is double-quoted.
        let out = set_key("A=1\nB='x'\n", "B", "it's # here");
        assert_eq!(out, "A=1\nB=\"it's # here\"\n");
        assert_eq!(value_of(&out, "B").as_deref(), Some("it's # here"));
        let out = set_key("", "B", " $x\\ \"y\"\n");
        assert_eq!(value_of(&out, "B").as_deref(), Some(" $x\\ \"y\"\n"));
    }

    #[test]
    fn the_last_assignment_is_the_one_changed() {
        let before = "KUNLUN_GUI_LANG=en\nX=1\nKUNLUN_GUI_LANG=en\n";
        assert_eq!(set_zh(before), "KUNLUN_GUI_LANG=en\nX=1\nKUNLUN_GUI_LANG=zh-CN\n");
    }

    #[test]
    fn a_missing_key_is_added_with_the_files_line_ending() {
        assert_eq!(set_zh("A=1\nB=2\n"), "A=1\nB=2\nKUNLUN_GUI_LANG=zh-CN\n");
        assert_eq!(set_zh("A=1\r\nB=2\r\n"), "A=1\r\nB=2\r\nKUNLUN_GUI_LANG=zh-CN\r\n");
        // No ending on the last line: one is added first.
        assert_eq!(set_zh("A=1\r\nB=2"), "A=1\r\nB=2\r\nKUNLUN_GUI_LANG=zh-CN\r\n");
        // As many LF as CRLF, or none at all: LF.
        assert_eq!(set_zh("A=1\r\nB=2\n"), "A=1\r\nB=2\nKUNLUN_GUI_LANG=zh-CN\n");
        assert_eq!(set_zh(""), "KUNLUN_GUI_LANG=zh-CN\n");
        assert_eq!(set_zh("\u{feff}"), "\u{feff}KUNLUN_GUI_LANG=zh-CN\n");
        assert_eq!(set_zh("# only a comment"), "# only a comment\nKUNLUN_GUI_LANG=zh-CN\n");
    }

    #[test]
    fn setting_the_same_value_again_changes_nothing() {
        for before in [
            "A=1\nKUNLUN_GUI_LANG=en\n",
            "KUNLUN_GUI_LANG='en' # x\r\n",
            "export KUNLUN_GUI_LANG=\"en\"",
            "A=1",
            "",
        ] {
            let once = set_zh(before);
            assert_eq!(set_key(&once, KEY, "zh-CN"), once, "{before:?}");
        }
        // A value the line already holds keeps its spelling.
        assert_eq!(
            set_key("KUNLUN_GUI_LANG = \"zh-CN\" # x\n", KEY, "zh-CN"),
            "KUNLUN_GUI_LANG = \"zh-CN\" # x\n"
        );
    }

    #[test]
    fn keys_are_recognised_like_common_reads_them() {
        assert_eq!(assigned_key("KEY=1"), Some("KEY"));
        assert_eq!(assigned_key("  export\tKEY =1"), Some("KEY"));
        assert_eq!(assigned_key("export=1"), Some("export"));
        assert_eq!(assigned_key("# KEY=1"), None);
        assert_eq!(assigned_key("   "), None);
        assert_eq!(assigned_key("KEY"), None);
        assert_eq!(assigned_key("1KEY=1"), None);
        assert_eq!(assigned_key("KEY_LONGER=1"), Some("KEY_LONGER"));
        // A key that only starts like the one asked for is another key.
        assert_eq!(
            set_zh("KUNLUN_GUI_LANGUAGE=en\n"),
            "KUNLUN_GUI_LANGUAGE=en\nKUNLUN_GUI_LANG=zh-CN\n"
        );
    }

    #[test]
    fn writing_replaces_the_file_through_a_temporary_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        std::fs::write(&path, "# mine\r\nKUNLUN_GUI_LANG=en\r\nKUNLUN_TLS_CA=ca.pem\r\n").unwrap();
        assert!(set_keys_in_file(&path, &[(KEY, "zh-CN")]).unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# mine\r\nKUNLUN_GUI_LANG=zh-CN\r\nKUNLUN_TLS_CA=ca.pem\r\n"
        );
        assert!(!tmp_path(&path).exists(), "the temporary file is renamed away");
        assert!(
            !set_keys_in_file(&path, &[(KEY, "zh-CN")]).unwrap(),
            "the same value leaves the file alone"
        );
        assert_eq!(tmp_path(&path), dir.path().join(".env.update-tmp"));

        // Text the parser rejects is never written.
        assert!(matches!(
            write_env(&path, "NOT AN ASSIGNMENT\n"),
            Err(WriteError::Invalid(_))
        ));
        assert_eq!(
            value_of(&std::fs::read_to_string(&path).unwrap(), KEY).as_deref(),
            Some("zh-CN")
        );
        // A file that does not parse is not edited.
        std::fs::write(&path, "KUNLUN_GUI_LANG=en\nbroken line\n").unwrap();
        assert!(matches!(
            set_keys_in_file(&path, &[(KEY, "zh-CN")]),
            Err(WriteError::Invalid(_))
        ));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "KUNLUN_GUI_LANG=en\nbroken line\n"
        );
        assert!(!tmp_path(&path).exists());

        // A new file is created, and a leftover temporary file does not stop the write.
        let fresh = dir.path().join("new").join(".env");
        std::fs::create_dir(fresh.parent().unwrap()).unwrap();
        std::fs::write(tmp_path(&fresh), "left over").unwrap();
        write_env(&fresh, "A=1\n").unwrap();
        assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "A=1\n");
        assert!(!tmp_path(&fresh).exists());
        // A missing directory fails without leaving anything behind.
        let nowhere = dir.path().join("missing").join(".env");
        assert!(matches!(write_env(&nowhere, "A=1\n"), Err(WriteError::Io(_))));
        assert!(matches!(
            set_keys_in_file(&nowhere, &[(KEY, "en")]),
            Err(WriteError::Io(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn the_new_file_keeps_the_permissions_of_the_old_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        std::fs::write(&path, "KUNLUN_PASSWORD=\"secret\"\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(set_keys_in_file(&path, &[(KEY, "en")]).unwrap());
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let link = dir.path().join("link.env");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(matches!(
            set_keys_in_file(&link, &[(KEY, "zh-CN")]),
            Err(WriteError::Link)
        ));
    }

    // ------------------------------------------------------------------ merging after an update

    const TO: AppVersion = AppVersion::new(0, 0, 2);
    const DATE: &str = "2026-11-20";
    const MARK: &str = "# --- Added by the update to 0.0.2 on 2026-11-20; an empty value means the default ---";

    /// One merge: the old text, the new template, the old template, the migrations, and the text
    /// expected (`None`: the old text unchanged).
    struct Case {
        name: &'static str,
        old: &'static str,
        template: String,
        old_template: Option<&'static str>,
        migrations: &'static [EnvMigration],
        expected: Option<String>,
        added: &'static [&'static str],
    }

    const RENAME: &[EnvMigration] = &[EnvMigration::Rename {
        from: "OLD_NAME",
        to: "NEW_NAME",
    }];

    fn cases() -> Vec<Case> {
        let packed = "# kunlun-trading-app settings prepared by pack-client; README.md explains every key.\n\
            # The password is not stored here: the App asks for it at login.\n\
            KUNLUN_GATEWAY_ADDR=gw.example.com:8888\n\
            KUNLUN_TLS_CA=ca.pem\n\
            KUNLUN_ACCOUNT=A0010000001\n\
            KUNLUN_GUI_LANG=zh-CN\n\
            KUNLUN_GUI_CHART_DAYS=10\n";
        let old_template = "# settings template\n#\n# Syntax: KEY=value per line\n\n# Gateway address\nKUNLUN_GATEWAY_ADDR=\n\n# Interface language\nKUNLUN_GUI_LANG=\n\n# Time zone\nKUNLUN_GUI_TZ=\n";
        let check_note = "# 1 checks for a newer version at start, before logging in; 0 does not (default 0)";
        vec![
            Case {
                name: "E3: only the keys new in this version are added, with their comments (the documented example)",
                old: packed,
                template: format!("{old_template}\n{check_note}\nKUNLUN_GUI_UPDATE_CHECK=\n"),
                old_template: Some(old_template),
                migrations: &[],
                expected: Some(format!("{packed}\n{MARK}\n{check_note}\nKUNLUN_GUI_UPDATE_CHECK=\n")),
                added: &["KUNLUN_GUI_UPDATE_CHECK"],
            },
            Case {
                name: "E3: without the old template every key the file does not know is added, in template order",
                old: "A=1\n",
                template: "# header, not about a key\n\n# about A\nA=\n\n# about B\n# more about B\nB=x\nC=\n\n# about D\nD=\nB=again\n".into(),
                old_template: None,
                migrations: &[],
                expected: Some(format!("A=1\n\n{MARK}\n# about B\n# more about B\nB=\nC=\n\n# about D\nD=\n")),
                added: &["B", "C", "D"],
            },
            Case {
                name: "E1: CRLF, byte order mark, export, quotes and a last line without an ending",
                old: "\u{feff}# mine\r\nexport  A = 'x y' # note\r\n\r\nB=\"p#1 \\\"q\\\"\"",
                template: "\u{feff}# about C\r\nC=\r\nA=\r\n".into(),
                old_template: None,
                migrations: &[],
                expected: Some(format!("\u{feff}# mine\r\nexport  A = 'x y' # note\r\n\r\nB=\"p#1 \\\"q\\\"\"\r\n\r\n{MARK}\r\n# about C\r\nC=\r\n")),
                added: &["C"],
            },
            Case {
                name: "E1: as many LF as CRLF ends added lines with LF; a blank last line gets no second one",
                old: "A=1\r\n\r\nB=2\n\n",
                template: "C=\n".into(),
                old_template: None,
                migrations: &[],
                expected: Some(format!("A=1\r\n\r\nB=2\n\n{MARK}\nC=\n")),
                added: &["C"],
            },
            Case {
                name: "E2: assignments and commented-out assignments are known keys",
                old: "# KUNLUN_GUI_TZ=UTC\n#KUNLUN_GUI_VP=0\n##  export KUNLUN_GUI_VOL_MA=5\n  export A=1\n# Syntax: KEY=value\n",
                template: "KUNLUN_GUI_TZ=\nKUNLUN_GUI_VP=\nKUNLUN_GUI_VOL_MA=\nA=\nSyntax=\nKEY=\n".into(),
                old_template: None,
                migrations: &[],
                expected: Some(format!("# KUNLUN_GUI_TZ=UTC\n#KUNLUN_GUI_VP=0\n##  export KUNLUN_GUI_VOL_MA=5\n  export A=1\n# Syntax: KEY=value\n\n{MARK}\nSyntax=\nKEY=\n")),
                added: &["Syntax", "KEY"],
            },
            Case {
                name: "E4: keys the new template no longer has stay, without a note",
                old: "GONE=1\nA=2\n",
                template: "A=\n".into(),
                old_template: Some("GONE=\nA=\n"),
                migrations: &[],
                expected: None,
                added: &[],
            },
            Case {
                name: "E5: a rename keeps the value on every line assigning the old name",
                old: "OLD_NAME=v1 # keep\nX=1\nexport OLD_NAME = \"v2\"\n",
                template: "NEW_NAME=\nX=\n".into(),
                old_template: Some("OLD_NAME=\nX=\n"),
                migrations: RENAME,
                expected: Some(
                    "# renamed from OLD_NAME by the update to 0.0.2\nNEW_NAME=v1 # keep\nX=1\n# renamed from OLD_NAME by the update to 0.0.2\nexport NEW_NAME = \"v2\"\n".to_string()
                ),
                added: &[],
            },
            Case {
                name: "E5: no rename when the new name is assigned already",
                old: "OLD_NAME=1\nNEW_NAME=2\n",
                template: "NEW_NAME=\n".into(),
                old_template: None,
                migrations: RENAME,
                expected: None,
                added: &[],
            },
            Case {
                name: "E5: no rename without the old name; the new name is added like any key",
                old: "X=1\n",
                template: "NEW_NAME=\nX=\n".into(),
                old_template: None,
                migrations: RENAME,
                expected: Some(format!("X=1\n\n{MARK}\nNEW_NAME=\n")),
                added: &["NEW_NAME"],
            },
            Case {
                name: "E6: a key assigned twice stays twice",
                old: "A=1\nA=2\n",
                template: "A=\n".into(),
                old_template: None,
                migrations: &[],
                expected: None,
                added: &[],
            },
            Case {
                name: "an empty file gets only the block",
                old: "",
                template: "# about A\nA=\n".into(),
                old_template: None,
                migrations: &[],
                expected: Some(format!("{MARK}\n# about A\nA=\n")),
                added: &["A"],
            },
            Case {
                name: "a file with only a byte order mark keeps it",
                old: "\u{feff}",
                template: "A=\n".into(),
                old_template: None,
                migrations: &[],
                expected: Some(format!("\u{feff}{MARK}\nA=\n")),
                added: &["A"],
            },
            Case {
                name: "the same template as before adds nothing",
                old: "A=1\n",
                template: "A=\nB=\n".into(),
                old_template: Some("A=\nB=\n"),
                migrations: &[],
                expected: None,
                added: &[],
            },
        ]
    }

    #[test]
    fn merges_follow_the_rules() {
        for case in cases() {
            let merged = merge(case.old, &case.template, case.old_template, case.migrations, TO, DATE)
                .unwrap_or_else(|e| panic!("{}: {e}", case.name));
            let expected = case.expected.clone().unwrap_or_else(|| case.old.to_string());
            assert_eq!(merged.text, expected, "{}", case.name);
            assert_eq!(merged.added, case.added, "{}", case.name);
            assert_eq!(merged.changed(), case.expected.is_some(), "{}", case.name);
            // E8: every old value is unchanged in the result (renamed keys under their new name).
            let old = values(case.old).unwrap();
            let new = values(&merged.text).unwrap();
            for (key, value) in &old {
                let name = merged
                    .renamed
                    .iter()
                    .find(|(f, _)| f == key)
                    .map_or(key.as_str(), |(_, t)| t.as_str());
                assert_eq!(new.get(name), Some(value), "{}: {key}", case.name);
            }
            for key in &merged.added {
                assert_eq!(new.get(key).map(String::as_str), Some(""), "{}: {key}", case.name);
            }
            // E10: merging the result again changes nothing.
            let again = merge(
                &merged.text,
                &case.template,
                case.old_template,
                case.migrations,
                TO,
                "2027-01-01",
            )
            .unwrap();
            assert!(
                !again.changed() && again.text == merged.text,
                "{}: not idempotent: {:?}",
                case.name,
                again.text
            );
        }
    }

    #[test]
    fn renames_are_reported() {
        let merged = merge("OLD_NAME=v\n", "NEW_NAME=\n", None, RENAME, TO, DATE).unwrap();
        assert_eq!(merged.renamed, [("OLD_NAME".to_string(), "NEW_NAME".to_string())]);
        assert!(merged.added.is_empty());
        assert_eq!(value_of(&merged.text, "NEW_NAME").as_deref(), Some("v"));
        assert_eq!(value_of(&merged.text, "OLD_NAME"), None);
        assert!(MIGRATIONS.is_empty(), "this version renames no key");
    }

    #[test]
    fn an_old_file_that_does_not_parse_is_not_merged() {
        // E9, and E11: the error names the line, never a value.
        let old = "KUNLUN_PASSWORD=\"s3cret-value\" trailing-secret\nA=1\n";
        let err = merge(old, "B=\n", None, &[], TO, DATE).unwrap_err();
        assert_eq!(err, MergeError::Invalid { line: 1 });
        let text = err.to_string();
        assert!(!text.contains("s3cret") && !text.contains("trailing"), "{text}");
        assert_eq!(
            merge("A=1\nnot an assignment\n", "B=\n", None, &[], TO, DATE),
            Err(MergeError::Invalid { line: 2 })
        );
    }

    #[test]
    fn a_result_that_changes_a_value_is_refused() {
        // E8, checked on results a faulty merge could produce; the messages name keys only.
        let old: HashMap<String, String> = [("A".to_string(), "secret-1".to_string())].into_iter().collect();
        let refused = |text: &str, added: &[&str], renamed: &[(&str, &str)]| {
            let merged = Merged {
                text: text.to_string(),
                added: added.iter().map(|k| k.to_string()).collect(),
                renamed: renamed.iter().map(|(f, t)| (f.to_string(), t.to_string())).collect(),
            };
            let err = check_merged(&old, &merged).unwrap_err();
            assert!(!err.to_string().contains("secret"), "{err}");
            err
        };
        assert_eq!(
            refused("A=secret-2\n", &[], &[]),
            MergeError::Unsafe("would change the value of A".into())
        );
        assert_eq!(
            refused("A=secret-1\nB=1\n", &["B"], &[]),
            MergeError::Unsafe("would not add B with an empty value".into())
        );
        assert_eq!(
            refused("A=secret-1\nB=\n", &[], &[]),
            MergeError::Unsafe("would assign 2 keys instead of 1".into())
        );
        assert_eq!(
            refused("A=secret-1\nB=secret-1\n", &[], &[("A", "B")]),
            MergeError::Unsafe("would keep A beside B".into())
        );
        assert_eq!(
            refused("A=\"secret-1\n", &[], &[]),
            MergeError::Unsafe("would not parse at line 1".into())
        );
        check_merged(
            &old,
            &Merged {
                text: "A=secret-1\nB=\n".into(),
                added: vec!["B".into()],
                renamed: Vec::new(),
            },
        )
        .unwrap();
    }

    #[test]
    fn commented_assignments_and_keys_are_found() {
        assert_eq!(commented_key("# KEY=1"), Some("KEY"));
        assert_eq!(commented_key("  #KEY="), Some("KEY"));
        assert_eq!(commented_key("## export KEY = 1"), Some("KEY"));
        assert_eq!(commented_key("# a note: KEY=1"), None);
        assert_eq!(commented_key("KEY=1"), None);
        assert_eq!(commented_key("#"), None);
        assert_eq!(key_span("  export\tKEY =1"), Some((9, 12)));
        assert_eq!(key_span("KEY=1"), Some((0, 3)));
        assert_eq!(key_span("# KEY=1"), None);
        assert_eq!(marker(TO, DATE), MARK);
    }
    #[test]
    fn several_keys_are_set_in_one_write_and_read_back_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        std::fs::write(&path, "# mine\nKUNLUN_ACCOUNT=\nKUNLUN_GUI_LANG=zh-CN\n").unwrap();
        // A password with every character that needs quoting reads back as it was typed.
        let password = r#"p w#1 "q" \ $HOME 'x'"#;
        let pairs = [("KUNLUN_ACCOUNT", "A0010000001"), ("KUNLUN_PASSWORD", password)];
        assert!(set_keys_in_file(&path, &pairs).unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with("# mine\nKUNLUN_ACCOUNT=A0010000001\nKUNLUN_GUI_LANG=zh-CN\n"),
            "{text}"
        );
        assert_eq!(value_of(&text, "KUNLUN_ACCOUNT").as_deref(), Some("A0010000001"));
        assert_eq!(value_of(&text, "KUNLUN_PASSWORD").as_deref(), Some(password));
        assert!(
            !set_keys_in_file(&path, &pairs).unwrap(),
            "the same values change nothing"
        );

        // Clearing a key keeps its line with an empty value.
        assert!(set_keys_in_file(&path, &[("KUNLUN_PASSWORD", "")]).unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(value_of(&text, "KUNLUN_PASSWORD").as_deref(), Some(""));
        assert_eq!(value_of(&text, "KUNLUN_ACCOUNT").as_deref(), Some("A0010000001"));
        assert_eq!(set_keys("A=1\n", &[("B", "2"), ("A", "3")]), "A=3\nB=2\n");
    }
}
