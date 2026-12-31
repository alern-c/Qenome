pub mod args;
pub mod control;
pub mod sql_input;
pub mod usage_text;

use std::fmt::Write as _;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::compare::pair::{Inputs, RowBuffers, compute, open_error_message};
use crate::compare::timing::DEFAULT_PROGRESS_INTERVAL_NS;
use crate::compare::verdict::comparison_exit_code;
use crate::contract::ExitCode;
use crate::engine::db::SnapshotError;
use crate::engine::result::write_escaped_text;
use crate::engine::sandbox::{PrepareError, WorkDir, default_temp_parent, prepare_copies};
use crate::report::human::write_human_summary;
use crate::report::json::write_json_report;
use crate::report::kv::write_summary as write_kv_summary;
use crate::report::model::{Header, Report};
use crate::sqlite::{libversion, sourceid};

use self::args::{
    Format, VERSION, file_error_message, io_error_message, looks_like_sql, missing_required,
    parse_args, read_sql_file, report_parse_error, write_usage, write_version,
};
use self::control::{
    cancellation, clear_signals, final_exit_code, format_json_stderr, install_signal_handlers,
    report_interrupted, signal_pending,
};
use self::sql_input::load_select;

#[derive(Default)]
pub struct Context<'a> {
    pub temp_parent: Option<&'a str>,
    pub stdin: Option<&'a mut dyn Read>,
}

struct SignalGuard;

impl Drop for SignalGuard {
    fn drop(&mut self) {
        clear_signals();
    }
}

pub fn argv_requests_json(argv: &[String]) -> bool {
    if argv.len() > 1 && argv[1] == "skill" {
        return false;
    }
    let mut wants = false;
    let mut index = 1usize;
    while index < argv.len() {
        let arg = &argv[index];
        if arg == "--" {
            break;
        }
        if arg == "--format=json" {
            wants = true;
            index += 1;
            continue;
        }
        if arg == "--format" {
            if let Some(next) = argv.get(index + 1)
                && next == "json"
            {
                wants = true;
            }
            index += 2;
            continue;
        }
        index += 1;
    }
    wants
}

pub fn run(
    argv: &[String],
    context: Context<'_>,
    stdout: &mut String,
    stderr: &mut String,
) -> ExitCode {
    let json_errors = argv_requests_json(argv);
    let mut captured_stderr = String::new();
    let code = run_captured(argv, context, stdout, &mut captured_stderr);
    if json_errors {
        stderr.push_str(&format_json_stderr(&captured_stderr, code));
    } else {
        stderr.push_str(&captured_stderr);
    }
    code
}

