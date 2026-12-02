//! Environment variables in config files and the local `.env` file.
//!
//! # References in config files
//!
//! Every config file read through [`super::read_config_file`] is expanded before parsing:
//!
//! | Syntax | Result |
//! |---|---|
//! | `${NAME}` | value of `NAME`; an error when it is unset or empty |
//! | `${NAME:-default}` | value of `NAME`, or `default` when it is unset or empty |
//! | `$${` | a literal `${` |
//!
//! A `$` that is not followed by `{` is kept as is, so argon2 PHC strings and other text
//! containing `$` need no escaping. Values are inserted verbatim, without TOML quoting.
//! All missing variables of one file are reported together in a single error.
//!
//! # Lookup order
//!
//! 1. The real process environment (systemd `EnvironmentFile`, `export`, CI, container
//!    `env_file`) always wins.
//! 2. The dotenv file loaded by [`init_dotenv`].
//!
//! # Dotenv file
//!
//! [`init_dotenv`] reads `$KUNLUN_ENV_FILE` when set, otherwise `./.env`; a missing file
//! is not an error. The parsed values are kept in a process-global map and are never
//! written into the process environment: the services run inside multi-threaded tokio
//! runtimes, where `std::env::set_var` is unsound.
//!
//! Accepted syntax, one assignment per line:
//!
//! ```text
//! # comment
//! KEY=value                  # unquoted: trimmed; " #" starts an inline comment
//! export KEY=value           # optional leading `export`
//! KEY='$argon2id$v=19$...'   # single quotes: literal, no escapes
//! KEY="line\nnext"           # double quotes: \n \r \t \" \\ \$ escapes, no interpolation
//! ```

use std::collections::HashMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

/// Environment variable that names the dotenv file to load.
pub const ENV_FILE_VAR: &str = "KUNLUN_ENV_FILE";
/// Dotenv file used when [`ENV_FILE_VAR`] is unset (relative to the working directory).
pub const DEFAULT_ENV_FILE: &str = ".env";

/// Errors from dotenv parsing and `${...}` expansion.
#[derive(Debug, thiserror::Error)]
pub enum EnvError {
    /// The dotenv file exists but could not be read.
    #[error("failed to read env file {path}: {source}")]
    Io {
        /// File path
        path: PathBuf,
        /// Reason
        source: std::io::Error,
    },
    /// A dotenv line is not a valid assignment.
    #[error("{origin}:{line}: {message}")]
    Syntax {
        /// File the line comes from
        origin: String,
        /// 1-based line number
        line: usize,
        /// What is wrong
        message: String,
    },
    /// Required variables referenced by a config file are unset or empty.
    #[error(
        "{source_name}: missing environment variables: {}; set them in .env (see .env.example)",
        .names.join(", ")
    )]
    Missing {
        /// Config file that references the variables
        source_name: String,
        /// Variable names, in order of first appearance
        names: Vec<String>,
    },
    /// A `${...}` reference is malformed.
    #[error("{source_name}:{line}: {message}")]
    Reference {
        /// Config file that contains the reference
        source_name: String,
        /// 1-based line number
        line: usize,
        /// What is wrong
        message: String,
    },
}

/// Outcome of [`init_dotenv`]; contains no values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DotenvStatus {
    /// File that was looked up (absolute when it was loaded)
    pub path: PathBuf,
    /// Whether the path came from [`ENV_FILE_VAR`]
    pub from_env_var: bool,
    /// Whether the file existed and was loaded
    pub loaded: bool,
    /// Number of distinct keys read from the file
    pub keys: usize,
}

impl DotenvStatus {
    /// `key=value` fields for a startup log line, e.g.
    /// `env.file path="/opt/kunlun/.env" loaded=true keys=7`.
    pub fn log_fields(&self) -> String {
        let source = if self.from_env_var { ENV_FILE_VAR } else { "default" };
        format!(
            "env.file path=\"{}\" source={source} loaded={} keys={}",
            self.path.display(),
            self.loaded,
            self.keys
        )
    }
}

impl fmt::Display for DotenvStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.loaded {
            write!(f, "env file {} loaded ({} keys)", self.path.display(), self.keys)
        } else {
            write!(
                f,
                "env file {} not found; using the process environment only",
                self.path.display()
            )
        }
    }
}

