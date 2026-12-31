pub mod args;
pub mod control;
pub mod sql_input;
pub mod suggest_cmd;
pub mod usage_text;

use std::fmt::Write as _;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use crate::compare::pair::{Inputs, RowBuffers, compute, open_error_message};
use crate::compare::timing::DEFAULT_PROGRESS_INTERVAL_NS;
use crate::compare::warnings::PendingMigrations;
use crate::contract::{CommandName, ExitCode};
use crate::d1::{self, LOCAL_ENGINE_SQLITE_VERSION};
use crate::engine::db::SnapshotError;
use crate::engine::result::write_escaped_text;
use crate::engine::sandbox::{
    PrepareError, WorkDir, copy_baseline_to_variant, default_temp_parent, prepare_copies,
};
use crate::report::human::write_human_summary;
use crate::report::json::write_json_report;
use crate::report::model::{D1, Header, Report, Seed, SeedTable};
use crate::seed::{self, SeedApplyError, SeedLoadError};
use crate::sqlite::{libversion, sourceid};

use self::args::{
    Command, CompareArgs, DbTarget, Format, SuggestArgs, VERSION, detect_command,
    file_error_message, io_error_message, looks_like_sql, parse_command, read_sql_file,
    write_usage, write_version,
};
use self::control::{
    cancel_flag, cancellation, clear_signals, final_exit_code, format_json_stderr,
    install_signal_handlers, report_interrupted, signal_pending,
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
    let command_hint = detect_command(argv);
    let mut captured_stderr = String::new();
    let code = run_captured(argv, context, stdout, &mut captured_stderr);
    if json_errors && stdout.is_empty() && !captured_stderr.is_empty() {
        stderr.push_str(&format_json_stderr(&captured_stderr, command_hint, code));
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

    let command = match parse_command(argv) {
        Ok(parsed) => parsed,
        Err(err) => {
            let _ = writeln!(stderr, "error: {}", err.message);
            if let Some(hint) = err.hint {
                let _ = writeln!(stderr, "hint: {hint}");
            }
            return ExitCode::Usage;
        }
    };

    match command {
        Command::NoArgsHelp | Command::Help => {
            write_usage(stdout);
            ExitCode::Ok
        }
        Command::Version => {
            write_version(stdout);
            ExitCode::Ok
        }
        Command::Skill(skill_argv) => {
            let refs: Vec<&str> = skill_argv.iter().map(String::as_str).collect();
            let home = std::env::var("HOME").ok();
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let mut out_bytes = Vec::new();
            let mut err_bytes = Vec::new();
            let code = match context.stdin {
                Some(reader) => {
                    let mut buf = BufReader::new(reader);
                    crate::skill::run(
                        &refs,
                        home.as_deref(),
                        Some(&mut buf),
                        &cwd,
                        &mut out_bytes,
                        &mut err_bytes,
                    )
                }
                None => crate::skill::run(
                    &refs,
                    home.as_deref(),
                    None,
                    &cwd,
                    &mut out_bytes,
                    &mut err_bytes,
                ),
            };
            stdout.push_str(&String::from_utf8_lossy(&out_bytes));
            stderr.push_str(&String::from_utf8_lossy(&err_bytes));
            code
        }
        Command::Compare(args) => run_compare(&args, context, stdout, stderr),
        Command::Suggest(args) => run_suggest(&args, context, stdout, stderr),
        Command::Rank(_) | Command::Audit(_) | Command::Migration(_) | Command::Record(_) => {
            stderr.push_str("error: this subcommand is wired in Phase 3\n");
            ExitCode::Rejected
        }
    }
}

pub(crate) struct ResolvedTarget {
    pub database_path: PathBuf,
    pub database_display: String,
    pub d1_binding: Option<String>,
    pub d1_config_path: Option<String>,
    pub d1_database_id: Option<String>,
    pub d1_local_path: Option<String>,
    pub unapplied_migrations: Option<PendingMigrations>,
}

impl ResolvedTarget {
    pub fn as_d1(&self) -> Option<D1<'_>> {
        Some(D1 {
            binding: self.d1_binding.as_deref()?,
            config_path: self.d1_config_path.as_deref()?,
            database_id: self.d1_database_id.as_deref()?,
            local_path: self.d1_local_path.as_deref()?,
            sqlite_version: LOCAL_ENGINE_SQLITE_VERSION,
        })
    }
}

