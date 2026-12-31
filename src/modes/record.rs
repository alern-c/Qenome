use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::cli::args::{Format, MAX_SQL_BYTES, io_error_message};
use crate::contract::{CommandName, ExitCode, SCHEMA_VERSION, code};
use crate::sql::classify::{StatementKind, classify_tokens};
use crate::sql::lexer::{Lexer, Options, Token};

pub const MAX_LOG_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
pub const MAX_QUERIES: usize = 100;
pub const RECORD_MARKER: &str = "QENOME_D1_RECORD ";
const RECORD_VERSION: i64 = 1;

#[derive(Debug, Clone, PartialEq)]
enum BindValue {
    Int(i64),
    Real(f64),
    Text(String),
    Null,
}

#[derive(Debug, Clone)]
struct RecordedQuery {
    sql: String,
    binds: Vec<BindValue>,
    executions: u64,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
struct Skipped {
    writes: u64,
    exec: u64,
    blob: u64,
    unsupported: u64,
    other: u64,
    version: u64,
    malformed: u64,
    nul: u64,
    large: u64,
}

#[derive(Debug, Default)]
struct Collected {
    records: u64,
    executions: u64,
    queries: Vec<RecordedQuery>,
    skipped: Skipped,
}

struct ParsedRecord {
    op: String,
    sql: String,
    binds: Vec<BindValue>,
    blob: bool,
    unsupported: bool,
    nul: bool,
}

pub fn run(
    log_path: &Path,
    out_path: &Path,
    format: Format,
    stdout: &mut String,
    stderr: &mut String,
) -> ExitCode {
    let log_display = log_path.to_string_lossy();
    let out_display = out_path.to_string_lossy();

    let log = match read_log(log_path) {
        Ok(text) => text,
        Err(ReadLogError::TooLarge) => {
            let _ = writeln!(
                stderr,
                "error: the record log '{log_display}' is larger than 16 MiB; narrow the session or split the log"
            );
            return ExitCode::Rejected;
        }
        Err(ReadLogError::Io(err)) => {
            let _ = writeln!(
                stderr,
                "error: cannot read the record log '{log_display}': {}",
                io_error_message(&err)
            );
            return ExitCode::Rejected;
        }
    };

    let collected = collect(&log);
    if collected.records == 0 {
        let _ = writeln!(
            stderr,
            "error: the record log '{log_display}' holds no readable records; check that the app used qenome/d1 and keep its output"
        );
        return ExitCode::Rejected;
    }
    if collected.queries.is_empty() {
        let _ = writeln!(
            stderr,
            "error: the record log holds no read-only statement to put in a manifest (skipped writes={}, exec={}, blob={}, unsupported={}, other={}, version={}, malformed={}, nul={}, large={})",
            collected.skipped.writes,
            collected.skipped.exec,
            collected.skipped.blob,
            collected.skipped.unsupported,
            collected.skipped.other,
            collected.skipped.version,
            collected.skipped.malformed,
            collected.skipped.nul,
            collected.skipped.large
        );
        return ExitCode::Rejected;
    }
    if collected.queries.len() > MAX_QUERIES {
        let _ = writeln!(
            stderr,
            "error: the record log has {} distinct read statements, more than the maximum of {MAX_QUERIES}; narrow the session",
            collected.queries.len()
        );
        return ExitCode::Rejected;
    }

    let manifest = match build_manifest(&collected.queries) {
        Ok(text) => text,
        Err(_) => {
            stderr.push_str("error: the manifest could not be formatted\n");
            return ExitCode::Rejected;
        }
    };
    if manifest.len() > MAX_MANIFEST_BYTES {
        stderr.push_str("error: the manifest would be larger than 1 MiB; narrow the session\n");
        return ExitCode::Rejected;
    }

    if let Err(code) = write_output(out_path, &collected.queries, &manifest, stderr) {
        return code;
    }

    let log_permissions_exposed = check_log_permissions_exposed(log_path);
    let has_binds = collected.queries.iter().any(|q| !q.binds.is_empty());

    let mut warnings = Vec::new();
    if log_permissions_exposed {
        let msg = format!(
            "the record log '{log_display}' is readable by group or others; restrict its permissions (chmod 600) because it may contain bound secrets"
        );
        if format != Format::Json {
            let _ = writeln!(stderr, "warning: {}: {msg}", code::RECORD_LOG_PERMISSIONS);
        }
        warnings.push(RecordWarning {
            code: code::RECORD_LOG_PERMISSIONS,
            message: msg,
        });
    }
    if has_binds {
        warnings.push(RecordWarning {
            code: code::RECORD_MANIFEST_BINDS,
            message: format!(
                "the generated manifest under '{out_display}' contains captured bind values; treat it as sensitive and do not commit secrets"
            ),
        });
    }

    match format {
        Format::Json => {
            let payload = RecordJson {
                schema_version: SCHEMA_VERSION,
                command: CommandName::Record.as_str(),
                ok: true,
                exit_code: ExitCode::Ok.as_u8(),
                log: &log_display,
                out_dir: &out_display,
                manifest: format!("{out_display}/manifest.json"),
                records: collected.records,
                executions: collected.executions,
                distinct_queries: collected.queries.len(),
                queries: collected
                    .queries
                    .iter()
                    .enumerate()
                    .map(|(i, q)| RecordJsonQuery {
                        select: format!("queries/q{:03}.sql", i + 1),
                        executions: q.executions,
                        binds: q.binds.len(),
                    })
                    .collect(),
                skipped: collected.skipped,
                warnings,
            };
            match serde_json::to_string_pretty(&payload) {
                Ok(text) => {
                    stdout.push_str(&text);
                    stdout.push('\n');
                }
                Err(_) => {
                    stderr.push_str("error: the summary could not be written\n");
                    return ExitCode::Rejected;
                }
            }
        }
        Format::Human => {
            let _ = writeln!(
                stdout,
                "recorded {} distinct {} ({} executions from {} records)",
                collected.queries.len(),
                if collected.queries.len() == 1 {
                    "query"
                } else {
                    "queries"
                },
                collected.executions,
                collected.records
            );
            let _ = writeln!(stdout, "manifest: {out_display}/manifest.json");
            let _ = writeln!(
                stdout,
                "skipped: writes={}, exec={}, blob={}, unsupported={}, other={}, version={}, malformed={}, nul={}, large={}",
                collected.skipped.writes,
                collected.skipped.exec,
                collected.skipped.blob,
                collected.skipped.unsupported,
                collected.skipped.other,
                collected.skipped.version,
                collected.skipped.malformed,
                collected.skipped.nul,
                collected.skipped.large
            );
            for w in &warnings {
                let _ = writeln!(stdout, "warning: {}: {}", w.code, w.message);
            }
            let _ = writeln!(stdout, "next: qenome rank <DB> {out_display}/manifest.json");
        }
    }
    ExitCode::Ok
}

enum ReadLogError {
    TooLarge,
    Io(std::io::Error),
}

fn read_log(path: &Path) -> Result<String, ReadLogError> {
    let file = fs::File::open(path).map_err(ReadLogError::Io)?;
    let mut bytes = Vec::new();
    let mut limited = file.take((MAX_LOG_BYTES + 1) as u64);
    limited.read_to_end(&mut bytes).map_err(ReadLogError::Io)?;
    if bytes.len() > MAX_LOG_BYTES {
        return Err(ReadLogError::TooLarge);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn collect(log: &str) -> Collected {
    let mut collected = Collected::default();
    let mut index: HashMap<String, usize> = HashMap::new();

    for line in log.split('\n') {
        let Some(at) = line.find(RECORD_MARKER) else {
            continue;
        };
        collected.records += 1;
        let payload = line[at + RECORD_MARKER.len()..].trim_end_matches([' ', '\t', '\r']);
        let Ok(value) = serde_json::from_str::<Value>(payload) else {
            collected.skipped.malformed += 1;
            continue;
        };
        let Some(object) = value.as_object() else {
            collected.skipped.malformed += 1;
            continue;
        };
        let Some(version) = object.get("v").and_then(Value::as_i64) else {
            collected.skipped.malformed += 1;
            continue;
        };
        if version != RECORD_VERSION {
            collected.skipped.version += 1;
            continue;
        }
        let Ok(record) = parse_record(object) else {
            collected.skipped.malformed += 1;
            continue;
        };
        if record.nul {
            collected.skipped.nul += 1;
            continue;
        }
        if record.sql.len() > MAX_SQL_BYTES {
            collected.skipped.large += 1;
            continue;
        }
        if record.op == "exec" {
            collected.skipped.exec += 1;
            continue;
        }
        if record.blob {
            collected.skipped.blob += 1;
            continue;
        }
        if record.unsupported {
            collected.skipped.unsupported += 1;
            continue;
        }

        let body = record.sql.strip_prefix('\u{feff}').unwrap_or(&record.sql);
        let mut lexer = Lexer::with_options(
            body,
            Options {
                dollar_is_word: false,
                vertical_tab_is_space: true,
            },
        );
        let mut tokens = Vec::new();
        while let Some(tok) = lexer.next_token() {
            tokens.push(tok);
        }
        match classify_tokens(&tokens) {
            StatementKind::Other => {
                collected.skipped.other += 1;
            }
            StatementKind::Write(_) => {
                collected.skipped.writes += 1;
            }
            StatementKind::Read => {
                let key = token_key(&tokens);
                if let Some(&existing) = index.get(&key) {
                    collected.queries[existing].executions += 1;
                } else {
                    let pos = collected.queries.len();
                    collected.queries.push(RecordedQuery {
                        sql: record.sql,
                        binds: record.binds,
                        executions: 1,
                    });
                    index.insert(key, pos);
                }
                collected.executions += 1;
            }
        }
    }
    collected
}

fn parse_record(object: &Map<String, Value>) -> Result<ParsedRecord, ()> {
    let op = object.get("op").and_then(Value::as_str).ok_or(())?;
    let sql = object.get("sql").and_then(Value::as_str).ok_or(())?;
    if sql.is_empty() {
        return Err(());
    }
    let types = object.get("types").and_then(Value::as_array).ok_or(())?;
    let values = object.get("binds").and_then(Value::as_array).ok_or(())?;
    if types.len() != values.len() {
        return Err(());
    }

    let mut binds = Vec::with_capacity(types.len());
    let mut blob = false;
    let mut unsupported = false;
    let mut nul = sql.as_bytes().contains(&0);

    for (type_val, val) in types.iter().zip(values.iter()) {
        let type_name = type_val.as_str().ok_or(())?;
        match type_name {
            "int" => {
                let number = val.as_i64().ok_or(())?;
                binds.push(BindValue::Int(number));
            }
            "real" => {
                let number = val.as_f64().ok_or(())?;
                if !number.is_finite() {
                    unsupported = true;
                    binds.push(BindValue::Null);
                } else {
                    binds.push(BindValue::Real(number));
                }
            }
            "text" => {
                let text = val.as_str().ok_or(())?;
                if text.as_bytes().contains(&0) {
                    nul = true;
                }
                binds.push(BindValue::Text(text.to_string()));
            }
            "null" => {
                if !val.is_null() {
                    return Err(());
                }
                binds.push(BindValue::Null);
            }
            "blob" => {
                blob = true;
                binds.push(BindValue::Null);
            }
            "other" => {
                unsupported = true;
                binds.push(BindValue::Null);
            }
            _ => return Err(()),
        }
    }

    Ok(ParsedRecord {
        op: op.to_string(),
        sql: sql.to_string(),
        binds,
        blob,
        unsupported,
        nul,
    })
}

fn token_key(tokens: &[Token<'_>]) -> String {
    let mut out = String::new();
    for token in tokens {
        let _ = write!(
            out,
            "{}:{}:{}",
            token.kind as u8,
            token.text.len(),
            token.text
        );
    }
    out
}

fn build_manifest(queries: &[RecordedQuery]) -> Result<String, serde_json::Error> {
    #[derive(Serialize)]
    struct Entry {
        select: String,
        executions: u64,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        binds: Vec<String>,
    }
    #[derive(Serialize)]
    struct Manifest {
        queries: Vec<Entry>,
    }

    let entries: Vec<Entry> = queries
        .iter()
        .enumerate()
        .map(|(pos, q)| Entry {
            select: format!("queries/q{:03}.sql", pos + 1),
            executions: q.executions,
            binds: q
                .binds
                .iter()
                .enumerate()
                .map(|(idx, b)| format_bind(idx + 1, b))
                .collect(),
        })
        .collect();
    let mut out = serde_json::to_string_pretty(&Manifest { queries: entries })?;
    out.push('\n');
    Ok(out)
}

fn format_bind(number: usize, bind: &BindValue) -> String {
    match bind {
        BindValue::Int(v) => format!("{number}:int:{v}"),
        BindValue::Real(v) => format!("{number}:real:{v}"),
        BindValue::Text(v) => format!("{number}:text:{v}"),
        BindValue::Null => format!("{number}:null"),
    }
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn write_private_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(data)
}

fn write_output(
    out_path: &Path,
    queries: &[RecordedQuery],
    manifest: &str,
    stderr: &mut String,
) -> Result<(), ExitCode> {
    if let Err(err) = create_private_dir(out_path) {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            let _ = writeln!(
                stderr,
                "error: the output directory '{}' already exists; choose a new path",
                out_path.display()
            );
        } else {
            let _ = writeln!(
                stderr,
                "error: cannot create the output directory '{}': {err}",
                out_path.display()
            );
        }
        return Err(ExitCode::Rejected);
    }

    let result: Result<(), String> = (|| {
        let queries_dir = out_path.join("queries");
        create_private_dir(&queries_dir).map_err(|err| {
            format!(
                "cannot create the output directory '{}': {err}",
                queries_dir.display()
            )
        })?;
        for (pos, query) in queries.iter().enumerate() {
            let file_path = queries_dir.join(format!("q{:03}.sql", pos + 1));
            write_private_file(&file_path, query.sql.as_bytes())
                .map_err(|err| format!("cannot write '{}': {err}", file_path.display()))?;
        }
        let manifest_path = out_path.join("manifest.json");
        write_private_file(&manifest_path, manifest.as_bytes())
            .map_err(|err| format!("cannot write '{}': {err}", manifest_path.display()))?;
        Ok(())
    })();

    if let Err(msg) = result {
        let _ = fs::remove_dir_all(out_path);
        let _ = writeln!(stderr, "error: {msg}");
        return Err(ExitCode::Rejected);
    }
    Ok(())
}

fn check_log_permissions_exposed(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .map(|meta| (meta.permissions().mode() & 0o077) != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

#[derive(Serialize)]
struct RecordWarning {
    code: &'static str,
    message: String,
}

#[derive(Serialize)]
struct RecordJsonQuery {
    select: String,
    executions: u64,
    binds: usize,
}

#[derive(Serialize)]
struct RecordJson<'a> {
    schema_version: u8,
    command: &'static str,
    ok: bool,
    exit_code: u8,
    log: &'a str,
    out_dir: &'a str,
    manifest: String,
    records: u64,
    executions: u64,
    distinct_queries: usize,
    queries: Vec<RecordJsonQuery>,
    skipped: Skipped,
    warnings: Vec<RecordWarning>,
}