struct Dotenv {
    status: DotenvStatus,
    vars: HashMap<String, String>,
}

static DOTENV: OnceLock<Dotenv> = OnceLock::new();

/// Load the dotenv file once per process: `$KUNLUN_ENV_FILE` when set, otherwise `./.env`.
///
/// A missing file is not an error. Later calls return the status of the first load.
/// Call it first thing in `main`, before any config file is read.
pub fn init_dotenv() -> Result<&'static DotenvStatus, EnvError> {
    if let Some(d) = DOTENV.get() {
        return Ok(&d.status);
    }
    let (path, from_env_var) = match std::env::var_os(ENV_FILE_VAR) {
        Some(p) if !p.is_empty() => (PathBuf::from(p), true),
        _ => (PathBuf::from(DEFAULT_ENV_FILE), false),
    };
    let loaded = load_dotenv_file(&path, from_env_var)?;
    Ok(&DOTENV.get_or_init(|| loaded).status)
}

/// Status of the dotenv load; `None` before [`init_dotenv`] has run.
pub fn dotenv_status() -> Option<&'static DotenvStatus> {
    DOTENV.get().map(|d| &d.status)
}

fn load_dotenv_file(path: &Path, from_env_var: bool) -> Result<Dotenv, EnvError> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let vars: HashMap<String, String> = parse_dotenv(&text, &path.display().to_string())?.into_iter().collect();
            let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
            Ok(Dotenv {
                status: DotenvStatus {
                    path,
                    from_env_var,
                    loaded: true,
                    keys: vars.len(),
                },
                vars,
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Dotenv {
            status: DotenvStatus {
                path: path.to_path_buf(),
                from_env_var,
                loaded: false,
                keys: 0,
            },
            vars: HashMap::new(),
        }),
        Err(source) => Err(EnvError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Value of an environment variable: the process environment first, then the dotenv file.
pub fn env_var(name: &str) -> Option<String> {
    if let Some(v) = std::env::var_os(name) {
        return Some(v.to_string_lossy().into_owned());
    }
    DOTENV.get().and_then(|d| d.vars.get(name).cloned())
}

/// Whether `name` is a valid variable name: `[A-Za-z_][A-Za-z0-9_]*`.
pub fn is_valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

// ============================================================
// Dotenv parsing
// ============================================================

/// Parse dotenv text into `(key, value)` pairs in file order; `origin` names the file in errors.
///
/// A key assigned twice keeps its last value once collected into a map.
pub fn parse_dotenv(text: &str, origin: &str) -> Result<Vec<(String, String)>, EnvError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let syntax = |message: String| EnvError::Syntax {
            origin: origin.to_string(),
            line: idx + 1,
            message,
        };
        let line = raw.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = strip_export(line);
        let Some((key, rest)) = line.split_once('=') else {
            return Err(syntax("expected KEY=VALUE".to_string()));
        };
        let key = key.trim_end();
        if !is_valid_name(key) {
            return Err(syntax(format!("invalid variable name {key:?}")));
        }
        let value = parse_value(rest).map_err(syntax)?;
        out.push((key.to_string(), value));
    }
    Ok(out)
}

fn strip_export(line: &str) -> &str {
    match line.strip_prefix("export") {
        Some(rest) if rest.starts_with([' ', '\t']) => rest.trim_start(),
        _ => line,
    }
}

fn parse_value(raw: &str) -> Result<String, String> {
    let rest = raw.trim_start_matches([' ', '\t']);
    if let Some(body) = rest.strip_prefix('\'') {
        let end = body
            .find('\'')
            .ok_or_else(|| "unterminated single-quoted value".to_string())?;
        ensure_only_comment(&body[end + 1..])?;
        return Ok(body[..end].to_string());
    }
    if let Some(body) = rest.strip_prefix('"') {
        return parse_double_quoted(body);
    }
    Ok(strip_inline_comment(raw).trim().to_string())
}

