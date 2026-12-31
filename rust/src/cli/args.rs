use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use lexopt::Arg;

use crate::cli::usage_text;
use crate::contract::SQL_WARNING_CODES;
use crate::engine::db::{BindArg, BindValue};
use crate::engine::result::write_text;
use crate::sql::lexer::keyword_at;

pub const MAX_SQL_BYTES: usize = 1024 * 1024;
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_RUNS: u32 = 10;
pub const MAX_RUNS: u32 = 1000;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const MAX_OPTION_NAME: usize = 32;

const LONG_OPTIONS: &[&str] = &[
    "--help",
    "--db",
    "--d1",
    "--config",
    "--batch",
    "--record",
    "--out",
    "--migration",
    "--seed-data",
    "--scale",
    "--select",
    "--sql",
    "--write",
    "--index-sql",
    "--bind",
    "--timeout-ms",
    "--show-binds",
    "--show-rows",
    "--no-sql-warnings",
    "--ignore-sql-warning",
    "--suggest",
    "--audit-indexes",
    "--rank",
    "--runs",
    "--format",
    "--n-plus-one-threshold",
    "--version",
];

#[derive(Debug)]
pub enum SqlFileError {
    TooLarge,
    ContainsNul,
    InvalidUtf8,
    Io(io::Error),
}

pub fn read_sql_file(path: &Path) -> Result<String, SqlFileError> {
    let mut file = File::open(path).map_err(SqlFileError::Io)?;
    let mut data = Vec::new();
    let mut buffer = [0u8; 8192];
    while data.len() <= MAX_SQL_BYTES {
        let room = MAX_SQL_BYTES + 1 - data.len();
        let take = buffer.len().min(room);
        let n = file.read(&mut buffer[..take]).map_err(SqlFileError::Io)?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..n]);
    }
    if data.len() > MAX_SQL_BYTES {
        return Err(SqlFileError::TooLarge);
    }
    if data.contains(&0) {
        return Err(SqlFileError::ContainsNul);
    }
    String::from_utf8(data).map_err(|_| SqlFileError::InvalidUtf8)
}

pub fn file_error_message(err: &SqlFileError) -> String {
    match err {
        SqlFileError::TooLarge => "the file is larger than 1 MiB".to_string(),
        SqlFileError::ContainsNul => "the file contains a NUL byte".to_string(),
        SqlFileError::InvalidUtf8 => "the file is not valid UTF-8".to_string(),
        SqlFileError::Io(io_err) => io_error_message(io_err),
    }
}

