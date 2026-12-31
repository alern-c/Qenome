use std::fmt::Write as _;
use std::path::Path;

use serde::Serialize;

use crate::cli::args::{Format, SuggestArgs, VERSION};
use crate::cli::control::{cancellation, report_interrupted, signal_pending};
use crate::cli::sql_input::load_select;
use crate::compare::pair::{Inputs, QuerySession, RowBuffers, compute, measure};
use crate::compare::timing::DEFAULT_PROGRESS_INTERVAL_NS;
use crate::compare::verdict::{ResultState, Side};
use crate::compare::warnings::PendingMigrations;
use crate::contract::{
    CommandName, ExitCode, LOCAL_MEASUREMENT_NOTE, SCHEMA_VERSION, Verdict, code,
};
use crate::engine::db::{Db, StepControl};
use crate::engine::sandbox::{WorkDir, copy_baseline_to_variant};
use crate::report::json::{JsonStyle, write_json_to};
use crate::report::model::{D1, Header, Report, Seed, SeedTable};
use crate::seed;
use crate::sqlite::{libversion, sourceid};
use crate::suggest::{self, Generated, LABEL_PREFIX, MAX_STATEMENTS, Query, SchemaInspection};

#[allow(clippy::too_many_arguments)]
pub fn run_single_suggest(
    args: &SuggestArgs,
    database_display: &str,
    d1_info: Option<&D1<'_>>,
    unapplied_migrations: Option<&PendingMigrations>,
    seed_spec: Option<&seed::Spec>,
    work: &WorkDir,
    work_parent: &str,
    stdin: Option<&mut dyn std::io::Read>,
    stdout: &mut String,
    stderr: &mut String,
    cleanup_failed: &mut bool,
) -> ExitCode {
    let Some(loaded_select) =
        load_select(stdin, args.sql.as_deref(), args.select.as_deref(), stderr)
    else {
        return ExitCode::Rejected;
    };

    if signal_pending() {
        return report_interrupted(stderr);
    }

    let mut check_db = match Db::open_read_only(work.baseline_path()) {
        Ok(db) => db,
        Err(_) => {
            stderr.push_str("error: cannot open the baseline database read-only\n");
            return ExitCode::Rejected;
        }
    };
    match suggest::inspect_schema(&mut check_db) {
        Ok(SchemaInspection::Ok) => {}
        Ok(SchemaInspection::Rejected(rej)) => {
            let _ = writeln!(
                stderr,
                "error: suggest: the schema entry is not allowed: '{}' ({})",
                rej.name, rej.reason
            );
            return ExitCode::Rejected;
        }
        Err(_) => {
            stderr.push_str("error: suggest could not inspect the database schema\n");
            return ExitCode::Rejected;
        }
    }

    let generated = suggest::generate(
        work.baseline_path(),
        &[Query {
            label: &loaded_select.label,
            sql: &loaded_select.sql,
        }],
    );
    let ready = match generated {
        Generated::Ready(ready) => ready,
        Generated::Failed(reason) => {
            let _ = writeln!(
                stderr,
                "error: suggest could not produce suggestions: {reason}"
            );
            return ExitCode::Rejected;
        }
        Generated::GuardFailed(reason) => {
            let _ = writeln!(
                stderr,
                "error: suggest could not produce suggestions: {reason}"
            );
            return ExitCode::Rejected;
        }
        Generated::OpenFailed => {
            stderr.push_str("error: suggest could not open the baseline copy\n");
            return ExitCode::Rejected;
        }
    };

    let mut warnings: Vec<SuggestWarning> = ready
        .warnings
        .iter()
        .map(|w| SuggestWarning {
            code: w.code,
            message: w.message.clone(),
        })
        .collect();
    let skipped_query = ready
        .warnings
        .iter()
        .any(|w| w.code == code::SUGGEST_QUERY_SKIPPED);

    let accepted = suggest::accept(&mut check_db, &ready.statements, MAX_STATEMENTS);
    for w in accepted.warnings {
        warnings.push(SuggestWarning {
            code: w.code,
            message: w.message,
        });
    }
    let _ = check_db.close();

    if accepted.statements.is_empty() {
        if skipped_query || accepted.rejected > 0 {
            stderr.push_str(
                "error: no candidate index to compare: SQLite could not analyze or accept suggestions for this query\n",
            );
            return ExitCode::Rejected;
        }
        return report_no_index_needed(
            args,
            database_display,
            &loaded_select.label,
            &loaded_select.sql,
            work.baseline_path(),
            work_parent,
            &warnings,
            stdout,
            stderr,
            cleanup_failed,
        );
    }

    let seed_tables: Vec<SeedTable<'_>> = seed_spec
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
    let seed_model = seed_spec.map(|s| Seed {
        path: &s.path,
        seed: s.seed,
        rows: s.total_rows(),
        tables: &seed_tables,
    });

    let mut candidates = Vec::with_capacity(accepted.statements.len());
    let mut best_index: Option<usize> = None;
    let mut best_reads = u32::MAX;
    let mut best_size_delta = i128::MAX;
    let mut any_mismatch = false;
    let mut any_not_judged = false;
    let mut any_regressed = false;

    for (index, index_sql) in accepted.statements.iter().enumerate() {
        if signal_pending() {
            return report_interrupted(stderr);
        }
        let label = format!("{LABEL_PREFIX}{}", index + 1);
        let _ = std::fs::remove_file(work.variant_path());
        if copy_baseline_to_variant(work.baseline_path(), work.variant_path()).is_err() {
            stderr.push_str("error: cannot copy the baseline to the variant\n");
            return ExitCode::Rejected;
        }
        let inputs = Inputs {
            command_name: "suggest",
            database_path: database_display,
            baseline_path: work.baseline_path(),
            variant_path: work.variant_path(),
            d1_binding: d1_info.map(|d| d.binding),
            unapplied_migrations: unapplied_migrations.cloned(),
            select_path: &loaded_select.label,
            write_path: None,
            index_path: &label,
            select_sql: &loaded_select.sql,
            index_sql,
            binds: &args.binds,
            timeout_ms: args.timeout_ms,
            runs: 0,
            has_seed_data: seed_spec.is_some(),
            max_write_increase: None,
            allow_small_tables: &args.allow_small_tables,
            progress_interval_ns: DEFAULT_PROGRESS_INTERVAL_NS,
        };
        let mut rows = RowBuffers::new();
        let mut pair_stderr = Vec::new();
        let computed = match compute(
            &inputs,
            &mut rows,
            work,
            cancellation(),
            &mut pair_stderr,
            cleanup_failed,
        ) {
            Ok(c) => c,
            Err(code) => {
                stderr.push_str(&String::from_utf8_lossy(&pair_stderr));
                return code;
            }
        };

        let verdict = computed.report.judgement.verdict;
        match verdict {
            Verdict::Mismatch => any_mismatch = true,
            Verdict::NotJudged => any_not_judged = true,
            Verdict::Regressed => any_regressed = true,
            Verdict::Improved => {
                let reads = computed.after.counters.rows_read;
                let size_delta = i128::from(computed.report.sizes.variant)
                    - i128::from(computed.report.sizes.baseline);
                if best_index.is_none()
                    || reads < best_reads
                    || (reads == best_reads && size_delta < best_size_delta)
                {
                    best_index = Some(index);
                    best_reads = reads;
                    best_size_delta = size_delta;
                }
            }
            Verdict::NoEffect => {}
        }

        let cand_exit = verdict.exit_code().as_u8();
        let header = Header {
            command: CommandName::Suggest,
            database_path: database_display,
            select_path: &loaded_select.label,
            write_path: None,
            index_path: &label,
            work_parent,
            sqlite_version: libversion(),
            sqlite_source_id: sourceid(),
            qenome_version: VERSION,
            binds: &args.binds,
            show_binds: args.show_binds,
            show_rows: args.show_rows,
            exit_code: cand_exit,
            d1: d1_info.cloned(),
            seed: seed_model.clone(),
        };
        let report = Report::from_pair(&computed.report);
        let mut comp_json = String::new();
        let _ = write_json_to(
            &mut comp_json,
            &header,
            Some(&computed.before),
            &computed.after,
            Some(&computed.outcome),
            &report,
            JsonStyle::Minified,
        );
        let comp_value: serde_json::Value =
            serde_json::from_str(&comp_json).unwrap_or(serde_json::Value::Null);

        candidates.push(SuggestedCandidate {
            label,
            sql: index_sql.clone(),
            verdict,
            result: computed.outcome.state,
            baseline_rows_read: computed.before.counters.rows_read,
            variant_rows_read: computed.after.counters.rows_read,
            size_increase: i128::from(computed.report.sizes.variant)
                - i128::from(computed.report.sizes.baseline),
            reasons: computed.report.judgement.reasons.clone(),
            comparison: comp_value,
        });
    }

    let exit_code = if any_mismatch {
        ExitCode::Mismatch
    } else if best_index.is_some() {
        ExitCode::Ok
    } else if any_not_judged {
        ExitCode::Incomparable
    } else if any_regressed {
        ExitCode::Regression
    } else {
        ExitCode::Ok
    };

    let recommended = best_index.map(|i| candidates[i].label.as_str());
    match args.format {
        Format::Json => {
            let payload = SuggestJsonReport {
                schema_version: SCHEMA_VERSION,
                command: CommandName::Suggest.as_str(),
                ok: exit_code == ExitCode::Ok,
                exit_code: exit_code.as_u8(),
                index_needed: true,
                database: database_display,
                select: &loaded_select.label,
                recommended,
                candidates: candidates
                    .iter()
                    .map(|c| SuggestJsonCandidate {
                        candidate: &c.label,
                        sql: &c.sql,
                        verdict: c.verdict.as_str(),
                        result: c.result.as_str(),
                        baseline_rows_read: c.baseline_rows_read,
                        variant_rows_read: c.variant_rows_read,
                        size_increase_bytes: c.size_increase,
                        reasons: &c.reasons,
                        comparison: &c.comparison,
                    })
                    .collect(),
                warnings: &warnings,
                local_measurement_note: LOCAL_MEASUREMENT_NOTE,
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
                "suggest: {} candidate{} for {}",
                candidates.len(),
                if candidates.len() == 1 { "" } else { "s" },
                loaded_select.label
            );
            let _ = writeln!(stdout, "database: {database_display}");
            if let Some(rec) = recommended {
                let _ = writeln!(stdout, "recommended: {rec}");
            } else {
                stdout.push_str("recommended: none\n");
            }
            for c in &candidates {
                let _ = writeln!(
                    stdout,
                    "\n  {}  [{}]  rows read: {} -> {}  size: {:+} bytes",
                    c.label,
                    c.verdict.as_str(),
                    c.baseline_rows_read,
                    c.variant_rows_read,
                    c.size_increase
                );
                let _ = writeln!(stdout, "    sql: {}", c.sql);
                for reason in &c.reasons {
                    let _ = writeln!(stdout, "    - {reason}");
                }
            }
            let _ = writeln!(stdout, "\nnote: {LOCAL_MEASUREMENT_NOTE}");
        }
    }

    exit_code
}

