use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use serde::Serialize;

use crate::compare::pair::{CancelSignal, Cancellation};
use crate::contract::{ExitCode, SCHEMA_VERSION, code};

const SIGHUP_NUM: i32 = 1;
const SIGINT_NUM: i32 = 2;
const SIGTERM_NUM: i32 = 15;

static SIGNAL_FLAG: AtomicBool = AtomicBool::new(false);
static RECEIVED_SIGNAL: AtomicU8 = AtomicU8::new(0);

#[cfg(unix)]
unsafe extern "C" {
    fn signal(sig: std::ffi::c_int, handler: extern "C" fn(std::ffi::c_int)) -> usize;
}

fn record_signal(sig: CancelSignal) {
    let _ = RECEIVED_SIGNAL.compare_exchange(0, sig as u8, Ordering::Release, Ordering::Relaxed);
    SIGNAL_FLAG.store(true, Ordering::Release);
}

#[cfg(unix)]
extern "C" fn handle_signal(sig: std::ffi::c_int) {
    let mapped = if sig == SIGTERM_NUM {
        CancelSignal::Term
    } else if sig == SIGHUP_NUM {
        CancelSignal::Hup
    } else {
        CancelSignal::Int
    };
    record_signal(mapped);
}

pub fn install_signal_handlers() {
    #[cfg(unix)]
    unsafe {
        signal(SIGINT_NUM, handle_signal);
        signal(SIGTERM_NUM, handle_signal);
        signal(SIGHUP_NUM, handle_signal);
    }
}

pub fn clear_signals() {
    SIGNAL_FLAG.store(false, Ordering::Release);
    RECEIVED_SIGNAL.store(0, Ordering::Release);
}

pub fn signal_pending() -> bool {
    SIGNAL_FLAG.load(Ordering::Acquire)
}

pub fn cancel_flag() -> &'static AtomicBool {
    &SIGNAL_FLAG
}

pub fn cancellation() -> Cancellation<'static> {
    Cancellation::new(&SIGNAL_FLAG, Some(&RECEIVED_SIGNAL))
}

pub fn received_signal() -> u8 {
    RECEIVED_SIGNAL.load(Ordering::Acquire)
}

pub fn final_exit_code(exit: ExitCode, cleanup_failed: bool) -> ExitCode {
    if cleanup_failed && exit == ExitCode::Ok {
        return ExitCode::Cleanup;
    }
    exit
}