pub fn io_error_message(err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::NotFound => "no such file".to_string(),
        io::ErrorKind::PermissionDenied => "permission denied".to_string(),
        io::ErrorKind::IsADirectory => "is a directory".to_string(),
        _ => err.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Human,
    Kv,
    Json,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub db: Option<String>,
    pub select: Option<String>,
    pub sql: Option<String>,
    pub index_sql: Option<String>,
    pub binds: Vec<BindArg>,
    pub timeout_ms: u64,
    pub runs: u32,
    pub runs_given: bool,
    pub show_binds: bool,
    pub show_rows: bool,
    pub sql_warnings: bool,
    pub ignore_sql_warnings: Vec<String>,
    pub format: Format,
    pub help: bool,
    pub version: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            db: None,
            select: None,
            sql: None,
            index_sql: None,
            binds: Vec::new(),
            timeout_ms: DEFAULT_TIMEOUT_MS,
            runs: DEFAULT_RUNS,
            runs_given: false,
            show_binds: false,
            show_rows: false,
            sql_warnings: true,
            ignore_sql_warnings: Vec::new(),
            format: Format::Human,
            help: false,
            version: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseErrorKind {
    MissingValue,
    DuplicateOption,
    UnexpectedValue,
    UnknownOption,
    TooManyPaths,
    EmptyPath,
    InvalidBindFormat,
    InvalidTimeout,
    InvalidRuns,
    InvalidFormat,
    InvalidSqlWarningCode,
    SqlRejectsSelect,
    StdinNotQuery,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseFailure {
    pub kind: ParseErrorKind,
    pub offending: Option<String>,
}

impl ParseFailure {
    fn new(kind: ParseErrorKind, offending: Option<String>) -> Self {
        Self { kind, offending }
    }
}

pub fn parse_args(argv: &[String]) -> Result<Args, ParseFailure> {
    let rest = if argv.len() > 1 { &argv[1..] } else { &[] };
    let mut version_requested = false;
    for arg in rest {
        if arg == "--" {
            break;
        }
        if arg == "--help" || arg == "-h" {
            return Ok(Args {
                help: true,
                ..Args::default()
            });
        }
        if arg == "--version" {
            version_requested = true;
        }
    }
    if version_requested {
        return Ok(Args {
            version: true,
            ..Args::default()
        });
    }

    let mut args = Args::default();
    let mut parser = lexopt::Parser::from_iter(argv.iter().map(OsString::from));

    loop {
        match parser.next() {
            Ok(Some(arg)) => match arg {
                Arg::Short('h') => {
                    if let Some(tail) = parser.optional_value() {
                        let offending = format!("-h{}", tail.to_string_lossy());
                        return Err(ParseFailure::new(
                            ParseErrorKind::UnknownOption,
                            Some(offending),
                        ));
                    }
                    args.help = true;
                }
                Arg::Short(ch) => {
                    let offending = if let Some(tail) = parser.optional_value() {
                        format!("-{ch}{}", tail.to_string_lossy())
                    } else {
                        format!("-{ch}")
                    };
                    return Err(ParseFailure::new(
                        ParseErrorKind::UnknownOption,
                        Some(offending),
                    ));
                }
                Arg::Long(name) => {
                    let full_name = format!("--{name}");
                    match name {
                        "help" => {
                            reject_inline_value(&mut parser, &full_name)?;
                            args.help = true;
                        }
                        "version" => {
                            reject_inline_value(&mut parser, &full_name)?;
                            args.version = true;
                        }
                        "show-binds" => {
                            reject_inline_value(&mut parser, &full_name)?;
                            args.show_binds = true;
                        }
                        "show-rows" => {
                            reject_inline_value(&mut parser, &full_name)?;
                            args.show_rows = true;
                        }
                        "no-sql-warnings" => {
                            reject_inline_value(&mut parser, &full_name)?;
                            args.sql_warnings = false;
                        }
                        "db" => {
                            if args.db.is_some() {
                                return Err(ParseFailure::new(
                                    ParseErrorKind::DuplicateOption,
                                    Some(full_name),
                                ));
                            }
                            args.db = Some(take_option_value(&mut parser, &full_name)?);
                        }
                        "select" => {
                            if args.select.is_some() {
                                return Err(ParseFailure::new(
                                    ParseErrorKind::DuplicateOption,
                                    Some(full_name),
                                ));
                            }
                            if args.sql.is_some() {
                                return Err(ParseFailure::new(
                                    ParseErrorKind::SqlRejectsSelect,
                                    Some(full_name),
                                ));
                            }
                            args.select = Some(take_option_value(&mut parser, &full_name)?);
                        }
                        "sql" => {
                            if args.sql.is_some() {
                                return Err(ParseFailure::new(
                                    ParseErrorKind::DuplicateOption,
                                    Some(full_name),
                                ));
                            }
                            if args.select.is_some() {
                                return Err(ParseFailure::new(
                                    ParseErrorKind::SqlRejectsSelect,
                                    Some(full_name),
                                ));
                            }
                            args.sql = Some(take_option_value(&mut parser, &full_name)?);
                        }
                        "index-sql" => {
                            if args.index_sql.is_some() {
                                return Err(ParseFailure::new(
                                    ParseErrorKind::DuplicateOption,
                                    Some(full_name),
                                ));
                            }
                            args.index_sql = Some(take_option_value(&mut parser, &full_name)?);
                        }
                        "bind" => {
                            let raw = take_option_value(&mut parser, &full_name)?;
                            args.binds.push(parse_bind(&raw).map_err(|kind| {
                                ParseFailure::new(kind, Some(full_name.clone()))
                            })?);
                        }
                        "timeout-ms" => {
                            let raw = take_option_value(&mut parser, &full_name)?;
                            args.timeout_ms = raw.parse::<u64>().map_err(|_| {
                                ParseFailure::new(
                                    ParseErrorKind::InvalidTimeout,
                                    Some(full_name.clone()),
                                )
                            })?;
                        }
                        "runs" => {
                            let raw = take_option_value(&mut parser, &full_name)?;
                            let parsed = raw.parse::<u32>().map_err(|_| {
                                ParseFailure::new(
                                    ParseErrorKind::InvalidRuns,
                                    Some(full_name.clone()),
                                )
                            })?;
                            if parsed > MAX_RUNS {
                                return Err(ParseFailure::new(
                                    ParseErrorKind::InvalidRuns,
                                    Some(full_name),
                                ));
                            }
                            args.runs = parsed;
                            args.runs_given = true;
                        }
                        "format" => {
                            let raw = take_option_value(&mut parser, &full_name)?;
                            args.format = match raw.as_str() {
                                "human" => Format::Human,
                                "kv" => Format::Kv,
                                "json" => Format::Json,
                                _ => {
                                    return Err(ParseFailure::new(
                                        ParseErrorKind::InvalidFormat,
                                        Some(full_name),
                                    ));
                                }
                            };
                        }
                        "ignore-sql-warning" => {
                            let raw = take_option_value(&mut parser, &full_name)?;
                            if !SQL_WARNING_CODES.contains(&raw.as_str()) {
                                return Err(ParseFailure::new(
                                    ParseErrorKind::InvalidSqlWarningCode,
                                    Some(full_name),
                                ));
                            }
                            args.ignore_sql_warnings.push(raw);
                        }
                        _ => {
                            let offending = if let Some(val) = parser.optional_value() {
                                format!("{full_name}={}", val.to_string_lossy())
                            } else {
                                full_name
                            };
                            return Err(ParseFailure::new(
                                ParseErrorKind::UnknownOption,
                                Some(offending),
                            ));
                        }
                    }
                }
                Arg::Value(raw) => {
                    let value = raw.to_string_lossy().into_owned();
                    assign_positional(&mut args, value)?;
                }
            },
            Ok(None) => break,
            Err(err) => {
                return Err(map_lexopt_error(err));
            }
        }
    }

    if args.sql.is_some() && args.select.is_some() {
        return Err(ParseFailure::new(
            ParseErrorKind::SqlRejectsSelect,
            Some("--sql".to_string()),
        ));
    }
    if args.index_sql.as_deref() == Some("-") {
        return Err(ParseFailure::new(
            ParseErrorKind::StdinNotQuery,
            Some("-".to_string()),
        ));
    }

    Ok(args)
}

fn reject_inline_value(parser: &mut lexopt::Parser, full_name: &str) -> Result<(), ParseFailure> {
    if let Some(val) = parser.optional_value() {
        let offending = format!("{full_name}={}", val.to_string_lossy());
        return Err(ParseFailure::new(
            ParseErrorKind::UnexpectedValue,
            Some(offending),
        ));
    }
    Ok(())
}

fn take_option_value(parser: &mut lexopt::Parser, full_name: &str) -> Result<String, ParseFailure> {
    if let Some(inline) = parser.optional_value() {
        let text = inline.to_string_lossy().into_owned();
        if text.is_empty() {
            return Err(ParseFailure::new(
                ParseErrorKind::MissingValue,
                Some(format!("{full_name}=")),
            ));
        }
        return Ok(text);
    }
    let raw = parser.value().map_err(|_| {
        ParseFailure::new(ParseErrorKind::MissingValue, Some(full_name.to_string()))
    })?;
    let text = raw.to_string_lossy().into_owned();
    if text.is_empty() || is_option_name(&text) {
        return Err(ParseFailure::new(
            ParseErrorKind::MissingValue,
            Some(full_name.to_string()),
        ));
    }
    Ok(text)
}

fn map_lexopt_error(err: lexopt::Error) -> ParseFailure {
    match err {
        lexopt::Error::UnexpectedValue { option, value } => ParseFailure::new(
            ParseErrorKind::UnexpectedValue,
            Some(format!("{option}={}", value.to_string_lossy())),
        ),
        lexopt::Error::MissingValue { option } => {
            ParseFailure::new(ParseErrorKind::MissingValue, option)
        }
        lexopt::Error::UnexpectedOption(opt) => {
            ParseFailure::new(ParseErrorKind::UnknownOption, Some(opt))
        }
        _ => ParseFailure::new(ParseErrorKind::UnknownOption, None),
    }
}

fn assign_positional(args: &mut Args, value: String) -> Result<(), ParseFailure> {
    if value.is_empty() {
        return Err(ParseFailure::new(ParseErrorKind::EmptyPath, Some(value)));
    }
    if args.db.is_none() {
        args.db = Some(value);
        return Ok(());
    }
    if args.select.is_none() && args.sql.is_none() {
        args.select = Some(value);
        return Ok(());
    }
    if args.index_sql.is_none() {
        args.index_sql = Some(value);
        return Ok(());
    }
    Err(ParseFailure::new(ParseErrorKind::TooManyPaths, Some(value)))
}

fn is_option_name(token: &str) -> bool {
    if token == "--" {
        return true;
    }
    let name = token.split('=').next().unwrap_or(token);
    is_known_long_option(name) || name == "-h"
}

fn is_known_long_option(name: &str) -> bool {
    LONG_OPTIONS.contains(&name)
}

pub fn missing_required(args: &Args) -> Vec<&'static str> {
    let mut missing = Vec::new();
    if args.db.is_none() {
        missing.push("the database (a path, --db or --d1)");
    }
    if args.select.is_none() && args.sql.is_none() {
        missing.push("the SELECT or write file (a path, --select, --sql, or --write)");
    }
    if args.index_sql.is_none() {
        missing.push("the CREATE INDEX file (a path or --index-sql)");
    }
    missing
}

pub fn parse_bind(raw: &str) -> Result<BindArg, ParseErrorKind> {
    let Some(separator) = raw.find(':') else {
        return Err(ParseErrorKind::InvalidBindFormat);
    };
    let number_text = &raw[..separator];
    if number_text.is_empty() {
        return Err(ParseErrorKind::InvalidBindFormat);
    }
    let number = number_text
        .parse::<u64>()
        .map_err(|_| ParseErrorKind::InvalidBindFormat)?;

    let rest = &raw[separator + 1..];
    let (type_text, value_text) = match rest.find(':') {
        Some(at) => (&rest[..at], Some(&rest[at + 1..])),
        None => (rest, None),
    };

    let value = match type_text {
        "int" => {
            let text = value_text.ok_or(ParseErrorKind::InvalidBindFormat)?;
            let parsed = text
                .parse::<i64>()
                .map_err(|_| ParseErrorKind::InvalidBindFormat)?;
            BindValue::Int(parsed)
        }
        "real" => {
            let text = value_text.ok_or(ParseErrorKind::InvalidBindFormat)?;
            let parsed = text
                .parse::<f64>()
                .map_err(|_| ParseErrorKind::InvalidBindFormat)?;
            if parsed.is_nan() {
                return Err(ParseErrorKind::InvalidBindFormat);
            }
            BindValue::Real(parsed)
        }
        "text" => {
            let text = value_text.ok_or(ParseErrorKind::InvalidBindFormat)?;
            BindValue::Text(text.to_string())
        }
        "null" => {
            if value_text.is_some() {
                return Err(ParseErrorKind::InvalidBindFormat);
            }
            BindValue::Null
        }
        _ => return Err(ParseErrorKind::InvalidBindFormat),
    };

    Ok(BindArg { number, value })
}

pub fn suggest_option_name(arg: &str) -> Option<&'static str> {
    let token = arg.split('=').next().unwrap_or(arg);
    if let Some(long) = token.strip_prefix("--") {
        return suggest_long_option(long);
    }
    if token.len() > 2 && token.starts_with('-') {
        let stripped = &token[1..];
        for &candidate in LONG_OPTIONS {
            if &candidate[2..] == stripped {
                return Some(candidate);
            }
        }
    }
    None
}