fn parse_double_quoted(body: &str) -> Result<String, String> {
    let mut value = String::with_capacity(body.len());
    let mut chars = body.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => {
                ensure_only_comment(&body[i + 1..])?;
                return Ok(value);
            }
            '\\' => match chars.next() {
                Some((_, 'n')) => value.push('\n'),
                Some((_, 'r')) => value.push('\r'),
                Some((_, 't')) => value.push('\t'),
                Some((_, e @ ('"' | '\\' | '$'))) => value.push(e),
                Some((_, other)) => {
                    value.push('\\');
                    value.push(other);
                }
                None => {
                    break;
                }
            },
            other => value.push(other),
        }
    }
    Err("unterminated double-quoted value".to_string())
}

/// After a closing quote only whitespace or a `#` comment may follow.
fn ensure_only_comment(after: &str) -> Result<(), String> {
    let after = after.trim_start();
    if after.is_empty() || after.starts_with('#') {
        Ok(())
    } else {
        Err(format!("unexpected text after closing quote: {after:?}"))
    }
}

/// An unquoted value ends at a `#` that follows whitespace.
fn strip_inline_comment(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'#' && i > 0 && (bytes[i - 1] == b' ' || bytes[i - 1] == b'\t') {
            return &raw[..i];
        }
    }
    raw
}

// ============================================================
// Expansion
// ============================================================

/// Expand `${NAME}`, `${NAME:-default}` and `$${` in `text`, looking variables up with
/// [`env_var`] (process environment, then the dotenv file).
///
/// `source_name` names the file in error messages.
pub fn expand_env(text: &str, source_name: &str) -> Result<String, EnvError> {
    expand_env_with(text, source_name, env_var)
}

/// [`expand_env`] with a caller-supplied lookup (used by tests and tools that must not
/// depend on the environment of the current process).
pub fn expand_env_with<F>(text: &str, source_name: &str, lookup: F) -> Result<String, EnvError>
where
    F: Fn(&str) -> Option<String>,
{
    let mut out = String::with_capacity(text.len());
    let mut missing: Vec<String> = Vec::new();
    let mut pos = 0usize;
    while let Some(found) = text[pos..].find('$') {
        let start = pos + found;
        out.push_str(&text[pos..start]);
        let after = &text[start..];
        if after.starts_with("$${") {
            out.push_str("${");
            pos = start + 3;
            continue;
        }
        if !after.starts_with("${") {
            out.push('$');
            pos = start + 1;
            continue;
        }
        let reference_error = |message: String| EnvError::Reference {
            source_name: source_name.to_string(),
            line: text[..start].matches('\n').count() + 1,
            message,
        };
        let body_and_rest = &after[2..];
        let close = match body_and_rest.find(['}', '\n']) {
            Some(i) if body_and_rest.as_bytes()[i] == b'}' => i,
            _ => {
                return Err(reference_error(
                    "unterminated ${ reference (use $${ for a literal ${)".to_string(),
                ));
            }
        };
        let body = &body_and_rest[..close];
        let (name, default) = match body.split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (body, None),
        };
        if !is_valid_name(name) {
            return Err(reference_error(format!(
                "invalid variable name {name:?} in ${{{body}}}"
            )));
        }
        match lookup(name).filter(|v| !v.is_empty()) {
            Some(value) => out.push_str(&value),
            None => match default {
                Some(default) => out.push_str(default),
                None => {
                    if !missing.iter().any(|m| m == name) {
                        missing.push(name.to_string());
                    }
                }
            },
        }
        pos = start + 2 + close + 1;
    }
    out.push_str(&text[pos..]);
    if missing.is_empty() {
        Ok(out)
    } else {
        Err(EnvError::Missing {
            source_name: source_name.to_string(),
            names: missing,
        })
    }
}

/// Names of every `${NAME}` / `${NAME:-default}` reference in `text`, in order of first
/// appearance, together with the default when one is given. `$${` escapes are skipped.
pub fn referenced_vars(text: &str) -> Vec<(String, Option<String>)> {
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    let mut pos = 0usize;
    while let Some(found) = text[pos..].find('$') {
        let start = pos + found;
        let after = &text[start..];
        if after.starts_with("$${") {
            pos = start + 3;
            continue;
        }
        if !after.starts_with("${") {
            pos = start + 1;
            continue;
        }
        let Some(close) = after[2..].find('}') else {
            break;
        };
        let body = &after[2..2 + close];
        let (name, default) = match body.split_once(":-") {
            Some((n, d)) => (n, Some(d.to_string())),
            None => (body, None),
        };
        if is_valid_name(name) && !out.iter().any(|(n, _)| n == name) {
            out.push((name.to_string(), default));
        }
        pos = start + 2 + close + 1;
    }
    out
}