#[allow(clippy::too_many_arguments)]
fn report_no_index_needed(
    args: &SuggestArgs,
    database_display: &str,
    select_label: &str,
    select_sql: &str,
    baseline_path: &Path,
    work_parent: &str,
    warnings: &[SuggestWarning],
    stdout: &mut String,
    stderr: &mut String,
    cleanup_failed: &mut bool,
) -> ExitCode {
    let mut session = QuerySession::new();
    let mut pair_err = Vec::new();
    if let Err(code) = session.open(
        baseline_path,
        select_sql,
        &args.binds,
        Side::Baseline,
        "",
        &mut pair_err,
    ) {
        stderr.push_str(&String::from_utf8_lossy(&pair_err));
        session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
        return code;
    }
    let mut control = StepControl::new(args.timeout_ms, crate::cli::control::cancel_flag());
    let measured = match measure(
        &mut session,
        select_sql,
        &args.binds,
        &mut control,
        None,
        Side::Baseline,
        cancellation(),
        &mut pair_err,
    ) {
        Ok(m) => m,
        Err(code) => {
            stderr.push_str(&String::from_utf8_lossy(&pair_err));
            session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            return code;
        }
    };
    session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);

    match args.format {
        Format::Json => {
            let payload = NoIndexNeededJson {
                schema_version: SCHEMA_VERSION,
                command: CommandName::Suggest.as_str(),
                ok: true,
                exit_code: ExitCode::Ok.as_u8(),
                index_needed: false,
                database: database_display,
                work_dir_parent: work_parent,
                select: select_label,
                rows: measured.rows,
                rows_read: measured.counters.rows_read,
                recommended: None,
                candidates: Vec::<()>::new(),
                warnings,
                local_measurement_note: LOCAL_MEASUREMENT_NOTE,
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
            let _ = writeln!(stdout, "suggest: no index needed for {select_label}");
            let _ = writeln!(stdout, "database: {database_display}");
            let _ = writeln!(stdout, "rows read: {}", measured.counters.rows_read);
            let _ = writeln!(stdout, "note: {LOCAL_MEASUREMENT_NOTE}");
        }
    }
    ExitCode::Ok
}