fn run_captured(
    argv: &[String],
    context: Context<'_>,
    stdout: &mut String,
    stderr: &mut String,
) -> ExitCode {
    install_signal_handlers();
    let _guard = SignalGuard;

    let args = match parse_args(argv) {
        Ok(parsed) => parsed,
        Err(failure) => {
            report_parse_error(stderr, &failure);
            return ExitCode::Usage;
        }
    };

    if args.help {
        write_usage(stdout);
        return ExitCode::Ok;
    }

    if args.version {
        write_version(stdout);
        return ExitCode::Ok;
    }

    let missing = missing_required(&args);
    if !missing.is_empty() {
        if missing.len() == 3 {
            let _ = writeln!(stderr, "{}", usage_text::USAGE_LINE);
            let _ = writeln!(stderr, "{}", usage_text::D1_USAGE_LINE);
        }
        stderr.push_str("error: missing: ");
        for (position, name) in missing.iter().enumerate() {
            if position != 0 {
                stderr.push_str(", ");
            }
            stderr.push_str(name);
        }
        stderr.push_str(" (see --help)\n");
        return ExitCode::Usage;
    }

    let database_path = args.db.as_deref().unwrap();
    let index_path = args.index_sql.as_deref().unwrap();

    let Some(loaded_select) = load_select(
        context.stdin,
        args.sql.as_deref(),
        args.select.as_deref(),
        stderr,
    ) else {
        return ExitCode::Rejected;
    };

    let index_sql = match read_sql_file(Path::new(index_path)) {
        Ok(sql) => sql,
        Err(err) => {
            let _ = write!(
                stderr,
                "error: cannot read --index-sql file '{index_path}': {}",
                file_error_message(&err)
            );
            if looks_like_sql(index_path) {
                stderr.push_str(
                    "; --index-sql takes a path to a file holding the SQL, not the SQL text",
                );
            }
            stderr.push('\n');
            return ExitCode::Rejected;
        }
    };

    if signal_pending() {
        return report_interrupted(stderr);
    }

    let parent_buf: PathBuf = match context.temp_parent {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => default_temp_parent(),
    };
    let parent_display = parent_buf.to_string_lossy().into_owned();

    let work = match WorkDir::create(&parent_buf) {
        Ok(dir) => dir,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "error: cannot create a temporary directory under '{parent_display}': {}",
                io_error_message(&err)
            );
            return ExitCode::Rejected;
        }
    };

    let mut cleanup_failed = false;
    let code = (|| {
        if let Err(err) = prepare_copies(Path::new(database_path), &work, true) {
            return report_prepare_error(database_path, err, stderr, &mut cleanup_failed);
        }

        if signal_pending() {
            return report_interrupted(stderr);
        }

        let ignored_refs: Vec<&str> = args
            .ignore_sql_warnings
            .iter()
            .map(String::as_str)
            .collect();
        let inputs = Inputs {
            database_path,
            baseline_path: work.baseline_path(),
            variant_path: work.variant_path(),
            d1_binding: None,
            unapplied_migrations: None,
            select_path: &loaded_select.label,
            index_path,
            select_sql: &loaded_select.sql,
            index_sql: &index_sql,
            binds: &args.binds,
            timeout_ms: args.timeout_ms,
            runs: args.runs,
            scale_step: false,
            sql_warnings: args.sql_warnings,
            ignore_sql_warnings: &ignored_refs,
            progress_interval_ns: DEFAULT_PROGRESS_INTERVAL_NS,
        };

        let mut rows = RowBuffers::new();
        let mut pair_stderr = Vec::new();
        let computed = match compute(
            &inputs,
            &mut rows,
            &work,
            cancellation(),
            &mut pair_stderr,
            &mut cleanup_failed,
        ) {
            Ok(value) => value,
            Err(exit_code) => {
                stderr.push_str(&String::from_utf8_lossy(&pair_stderr));
                return exit_code;
            }
        };
        if !pair_stderr.is_empty() {
            stderr.push_str(&String::from_utf8_lossy(&pair_stderr));
        }

        let exit_code = comparison_exit_code(computed.outcome.verdict);
        let header = Header {
            database_path,
            select_path: &loaded_select.label,
            write_path: None,
            index_path,
            work_parent: &parent_display,
            sqlite_version: libversion(),
            sqlite_source_id: sourceid(),
            qenome_version: VERSION,
            binds: &args.binds,
            show_binds: args.show_binds,
            show_rows: args.show_rows,
            exit_code: exit_code.as_u8(),
            d1: None,
            seed: None,
        };
        let report = Report::from_pair(&computed.report);
        match args.format {
            Format::Human => {
                write_human_summary(
                    stdout,
                    &header,
                    &computed.before,
                    &computed.after,
                    &computed.outcome,
                    &report,
                );
            }
            Format::Kv => {
                write_kv_summary(
                    stdout,
                    &header,
                    &computed.before,
                    &computed.after,
                    &computed.outcome,
                    &report,
                );
            }
            Format::Json => {
                if write_json_report(
                    stdout,
                    &header,
                    &computed.before,
                    &computed.after,
                    &computed.outcome,
                    &report,
                )
                .is_err()
                {
                    stderr.push_str("error: the summary could not be written\n");
                    return ExitCode::Rejected;
                }
            }
        }
        exit_code
    })();

    let work_path_display = work.path().display().to_string();
    if let Err(err) = work.remove() {
        cleanup_failed = true;
        let _ = writeln!(
            stderr,
            "error: the temporary directory '{work_path_display}' could not be removed: {err}"
        );
    }

    final_exit_code(code, cleanup_failed)
}

