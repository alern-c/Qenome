use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use serde::Serialize;

use crate::compare::pair::{CancelSignal, Cancellation};
use crate::contract::{CommandName, ExitCode, SCHEMA_VERSION, code};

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
    RECEIVED_SIGNAL.store(0, Ordering::Relaxed);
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
    if message.contains("legacy command syntax") || message.contains("has been removed") {
        return ErrorClass {
            code: "usage_legacy_command",
            hint: "Use one of the subcommands: compare, suggest, rank, audit, migration, record, or skill. Run `qenome` for examples.",
        };
    }
    if message.contains("pass --write to compare writes") {
        return ErrorClass {
            code: "write_flag_required",
            hint: "Pass --write <FILE> when comparing an INSERT, UPDATE, DELETE, or REPLACE statement.",
        };
    }
    if message.starts_with("--max-write-increase") {
        return ErrorClass {
            code: "usage_max_write_increase",
            hint: "Pass a non-negative percentage ending with '%', for example --max-write-increase 50%.",
        };
    }
    if message.starts_with("--allow-small-table") {
        return ErrorClass {
            code: "usage_allow_small_table",
            hint: "Pass a non-empty table name, for example --allow-small-table events.",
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
    if message.starts_with("suggest: the schema entry is not allowed") {
        return ErrorClass {
            code: "suggest_schema_rejected",
            hint: "Use a database whose sqlite_schema holds only plain CREATE statements, or compare a named index with `qenome compare`.",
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
    if message.starts_with("cannot read the manifest") {
        return ErrorClass {
            code: "manifest_unreadable",
            hint: "Check that the manifest path exists and is readable, then rerun.",
        };
    }
    if message.contains("the manifest") {
        return ErrorClass {
            code: "manifest_invalid",
            hint: "Fix the manifest JSON structure, paths, and binds, then rerun.",
        };
    }
    if message.starts_with("cannot read the SQL file") {
        return ErrorClass {
            code: "manifest_sql_unreadable",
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
        return ErrorClass {
            code: code::BATCH_WRITE_FAILED,
            hint: "Read the SQLite message and fix the write statement in the manifest, then rerun. The original database was not changed.",
        };
    }
    if message.contains("string or blob too big") {
        return ErrorClass {
            code: code::SQLITE_TOOBIG,
            hint: "A string or blob exceeds SQLite's length limit. Select fewer or shorter columns, then rerun.",
        };
    }
    if message.starts_with("suggest could not produce") || message.starts_with("sqlite3expert") {
        return ErrorClass {
            code: code::SUGGEST_FAILED,
            hint: "Fix the SELECT, or write a candidate CREATE INDEX file and run `qenome compare`.",
        };
    }
    if message.starts_with("no candidate index to compare") {
        return ErrorClass {
            code: "no_candidates",
            hint: "Check that the SELECT is valid, or write a candidate CREATE INDEX file and run `qenome compare`.",
        };
    }
    if message.contains("cannot read --write") {
        return ErrorClass {
            code: "write_unreadable",
            hint: "--write takes a path to a file holding one INSERT, UPDATE, DELETE, or REPLACE.",
        };
    }
    if message.contains("--write on the ") {
        return ErrorClass {
            code: "write_rejected",
            hint: "Use one INSERT, UPDATE, DELETE, or REPLACE that applies to this database.",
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
            hint: "Create the local database with `npx wrangler d1 execute <BINDING> --local --command \"SELECT 1\"`.",
        };
    }
    if message.contains("cannot open the local D1 database") {
        return ErrorClass {
            code: "d1_local_file_unreadable",
            hint: "Check that the local .sqlite file is readable, then rerun.",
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
            hint: "Fix the seed spec JSON and column definitions, then rerun.",
        };
    }
    if message.starts_with("the seed data could not") {
        return ErrorClass {
            code: "seed_data_apply_failed",
            hint: "Make every seeded value fit the column constraints, then rerun. The original database was not changed.",
        };
    }
    if message.contains("migration") && message.contains("not allowed") {
        return ErrorClass {
            code: "migration_statement_rejected",
            hint: "Use only CREATE INDEX, DROP INDEX, CREATE TABLE, and ALTER TABLE in a migration file.",
        };
    }
    if message.contains("the migration holds no statement") {
        return ErrorClass {
            code: "migration_empty",
            hint: "Write at least one allowed DDL statement in the migration file.",
        };
    }
    if message.contains("migration statement") && message.contains("failed") {
        return ErrorClass {
            code: "migration_failed",
            hint: "Fix the named DDL statement so it applies to this database, then rerun.",
        };
    }
    if message.starts_with("missing:") {
        return ErrorClass {
            code: "usage_missing",
            hint: "Pass the required inputs for this subcommand. Run `qenome --help` for usage.",
        };
    }
    if message.contains("unknown option") || message.contains("does not accept") {
        return ErrorClass {
            code: "usage_unknown_option",
            hint: "Run `qenome --help` to see supported options for each subcommand.",
        };
    }
    if message.contains("needs a value") || message.contains("missing its value") {
        return ErrorClass {
            code: "usage_missing_value",
            hint: "Provide a value for that option.",
        };
    }
    if message.contains("--format expects") {
        return ErrorClass {
            code: "usage_format",
            hint: "Use --format human or --format json.",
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
    if message.contains("cannot read --select") {
        return ErrorClass {
            code: "select_unreadable",
            hint: "--select takes a path to a file holding one SELECT. Pass --sql for inline SQL.",
        };
    }
    if message.contains("cannot read --index-sql") {
        return ErrorClass {
            code: "index_unreadable",
            hint: "--index-sql takes a path to a file holding one CREATE INDEX.",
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
    if message.contains("--select failed while running") {
        return ErrorClass {
            code: "select_failed",
            hint: "Read the SQLite message in the error and fix the SELECT.",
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
            hint: "Give each parameter exactly one --bind N:TYPE:VALUE.",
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
            hint: "Check disk space and permissions on the temporary directory, then rerun.",
        };
    }
    if message.contains("could not be removed") {
        return ErrorClass {
            code: "cleanup_failed",
            hint: "Remove the named temporary directory manually.",
        };
    }
    ErrorClass {
        code: "unclassified",
        hint: "Read the message, fix the command, and rerun. Run `qenome --help` for usage.",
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
    command: Option<&'static str>,
    ok: bool,
    exit_code: u8,
    error: JsonErrorEntry<'a>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    also: Vec<JsonErrorEntry<'a>>,
}

struct ErrorSlot {
    message: String,
    hint: Option<String>,
}

pub fn format_json_stderr(
    raw_stderr: &str,
    command: Option<CommandName>,
    exit_code: ExitCode,
) -> String {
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
        command: command.map(CommandName::as_str),
        ok: false,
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
        cancel_flag, clear_signals, final_exit_code, format_json_stderr, received_signal,
        record_signal, report_interrupted, signal_pending,
    };
    use crate::compare::pair::CancelSignal;
    use crate::contract::{CommandName, ExitCode};
    use std::sync::atomic::Ordering;

    #[test]
    fn signal_and_json_v3_error_envelope_work() {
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

        assert_eq!(final_exit_code(ExitCode::Ok, true), ExitCode::Cleanup);
        assert_eq!(
            final_exit_code(ExitCode::Mismatch, true),
            ExitCode::Mismatch
        );

        let rendered = format_json_stderr(
            "error: unknown option '--nope'\n",
            Some(CommandName::Compare),
            ExitCode::Usage,
        );
        let parsed: serde_json::Value = serde_json::from_str(rendered.trim()).unwrap();
        assert_eq!(parsed["schema_version"], 3);
        assert_eq!(parsed["command"], "compare");
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["exit_code"], 2);
        assert_eq!(parsed["error"]["code"], "usage_unknown_option");

        let null_cmd = format_json_stderr(
            "error: legacy command syntax has been removed\n",
            None,
            ExitCode::Usage,
        );
        let parsed_null: serde_json::Value = serde_json::from_str(null_cmd.trim()).unwrap();
        assert_eq!(parsed_null["schema_version"], 3);
        assert!(parsed_null["command"].is_null());
        assert_eq!(parsed_null["ok"], false);
        assert_eq!(parsed_null["exit_code"], 2);
    }
}