#[derive(Serialize)]
struct SuggestWarning {
    code: &'static str,
    message: String,
}

struct SuggestedCandidate {
    label: String,
    sql: String,
    verdict: Verdict,
    result: ResultState,
    baseline_rows_read: u32,
    variant_rows_read: u32,
    size_increase: i128,
    reasons: Vec<String>,
    comparison: serde_json::Value,
}

#[derive(Serialize)]
struct SuggestJsonCandidate<'a> {
    candidate: &'a str,
    sql: &'a str,
    verdict: &'static str,
    result: &'static str,
    baseline_rows_read: u32,
    variant_rows_read: u32,
    size_increase_bytes: i128,
    reasons: &'a [String],
    comparison: &'a serde_json::Value,
}

#[derive(Serialize)]
struct SuggestJsonReport<'a> {
    schema_version: u8,
    command: &'static str,
    ok: bool,
    exit_code: u8,
    index_needed: bool,
    database: &'a str,
    select: &'a str,
    recommended: Option<&'a str>,
    candidates: Vec<SuggestJsonCandidate<'a>>,
    warnings: &'a [SuggestWarning],
    local_measurement_note: &'static str,
}

#[derive(Serialize)]
struct NoIndexNeededJson<'a> {
    schema_version: u8,
    command: &'static str,
    ok: bool,
    exit_code: u8,
    index_needed: bool,
    database: &'a str,
    work_dir_parent: &'a str,
    select: &'a str,
    rows: u64,
    rows_read: u32,
    recommended: Option<&'a str>,
    candidates: Vec<()>,
    warnings: &'a [SuggestWarning],
    local_measurement_note: &'static str,
}