pub(crate) fn resolve_db_target(
    target: &DbTarget,
    stderr: &mut String,
) -> Result<ResolvedTarget, ExitCode> {
    if let Some(binding) = target.d1.as_deref() {
        let base_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        match d1::resolve(&base_dir, binding, target.config.as_deref()) {
            d1::Outcome::Resolved(resolved) => {
                let pending = d1::migrations::find(
                    &resolved.config_path,
                    &resolved.migrations_dir,
                    &resolved.migrations_table,
                    &resolved.local_path,
                    &resolved.binding,
                )
                .map(|p| PendingMigrations {
                    binding: p.binding,
                    names: p.names,
                });
                let local_str = resolved.local_path.to_string_lossy().into_owned();
                let config_str = resolved.config_path.to_string_lossy().into_owned();
                return Ok(ResolvedTarget {
                    database_path: resolved.local_path,
                    database_display: local_str.clone(),
                    d1_binding: Some(resolved.binding),
                    d1_config_path: Some(config_str),
                    d1_database_id: Some(resolved.database_id),
                    d1_local_path: Some(local_str),
                    unapplied_migrations: pending,
                });
            }
            d1::Outcome::Failure(failure) => {
                report_d1_failure(&failure, stderr);
                return Err(ExitCode::Incomparable);
            }
        }
    }
    let db = target.db.as_deref().unwrap_or("");
    Ok(ResolvedTarget {
        database_path: PathBuf::from(db),
        database_display: db.to_string(),
        d1_binding: None,
        d1_config_path: None,
        d1_database_id: None,
        d1_local_path: None,
        unapplied_migrations: None,
    })
}

fn report_d1_failure(failure: &d1::Failure, stderr: &mut String) {
    let msg = match failure.kind {
        d1::Kind::ConfigNotFound => format!(
            "no wrangler config found for --d1 '{}' (checked wrangler.toml, wrangler.jsonc, wrangler.json)",
            failure.binding
        ),
        d1::Kind::ConfigAmbiguous => format!(
            "more than one wrangler config found ({}); pass --config",
            failure.detail
        ),
        d1::Kind::ConfigUnreadable => format!(
            "cannot read the wrangler config '{}': {}",
            failure.config_path, failure.detail
        ),
        d1::Kind::ConfigUnsupported => format!(
            "the wrangler config '{}' must name a .toml, .jsonc, or .json file",
            failure.config_path
        ),
        d1::Kind::ConfigInvalid => format!(
            "cannot use the wrangler config '{}': {}",
            failure.config_path, failure.detail
        ),
        d1::Kind::BindingNotFound => format!(
            "no top-level d1_databases binding named '{}' in '{}' ({})",
            failure.binding, failure.config_path, failure.detail
        ),
        d1::Kind::BindingAmbiguous => format!(
            "more than one d1_databases binding named '{}' in '{}' ({})",
            failure.binding, failure.config_path, failure.detail
        ),
        d1::Kind::DatabaseIdMissing => format!(
            "binding '{}' in '{}' has no database_id and no preview_database_id",
            failure.binding, failure.config_path
        ),
        d1::Kind::LocalFileMissing => format!(
            "no local D1 database found at '{}' for binding '{}'",
            failure.local_path, failure.binding
        ),
        d1::Kind::LocalFileUnreadable => format!(
            "cannot open the local D1 database '{}': {}",
            failure.local_path, failure.detail
        ),
    };
    let _ = writeln!(stderr, "error: {msg}");
}

pub(crate) fn load_seed_spec(
    seed_path: Option<&str>,
    stderr: &mut String,
) -> Result<Option<seed::Spec>, ExitCode> {
    let Some(path) = seed_path else {
        return Ok(None);
    };
    match seed::load(Path::new(path)) {
        Ok(spec) => Ok(Some(spec)),
        Err(SeedLoadError::Unreadable(msg) | SeedLoadError::Invalid(msg)) => {
            let _ = writeln!(stderr, "error: {msg}");
            Err(ExitCode::Rejected)
        }
    }
}

pub(crate) fn apply_seed_to_sandbox(
    work: &WorkDir,
    seed_spec: Option<&seed::Spec>,
    make_variant: bool,
    stderr: &mut String,
) -> Result<(), ExitCode> {
    if let Some(spec) = seed_spec {
        if let Err(err) = seed::apply(work.baseline_path(), spec, cancel_flag()) {
            return match err {
                SeedApplyError::Interrupted => Err(report_interrupted(stderr)),
                SeedApplyError::Invalid(msg) | SeedApplyError::ApplyFailed(msg) => {
                    let _ = writeln!(stderr, "error: {msg}");
                    Err(ExitCode::Rejected)
                }
            };
        }
        if make_variant {
            let _ = std::fs::remove_file(work.variant_path());
            if let Err(io_err) = copy_baseline_to_variant(work.baseline_path(), work.variant_path())
            {
                let _ = writeln!(
                    stderr,
                    "error: cannot copy the baseline to the variant: {io_err}"
                );
                return Err(ExitCode::Rejected);
            }
        }
    }
    Ok(())
}