/// Lexically normalized path for messages: drops `.` and folds `dir/..`
/// (`configs/dev/account/../clients.toml` becomes `configs/dev/clients.toml`).
pub fn display_path(path: &Path) -> String {
    let mut parts: Vec<Component<'_>> = Vec::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir if matches!(parts.last(), Some(Component::Normal(_))) => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return ".".to_string();
    }
    parts.iter().collect::<PathBuf>().display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Vec<(String, String)> {
        parse_dotenv(text, ".env").unwrap()
    }

    fn kv(k: &str, v: &str) -> (String, String) {
        (k.to_string(), v.to_string())
    }

    #[test]
    fn dotenv_unquoted_values_and_comments() {
        let text = "# leading comment\n\nA=1\n  B = two words  \nC=value # inline comment\nD=#not-a-comment\nE=\nF= # only a comment\n";
        assert_eq!(
            parse(text),
            vec![
                kv("A", "1"),
                kv("B", "two words"),
                kv("C", "value"),
                kv("D", "#not-a-comment"),
                kv("E", ""),
                kv("F", "")
            ]
        );
    }

    #[test]
    fn dotenv_export_prefix_and_bom() {
        let text = "\u{feff}export A=1\nexport\tB='x'\nexported=3\n";
        assert_eq!(parse(text), vec![kv("A", "1"), kv("B", "x"), kv("exported", "3")]);
    }

    #[test]
    fn dotenv_single_quotes_are_literal() {
        let hash = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA";
        let text = format!("H='{hash}'\nS='a \\n b # c' # trailing comment\n");
        assert_eq!(parse(&text), vec![kv("H", hash), kv("S", "a \\n b # c")]);
    }

    #[test]
    fn dotenv_double_quotes_support_escapes_without_interpolation() {
        let text =
            "A=\"line1\\nline2\"\nB=\"say \\\"hi\\\" \\\\ $HOME ${X}\"\nC=\"tab\\there\" # comment\nD=\"keep \\q\"\n";
        assert_eq!(
            parse(text),
            vec![
                kv("A", "line1\nline2"),
                kv("B", "say \"hi\" \\ $HOME ${X}"),
                kv("C", "tab\there"),
                kv("D", "keep \\q")
            ]
        );
    }

    #[test]
    fn dotenv_last_assignment_wins_in_a_map() {
        let map: HashMap<String, String> = parse("A=1\nA=2\n").into_iter().collect();
        assert_eq!(map["A"], "2");
    }

    #[test]
    fn dotenv_errors_carry_line_numbers() {
        let err = |text: &str| parse_dotenv(text, "x.env").unwrap_err().to_string();
        assert_eq!(err("A=1\nnot an assignment\n"), "x.env:2: expected KEY=VALUE");
        assert!(err("1A=x").starts_with("x.env:1: invalid variable name"));
        assert!(err("A B=x").contains("invalid variable name"));
        assert_eq!(err("\nA='open"), "x.env:2: unterminated single-quoted value");
        assert_eq!(err("A=\"open"), "x.env:1: unterminated double-quoted value");
        assert!(err("A='x' y").contains("unexpected text after closing quote"));
        assert!(err("A=\"x\"y").contains("unexpected text after closing quote"));
    }

    fn lookup(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    }

    #[test]
    fn expansion_required_default_and_escape() {
        let vars = lookup(&[("HOST", "192.0.2.7"), ("EMPTY", ""), ("HASH", "$argon2id$v=19$x")]);
        let text = "a = \"${HOST}:80\"\nb = \"${MISSING:-127.0.0.1}\"\nc = \"${EMPTY:-fallback}\"\nd = \"$${HOST}\"\ne = \"${HASH}\"\nf = \"cost $5 $x $\"\n";
        let out = expand_env_with(text, "t.toml", vars).unwrap();
        assert_eq!(
            out,
            "a = \"192.0.2.7:80\"\nb = \"127.0.0.1\"\nc = \"fallback\"\nd = \"${HOST}\"\ne = \"$argon2id$v=19$x\"\nf = \"cost $5 $x $\"\n"
        );
    }

    #[test]
    fn expansion_default_may_be_empty_or_contain_colons() {
        let vars = lookup(&[]);
        assert_eq!(expand_env_with("[${A:-}]", "t", &vars).unwrap(), "[]");
        assert_eq!(
            expand_env_with("${A:-127.0.0.1:9999}", "t", &vars).unwrap(),
            "127.0.0.1:9999"
        );
    }

    #[test]
    fn expansion_reports_every_missing_variable_once() {
        let vars = lookup(&[("SET", "1"), ("EMPTY", "")]);
        let err =
            expand_env_with("${B}\n${SET}\n${A}\n${B}\n${EMPTY}\n", "configs/dev/clients.toml", vars).unwrap_err();
        match &err {
            EnvError::Missing { names, .. } => assert_eq!(names, &["B", "A", "EMPTY"]),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(
            err.to_string(),
            "configs/dev/clients.toml: missing environment variables: B, A, EMPTY; set them in .env (see .env.example)"
        );
    }

    #[test]
    fn expansion_rejects_malformed_references() {
        let vars = lookup(&[]);
        let err = expand_env_with("ok\nx = \"${OPEN\"\n", "t.toml", &vars).unwrap_err();
        assert!(matches!(err, EnvError::Reference { line: 2, .. }), "{err:?}");
        let err = expand_env_with("${bad-name}", "t.toml", &vars).unwrap_err();
        assert!(err.to_string().contains("invalid variable name"), "{err}");
        assert!(expand_env_with("${}", "t.toml", &vars).is_err());
        assert!(expand_env_with("${:-x}", "t.toml", &vars).is_err());
    }

    #[test]
    fn process_environment_wins_over_dotenv() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.env");
        std::fs::write(&path, "KUNLUN_ENV_TEST_ONLY_IN_FILE=file\nPATH='from-file'\n").unwrap();
        let loaded = load_dotenv_file(&path, true).unwrap();
        assert!(loaded.status.loaded);
        assert_eq!(loaded.status.keys, 2);
        assert!(loaded.status.path.is_absolute());
        // Same precedence as `env_var`, applied to this file's map.
        let lookup = |name: &str| {
            std::env::var_os(name)
                .map(|v| v.to_string_lossy().into_owned())
                .or_else(|| loaded.vars.get(name).cloned())
        };
        assert_eq!(
            expand_env_with("${KUNLUN_ENV_TEST_ONLY_IN_FILE}", "t", lookup).unwrap(),
            "file"
        );
        let path_value = std::env::var("PATH").expect("PATH is set in the test environment");
        assert_eq!(expand_env_with("${PATH}", "t", lookup).unwrap(), path_value);
    }

    #[test]
    fn missing_dotenv_file_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = load_dotenv_file(&dir.path().join("absent.env"), false).unwrap();
        assert!(!loaded.status.loaded);
        assert_eq!(loaded.status.keys, 0);
        assert!(loaded.status.to_string().contains("not found"));
        assert!(loaded.status.log_fields().contains("loaded=false"));
    }

    #[test]
    fn dotenv_syntax_error_names_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.env");
        std::fs::write(&path, "GOOD=1\nBAD LINE\n").unwrap();
        let err = load_dotenv_file(&path, false).err().unwrap();
        assert!(err.to_string().ends_with("bad.env:2: expected KEY=VALUE"), "{err}");
    }

    #[test]
    fn referenced_vars_lists_names_and_defaults() {
        let refs = referenced_vars("${A}\n${B:-1}\n$${C}\n${A}\n$D\n");
        assert_eq!(
            refs,
            vec![("A".to_string(), None), ("B".to_string(), Some("1".to_string()))]
        );
    }

    #[test]
    fn display_path_folds_parent_components() {
        let p = Path::new("configs")
            .join("dev")
            .join("account")
            .join("..")
            .join("clients.toml");
        assert_eq!(
            display_path(&p),
            Path::new("configs")
                .join("dev")
                .join("clients.toml")
                .display()
                .to_string()
        );
        assert_eq!(
            display_path(Path::new("./a/./b")),
            Path::new("a").join("b").display().to_string()
        );
        assert_eq!(
            display_path(Path::new("../x")),
            Path::new("..").join("x").display().to_string()
        );
    }
}
