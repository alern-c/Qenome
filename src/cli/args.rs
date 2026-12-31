use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use lexopt::Arg;

use crate::cli::usage_text;
use crate::compare::verdict::WriteLimit;
use crate::contract::CommandName;
use crate::engine::db::{BindArg, BindValue};
use crate::sql::lexer::keyword_at;

pub const MAX_SQL_BYTES: usize = 1024 * 1024;
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_RUNS: u32 = 10;
pub const MAX_RUNS: u32 = 1000;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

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

pub fn looks_like_sql(text: &str) -> bool {
    let trimmed = text.trim_start();
    let kw = keyword_at(trimmed, 0);
    kw.text.eq_ignore_ascii_case("select")
        || kw.text.eq_ignore_ascii_case("with")
        || kw.text.eq_ignore_ascii_case("values")
        || kw.text.eq_ignore_ascii_case("create")
        || kw.text.eq_ignore_ascii_case("insert")
        || kw.text.eq_ignore_ascii_case("update")
        || kw.text.eq_ignore_ascii_case("delete")
        || kw.text.eq_ignore_ascii_case("replace")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    #[default]
    Human,
    Json,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DbTarget {
    pub db: Option<String>,
    pub d1: Option<String>,
    pub config: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompareArgs {
    pub target: DbTarget,
    pub select: Option<String>,
    pub sql: Option<String>,
    pub write: Option<String>,
    pub index_sql: Option<String>,
    pub manifest: Option<String>,
    pub binds: Vec<BindArg>,
    pub runs: u32,
    pub runs_given: bool,
    pub max_write_increase: Option<WriteLimit>,
    pub allow_small_tables: Vec<String>,
    pub seed_data: Option<String>,
    pub timeout_ms: u64,
    pub format: Format,
    pub show_binds: bool,
    pub show_rows: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SuggestArgs {
    pub target: DbTarget,
    pub select: Option<String>,
    pub sql: Option<String>,
    pub manifest: Option<String>,
    pub binds: Vec<BindArg>,
    pub allow_small_tables: Vec<String>,
    pub seed_data: Option<String>,
    pub timeout_ms: u64,
    pub format: Format,
    pub show_binds: bool,
    pub show_rows: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankArgs {
    pub target: DbTarget,
    pub manifest: String,
    pub seed_data: Option<String>,
    pub timeout_ms: u64,
    pub format: Format,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditArgs {
    pub target: DbTarget,
    pub manifest: String,
    pub timeout_ms: u64,
    pub format: Format,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MigrationArgs {
    pub target: DbTarget,
    pub manifest: String,
    pub migration_sql: String,
    pub max_write_increase: Option<WriteLimit>,
    pub allow_small_tables: Vec<String>,
    pub seed_data: Option<String>,
    pub timeout_ms: u64,
    pub format: Format,
    pub show_binds: bool,
    pub show_rows: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordArgs {
    pub log_path: String,
    pub out_dir: String,
    pub format: Format,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    NoArgsHelp,
    Help,
    Version,
    Compare(CompareArgs),
    Suggest(SuggestArgs),
    Rank(RankArgs),
    Audit(AuditArgs),
    Migration(MigrationArgs),
    Record(RecordArgs),
    Skill(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub command: Option<CommandName>,
    pub message: String,
    pub hint: Option<String>,
}

impl ParseError {
    fn new(command: Option<CommandName>, message: impl Into<String>, hint: Option<String>) -> Self {
        Self {
            command,
            message: message.into(),
            hint,
        }
    }
}

pub fn write_usage(stdout: &mut String) {
    stdout.push_str(usage_text::HELP_TEXT);
}

pub fn write_version(stdout: &mut String) {
    stdout.push_str("qenome ");
    stdout.push_str(VERSION);
    stdout.push('\n');
}

pub fn detect_command(argv: &[String]) -> Option<CommandName> {
    argv.get(1).and_then(|s| CommandName::parse(s))
}

pub fn parse_command(argv: &[String]) -> Result<Command, ParseError> {
    if argv.len() <= 1 {
        return Ok(Command::NoArgsHelp);
    }
    let first = argv[1].as_str();
    if matches!(first, "--help" | "-h" | "help") {
        return Ok(Command::Help);
    }
    if first == "--version" {
        return Ok(Command::Version);
    }

    let Some(cmd) = CommandName::parse(first) else {
        return Err(legacy_or_unknown_error(&argv[1..]));
    };

    if cmd == CommandName::Skill {
        return Ok(Command::Skill(argv[2..].to_vec()));
    }

    let rest = &argv[2..];
    if rest
        .iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "--help" || a == "-h")
    {
        return Ok(Command::Help);
    }

    match cmd {
        CommandName::Compare => parse_compare(rest),
        CommandName::Suggest => parse_suggest(rest),
        CommandName::Rank => parse_rank(rest),
        CommandName::Audit => parse_audit(rest),
        CommandName::Migration => parse_migration(rest),
        CommandName::Record => parse_record(rest),
        CommandName::Skill => unreachable!(),
    }
}

fn legacy_or_unknown_error(args: &[String]) -> ParseError {
    let has = |flag: &str| {
        args.iter()
            .any(|a| a == flag || a.starts_with(&format!("{flag}=")))
    };
    if has("--scale") {
        return ParseError::new(
            None,
            "legacy command syntax: --scale has been removed",
            Some("Seed representative data with `qenome compare <DB> <SELECT> <INDEX> --seed-data seed.json` instead.".to_string()),
        );
    }
    if has("--record") {
        return ParseError::new(
            None,
            "legacy command syntax: --record has been removed",
            Some("Use `qenome record <RECORD_LOG> --out <DIR>` instead.".to_string()),
        );
    }
    if has("--rank") {
        return ParseError::new(
            None,
            "legacy command syntax: --batch --rank has been removed",
            Some("Use `qenome rank <DB> <MANIFEST>` instead.".to_string()),
        );
    }
    if has("--audit-indexes") {
        return ParseError::new(
            None,
            "legacy command syntax: --batch --audit-indexes has been removed",
            Some("Use `qenome audit <DB> <MANIFEST>` instead.".to_string()),
        );
    }
    if has("--migration") {
        return ParseError::new(
            None,
            "legacy command syntax: --batch --migration has been removed",
            Some("Use `qenome migration <DB> <MANIFEST> <MIGRATION_SQL>` instead.".to_string()),
        );
    }
    if has("--suggest") {
        return ParseError::new(
            None,
            "legacy command syntax: --suggest has been removed",
            Some("Use `qenome suggest <DB> <SELECT>` (or `qenome suggest <DB> --manifest <MANIFEST>`) instead.".to_string()),
        );
    }
    if has("--batch") {
        return ParseError::new(
            None,
            "legacy command syntax: --batch has been removed",
            Some("Use `qenome compare <DB> --manifest <MANIFEST>` instead.".to_string()),
        );
    }
    if has("--no-sql-warnings") || has("--ignore-sql-warning") {
        return ParseError::new(
            None,
            "legacy command syntax: SQL static warnings have been removed",
            Some(
                "Use `qenome compare <DB> <SELECT> <INDEX>` without SQL warning flags.".to_string(),
            ),
        );
    }
    let first = &args[0];
    ParseError::new(
        None,
        format!("legacy command syntax or unknown command '{first}'"),
        Some("Use a subcommand: `qenome compare <DB> <SELECT> <INDEX>` (or suggest, rank, audit, migration, record, skill). Run `qenome` for examples.".to_string()),
    )
}

fn new_parser(rest: &[String]) -> lexopt::Parser {
    let os_args: Vec<OsString> = rest.iter().map(OsString::from).collect();
    lexopt::Parser::from_args(os_args)
}

fn parse_string_value(
    parser: &mut lexopt::Parser,
    cmd: CommandName,
    flag: &str,
) -> Result<String, ParseError> {
    let value = parser.value().map_err(|_| {
        ParseError::new(
            Some(cmd),
            format!("{flag} needs a value (see --help)"),
            None,
        )
    })?;
    let text = value
        .into_string()
        .map_err(|_| ParseError::new(Some(cmd), format!("{flag} must be valid UTF-8"), None))?;
    if text.is_empty() {
        return Err(ParseError::new(
            Some(cmd),
            format!("{flag} needs a non-empty value (see --help)"),
            None,
        ));
    }
    Ok(text)
}

fn set_once(
    slot: &mut Option<String>,
    value: String,
    cmd: CommandName,
    flag: &str,
) -> Result<(), ParseError> {
    if slot.is_some() {
        return Err(ParseError::new(
            Some(cmd),
            format!("{flag} was given more than once (see --help)"),
            None,
        ));
    }
    *slot = Some(value);
    Ok(())
}

fn parse_format_value(raw: &str, cmd: CommandName) -> Result<Format, ParseError> {
    match raw {
        "human" => Ok(Format::Human),
        "json" => Ok(Format::Json),
        "kv" => Err(ParseError::new(
            Some(cmd),
            "--format expects human or json; kv format has been removed",
            Some("Use --format json for machine-readable output or --format human.".to_string()),
        )),
        _ => Err(ParseError::new(
            Some(cmd),
            "--format expects human or json",
            Some("Use --format human or --format json.".to_string()),
        )),
    }
}

fn parse_timeout_value(raw: &str, cmd: CommandName) -> Result<u64, ParseError> {
    raw.parse::<u64>().map_err(|_| {
        ParseError::new(
            Some(cmd),
            "--timeout-ms expects a non-negative integer",
            None,
        )
    })
}

fn parse_runs_value(raw: &str, cmd: CommandName) -> Result<u32, ParseError> {
    let parsed = raw.parse::<u32>().map_err(|_| {
        ParseError::new(Some(cmd), "--runs expects an integer from 0 to 1000", None)
    })?;
    if parsed > MAX_RUNS {
        return Err(ParseError::new(
            Some(cmd),
            "--runs expects an integer from 0 to 1000",
            None,
        ));
    }
    Ok(parsed)
}

fn reject_removed_option(option: &str, cmd: CommandName) -> Option<ParseError> {
    match option {
        "scale" => Some(ParseError::new(
            Some(cmd),
            "--scale has been removed",
            Some("Use --seed-data <PATH> instead.".to_string()),
        )),
        "no-sql-warnings" | "ignore-sql-warning" => Some(ParseError::new(
            Some(cmd),
            format!("--{option} has been removed"),
            Some("SQL static warnings are no longer emitted.".to_string()),
        )),
        "n-plus-one-threshold" => Some(ParseError::new(
            Some(cmd),
            "--n-plus-one-threshold has been removed",
            Some("N+1 detection is no longer part of qenome record.".to_string()),
        )),
        _ => None,
    }
}

fn validate_db_target(target: &DbTarget, cmd: CommandName) -> Result<(), ParseError> {
    if target.db.is_some() && target.d1.is_some() {
        return Err(ParseError::new(
            Some(cmd),
            "use either --db or --d1, not both",
            None,
        ));
    }
    if target.config.is_some() && target.d1.is_none() {
        return Err(ParseError::new(
            Some(cmd),
            "--config is only used with --d1",
            None,
        ));
    }
    if target.db.is_none() && target.d1.is_none() {
        return Err(ParseError::new(
            Some(cmd),
            "missing: database (--db, --d1, or path)",
            Some(format!("Example: `qenome {} --d1 DB ...`", cmd.as_str())),
        ));
    }
    Ok(())
}

fn next_arg(parser: &mut lexopt::Parser, cmd: CommandName) -> Result<Option<Arg<'_>>, ParseError> {
    parser.next().map_err(|err| {
        let msg = err.to_string();
        ParseError::new(Some(cmd), msg, None)
    })
}

fn parse_compare(rest: &[String]) -> Result<Command, ParseError> {
    let cmd = CommandName::Compare;
    let mut parser = new_parser(rest);
    let mut target = DbTarget::default();
    let mut select: Option<String> = None;
    let mut sql: Option<String> = None;
    let mut write: Option<String> = None;
    let mut index_sql: Option<String> = None;
    let mut manifest: Option<String> = None;
    let mut binds = Vec::new();
    let mut runs = DEFAULT_RUNS;
    let mut runs_given = false;
    let mut max_write_increase = None;
    let mut allow_small_tables = Vec::new();
    let mut seed_data = None;
    let mut timeout_ms = DEFAULT_TIMEOUT_MS;
    let mut format = Format::Human;
    let mut show_binds = false;
    let mut show_rows = false;
    let mut positionals: Vec<String> = Vec::new();

    while let Some(arg) = next_arg(&mut parser, cmd)? {
        match arg {
            Arg::Long("db") => {
                let v = parse_string_value(&mut parser, cmd, "--db")?;
                set_once(&mut target.db, v, cmd, "--db")?;
            }
            Arg::Long("d1") => {
                let v = parse_string_value(&mut parser, cmd, "--d1")?;
                set_once(&mut target.d1, v, cmd, "--d1")?;
            }
            Arg::Long("config") => {
                let v = parse_string_value(&mut parser, cmd, "--config")?;
                set_once(&mut target.config, v, cmd, "--config")?;
            }
            Arg::Long("select") => {
                let v = parse_string_value(&mut parser, cmd, "--select")?;
                set_once(&mut select, v, cmd, "--select")?;
            }
            Arg::Long("sql") => {
                let v = parse_string_value(&mut parser, cmd, "--sql")?;
                set_once(&mut sql, v, cmd, "--sql")?;
            }
            Arg::Long("write") => {
                let v = parse_string_value(&mut parser, cmd, "--write")?;
                set_once(&mut write, v, cmd, "--write")?;
            }
            Arg::Long("index-sql") => {
                let v = parse_string_value(&mut parser, cmd, "--index-sql")?;
                set_once(&mut index_sql, v, cmd, "--index-sql")?;
            }
            Arg::Long("manifest") => {
                let v = parse_string_value(&mut parser, cmd, "--manifest")?;
                set_once(&mut manifest, v, cmd, "--manifest")?;
            }
            Arg::Long("bind") => {
                let v = parse_string_value(&mut parser, cmd, "--bind")?;
                let parsed = parse_bind(&v).map_err(|msg| ParseError::new(Some(cmd), msg, None))?;
                binds.push(parsed);
            }
            Arg::Long("runs") => {
                let v = parse_string_value(&mut parser, cmd, "--runs")?;
                runs = parse_runs_value(&v, cmd)?;
                runs_given = true;
            }
            Arg::Long("max-write-increase") => {
                let v = parse_string_value(&mut parser, cmd, "--max-write-increase")?;
                let limit =
                    WriteLimit::parse(&v).map_err(|msg| ParseError::new(Some(cmd), msg, None))?;
                max_write_increase = Some(limit);
            }
            Arg::Long("allow-small-table") => {
                let v = parse_string_value(&mut parser, cmd, "--allow-small-table")?;
                allow_small_tables.push(v);
            }
            Arg::Long("seed-data") => {
                let v = parse_string_value(&mut parser, cmd, "--seed-data")?;
                set_once(&mut seed_data, v, cmd, "--seed-data")?;
            }
            Arg::Long("timeout-ms") => {
                let v = parse_string_value(&mut parser, cmd, "--timeout-ms")?;
                timeout_ms = parse_timeout_value(&v, cmd)?;
            }
            Arg::Long("format") => {
                let v = parse_string_value(&mut parser, cmd, "--format")?;
                format = parse_format_value(&v, cmd)?;
            }
            Arg::Long("show-binds") => show_binds = true,
            Arg::Long("show-rows") => show_rows = true,
            Arg::Long(other) => {
                if let Some(err) = reject_removed_option(other, cmd) {
                    return Err(err);
                }
                return Err(ParseError::new(
                    Some(cmd),
                    format!("unknown option '--{other}' for qenome compare"),
                    Some("Example: `qenome compare --d1 DB select.sql index.sql`".to_string()),
                ));
            }
            Arg::Short(ch) => {
                return Err(ParseError::new(
                    Some(cmd),
                    format!("unknown option '-{ch}' for qenome compare"),
                    None,
                ));
            }
            Arg::Value(val) => {
                let text = val.into_string().map_err(|_| {
                    ParseError::new(Some(cmd), "argument must be valid UTF-8", None)
                })?;
                if text.is_empty() {
                    return Err(ParseError::new(Some(cmd), "a path cannot be empty", None));
                }
                positionals.push(text);
            }
        }
    }

    let mut pos = positionals.into_iter();
    if target.db.is_none()
        && target.d1.is_none()
        && let Some(first) = pos.next()
    {
        target.db = Some(first);
    }

    if manifest.is_some() {
        if pos.next().is_some() {
            return Err(ParseError::new(
                Some(cmd),
                "unexpected positional argument with --manifest",
                Some("Example: `qenome compare --d1 DB --manifest manifest.json`".to_string()),
            ));
        }
        if runs_given
            || !binds.is_empty()
            || write.is_some()
            || select.is_some()
            || sql.is_some()
            || index_sql.is_some()
        {
            return Err(ParseError::new(
                Some(cmd),
                "compare --manifest does not accept --runs, --bind, --write, --select, --sql, or --index-sql",
                Some(
                    "Put queries, candidates, writes, and binds in the manifest JSON.".to_string(),
                ),
            ));
        }
        validate_db_target(&target, cmd)?;
        return Ok(Command::Compare(CompareArgs {
            target,
            select,
            sql,
            write,
            index_sql,
            manifest,
            binds,
            runs: 0,
            runs_given: false,
            max_write_increase,
            allow_small_tables,
            seed_data,
            timeout_ms,
            format,
            show_binds,
            show_rows,
        }));
    }

    if write.is_some() {
        if select.is_some() || sql.is_some() {
            return Err(ParseError::new(
                Some(cmd),
                "use either --write or --select/--sql, not both",
                None,
            ));
        }
        if index_sql.is_none()
            && let Some(idx) = pos.next()
        {
            index_sql = Some(idx);
        }
        if pos.next().is_some() {
            return Err(ParseError::new(
                Some(cmd),
                "too many positional arguments for qenome compare --write",
                Some("Example: `qenome compare --d1 DB --write update.sql index.sql`".to_string()),
            ));
        }
        validate_db_target(&target, cmd)?;
        if index_sql.is_none() {
            return Err(ParseError::new(
                Some(cmd),
                "missing: index SQL file",
                Some("Example: `qenome compare --d1 DB --write update.sql index.sql`".to_string()),
            ));
        }
        return Ok(Command::Compare(CompareArgs {
            target,
            select,
            sql,
            write,
            index_sql,
            manifest,
            binds,
            runs: if runs_given { runs } else { 1 },
            runs_given,
            max_write_increase,
            allow_small_tables,
            seed_data,
            timeout_ms,
            format,
            show_binds,
            show_rows,
        }));
    }

    if sql.is_some() && select.is_some() {
        return Err(ParseError::new(
            Some(cmd),
            "--sql replaces the SELECT file; do not pass both",
            None,
        ));
    }
    if sql.is_none()
        && select.is_none()
        && let Some(sel) = pos.next()
    {
        select = Some(sel);
    }
    if index_sql.is_none()
        && let Some(idx) = pos.next()
    {
        index_sql = Some(idx);
    }
    if pos.next().is_some() {
        return Err(ParseError::new(
            Some(cmd),
            "too many positional arguments for qenome compare",
            Some("Example: `qenome compare --d1 DB select.sql index.sql`".to_string()),
        ));
    }

    validate_db_target(&target, cmd)?;
    if select.is_none() && sql.is_none() {
        return Err(ParseError::new(
            Some(cmd),
            "missing: SELECT file (or --sql / --write / --manifest)",
            Some("Example: `qenome compare --d1 DB select.sql index.sql`".to_string()),
        ));
    }
    if index_sql.is_none() {
        return Err(ParseError::new(
            Some(cmd),
            "missing: candidate CREATE INDEX file",
            Some("Example: `qenome compare --d1 DB select.sql index.sql`".to_string()),
        ));
    }

    Ok(Command::Compare(CompareArgs {
        target,
        select,
        sql,
        write,
        index_sql,
        manifest,
        binds,
        runs,
        runs_given,
        max_write_increase,
        allow_small_tables,
        seed_data,
        timeout_ms,
        format,
        show_binds,
        show_rows,
    }))
}

fn parse_suggest(rest: &[String]) -> Result<Command, ParseError> {
    let cmd = CommandName::Suggest;
    let mut parser = new_parser(rest);
    let mut target = DbTarget::default();
    let mut select = None;
    let mut sql = None;
    let mut manifest = None;
    let mut binds = Vec::new();
    let mut allow_small_tables = Vec::new();
    let mut seed_data = None;
    let mut timeout_ms = DEFAULT_TIMEOUT_MS;
    let mut format = Format::Human;
    let mut show_binds = false;
    let mut show_rows = false;
    let mut positionals = Vec::new();

    while let Some(arg) = next_arg(&mut parser, cmd)? {
        match arg {
            Arg::Long("db") => {
                let v = parse_string_value(&mut parser, cmd, "--db")?;
                set_once(&mut target.db, v, cmd, "--db")?;
            }
            Arg::Long("d1") => {
                let v = parse_string_value(&mut parser, cmd, "--d1")?;
                set_once(&mut target.d1, v, cmd, "--d1")?;
            }
            Arg::Long("config") => {
                let v = parse_string_value(&mut parser, cmd, "--config")?;
                set_once(&mut target.config, v, cmd, "--config")?;
            }
            Arg::Long("select") => {
                let v = parse_string_value(&mut parser, cmd, "--select")?;
                set_once(&mut select, v, cmd, "--select")?;
            }
            Arg::Long("sql") => {
                let v = parse_string_value(&mut parser, cmd, "--sql")?;
                set_once(&mut sql, v, cmd, "--sql")?;
            }
            Arg::Long("manifest") => {
                let v = parse_string_value(&mut parser, cmd, "--manifest")?;
                set_once(&mut manifest, v, cmd, "--manifest")?;
            }
            Arg::Long("bind") => {
                let v = parse_string_value(&mut parser, cmd, "--bind")?;
                let parsed = parse_bind(&v).map_err(|msg| ParseError::new(Some(cmd), msg, None))?;
                binds.push(parsed);
            }
            Arg::Long("allow-small-table") => {
                let v = parse_string_value(&mut parser, cmd, "--allow-small-table")?;
                allow_small_tables.push(v);
            }
            Arg::Long("seed-data") => {
                let v = parse_string_value(&mut parser, cmd, "--seed-data")?;
                set_once(&mut seed_data, v, cmd, "--seed-data")?;
            }
            Arg::Long("timeout-ms") => {
                let v = parse_string_value(&mut parser, cmd, "--timeout-ms")?;
                timeout_ms = parse_timeout_value(&v, cmd)?;
            }
            Arg::Long("format") => {
                let v = parse_string_value(&mut parser, cmd, "--format")?;
                format = parse_format_value(&v, cmd)?;
            }
            Arg::Long("show-binds") => show_binds = true,
            Arg::Long("show-rows") => show_rows = true,
            Arg::Long(other) => {
                if let Some(err) = reject_removed_option(other, cmd) {
                    return Err(err);
                }
                return Err(ParseError::new(
                    Some(cmd),
                    format!("qenome suggest does not accept '--{other}'"),
                    Some("Example: `qenome suggest --d1 DB select.sql`".to_string()),
                ));
            }
            Arg::Short(ch) => {
                return Err(ParseError::new(
                    Some(cmd),
                    format!("unknown option '-{ch}' for qenome suggest"),
                    None,
                ));
            }
            Arg::Value(val) => {
                let text = val.into_string().map_err(|_| {
                    ParseError::new(Some(cmd), "argument must be valid UTF-8", None)
                })?;
                if text.is_empty() {
                    return Err(ParseError::new(Some(cmd), "a path cannot be empty", None));
                }
                positionals.push(text);
            }
        }
    }

    let mut pos = positionals.into_iter();
    if target.db.is_none()
        && target.d1.is_none()
        && let Some(first) = pos.next()
    {
        target.db = Some(first);
    }
    if manifest.is_some() {
        if pos.next().is_some() || select.is_some() || sql.is_some() || !binds.is_empty() {
            return Err(ParseError::new(
                Some(cmd),
                "suggest --manifest does not accept --select, --sql, --bind, or extra positional arguments",
                Some("Example: `qenome suggest --d1 DB --manifest manifest.json`".to_string()),
            ));
        }
        validate_db_target(&target, cmd)?;
        return Ok(Command::Suggest(SuggestArgs {
            target,
            select,
            sql,
            manifest,
            binds,
            allow_small_tables,
            seed_data,
            timeout_ms,
            format,
            show_binds,
            show_rows,
        }));
    }

    if sql.is_some() && select.is_some() {
        return Err(ParseError::new(
            Some(cmd),
            "--sql replaces the SELECT file; do not pass both",
            None,
        ));
    }
    if sql.is_none()
        && select.is_none()
        && let Some(sel) = pos.next()
    {
        select = Some(sel);
    }
    if pos.next().is_some() {
        return Err(ParseError::new(
            Some(cmd),
            "too many positional arguments for qenome suggest",
            Some("Example: `qenome suggest --d1 DB select.sql`".to_string()),
        ));
    }
    validate_db_target(&target, cmd)?;
    if select.is_none() && sql.is_none() {
        return Err(ParseError::new(
            Some(cmd),
            "missing: SELECT file (or --sql / --manifest)",
            Some("Example: `qenome suggest --d1 DB select.sql`".to_string()),
        ));
    }

    Ok(Command::Suggest(SuggestArgs {
        target,
        select,
        sql,
        manifest,
        binds,
        allow_small_tables,
        seed_data,
        timeout_ms,
        format,
        show_binds,
        show_rows,
    }))
}

fn parse_rank(rest: &[String]) -> Result<Command, ParseError> {
    let cmd = CommandName::Rank;
    let mut parser = new_parser(rest);
    let mut target = DbTarget::default();
    let mut manifest = None;
    let mut seed_data = None;
    let mut timeout_ms = DEFAULT_TIMEOUT_MS;
    let mut format = Format::Human;
    let mut positionals = Vec::new();

    while let Some(arg) = next_arg(&mut parser, cmd)? {
        match arg {
            Arg::Long("db") => {
                let v = parse_string_value(&mut parser, cmd, "--db")?;
                set_once(&mut target.db, v, cmd, "--db")?;
            }
            Arg::Long("d1") => {
                let v = parse_string_value(&mut parser, cmd, "--d1")?;
                set_once(&mut target.d1, v, cmd, "--d1")?;
            }
            Arg::Long("config") => {
                let v = parse_string_value(&mut parser, cmd, "--config")?;
                set_once(&mut target.config, v, cmd, "--config")?;
            }
            Arg::Long("manifest") => {
                let v = parse_string_value(&mut parser, cmd, "--manifest")?;
                set_once(&mut manifest, v, cmd, "--manifest")?;
            }
            Arg::Long("seed-data") => {
                let v = parse_string_value(&mut parser, cmd, "--seed-data")?;
                set_once(&mut seed_data, v, cmd, "--seed-data")?;
            }
            Arg::Long("timeout-ms") => {
                let v = parse_string_value(&mut parser, cmd, "--timeout-ms")?;
                timeout_ms = parse_timeout_value(&v, cmd)?;
            }
            Arg::Long("format") => {
                let v = parse_string_value(&mut parser, cmd, "--format")?;
                format = parse_format_value(&v, cmd)?;
            }
            Arg::Long(other) => {
                if let Some(err) = reject_removed_option(other, cmd) {
                    return Err(err);
                }
                return Err(ParseError::new(
                    Some(cmd),
                    format!("qenome rank does not accept '--{other}'"),
                    Some("Example: `qenome rank --d1 DB manifest.json`".to_string()),
                ));
            }
            Arg::Short(ch) => {
                return Err(ParseError::new(
                    Some(cmd),
                    format!("unknown option '-{ch}' for qenome rank"),
                    None,
                ));
            }
            Arg::Value(val) => {
                let text = val.into_string().map_err(|_| {
                    ParseError::new(Some(cmd), "argument must be valid UTF-8", None)
                })?;
                if text.is_empty() {
                    return Err(ParseError::new(Some(cmd), "a path cannot be empty", None));
                }
                positionals.push(text);
            }
        }
    }

    let mut pos = positionals.into_iter();
    if target.db.is_none()
        && target.d1.is_none()
        && let Some(first) = pos.next()
    {
        target.db = Some(first);
    }
    if manifest.is_none()
        && let Some(m) = pos.next()
    {
        manifest = Some(m);
    }
    if pos.next().is_some() {
        return Err(ParseError::new(
            Some(cmd),
            "too many positional arguments for qenome rank",
            Some("Example: `qenome rank --d1 DB manifest.json`".to_string()),
        ));
    }
    validate_db_target(&target, cmd)?;
    let Some(manifest) = manifest else {
        return Err(ParseError::new(
            Some(cmd),
            "missing: manifest.json",
            Some("Example: `qenome rank --d1 DB manifest.json`".to_string()),
        ));
    };
    Ok(Command::Rank(RankArgs {
        target,
        manifest,
        seed_data,
        timeout_ms,
        format,
    }))
}

fn parse_audit(rest: &[String]) -> Result<Command, ParseError> {
    let cmd = CommandName::Audit;
    let mut parser = new_parser(rest);
    let mut target = DbTarget::default();
    let mut manifest = None;
    let mut timeout_ms = DEFAULT_TIMEOUT_MS;
    let mut format = Format::Human;
    let mut positionals = Vec::new();

    while let Some(arg) = next_arg(&mut parser, cmd)? {
        match arg {
            Arg::Long("db") => {
                let v = parse_string_value(&mut parser, cmd, "--db")?;
                set_once(&mut target.db, v, cmd, "--db")?;
            }
            Arg::Long("d1") => {
                let v = parse_string_value(&mut parser, cmd, "--d1")?;
                set_once(&mut target.d1, v, cmd, "--d1")?;
            }
            Arg::Long("config") => {
                let v = parse_string_value(&mut parser, cmd, "--config")?;
                set_once(&mut target.config, v, cmd, "--config")?;
            }
            Arg::Long("manifest") => {
                let v = parse_string_value(&mut parser, cmd, "--manifest")?;
                set_once(&mut manifest, v, cmd, "--manifest")?;
            }
            Arg::Long("timeout-ms") => {
                let v = parse_string_value(&mut parser, cmd, "--timeout-ms")?;
                timeout_ms = parse_timeout_value(&v, cmd)?;
            }
            Arg::Long("format") => {
                let v = parse_string_value(&mut parser, cmd, "--format")?;
                format = parse_format_value(&v, cmd)?;
            }
            Arg::Long(other) => {
                if let Some(err) = reject_removed_option(other, cmd) {
                    return Err(err);
                }
                return Err(ParseError::new(
                    Some(cmd),
                    format!("qenome audit does not accept '--{other}'"),
                    Some("Example: `qenome audit --d1 DB manifest.json`".to_string()),
                ));
            }
            Arg::Short(ch) => {
                return Err(ParseError::new(
                    Some(cmd),
                    format!("unknown option '-{ch}' for qenome audit"),
                    None,
                ));
            }
            Arg::Value(val) => {
                let text = val.into_string().map_err(|_| {
                    ParseError::new(Some(cmd), "argument must be valid UTF-8", None)
                })?;
                if text.is_empty() {
                    return Err(ParseError::new(Some(cmd), "a path cannot be empty", None));
                }
                positionals.push(text);
            }
        }
    }

    let mut pos = positionals.into_iter();
    if target.db.is_none()
        && target.d1.is_none()
        && let Some(first) = pos.next()
    {
        target.db = Some(first);
    }
    if manifest.is_none()
        && let Some(m) = pos.next()
    {
        manifest = Some(m);
    }
    if pos.next().is_some() {
        return Err(ParseError::new(
            Some(cmd),
            "too many positional arguments for qenome audit",
            Some("Example: `qenome audit --d1 DB manifest.json`".to_string()),
        ));
    }
    validate_db_target(&target, cmd)?;
    let Some(manifest) = manifest else {
        return Err(ParseError::new(
            Some(cmd),
            "missing: manifest.json",
            Some("Example: `qenome audit --d1 DB manifest.json`".to_string()),
        ));
    };
    Ok(Command::Audit(AuditArgs {
        target,
        manifest,
        timeout_ms,
        format,
    }))
}

fn parse_migration(rest: &[String]) -> Result<Command, ParseError> {
    let cmd = CommandName::Migration;
    let mut parser = new_parser(rest);
    let mut target = DbTarget::default();
    let mut manifest = None;
    let mut migration_sql = None;
    let mut max_write_increase = None;
    let mut allow_small_tables = Vec::new();
    let mut seed_data = None;
    let mut timeout_ms = DEFAULT_TIMEOUT_MS;
    let mut format = Format::Human;
    let mut show_binds = false;
    let mut show_rows = false;
    let mut positionals = Vec::new();

    while let Some(arg) = next_arg(&mut parser, cmd)? {
        match arg {
            Arg::Long("db") => {
                let v = parse_string_value(&mut parser, cmd, "--db")?;
                set_once(&mut target.db, v, cmd, "--db")?;
            }
            Arg::Long("d1") => {
                let v = parse_string_value(&mut parser, cmd, "--d1")?;
                set_once(&mut target.d1, v, cmd, "--d1")?;
            }
            Arg::Long("config") => {
                let v = parse_string_value(&mut parser, cmd, "--config")?;
                set_once(&mut target.config, v, cmd, "--config")?;
            }
            Arg::Long("manifest") => {
                let v = parse_string_value(&mut parser, cmd, "--manifest")?;
                set_once(&mut manifest, v, cmd, "--manifest")?;
            }
            Arg::Long("max-write-increase") => {
                let v = parse_string_value(&mut parser, cmd, "--max-write-increase")?;
                let limit =
                    WriteLimit::parse(&v).map_err(|msg| ParseError::new(Some(cmd), msg, None))?;
                max_write_increase = Some(limit);
            }
            Arg::Long("allow-small-table") => {
                let v = parse_string_value(&mut parser, cmd, "--allow-small-table")?;
                allow_small_tables.push(v);
            }
            Arg::Long("seed-data") => {
                let v = parse_string_value(&mut parser, cmd, "--seed-data")?;
                set_once(&mut seed_data, v, cmd, "--seed-data")?;
            }
            Arg::Long("timeout-ms") => {
                let v = parse_string_value(&mut parser, cmd, "--timeout-ms")?;
                timeout_ms = parse_timeout_value(&v, cmd)?;
            }
            Arg::Long("format") => {
                let v = parse_string_value(&mut parser, cmd, "--format")?;
                format = parse_format_value(&v, cmd)?;
            }
            Arg::Long("show-binds") => show_binds = true,
            Arg::Long("show-rows") => show_rows = true,
            Arg::Long(other) => {
                if let Some(err) = reject_removed_option(other, cmd) {
                    return Err(err);
                }
                return Err(ParseError::new(
                    Some(cmd),
                    format!("qenome migration does not accept '--{other}'"),
                    Some(
                        "Example: `qenome migration --d1 DB manifest.json migration.sql`"
                            .to_string(),
                    ),
                ));
            }
            Arg::Short(ch) => {
                return Err(ParseError::new(
                    Some(cmd),
                    format!("unknown option '-{ch}' for qenome migration"),
                    None,
                ));
            }
            Arg::Value(val) => {
                let text = val.into_string().map_err(|_| {
                    ParseError::new(Some(cmd), "argument must be valid UTF-8", None)
                })?;
                if text.is_empty() {
                    return Err(ParseError::new(Some(cmd), "a path cannot be empty", None));
                }
                positionals.push(text);
            }
        }
    }

    let mut pos = positionals.into_iter();
    if target.db.is_none()
        && target.d1.is_none()
        && let Some(first) = pos.next()
    {
        target.db = Some(first);
    }
    if manifest.is_none()
        && let Some(m) = pos.next()
    {
        manifest = Some(m);
    }
    if migration_sql.is_none()
        && let Some(mig) = pos.next()
    {
        migration_sql = Some(mig);
    }
    if pos.next().is_some() {
        return Err(ParseError::new(
            Some(cmd),
            "too many positional arguments for qenome migration",
            Some("Example: `qenome migration --d1 DB manifest.json migration.sql`".to_string()),
        ));
    }
    validate_db_target(&target, cmd)?;
    let Some(manifest) = manifest else {
        return Err(ParseError::new(
            Some(cmd),
            "missing: manifest.json",
            Some("Example: `qenome migration --d1 DB manifest.json migration.sql`".to_string()),
        ));
    };
    let Some(migration_sql) = migration_sql else {
        return Err(ParseError::new(
            Some(cmd),
            "missing: migration.sql",
            Some("Example: `qenome migration --d1 DB manifest.json migration.sql`".to_string()),
        ));
    };

    Ok(Command::Migration(MigrationArgs {
        target,
        manifest,
        migration_sql,
        max_write_increase,
        allow_small_tables,
        seed_data,
        timeout_ms,
        format,
        show_binds,
        show_rows,
    }))
}

fn parse_record(rest: &[String]) -> Result<Command, ParseError> {
    let cmd = CommandName::Record;
    let mut parser = new_parser(rest);
    let mut log_path = None;
    let mut out_dir = None;
    let mut format = Format::Human;

    while let Some(arg) = next_arg(&mut parser, cmd)? {
        match arg {
            Arg::Long("out") => {
                let v = parse_string_value(&mut parser, cmd, "--out")?;
                set_once(&mut out_dir, v, cmd, "--out")?;
            }
            Arg::Long("format") => {
                let v = parse_string_value(&mut parser, cmd, "--format")?;
                format = parse_format_value(&v, cmd)?;
            }
            Arg::Long(other) => {
                if let Some(err) = reject_removed_option(other, cmd) {
                    return Err(err);
                }
                return Err(ParseError::new(
                    Some(cmd),
                    format!("qenome record does not accept '--{other}'"),
                    Some(
                        "Example: `qenome record qenome-record.log --out qenome-manifest`"
                            .to_string(),
                    ),
                ));
            }
            Arg::Short(ch) => {
                return Err(ParseError::new(
                    Some(cmd),
                    format!("unknown option '-{ch}' for qenome record"),
                    None,
                ));
            }
            Arg::Value(val) => {
                let text = val.into_string().map_err(|_| {
                    ParseError::new(Some(cmd), "argument must be valid UTF-8", None)
                })?;
                if text.is_empty() {
                    return Err(ParseError::new(Some(cmd), "a path cannot be empty", None));
                }
                if log_path.is_some() {
                    return Err(ParseError::new(
                        Some(cmd),
                        "too many positional arguments for qenome record",
                        Some(
                            "Example: `qenome record qenome-record.log --out qenome-manifest`"
                                .to_string(),
                        ),
                    ));
                }
                log_path = Some(text);
            }
        }
    }

    let Some(log_path) = log_path else {
        return Err(ParseError::new(
            Some(cmd),
            "missing: record log path",
            Some("Example: `qenome record qenome-record.log --out qenome-manifest`".to_string()),
        ));
    };
    let Some(out_dir) = out_dir else {
        return Err(ParseError::new(
            Some(cmd),
            "missing: --out <DIR>",
            Some("Example: `qenome record qenome-record.log --out qenome-manifest`".to_string()),
        ));
    };

    Ok(Command::Record(RecordArgs {
        log_path,
        out_dir,
        format,
    }))
}

pub fn parse_bind(raw: &str) -> Result<BindArg, String> {
    let err_msg =
        || "--bind expects <N>:<TYPE>[:<VALUE>] (types: int, real, text, null)".to_string();
    let Some(first_colon) = raw.find(':') else {
        return Err(err_msg());
    };
    let number: u64 = raw[..first_colon].parse().map_err(|_| err_msg())?;
    if number == 0 {
        return Err(err_msg());
    }
    let rest = &raw[first_colon + 1..];
    if rest == "null" {
        return Ok(BindArg {
            number,
            value: BindValue::Null,
        });
    }
    let Some(second_colon) = rest.find(':') else {
        return Err(err_msg());
    };
    let kind = &rest[..second_colon];
    let val_str = &rest[second_colon + 1..];
    let value = match kind {
        "int" => {
            let parsed = val_str.parse::<i64>().map_err(|_| err_msg())?;
            BindValue::Int(parsed)
        }
        "real" => {
            let parsed = val_str.parse::<f64>().map_err(|_| err_msg())?;
            if !parsed.is_finite() {
                return Err(err_msg());
            }
            BindValue::Real(parsed)
        }
        "text" => BindValue::Text(val_str.to_string()),
        _ => return Err(err_msg()),
    };
    Ok(BindArg { number, value })
}

#[cfg(test)]
mod tests {
    use super::{Command, Format, parse_bind, parse_command};
    use crate::engine::db::BindValue;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parses_all_subcommands_and_rejects_legacy_or_deleted_flags() {
        assert_eq!(
            parse_command(&argv(&["qenome"])).unwrap(),
            Command::NoArgsHelp
        );
        assert_eq!(
            parse_command(&argv(&["qenome", "--help"])).unwrap(),
            Command::Help
        );
        assert_eq!(
            parse_command(&argv(&["qenome", "--version"])).unwrap(),
            Command::Version
        );

        let Command::Compare(cmp) = parse_command(&argv(&[
            "qenome",
            "compare",
            "--d1",
            "DB",
            "select.sql",
            "index.sql",
            "--allow-small-table",
            "events",
            "--max-write-increase",
            "50%",
            "--format",
            "json",
        ]))
        .unwrap() else {
            panic!("expected compare");
        };
        assert_eq!(cmp.target.d1.as_deref(), Some("DB"));
        assert_eq!(cmp.allow_small_tables, vec!["events"]);
        assert_eq!(cmp.max_write_increase.unwrap().max_percent, 50.0);
        assert_eq!(cmp.format, Format::Json);

        let legacy =
            parse_command(&argv(&["qenome", "app.db", "select.sql", "index.sql"])).unwrap_err();
        assert!(legacy.command.is_none());
        assert!(legacy.hint.unwrap().contains("qenome compare"));

        let kv = parse_command(&argv(&[
            "qenome", "compare", "app.db", "s.sql", "i.sql", "--format", "kv",
        ]))
        .unwrap_err();
        assert!(kv.message.contains("kv"));

        let scale = parse_command(&argv(&[
            "qenome",
            "compare",
            "app.db",
            "s.sql",
            "i.sql",
            "--scale",
            "1000,10000",
        ]))
        .unwrap_err();
        assert!(scale.message.contains("--scale"));

        let b = parse_bind("1:text:a:b").unwrap();
        assert_eq!(b.number, 1);
        assert_eq!(b.value, BindValue::Text("a:b".to_string()));
    }
}