fn run_compare(
    args: &CompareArgs,
    context: Context<'_>,
    stdout: &mut String,
    stderr: &mut String,
) -> ExitCode {
    if args.manifest.is_some() {
        stderr.push_str("error: compare --manifest is wired in Phase 3\n");
        return ExitCode::Rejected;
    }

    let resolved = match resolve_db_target(&args.target, stderr) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let seed_spec = match load_seed_spec(args.seed_data.as_deref(), stderr) {
        Ok(s) => s,
        Err(code) => return code,
    };

    let (sql_label, sql_text, write_path) = if let Some(wp) = args.write.as_deref() {
        match read_sql_file(Path::new(wp)) {
            Ok(text) => (wp.to_string(), text, Some(wp)),
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "error: cannot read --write file '{wp}': {}",
                    file_error_message(&err)
                );
                return ExitCode::Rejected;
            }
        }
    } else {
        let Some(loaded) = load_select(
            context.stdin,
            args.sql.as_deref(),
            args.select.as_deref(),
            stderr,
        ) else {
            return ExitCode::Rejected;
        };
        (loaded.label, loaded.sql, None)
    };

    let index_path = args.index_sql.as_deref().unwrap_or("");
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
        if let Err(err) = prepare_copies(&resolved.database_path, &work, seed_spec.is_none()) {
            return report_prepare_error(
                &resolved.database_display,
                err,
                stderr,
                &mut cleanup_failed,
            );
        }
        if let Err(code) = apply_seed_to_sandbox(&work, seed_spec.as_ref(), true, stderr) {
            return code;
        }
        if signal_pending() {
            return report_interrupted(stderr);
        }

        let inputs = Inputs {
            command_name: "compare",
            database_path: &resolved.database_display,
            baseline_path: work.baseline_path(),
            variant_path: work.variant_path(),
            d1_binding: resolved.d1_binding.as_deref(),
            unapplied_migrations: resolved.unapplied_migrations.clone(),
            select_path: &sql_label,
            write_path,
            index_path,
            select_sql: &sql_text,
            index_sql: &index_sql,
            binds: &args.binds,
            timeout_ms: args.timeout_ms,
            runs: args.runs,
            has_seed_data: seed_spec.is_some(),
            max_write_increase: args.max_write_increase,
            allow_small_tables: &args.allow_small_tables,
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

        let exit_code = computed.report.judgement.verdict.exit_code();
        let seed_tables: Vec<SeedTable<'_>> = seed_spec
            .as_ref()
            .map(|s| {
                s.tables
                    .iter()
                    .map(|t| SeedTable {
                        table: &t.name,
                        rows: t.rows,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let seed_model = seed_spec.as_ref().map(|s| Seed {
            path: &s.path,
            seed: s.seed,
            rows: s.total_rows(),
            tables: &seed_tables,
        });

        let header = Header {
            command: CommandName::Compare,
            database_path: &resolved.database_display,
            select_path: &sql_label,
            write_path,
            index_path,
            work_parent: &parent_display,
            sqlite_version: libversion(),
            sqlite_source_id: sourceid(),
            qenome_version: VERSION,
            binds: &args.binds,
            show_binds: args.show_binds,
            show_rows: args.show_rows,
            exit_code: exit_code.as_u8(),
            d1: resolved.as_d1(),
            seed: seed_model,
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

fn run_suggest(
    args: &SuggestArgs,
    context: Context<'_>,
    stdout: &mut String,
    stderr: &mut String,
) -> ExitCode {
    if args.manifest.is_some() {
        stderr.push_str("error: suggest --manifest is wired in Phase 3\n");
        return ExitCode::Rejected;
    }

    let resolved = match resolve_db_target(&args.target, stderr) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let seed_spec = match load_seed_spec(args.seed_data.as_deref(), stderr) {
        Ok(s) => s,
        Err(code) => return code,
    };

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
        if let Err(err) = prepare_copies(&resolved.database_path, &work, false) {
            return report_prepare_error(
                &resolved.database_display,
                err,
                stderr,
                &mut cleanup_failed,
            );
        }
        if let Err(code) = apply_seed_to_sandbox(&work, seed_spec.as_ref(), false, stderr) {
            return code;
        }
        suggest_cmd::run_single_suggest(
            args,
            &resolved.database_display,
            resolved.as_d1().as_ref(),
            resolved.unapplied_migrations.as_ref(),
            seed_spec.as_ref(),
            &work,
            &parent_display,
            context.stdin,
            stdout,
            stderr,
            &mut cleanup_failed,
        )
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

pub(crate) fn report_prepare_error(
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
        let dir = std::env::temp_dir().join(format!("qenome-rust-v3-{pid}-{id}-{label}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn no_args_shows_help_exit_0_and_legacy_syntax_exits_2() {
        let mut stdout = String::new();
        let mut stderr = String::new();
        assert_eq!(
            run(
                &argv(&["qenome"]),
                Context::default(),
                &mut stdout,
                &mut stderr
            ),
            ExitCode::Ok
        );
        assert!(stdout.contains("qenome suggest --d1 DEMO_DB select.sql"));
        assert!(stderr.is_empty());

        stdout.clear();
        stderr.clear();
        assert_eq!(
            run(
                &argv(&[
                    "qenome",
                    "app.db",
                    "select.sql",
                    "index.sql",
                    "--format",
                    "json"
                ]),
                Context::default(),
                &mut stdout,
                &mut stderr
            ),
            ExitCode::Usage
        );
        assert!(stdout.is_empty());
        let parsed: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
        assert_eq!(parsed["schema_version"], 3);
        assert!(parsed["command"].is_null());
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["exit_code"], 2);
    }

    #[test]
    fn seed_data_eliminates_data_too_small_and_allow_small_table_unlocks_small_db() {
        let _guard = test_lock();
        let dir = unique_dir("seed-proof");
        let db_path = dir.join("small.db");
        let select_path = dir.join("select.sql");
        let index_path = dir.join("index.sql");
        let seed_path = dir.join("seed.json");
        let work_parent = dir.join("work");
        std::fs::create_dir_all(&work_parent).unwrap();

        create_test_database(
            &db_path,
            "CREATE TABLE events(id INTEGER PRIMARY KEY, user_id INTEGER, status TEXT);\
             WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 100)\
             INSERT INTO events SELECT x, x % 20, 'ok' FROM c;",
        )
        .unwrap();
        std::fs::write(&select_path, "SELECT id FROM events WHERE user_id = 7;\n").unwrap();
        std::fs::write(&index_path, "CREATE INDEX idx_user ON events(user_id);\n").unwrap();
        std::fs::write(
            &seed_path,
            r#"{"seed": 42, "tables": {"events": {"rows": 1500, "columns": {"id": {"kind": "sequence"}, "user_id": {"kind": "uniform", "values": [1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20]}, "status": {"kind": "fixed", "value": "ok"}}}}}"#,
        )
        .unwrap();

        let db_str = db_path.to_string_lossy().into_owned();
        let sel_str = select_path.to_string_lossy().into_owned();
        let idx_str = index_path.to_string_lossy().into_owned();
        let seed_str = seed_path.to_string_lossy().into_owned();
        let work_str = work_parent.to_string_lossy().into_owned();

        let mut stdout = String::new();
        let mut stderr = String::new();
        let small_code = run(
            &argv(&[
                "qenome", "compare", &db_str, &sel_str, &idx_str, "--runs", "0", "--format", "json",
            ]),
            Context {
                temp_parent: Some(&work_str),
                stdin: None,
            },
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(small_code, ExitCode::Incomparable);
        let small_json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(small_json["schema_version"], 3);
        assert_eq!(small_json["command"], "compare");
        assert_eq!(small_json["ok"], false);
        assert_eq!(small_json["verdict"], "not-judged");
        assert_eq!(small_json["exit_code"], 4);

        stdout.clear();
        stderr.clear();
        let allowed_code = run(
            &argv(&[
                "qenome",
                "compare",
                &db_str,
                &sel_str,
                &idx_str,
                "--allow-small-table",
                "events",
                "--allow-small-table",
                "ghost_table",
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
        assert_eq!(allowed_code, ExitCode::Ok);
        let allowed_json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(allowed_json["verdict"], "improved");
        assert_eq!(allowed_json["allowed_small_tables"][0], "events");
        let warns = allowed_json["warnings"].as_array().unwrap();
        assert!(warns.iter().any(|w| w["code"] == "data_too_small"));
        assert!(
            warns
                .iter()
                .any(|w| w["code"] == "allow_small_table_unknown")
        );

        stdout.clear();
        stderr.clear();
        let seeded_code = run(
            &argv(&[
                "qenome",
                "compare",
                &db_str,
                &sel_str,
                &idx_str,
                "--seed-data",
                &seed_str,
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
        assert_eq!(seeded_code, ExitCode::Ok);
        let seeded_json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(seeded_json["verdict"], "improved");
        assert_eq!(seeded_json["seed_data"]["rows"], 1500);
        let seed_warns = seeded_json["warnings"].as_array().unwrap();
        assert!(!seed_warns.iter().any(|w| w["code"] == "data_too_small"));
        assert!(!seed_warns.iter().any(|w| w["code"] == "no_analyze_stats"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_compare_guard_limits_incomplete_and_suggest_work_end_to_end() {
        let _guard = test_lock();
        let dir = unique_dir("write-suggest");
        let db_path = dir.join("app.db");
        let write_path = dir.join("update.sql");
        let select_path = dir.join("select.sql");
        let index_path = dir.join("index.sql");
        let work_parent = dir.join("work");
        std::fs::create_dir_all(&work_parent).unwrap();

        create_test_database(
            &db_path,
            "CREATE TABLE events(id INTEGER PRIMARY KEY, user_id INTEGER, status TEXT);\
             WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1200)\
             INSERT INTO events SELECT x, x % 50, 'open' FROM c;",
        )
        .unwrap();
        std::fs::write(
            &write_path,
            "UPDATE events SET status = 'closed' WHERE id = 1 RETURNING id, status;\n",
        )
        .unwrap();
        std::fs::write(&select_path, "SELECT id FROM events WHERE user_id = 7;\n").unwrap();
        std::fs::write(&index_path, "CREATE INDEX idx_status ON events(status);\n").unwrap();

        let db_str = db_path.to_string_lossy().into_owned();
        let write_str = write_path.to_string_lossy().into_owned();
        let sel_str = select_path.to_string_lossy().into_owned();
        let idx_str = index_path.to_string_lossy().into_owned();
        let work_str = work_parent.to_string_lossy().into_owned();

        let mut stdout = String::new();
        let mut stderr = String::new();
        let missing_write_flag = run(
            &argv(&[
                "qenome", "compare", &db_str, &write_str, &idx_str, "--format", "json",
            ]),
            Context {
                temp_parent: Some(&work_str),
                stdin: None,
            },
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(missing_write_flag, ExitCode::Rejected);
        assert!(stdout.is_empty());
        let err_json: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
        assert_eq!(err_json["error"]["code"], "write_flag_required");

        stdout.clear();
        stderr.clear();
        let write_ok = run(
            &argv(&[
                "qenome", "compare", &db_str, "--write", &write_str, &idx_str, "--runs", "0",
                "--format", "json",
            ]),
            Context {
                temp_parent: Some(&work_str),
                stdin: None,
            },
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(write_ok, ExitCode::Ok);
        let wjson: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(wjson["verdict"], "no-effect");
        assert_eq!(wjson["write_count_incomplete"], true);
        assert!(wjson["write_count_incomplete_note"].is_string());

        stdout.clear();
        stderr.clear();
        let write_regressed = run(
            &argv(&[
                "qenome",
                "compare",
                &db_str,
                "--write",
                &write_str,
                &idx_str,
                "--max-write-increase",
                "50%",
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
        assert_eq!(write_regressed, ExitCode::Regression);
        let wrjson: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(wrjson["verdict"], "regressed");
        assert_eq!(wrjson["exit_code"], 6);
        assert_eq!(wrjson["write_increase"]["exceeded_limit"], true);

        stdout.clear();
        stderr.clear();
        let suggest_ok = run(
            &argv(&["qenome", "suggest", &db_str, &sel_str, "--format", "json"]),
            Context {
                temp_parent: Some(&work_str),
                stdin: None,
            },
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(suggest_ok, ExitCode::Ok);
        let sjson: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(sjson["schema_version"], 3);
        assert_eq!(sjson["command"], "suggest");
        assert_eq!(sjson["index_needed"], true);
        assert_eq!(sjson["recommended"], "suggested:1");

        stdout.clear();
        stderr.clear();
        let no_index = run(
            &argv(&[
                "qenome", "suggest", &db_str, "--sql", "SELECT 1", "--format", "json",
            ]),
            Context {
                temp_parent: Some(&work_str),
                stdin: None,
            },
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(no_index, ExitCode::Ok);
        let njson: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(njson["index_needed"], false);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