fn report_prepare_error(
    database_path: &str,
    err: PrepareError,
    stderr: &mut String,
    cleanup_failed: &mut bool,
) -> ExitCode {
    match err {
        PrepareError::OpenSource(open_err) => {
            let _ = writeln!(
                stderr,
                "error: cannot open '{database_path}' read-only: {}",
                open_error_message(open_err)
            );
        }
        PrepareError::Snapshot(SnapshotError::SourceBusy(detail)) => {
            let _ = write!(
                stderr,
                "error: cannot copy '{database_path}': the database is locked by another connection: "
            );
            write_escaped_text(stderr, detail.as_bytes());
            stderr.push('\n');
        }
        PrepareError::Snapshot(SnapshotError::SnapshotFailed(detail)) => {
            let _ = write!(
                stderr,
                "error: cannot copy '{database_path}' into the temporary directory: "
            );
            write_escaped_text(stderr, detail.as_bytes());
            stderr.push('\n');
        }
        PrepareError::CloseSource(_) => {
            *cleanup_failed = true;
            stderr.push_str("error: the database connection could not be closed: close failed\n");
        }
        PrepareError::CopyVariant(io_err) => {
            let _ = writeln!(
                stderr,
                "error: cannot copy the baseline to the variant: {io_err}"
            );
        }
    }
    ExitCode::Rejected
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{Context, run};
    use crate::contract::ExitCode;
    use crate::engine::db::create_test_database;
    use crate::sqlite::test_lock;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    fn unique_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("qenome-rust-cli-{pid}-{id}-{label}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn help_version_and_usage_errors_match_zig() {
        let mut stdout = String::new();
        let mut stderr = String::new();
        assert_eq!(
            run(
                &argv(&["qenome"]),
                Context::default(),
                &mut stdout,
                &mut stderr
            ),
            ExitCode::Usage
        );
        assert!(stdout.is_empty());
        assert!(stderr.starts_with("usage: qenome <DB> <SELECT_FILE> <INDEX_FILE> [options]\n"));
        assert!(stderr.contains("error: missing:"));

        stdout.clear();
        stderr.clear();
        assert_eq!(
            run(
                &argv(&["qenome", "--version"]),
                Context::default(),
                &mut stdout,
                &mut stderr
            ),
            ExitCode::Ok
        );
        assert_eq!(stdout, format!("qenome {}\n", env!("CARGO_PKG_VERSION")));
        assert!(stderr.is_empty());

        stdout.clear();
        stderr.clear();
        assert_eq!(
            run(
                &argv(&["qenome", "--help"]),
                Context::default(),
                &mut stdout,
                &mut stderr
            ),
            ExitCode::Ok
        );
        assert!(stdout.starts_with("usage: qenome"));
        assert!(stderr.is_empty());

        stdout.clear();
        stderr.clear();
        assert_eq!(
            run(
                &argv(&["qenome", "--nope", "--format", "json"]),
                Context::default(),
                &mut stdout,
                &mut stderr
            ),
            ExitCode::Usage
        );
        assert!(stdout.is_empty());
        let parsed: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
        assert_eq!(parsed["schema_version"], 2);
        assert_eq!(parsed["exit_code"], 2);
        assert_eq!(parsed["error"]["code"], "usage_unknown_option");

        let usage_cases: &[(&[&str], &str)] = &[
            (
                &["qenome", "--runs", "1001"],
                "error: --runs expects an integer from 0 to 1000\n",
            ),
            (
                &["qenome", "--format", "JSON"],
                "error: --format expects human, kv or json\n",
            ),
            (
                &["qenome", "--timeout-ms", "nope"],
                "error: --timeout-ms expects a non-negative integer\n",
            ),
            (
                &["qenome", "--db=", "s.sql", "i.sql"],
                "error: --db needs a value (see --help)\n",
            ),
            (
                &["qenome", "--db", "a", "--db", "b"],
                "error: --db was given more than once (see --help)\n",
            ),
            (
                &["qenome", "--bind", "1:null:extra"],
                "error: --bind expects <N>:<TYPE>[:<VALUE>]",
            ),
            (
                &["qenome", "--select", "s.sql", "--sql", "SELECT 1"],
                "error: --sql replaces the SELECT file",
            ),
            (
                &["qenome", "--ignore-sql-warning", "nope"],
                "error: --ignore-sql-warning expects a SQL warning code",
            ),
        ];
        for &(case_argv, expected_prefix) in usage_cases {
            stdout.clear();
            stderr.clear();
            assert_eq!(
                run(
                    &argv(case_argv),
                    Context::default(),
                    &mut stdout,
                    &mut stderr
                ),
                ExitCode::Usage
            );
            assert!(stdout.is_empty());
            assert!(
                stderr.starts_with(expected_prefix),
                "for {case_argv:?}, expected prefix {expected_prefix:?}, got {stderr:?}"
            );
        }
    }

    #[test]
    fn single_select_comparison_runs_human_kv_json_sql_and_stdin() {
        let _guard = test_lock();
        let dir = unique_dir("single");
        let db_path = dir.join("app.db");
        let select_path = dir.join("select.sql");
        let index_path = dir.join("index.sql");
        let work_parent = dir.join("work");
        std::fs::create_dir_all(&work_parent).unwrap();

        let mut schema = String::from("CREATE TABLE t(a INTEGER, b TEXT);\n");
        for i in 1..=200 {
            schema.push_str(&format!("INSERT INTO t VALUES ({i}, 'v{i}');\n"));
        }
        create_test_database(&db_path, &schema).unwrap();
        std::fs::write(&select_path, "SELECT a FROM t WHERE a = ?1;\n").unwrap();
        std::fs::write(&index_path, "CREATE INDEX idx_t_a ON t(a);\n").unwrap();

        let db_str = db_path.to_string_lossy().into_owned();
        let select_str = select_path.to_string_lossy().into_owned();
        let index_str = index_path.to_string_lossy().into_owned();
        let work_str = work_parent.to_string_lossy().into_owned();

        let mut stdout = String::new();
        let mut stderr = String::new();
        let code = run(
            &argv(&[
                "qenome",
                &db_str,
                &select_str,
                &index_str,
                "--bind",
                "1:int:42",
                "--runs",
                "0",
                "--format",
                "json",
            ]),
            Context {
                temp_parent: Some(&work_str),
                stdin: None,
            },
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(code, ExitCode::Ok);
        assert!(stderr.is_empty(), "unexpected stderr: {stderr}");
        let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(parsed["verdict"], "improved");
        assert_eq!(parsed["result"], "match");
        assert_eq!(parsed["plan_changed"], true);

        stdout.clear();
        stderr.clear();
        let mut stdin = Cursor::new(b"SELECT a FROM t WHERE a = 42;\n".to_vec());
        let stdin_code = run(
            &argv(&[
                "qenome", &db_str, "-", &index_str, "--runs", "0", "--format", "kv",
            ]),
            Context {
                temp_parent: Some(&work_str),
                stdin: Some(&mut stdin),
            },
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(stdin_code, ExitCode::Ok);
        assert!(stdout.contains("select: -\n"));
        assert!(stdout.contains("verdict: improved\n"));
        assert!(stderr.is_empty());

        stdout.clear();
        stderr.clear();
        let inline_code = run(
            &argv(&[
                "qenome",
                &db_str,
                "--sql",
                "SELECT a FROM t WHERE a = 42",
                &index_str,
                "--runs",
                "0",
            ]),
            Context {
                temp_parent: Some(&work_str),
                stdin: None,
            },
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(inline_code, ExitCode::Ok);
        assert!(stdout.contains("verdict       improved:"));
        assert!(stderr.is_empty());
        assert_eq!(std::fs::read_dir(&work_parent).unwrap().count(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