pub fn report_interrupted(stderr: &mut String) -> ExitCode {
    let number = RECEIVED_SIGNAL.load(Ordering::Acquire);
    let (exit, name) = if number == CancelSignal::Term as u8 {
        (ExitCode::Terminated, "SIGTERM")
    } else if number == CancelSignal::Hup as u8 {
        (ExitCode::Hangup, "SIGHUP")
    } else {
        (ExitCode::Interrupted, "SIGINT")
    };
    let _ = writeln!(stderr, "error: interrupted by {name}");
    exit
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorClass {
    pub code: &'static str,
    pub hint: &'static str,
}

pub fn classify_error(message: &str) -> ErrorClass {
    if message.starts_with("--scale") {
        return ErrorClass {
            code: code::USAGE_SCALE,
            hint: "Use --scale with --seed-data and 2 to 6 strictly increasing row counts, for example --scale 1000,10000. Remove --batch, --suggest, --migration, --audit-indexes, --rank, --record, or --format kv.",
        };
    }
    if message.starts_with("--ignore-sql-warning") {
        return ErrorClass {
            code: code::USAGE_SQL_WARNING,
            hint: "Use a SQL warning code from --help, one of function_on_column, leading_wildcard_like, or_across_columns, large_offset, order_by_random, or select_star.",
        };
    }
    if message.starts_with("--n-plus-one-threshold expects") {
        return ErrorClass {
            code: "usage_n_plus_one_threshold",
            hint: "Use 0 to turn the report off, or an integer from 2 to 1000000.",
        };
    }
    if message.starts_with("--record")
        || message.starts_with("--out")
        || message.starts_with("--n-plus-one-threshold")
    {
        return ErrorClass {
            code: "usage_record_conflict",
            hint: "Use --record with --out only, and --format human or json with --n-plus-one-threshold; remove the database, SQL, batch, migration, bind, runs, suggest, and seed options.",
        };
    }
    if message.starts_with("cannot read the record log") {
        return ErrorClass {
            code: "record_log_unreadable",
            hint: "Check that the record log path exists and is readable, then rerun.",
        };
    }
    if message.starts_with("the record log") || message.starts_with("the manifest would be") {
        return ErrorClass {
            code: "record_log_invalid",
            hint: "Record a session that runs at least one SELECT, and keep it to at most 100 distinct statements and 1 MiB.",
        };
    }
    if message.starts_with("the output directory")
        || message.starts_with("cannot create the output")
        || message.starts_with("cannot write '")
    {
        return ErrorClass {
            code: "record_output_failed",
            hint: "Choose a new --out directory, check that it is writable, then rerun.",
        };
    }
    if message.starts_with("--suggest: the schema entry is not allowed") {
        return ErrorClass {
            code: "suggest_schema_rejected",
            hint: "Use a database whose sqlite_schema holds only plain CREATE statements, or compare a named index without --suggest.",
        };
    }
    if message.starts_with("--rank") {
        return ErrorClass {
            code: "usage_rank_conflict",
            hint: "Use --rank with --batch and a manifest of queries. Remove --suggest, --migration, and --audit-indexes.",
        };
    }
    if message.starts_with("the rank query") {
        if message.contains("exceeded the time limit") {
            return ErrorClass {
                code: "rank_query_timeout",
                hint: "Raise --timeout-ms, or narrow the SELECT in the manifest.",
            };
        }
        return ErrorClass {
            code: "rank_query_failed",
            hint: "Fix the SELECT in the manifest or read the SQLite message, then rerun.",
        };
    }
    if message.starts_with("--audit-indexes") {
        return ErrorClass {
            code: "usage_audit_conflict",
            hint: "Use --audit-indexes with --batch and a manifest that has queries; remove --suggest, --migration, and --seed-data.",
        };
    }
    if message.starts_with("the index audit query") {
        if message.contains("exceeded the time limit") {
            return ErrorClass {
                code: "audit_query_timeout",
                hint: "Raise --timeout-ms, or narrow the SELECT in the manifest.",
            };
        }
        return ErrorClass {
            code: "audit_query_failed",
            hint: "Fix the SELECT in the manifest or read the SQLite message, then rerun.",
        };
    }
    if message.starts_with("the index audit could not read the index catalog") {
        if message.contains("time limit") {
            return ErrorClass {
                code: "audit_catalog_timeout",
                hint: "Raise --timeout-ms, or check the database schema for a very large catalog.",
            };
        }
        return ErrorClass {
            code: "audit_catalog_unreadable",
            hint: "Read the SQLite message and check that the database schema can be read, then rerun.",
        };
    }
    if message.starts_with("interrupted by SIGTERM") {
        return ErrorClass {
            code: "terminated",
            hint: "Rerun the command. Temporary copies are removed when the signal is handled.",
        };
    }
    if message.starts_with("interrupted by SIGHUP") {
        return ErrorClass {
            code: "hangup",
            hint: "Rerun the command. Temporary copies are removed when the signal is handled.",
        };
    }
    if message.starts_with("interrupted by SIGINT") {
        return ErrorClass {
            code: "interrupted",
            hint: "Rerun the command. Temporary copies are removed when the signal is handled.",
        };
    }
    if message.starts_with("cannot read the batch manifest") {
        return ErrorClass {
            code: "batch_manifest_unreadable",
            hint: "Check that the manifest path exists and is readable, then rerun.",
        };
    }
    if message.contains("the batch manifest") {
        return ErrorClass {
            code: "batch_manifest_invalid",
            hint: "Fix the manifest: exactly queries and candidates, 1 to 100 entries each, no repeated paths, and valid N:TYPE:VALUE binds.",
        };
    }
    if message.starts_with("cannot read the batch SQL file") {
        return ErrorClass {
            code: "batch_sql_unreadable",
            hint: "Check the SQL paths in the manifest; they are relative to the manifest file.",
        };
    }
    if message.contains("the batch write") {
        if message.contains("exceeded the time limit") {
            return ErrorClass {
                code: code::BATCH_WRITE_TIMEOUT,
                hint: "Raise --timeout-ms, or narrow the write statement in the manifest.",
            };
        }
        if message.contains("cannot open") {
            return ErrorClass {
                code: code::BATCH_WRITE_FAILED,
                hint: "Check that the sandbox copy can be opened for writing, then rerun. The original database was not changed.",
            };
        }
        return ErrorClass {
            code: code::BATCH_WRITE_FAILED,
            hint: "Read the SQLite message and fix the write statement in the manifest, then rerun. The original database was not changed.",
        };
    }
    if message.starts_with("--batch ") {
        return ErrorClass {
            code: "usage_batch_conflict",
            hint: "With --batch, put the SELECT, CREATE INDEX and binds in the manifest. Use --format human or json, and do not pass --runs.",
        };
    }
    if message.contains("the batch baseline SELECT") && message.contains("exceeded the time limit")
    {
        return ErrorClass {
            code: "batch_baseline_timeout",
            hint: "Raise --timeout-ms, or narrow the SELECT in the manifest.",
        };
    }
    if message.contains("the batch diagnostics") {
        if message.contains("exceeded the time limit") {
            return ErrorClass {
                code: "batch_variant_timeout",
                hint: "Raise --timeout-ms, or simplify the candidate CREATE INDEX in the manifest.",
            };
        }
        return ErrorClass {
            code: "batch_variant_failed",
            hint: "Read the SQLite message. The run stopped before writing the batch report; rerun after fixing it.",
        };
    }
    if message.contains("the batch variant") {
        return ErrorClass {
            code: "batch_variant_failed",
            hint: "Read the SQLite message. The run stopped before writing the batch report; rerun after fixing it.",
        };
    }
    if message.contains("the batch query") || message.contains("the batch baseline") {
        return ErrorClass {
            code: "batch_baseline_failed",
            hint: "Fix the SELECT in the manifest or read the SQLite message, then rerun.",
        };
    }
    if message.contains("the batch candidate") {
        if message.contains("the index could not be created") || message.contains("--index-sql") {
            return ErrorClass {
                code: "batch_index_failed",
                hint: "Fix the candidate CREATE INDEX in the manifest so it applies to this database, then rerun.",
            };
        }
        return ErrorClass {
            code: "batch_workspace_failed",
            hint: "Check the temporary directory and its permissions, then rerun.",
        };
    }
    if message.contains("string or blob too big") {
        return ErrorClass {
            code: code::SQLITE_TOOBIG,
            hint: "A string or blob exceeds SQLite's length limit. Select fewer or shorter columns, then rerun.",
        };
    }
    if message.starts_with("--suggest could not produce") || message.starts_with("sqlite3expert") {
        return ErrorClass {
            code: code::SUGGEST_FAILED,
            hint: "Fix the SELECT, or write a candidate CREATE INDEX file and compare it without --suggest.",
        };
    }
    if message.starts_with("no candidate index to compare") {
        return ErrorClass {
            code: "no_candidates",
            hint: "Check that a SELECT has a WHERE or ORDER BY clause, or write a candidate CREATE INDEX file and compare it without --suggest.",
        };
    }
    if message.starts_with("--suggest ") {
        return ErrorClass {
            code: "usage_suggest_conflict",
            hint: "With --suggest, give one SELECT file or a manifest, and do not pass --runs, --format kv, or an index file.",
        };
    }
    if message.starts_with("--migration ") {
        return ErrorClass {
            code: "usage_migration_conflict",
            hint: "Use --migration with --batch and a manifest without candidates; do not pass --suggest or --index-sql.",
        };
    }
    if message.contains("use either --select or --write")
        || message.starts_with("--write compares one statement")
        || message.starts_with("--write names the statement")
    {
        return ErrorClass {
            code: "usage_write_conflict",
            hint: "Use --write with one INSERT, UPDATE, DELETE, or REPLACE and an index file; do not pass --select, --batch, --migration, or --suggest.",
        };
    }
    if message.contains("cannot read --write") {
        return ErrorClass {
            code: "write_unreadable",
            hint: "--write takes a path to a file that holds one INSERT, UPDATE, DELETE, or REPLACE, not the SQL text.",
        };
    }
    if message.contains("--write on the ") {
        return ErrorClass {
            code: "write_rejected",
            hint: "Use one INSERT, UPDATE, DELETE, or REPLACE that applies to this database; do not use DDL, PRAGMA, ATTACH, VACUUM, or multiple statements.",
        };
    }
    if message.contains("--write exceeded the time limit") {
        return ErrorClass {
            code: "write_timeout",
            hint: "Raise --timeout-ms, or narrow the write.",
        };
    }
    if message.contains("--write failed") {
        return ErrorClass {
            code: "write_failed",
            hint: "Read the SQLite message, fix the write or its constraints, then rerun. The original database was not changed.",
        };
    }
    if message.contains("--write: the query plan could not be read") {
        return ErrorClass {
            code: "write_plan_unreadable",
            hint: "Check the write against this database, then rerun.",
        };
    }
    if message.contains("no wrangler config") {
        return ErrorClass {
            code: "d1_config_not_found",
            hint: "Pass --config <PATH>, or run qenome in the wrangler project directory.",
        };
    }
    if message.contains("more than one wrangler config") {
        return ErrorClass {
            code: "d1_config_ambiguous",
            hint: "Pass --config <PATH> naming one wrangler.toml, wrangler.jsonc, or wrangler.json.",
        };
    }
    if message.contains("cannot read the wrangler config") {
        return ErrorClass {
            code: "d1_config_unreadable",
            hint: "Check that the config path exists and is readable, then rerun.",
        };
    }
    if message.contains("must name a .toml") {
        return ErrorClass {
            code: "d1_config_unsupported",
            hint: "Pass a wrangler.toml, wrangler.jsonc, or wrangler.json file with --config.",
        };
    }
    if message.contains("cannot use the wrangler config") {
        return ErrorClass {
            code: "d1_config_invalid",
            hint: "Fix the config syntax, then rerun.",
        };
    }
    if message.contains("no top-level d1_databases binding") {
        return ErrorClass {
            code: "d1_binding_not_found",
            hint: "Use a binding name from the top-level d1_databases entries in the config.",
        };
    }
    if message.contains("more than one d1_databases binding") {
        return ErrorClass {
            code: "d1_binding_ambiguous",
            hint: "Keep one top-level d1_databases entry with that binding name.",
        };
    }
    if message.contains("no database_id and no preview_database_id") {
        return ErrorClass {
            code: "d1_database_id_missing",
            hint: "Set database_id or preview_database_id on the binding.",
        };
    }
    if message.contains("no local D1 database") {
        return ErrorClass {
            code: "d1_local_file_missing",
            hint: "Create the local database with npx wrangler d1 execute <BINDING> --local --command \"SELECT 1\", or run npx wrangler dev and use the database once.",
        };
    }
    if message.contains("cannot open the local D1 database") {
        return ErrorClass {
            code: "d1_local_file_unreadable",
            hint: "Check that the local .sqlite file is readable, then rerun.",
        };
    }
    if message.starts_with("missing:") {
        return ErrorClass {
            code: "usage_missing",
            hint: "Pass the database (a path, --db, or --d1), the SELECT file, and the CREATE INDEX file. See --help.",
        };
    }
    if message.contains("unknown option") {
        return ErrorClass {
            code: "usage_unknown_option",
            hint: "See --help for the option names.",
        };
    }
    if message.contains("needs a value") || message.contains("missing its value") {
        return ErrorClass {
            code: "usage_missing_value",
            hint: "Repeat the option with a value, for example --db app.db.",
        };
    }
    if message.contains("more than once") && message.contains("bind number") {
        return ErrorClass {
            code: "bind_rejected",
            hint: "Give each SELECT parameter exactly one --bind N:TYPE:VALUE.",
        };
    }
    if message.contains("more than once") {
        return ErrorClass {
            code: "usage_duplicate",
            hint: "Pass that option once.",
        };
    }
    if message.contains("unexpected argument")
        || message.contains("too many paths")
        || message.contains("takes two paths")
    {
        return ErrorClass {
            code: "usage_too_many_paths",
            hint: "Pass at most the database, the SELECT file, and the CREATE INDEX file. With --d1, pass only those two SQL files.",
        };
    }
    if message.contains("a path cannot be empty") {
        return ErrorClass {
            code: "usage_empty_path",
            hint: "Pass a non-empty path.",
        };
    }
    if message.contains("does not take a value") || message.contains("takes no value") {
        return ErrorClass {
            code: "usage_unexpected_value",
            hint: "Remove the value from that flag.",
        };
    }
    if message.contains("--format expects") {
        return ErrorClass {
            code: "usage_format",
            hint: "Use --format human, --format kv, or --format json.",
        };
    }
    if message.contains("--runs expects") {
        return ErrorClass {
            code: "usage_runs",
            hint: "Use an integer from 0 to 1000.",
        };
    }
    if message.contains("--timeout-ms expects") {
        return ErrorClass {
            code: "usage_timeout",
            hint: "Use a non-negative integer number of milliseconds. 0 disables the limit.",
        };
    }
    if message.contains("--bind expects") {
        return ErrorClass {
            code: "usage_bind",
            hint: "Use --bind <N>:<TYPE>[:<VALUE>], for example --bind 1:int:1234.",
        };
    }
    if message.contains("use either --db") {
        return ErrorClass {
            code: "usage_conflicting_database",
            hint: "Pass --db or --d1, not both.",
        };
    }
    if message.contains("--config is only used with --d1") {
        return ErrorClass {
            code: "usage_config_requires_d1",
            hint: "Add --d1 <BINDING>, or drop --config.",
        };
    }
    if message.contains("out of memory") {
        return ErrorClass {
            code: "out_of_memory",
            hint: "Free memory and rerun the same command.",
        };
    }
    if message.starts_with("cannot read the seed data spec") {
        return ErrorClass {
            code: "seed_data_unreadable",
            hint: "Check the --seed-data path and permissions, then rerun.",
        };
    }
    if message.contains("the seed data spec") {
        return ErrorClass {
            code: "seed_data_invalid",
            hint: "Fix the seed spec: tables and columns are objects keyed by name, rows is a non-negative integer, and each column kind is fixed, uniform, ratio, or sequence. See the README.",
        };
    }
    if message.starts_with("the seed data could not") {
        return ErrorClass {
            code: "seed_data_apply_failed",
            hint: "Make every value fit the column and its constraints, then rerun. The original database was not changed.",
        };
    }
    if message.contains("cannot read --select") {
        return ErrorClass {
            code: "select_unreadable",
            hint: "--select takes a path to a file that holds one SELECT, not the SQL text.",
        };
    }
    if message.contains("cannot read --migration") {
        return ErrorClass {
            code: "migration_unreadable",
            hint: "--migration takes a path to a file that holds CREATE INDEX, DROP INDEX, CREATE TABLE, or ALTER TABLE statements, not the SQL text.",
        };
    }
    if message.contains("the migration holds no statement") {
        return ErrorClass {
            code: "migration_empty",
            hint: "Write at least one CREATE INDEX, DROP INDEX, CREATE TABLE, or ALTER TABLE statement in the --migration file.",
        };
    }
    if message.contains("is not a CREATE INDEX") {
        return ErrorClass {
            code: "migration_statement_rejected",
            hint: "Use only CREATE INDEX, CREATE UNIQUE INDEX, DROP INDEX, CREATE TABLE, and ALTER TABLE in a --migration file.",
        };
    }
    if message.contains("could not be applied") {
        return ErrorClass {
            code: "migration_failed",
            hint: "Fix the named statement so it applies to this database, then rerun.",
        };
    }
    if message.contains("cannot read --index-sql") {
        return ErrorClass {
            code: "index_unreadable",
            hint: "--index-sql takes a path to a file that holds one CREATE INDEX, not the SQL text.",
        };
    }
    if message.contains("cannot create a temporary directory") {
        return ErrorClass {
            code: "workspace_failed",
            hint: "Check that the temporary directory exists and is writable, then rerun.",
        };
    }
    if message.contains("--index-sql exceeded the time limit") {
        return ErrorClass {
            code: "index_timeout",
            hint: "Raise --timeout-ms, or simplify the CREATE INDEX.",
        };
    }
    if message.contains("--select exceeded the time limit") {
        return ErrorClass {
            code: "select_timeout",
            hint: "Raise --timeout-ms, or narrow the SELECT.",
        };
    }
    if message.contains("the index could not be created") {
        return ErrorClass {
            code: "index_rejected",
            hint: "Fix the CREATE INDEX so it applies to this database, then rerun.",
        };
    }
    if message.contains("INDEXED BY") {
        return ErrorClass {
            code: "indexed_by_rejected",
            hint: "Remove INDEXED BY of the candidate index, or compare a SELECT that does not name it.",
        };
    }
    if message.contains("the query plan could not be read") {
        return ErrorClass {
            code: "plan_unreadable",
            hint: "Check the SELECT against this database, then rerun.",
        };
    }
    if message.contains("--select failed while running") {
        return ErrorClass {
            code: "select_failed",
            hint: "Read the SQLite message in the error and fix the SELECT.",
        };
    }
    if message.contains("the statement is")
        || message.contains("the file holds")
        || message.contains("the file must hold")
    {
        return ErrorClass {
            code: "statement_rejected",
            hint: "The SELECT file must be one read-only SELECT and the index file one CREATE INDEX. If the files are swapped, exchange them.",
        };
    }
    if message.contains("cannot open") {
        return ErrorClass {
            code: "database_unreadable",
            hint: "Check that the file exists, is a SQLite database, and is not locked.",
        };
    }
    if message.contains("--bind") {
        return ErrorClass {
            code: "bind_rejected",
            hint: "Give each SELECT parameter exactly one --bind N:TYPE:VALUE.",
        };
    }
    if message.contains("could not be closed") {
        return ErrorClass {
            code: "connection_close_failed",
            hint: "Rerun. If it repeats, SQLite could not close the connection.",
        };
    }
    if message.contains("locked") {
        return ErrorClass {
            code: "snapshot_locked",
            hint: "Close other connections to the database and rerun.",
        };
    }
    if message.contains("cannot copy") {
        return ErrorClass {
            code: "snapshot_failed",
            hint: "Check disk space and permissions on the temporary directory, or the database schema if SQLite reports it malformed, then rerun.",
        };
    }
    if message.contains("cannot read the size") {
        return ErrorClass {
            code: "size_unreadable",
            hint: "Rerun. If it repeats, the temporary copy could not be stat'ed.",
        };
    }
    if message.contains("could not be removed") {
        return ErrorClass {
            code: "cleanup_failed",
            hint: "Remove the named temporary directory manually. The comparison result was already written when this follows a report.",
        };
    }
    if message.contains("the summary could not be written")
        || message.contains("the index audit report could not be written")
    {
        return ErrorClass {
            code: "report_failed",
            hint: "Rerun. The comparison finished, but the report could not be written.",
        };
    }
    ErrorClass {
        code: "unclassified",
        hint: "Read the message, fix the command, and rerun. qenome --help lists the options and exit codes.",
    }
}

#[derive(Serialize)]
struct JsonErrorEntry<'a> {
    code: &'a str,
    message: &'a str,
    hint: &'a str,
}