fn suggest_long_option(name: &str) -> Option<&'static str> {
    if name.len() < 2 {
        return None;
    }
    let mut best: Option<&'static str> = None;
    let mut best_distance = MAX_OPTION_NAME + 1;
    let mut best_prefix = 0usize;
    for &candidate in LONG_OPTIONS {
        let other = &candidate[2..];
        let prefix = common_prefix_len(name, other);
        if name.len() >= 3 && prefix == name.len() {
            return Some(candidate);
        }
        let distance = edit_distance(name, other);
        if distance > suggestion_limit(other.len()) {
            continue;
        }
        if best.is_none()
            || distance < best_distance
            || (distance == best_distance && prefix > best_prefix)
        {
            best = Some(candidate);
            best_distance = distance;
            best_prefix = prefix;
        }
    }
    best
}

fn suggestion_limit(name_len: usize) -> usize {
    if name_len <= 2 {
        1
    } else if name_len <= 8 {
        2
    } else {
        3
    }
}

fn common_prefix_len(a: &str, b: &str) -> usize {
    a.as_bytes()
        .iter()
        .zip(b.as_bytes().iter())
        .take_while(|(left, right)| left == right)
        .count()
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() > MAX_OPTION_NAME || b.len() > MAX_OPTION_NAME {
        return MAX_OPTION_NAME + 1;
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, &a_byte) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, &b_byte) in b.iter().enumerate() {
            let substitute = previous[j] + usize::from(a_byte != b_byte);
            current[j + 1] = (previous[j + 1] + 1).min(current[j] + 1).min(substitute);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

pub fn parse_error_message(kind: ParseErrorKind) -> &'static str {
    match kind {
        ParseErrorKind::MissingValue => "an option is missing its value (see --help)",
        ParseErrorKind::DuplicateOption => "an option was given more than once (see --help)",
        ParseErrorKind::UnexpectedValue => {
            "an option that takes no value was given one (see --help)"
        }
        ParseErrorKind::UnknownOption => "unknown option (see --help)",
        ParseErrorKind::TooManyPaths => "too many paths (see --help)",
        ParseErrorKind::EmptyPath => "a path cannot be empty (see --help)",
        ParseErrorKind::InvalidBindFormat => {
            "--bind expects <N>:<TYPE>[:<VALUE>], where N is the parameter number and TYPE is int, real, text or null; e.g. --bind 1:int:1234, --bind 2:text:ok, --bind 3:null"
        }
        ParseErrorKind::InvalidTimeout => "--timeout-ms expects a non-negative integer",
        ParseErrorKind::InvalidRuns => "--runs expects an integer from 0 to 1000",
        ParseErrorKind::InvalidFormat => "--format expects human, kv or json",
        ParseErrorKind::InvalidSqlWarningCode => {
            "--ignore-sql-warning expects a SQL warning code from --help (see --help)"
        }
        ParseErrorKind::SqlRejectsSelect => {
            "--sql replaces the SELECT file; remove --select or the SELECT path (see --help)"
        }
        ParseErrorKind::StdinNotQuery => {
            "- reads the SELECT from stdin for one comparison or --suggest; it is not a path for the index, write, batch, or migration file (see --help)"
        }
    }
}