#[derive(Serialize)]
struct JsonErrorEnvelope<'a> {
    schema_version: u8,
    exit_code: u8,
    error: JsonErrorEntry<'a>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    also: Vec<JsonErrorEntry<'a>>,
}

struct ErrorSlot {
    message: String,
    hint: Option<String>,
}

pub fn format_json_stderr(raw_stderr: &str, exit_code: ExitCode) -> String {
    let mut out = String::new();
    let mut slots: Vec<ErrorSlot> = Vec::new();

    for line in raw_stderr.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        if line.starts_with("progress:") {
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if let Some(hint) = line.strip_prefix("hint: ") {
            if let Some(last) = slots.last_mut()
                && !hint.is_empty()
            {
                last.hint = Some(hint.to_string());
            }
            continue;
        }
        if let Some(message) = line.strip_prefix("error: ")
            && slots.len() < 4
        {
            slots.push(ErrorSlot {
                message: message.to_string(),
                hint: None,
            });
        }
    }

    if slots.is_empty() {
        return out;
    }

    fn make_entry(slot: &ErrorSlot) -> JsonErrorEntry<'_> {
        let class = classify_error(&slot.message);
        JsonErrorEntry {
            code: class.code,
            message: &slot.message,
            hint: slot.hint.as_deref().unwrap_or(class.hint),
        }
    }

    let envelope = JsonErrorEnvelope {
        schema_version: SCHEMA_VERSION,
        exit_code: exit_code.as_u8(),
        error: make_entry(&slots[0]),
        also: slots[1..].iter().map(make_entry).collect(),
    };

    match serde_json::to_string(&envelope) {
        Ok(line) => {
            out.push_str(&line);
            out.push('\n');
        }
        Err(_) => {
            for slot in &slots {
                let _ = writeln!(out, "error: {}", slot.message);
                if let Some(hint) = &slot.hint {
                    let _ = writeln!(out, "hint: {hint}");
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        cancel_flag, classify_error, clear_signals, final_exit_code, format_json_stderr,
        received_signal, record_signal, report_interrupted, signal_pending,
    };
    use crate::compare::pair::CancelSignal;
    use crate::contract::{ExitCode, code};
    use std::sync::atomic::Ordering;

    #[test]
    fn signal_flag_keeps_first_signal() {
        clear_signals();
        record_signal(CancelSignal::Term);
        record_signal(CancelSignal::Int);
        assert!(signal_pending());
        assert_eq!(received_signal(), CancelSignal::Term as u8);
        assert!(cancel_flag().load(Ordering::Acquire));

        let mut stderr = String::new();
        assert_eq!(report_interrupted(&mut stderr), ExitCode::Terminated);
        assert_eq!(stderr, "error: interrupted by SIGTERM\n");
        clear_signals();
    }

    #[test]
    fn cleanup_failure_maps_only_ok_to_exit_5() {
        assert_eq!(final_exit_code(ExitCode::Ok, true), ExitCode::Cleanup);
        assert_eq!(final_exit_code(ExitCode::Ok, false), ExitCode::Ok);
        assert_eq!(
            final_exit_code(ExitCode::Rejected, true),
            ExitCode::Rejected
        );
        assert_eq!(final_exit_code(ExitCode::Usage, true), ExitCode::Usage);
        assert_eq!(final_exit_code(ExitCode::Timeout, true), ExitCode::Timeout);
        assert_eq!(
            final_exit_code(ExitCode::Mismatch, true),
            ExitCode::Mismatch
        );
        assert_eq!(
            final_exit_code(ExitCode::Incomparable, true),
            ExitCode::Incomparable
        );
    }

    #[test]
    fn error_classification_matches_contract() {
        assert_eq!(
            classify_error("unknown option '--nope' (see --help)").code,
            "usage_unknown_option"
        );
        assert_eq!(
            classify_error("--db needs a value (see --help)").code,
            "usage_missing_value"
        );
        assert_eq!(
            classify_error("--select failed while running on the baseline: string or blob too big")
                .code,
            code::SQLITE_TOOBIG
        );
        assert_eq!(
            classify_error("--ignore-sql-warning expects a SQL warning code").code,
            code::USAGE_SQL_WARNING
        );
        assert_eq!(
            classify_error("--select: the SELECT names the candidate index 'idx' in INDEXED BY")
                .code,
            "indexed_by_rejected"
        );
    }

    #[test]
    fn json_stderr_keeps_progress_and_formats_error_with_hint() {
        let raw = concat!(
            "progress: 1/10\n",
            "error: --select: the statement is not allowed here: not authorized\n",
            "hint: the SELECT and CREATE INDEX files may be swapped\n",
        );
        let formatted = format_json_stderr(raw, ExitCode::Rejected);
        let lines: Vec<&str> = formatted.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "progress: 1/10");
        let parsed: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(parsed["schema_version"], 2);
        assert_eq!(parsed["exit_code"], 1);
        assert_eq!(parsed["error"]["code"], "statement_rejected");
        assert_eq!(
            parsed["error"]["hint"],
            "the SELECT and CREATE INDEX files may be swapped"
        );
    }
}