pub fn report_parse_error(stderr: &mut String, failure: &ParseFailure) {
    let Some(arg) = failure.offending.as_deref() else {
        let _ = writeln!(stderr, "error: {}", parse_error_message(failure.kind));
        return;
    };
    match failure.kind {
        ParseErrorKind::UnknownOption => {
            stderr.push_str("error: unknown option ");
            write_text(stderr, arg.as_bytes());
            if let Some(suggestion) = suggest_option_name(arg) {
                let _ = write!(stderr, "; did you mean '{suggestion}'?");
            }
            stderr.push_str(" (see --help)\n");
        }
        ParseErrorKind::MissingValue => {
            let name = arg.split('=').next().unwrap_or(arg);
            let _ = writeln!(stderr, "error: {name} needs a value (see --help)");
        }
        ParseErrorKind::DuplicateOption => {
            let name = arg.split('=').next().unwrap_or(arg);
            let _ = writeln!(
                stderr,
                "error: {name} was given more than once (see --help)"
            );
        }
        ParseErrorKind::TooManyPaths => {
            stderr.push_str("error: unexpected argument ");
            write_text(stderr, arg.as_bytes());
            stderr.push_str("; paths are the database, the SELECT file and the CREATE INDEX file, at most 3 (see --help)\n");
        }
        ParseErrorKind::EmptyPath => {
            stderr.push_str("error: a path cannot be empty (see --help)\n");
        }
        ParseErrorKind::UnexpectedValue => {
            let name = arg.split('=').next().unwrap_or(arg);
            let _ = writeln!(stderr, "error: {name} does not take a value (see --help)");
        }
        other => {
            let _ = writeln!(stderr, "error: {}", parse_error_message(other));
        }
    }
}

pub fn write_version(out: &mut String) {
    let _ = writeln!(out, "qenome {VERSION}");
}

pub fn write_usage(out: &mut String) {
    usage_text::write_usage(out);
}

pub fn looks_like_sql(value: &str) -> bool {
    if !value
        .bytes()
        .any(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    {
        return false;
    }
    let trimmed = value.trim_start_matches([' ', '\t', '\r', '\n']);
    let first = keyword_at(trimmed, 0);
    const KEYWORDS: &[&str] = &[
        "SELECT", "WITH", "CREATE", "INSERT", "UPDATE", "DELETE", "PRAGMA", "EXPLAIN",
    ];
    for &keyword in KEYWORDS {
        if !first.text.eq_ignore_ascii_case(keyword) {
            continue;
        }
        if first.end == trimmed.len() {
            return true;
        }
        return matches!(
            trimmed.as_bytes()[first.end],
            b' ' | b'\t' | b'\r' | b'\n' | b'('
        );
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_RUNS, DEFAULT_TIMEOUT_MS, Format, ParseErrorKind, looks_like_sql, missing_required,
        parse_args, report_parse_error, suggest_option_name,
    };
    use crate::engine::db::BindValue;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn positional_and_named_options_parse_cleanly() {
        let parsed = parse_args(&argv(&[
            "qenome",
            "app.db",
            "select.sql",
            "index.sql",
            "--bind",
            "1:text:a:b:c",
            "--bind=2:null",
            "--bind",
            "3:real:1.5",
            "--timeout-ms=0",
            "--runs",
            "3",
            "--format=kv",
            "--show-binds",
            "--show-rows",
            "--no-sql-warnings",
            "--ignore-sql-warning",
            "select_star",
        ]))
        .unwrap();
        assert_eq!(parsed.db.as_deref(), Some("app.db"));
        assert_eq!(parsed.select.as_deref(), Some("select.sql"));
        assert_eq!(parsed.index_sql.as_deref(), Some("index.sql"));
        assert_eq!(parsed.binds.len(), 3);
        assert_eq!(parsed.binds[0].value, BindValue::Text("a:b:c".to_string()));
        assert_eq!(parsed.binds[1].value, BindValue::Null);
        assert_eq!(parsed.binds[2].value, BindValue::Real(1.5));
        assert_eq!(parsed.timeout_ms, 0);
        assert_eq!(parsed.runs, 3);
        assert_eq!(parsed.format, Format::Kv);
        assert!(parsed.show_binds);
        assert!(parsed.show_rows);
        assert!(!parsed.sql_warnings);
        assert_eq!(parsed.ignore_sql_warnings, vec!["select_star"]);
        assert!(missing_required(&parsed).is_empty());
    }

    #[test]
    fn defaults_and_precedence_match_zig() {
        let empty = parse_args(&argv(&["qenome"])).unwrap();
        assert_eq!(empty.timeout_ms, DEFAULT_TIMEOUT_MS);
        assert_eq!(empty.runs, DEFAULT_RUNS);
        assert_eq!(empty.format, Format::Human);
        assert_eq!(missing_required(&empty).len(), 3);

        let help = parse_args(&argv(&["qenome", "--version", "--help", "--nope"])).unwrap();
        assert!(help.help);
        assert!(!help.version);

        let version = parse_args(&argv(&["qenome", "--version", "--nope"])).unwrap();
        assert!(version.version);
        assert!(!version.help);

        let after_dd =
            parse_args(&argv(&["qenome", "--", "--help", "--version", "index.sql"])).unwrap();
        assert!(!after_dd.help);
        assert!(!after_dd.version);
        assert_eq!(after_dd.db.as_deref(), Some("--help"));
        assert_eq!(after_dd.select.as_deref(), Some("--version"));
        assert_eq!(after_dd.index_sql.as_deref(), Some("index.sql"));

        let stdin_index = parse_args(&argv(&["qenome", "app.db", "select.sql", "-"])).unwrap_err();
        assert_eq!(stdin_index.kind, ParseErrorKind::StdinNotQuery);
    }

    #[test]
    fn errors_and_suggestions_match_zig() {
        let err = parse_args(&argv(&["qenome", "--run", "3"])).unwrap_err();
        let mut stderr = String::new();
        report_parse_error(&mut stderr, &err);
        assert_eq!(
            stderr,
            "error: unknown option '--run'; did you mean '--runs'? (see --help)\n"
        );

        let err2 = parse_args(&argv(&["qenome", "-db", "x"])).unwrap_err();
        let mut stderr2 = String::new();
        report_parse_error(&mut stderr2, &err2);
        assert_eq!(
            stderr2,
            "error: unknown option '-db'; did you mean '--db'? (see --help)\n"
        );

        let err3 = parse_args(&argv(&["qenome", "--db", "--select", "s.sql"])).unwrap_err();
        assert_eq!(err3.kind, ParseErrorKind::MissingValue);
        let mut stderr3 = String::new();
        report_parse_error(&mut stderr3, &err3);
        assert_eq!(stderr3, "error: --db needs a value (see --help)\n");

        let err4 = parse_args(&argv(&["qenome", "--show-rows=1"])).unwrap_err();
        assert_eq!(err4.kind, ParseErrorKind::UnexpectedValue);
        let mut stderr4 = String::new();
        report_parse_error(&mut stderr4, &err4);
        assert_eq!(
            stderr4,
            "error: --show-rows does not take a value (see --help)\n"
        );

        assert_eq!(suggest_option_name("--indexsql=x"), Some("--index-sql"));
        assert_eq!(suggest_option_name("--nope"), None);
        assert!(looks_like_sql("SELECT 1"));
        assert!(!looks_like_sql("missing.sql"));
    }
}
