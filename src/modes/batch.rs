use std::fmt::Write as _;
use std::path::Path;

use serde::Serialize;

use crate::cli::args::Format;
use crate::cli::control::{cancel_flag, cancellation, report_interrupted, signal_pending};
use crate::compare::pair::{QuerySession, RowBuffers, measure};
use crate::compare::verdict::{
    Hints, Judgement, Measurement, Outcome, ResultState, Side, WriteInfo, WriteLimit, decide,
    judge_select, judge_write, write_changes_mismatch, write_incomparable,
};
use crate::compare::warnings::{
    PendingMigrations, unapplied_migrations_message, unapplied_migrations_text,
};
use crate::contract::{
    CommandName, ExitCode, LOCAL_MEASUREMENT_NOTE, SCHEMA_VERSION, Verdict,
    WRITE_COUNT_INCOMPLETE_NOTE, WRITE_ROLLBACK_NOTE, code,
};
use crate::engine::db::{ApplyError, Clues, Counters, Db, StepControl, StepError};
use crate::engine::migration::{
    MigrationApplyError, MigrationParseError, MigrationStatement, apply_migration, parse_migration,
};
use crate::engine::sandbox::{WorkDir, copy_baseline_to_variant, file_size};
use crate::modes::manifest::{LoadedManifest, ManifestCandidate, ManifestWrite};
use crate::modes::recommend::{
    CandidateStatus, CandidateSummary, order, pick, plan_has_temp_btree,
};
use crate::report::human::write_human_warning;
use crate::seed;
use crate::sql::classify::{StatementKind, WriteKind, classify_sql};
use crate::sql::lexer::mentions_limit_or_offset;
use crate::sqlite::libversion;
use crate::suggest::{self, Generated, LABEL_PREFIX, MAX_STATEMENTS, Query, SchemaInspection};
use crate::write_runner::Runner as WriteRunner;

pub struct MigrationSpec<'a> {
    pub path: &'a str,
    pub sql: &'a str,
}

pub struct BatchInputs<'a> {
    pub command: CommandName,
    pub database_path: &'a str,
    pub manifest_path: &'a str,
    pub work_parent: &'a str,
    pub timeout_ms: u64,
    pub format: Format,
    pub suggest: bool,
    pub migration: Option<MigrationSpec<'a>>,
    pub max_write_increase: Option<WriteLimit>,
    pub cli_allow_small_tables: &'a [String],
    pub seed_spec: Option<&'a seed::Spec>,
    pub unapplied_migrations: Option<&'a PendingMigrations>,
}

struct QueryEntry {
    query: String,
    candidate: String,
    verdict: Verdict,
    result: ResultState,
    variant_only: bool,
    baseline_rows_read: Option<u32>,
    variant_rows_read: u32,
    reasons: Vec<String>,
}

struct WriteEntry {
    write: String,
    candidate: String,
    verdict: Verdict,
    result: ResultState,
    variant_only: bool,
    baseline_rows_read: Option<u32>,
    variant_rows_read: u32,
    baseline_rows_written: Option<u32>,
    variant_rows_written: u32,
    write_info: Option<WriteInfo>,
    reasons: Vec<String>,
}

struct BatchWarning {
    code: String,
    message: String,
}

struct WritesSummary {
    count: usize,
    improved: usize,
    no_effect: usize,
    regressed: usize,
    mismatch: usize,
    not_judged: usize,
    max_increase_percent: Option<f64>,
    any_unbounded_increase: bool,
    exceeded_limit_count: usize,
    any_write_count_incomplete: bool,
}

pub fn run(
    inputs: &BatchInputs<'_>,
    loaded: &LoadedManifest,
    work: &WorkDir,
    stdout: &mut String,
    stderr: &mut String,
    cleanup_failed: &mut bool,
) -> ExitCode {
    if signal_pending() {
        return report_interrupted(stderr);
    }

    let migration_stmts: Option<Vec<MigrationStatement>> = if let Some(mig) = &inputs.migration {
        match parse_migration(mig.sql) {
            Ok(stmts) => Some(stmts),
            Err(MigrationParseError::Empty) => {
                let _ = writeln!(
                    stderr,
                    "error: the migration '{}' holds no statement",
                    mig.path
                );
                return ExitCode::Rejected;
            }
            Err(MigrationParseError::StatementNotAllowed { statement_index }) => {
                let _ = writeln!(
                    stderr,
                    "error: migration '{}' statement {statement_index} is not allowed (only CREATE/DROP INDEX, CREATE TABLE, and ALTER TABLE are allowed)",
                    mig.path
                );
                return ExitCode::Rejected;
            }
        }
    } else {
        None
    };

    let mut allowed_small_tables: Vec<String> = inputs.cli_allow_small_tables.to_vec();
    for item in &loaded.allow_small_tables {
        if !allowed_small_tables
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&item.table))
        {
            allowed_small_tables.push(item.table.clone());
        }
    }

    let mut baseline = QuerySession::new();
    let mut err_buf = Vec::new();
    if let Err(code) = baseline.open_database(work.baseline_path(), Side::Baseline, &mut err_buf) {
        stderr.push_str(&String::from_utf8_lossy(&err_buf));
        return code;
    }

    let mut control = StepControl::new(inputs.timeout_ms, cancel_flag());
    let mut warnings: Vec<BatchWarning> = Vec::new();
    if let Some(pending) = inputs.unapplied_migrations {
        warnings.push(BatchWarning {
            code: code::UNAPPLIED_MIGRATIONS.to_string(),
            message: unapplied_migrations_message(pending),
        });
    }

    let mut baseline_missing: Vec<Option<String>> = vec![None; loaded.queries.len()];
    for (idx, query) in loaded.queries.iter().enumerate() {
        err_buf.clear();
        if baseline
            .prepare(&query.sql, &query.binds, Side::Baseline, "", &mut err_buf)
            .is_err()
        {
            if migration_stmts.is_some() {
                baseline_missing[idx] = Some(
                    String::from_utf8_lossy(&err_buf)
                        .trim()
                        .trim_start_matches("error: ")
                        .to_string(),
                );
            } else {
                stderr.push_str(&String::from_utf8_lossy(&err_buf));
                baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                return ExitCode::Rejected;
            }
        }
    }

    let mut candidates: Vec<ManifestCandidate> = loaded.candidates.clone();
    if inputs.suggest {
        let mut check_db = match Db::open_read_only(work.baseline_path()) {
            Ok(db) => db,
            Err(_) => {
                stderr.push_str("error: cannot open the baseline database read-only\n");
                baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                return ExitCode::Rejected;
            }
        };
        if let Ok(SchemaInspection::Rejected(rej)) = suggest::inspect_schema(&mut check_db) {
            let _ = writeln!(
                stderr,
                "error: suggest: the schema entry is not allowed: '{}' ({})",
                rej.name, rej.reason
            );
            let _ = check_db.close();
            baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            return ExitCode::Rejected;
        }
        let query_refs: Vec<Query<'_>> = loaded
            .queries
            .iter()
            .map(|q| Query {
                label: q.label.as_str(),
                sql: q.sql.as_str(),
            })
            .collect();
        let ready = match suggest::generate(work.baseline_path(), &query_refs) {
            Generated::Ready(r) => r,
            Generated::Failed(reason) | Generated::GuardFailed(reason) => {
                let _ = writeln!(
                    stderr,
                    "error: suggest could not produce suggestions: {reason}"
                );
                let _ = check_db.close();
                baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                return ExitCode::Rejected;
            }
            Generated::OpenFailed => {
                stderr.push_str("error: suggest could not open the baseline copy\n");
                let _ = check_db.close();
                baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                return ExitCode::Rejected;
            }
        };
        let skipped = ready
            .warnings
            .iter()
            .any(|w| w.code == code::SUGGEST_QUERY_SKIPPED);
        for w in &ready.warnings {
            warnings.push(BatchWarning {
                code: w.code.to_string(),
                message: w.message.clone(),
            });
        }
        let accepted = suggest::accept(&mut check_db, &ready.statements, MAX_STATEMENTS);
        for w in accepted.warnings {
            warnings.push(BatchWarning {
                code: w.code.to_string(),
                message: w.message,
            });
        }
        let _ = check_db.close();

        for (idx, sql) in accepted.statements.into_iter().enumerate() {
            candidates.push(ManifestCandidate {
                label: format!("{LABEL_PREFIX}{}", idx + 1),
                path: work.baseline_path().to_path_buf(),
                sql,
                suggested: true,
            });
        }

        if candidates.is_empty() {
            baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            if skipped || accepted.rejected > 0 {
                stderr.push_str(
                    "error: no candidate index to compare: SQLite could not analyze or accept suggestions\n",
                );
                return ExitCode::Rejected;
            }
            return emit_suggest_none_manifest(
                inputs,
                loaded.queries.len(),
                &warnings,
                stdout,
                stderr,
            );
        }
    }

    if let Some(mig) = &inputs.migration {
        candidates = vec![ManifestCandidate {
            label: mig.path.to_string(),
            path: Path::new(mig.path).to_path_buf(),
            sql: mig.sql.to_string(),
            suggested: false,
        }];
    }

    let baseline_size = if migration_stmts.is_some() {
        match baseline
            .database_mut()
            .expect("db open")
            .bytes_in_use(&mut control)
        {
            Ok(bytes) => bytes,
            Err(_) => {
                stderr.push_str("error: cannot read baseline bytes_in_use\n");
                baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                return ExitCode::Rejected;
            }
        }
    } else {
        file_size(work.baseline_path()).unwrap_or(0)
    };

    let mut summaries = Vec::with_capacity(candidates.len());
    let mut query_results = Vec::new();
    let mut write_results = Vec::new();
    let mut allowed_used: Vec<String> = Vec::new();

    for candidate in &candidates {
        if signal_pending() {
            baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            return report_interrupted(stderr);
        }
        let _ = std::fs::remove_file(work.variant_path());
        if let Err(io_err) = copy_baseline_to_variant(work.baseline_path(), work.variant_path()) {
            let _ = writeln!(
                stderr,
                "error: cannot copy the baseline to the variant: {io_err}"
            );
            baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            return ExitCode::Rejected;
        }

        let mut candidate_table: Option<String> = None;
        if let Some(stmts) = &migration_stmts {
            if let Err(err) = apply_migration(work.variant_path(), stmts, &mut control) {
                baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                return match err {
                    MigrationApplyError::Timeout { statement_index } => {
                        let _ = writeln!(
                            stderr,
                            "error: migration statement {statement_index} exceeded the time limit of {} ms",
                            inputs.timeout_ms
                        );
                        ExitCode::Timeout
                    }
                    MigrationApplyError::Interrupted { .. } => report_interrupted(stderr),
                    MigrationApplyError::ApplyFailed {
                        statement_index,
                        detail,
                    } => {
                        let _ = writeln!(
                            stderr,
                            "error: migration statement {statement_index} failed: {detail}"
                        );
                        ExitCode::Rejected
                    }
                    MigrationApplyError::OpenFailed(detail) => {
                        let _ =
                            writeln!(stderr, "error: migration failed to open variant: {detail}");
                        ExitCode::Rejected
                    }
                    MigrationApplyError::GuardSetupFailed => {
                        stderr.push_str("error: migration guard setup failed\n");
                        ExitCode::Rejected
                    }
                };
            }
        } else {
            candidate_table = baseline.index_target(&candidate.sql).ok();
            match work.apply_candidate(&candidate.sql, &mut control) {
                Ok(()) => {}
                Err(ApplyError::Timeout) => {
                    summaries.push(CandidateSummary {
                        candidate: candidate.label.clone(),
                        status: CandidateStatus::IndexTimeout,
                        improved: 0,
                        no_effect: 0,
                        regressed: 0,
                        mismatch: 0,
                        not_judged: 0,
                        timeout: 1,
                        writes_regressed: 0,
                        writes_mismatch: 0,
                        writes_not_judged: 0,
                        writes_timeout: 0,
                        total_variant_rows_read: 0,
                        sorts_removed: 0,
                        size_increase: 0,
                    });
                    continue;
                }
                Err(ApplyError::Interrupted) => {
                    baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                    return report_interrupted(stderr);
                }
                Err(_) => {
                    summaries.push(CandidateSummary {
                        candidate: candidate.label.clone(),
                        status: CandidateStatus::IndexRejected,
                        improved: 0,
                        no_effect: 0,
                        regressed: 0,
                        mismatch: 0,
                        not_judged: 0,
                        timeout: 0,
                        writes_regressed: 0,
                        writes_mismatch: 0,
                        writes_not_judged: 0,
                        writes_timeout: 0,
                        total_variant_rows_read: 0,
                        sorts_removed: 0,
                        size_increase: 0,
                    });
                    continue;
                }
            }
        }

        let mut variant = QuerySession::new();
        err_buf.clear();
        if let Err(code) = variant.open_database(work.variant_path(), Side::Variant, &mut err_buf) {
            stderr.push_str(&String::from_utf8_lossy(&err_buf));
            baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            return code;
        }

        let variant_size = if migration_stmts.is_some() {
            match variant
                .database_mut()
                .expect("variant open")
                .bytes_in_use(&mut control)
            {
                Ok(bytes) => bytes,
                Err(_) => {
                    stderr.push_str("error: cannot read variant bytes_in_use\n");
                    variant.close(Side::Variant, &mut Vec::new(), cleanup_failed);
                    baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                    return ExitCode::Rejected;
                }
            }
        } else {
            file_size(work.variant_path()).unwrap_or(0)
        };
        let size_increase = i128::from(variant_size) - i128::from(baseline_size);

        let mut small_table_unallowed: Option<(String, u64)> = None;
        if let Some(ref table) = candidate_table
            && let Ok(tw) = baseline.table_warnings(table, &mut control)
            && tw.data_too_small
        {
            let allowed = allowed_small_tables
                .iter()
                .any(|a| a.eq_ignore_ascii_case(table));
            if allowed {
                if !allowed_used.iter().any(|u| u.eq_ignore_ascii_case(table)) {
                    allowed_used.push(table.clone());
                }
                warnings.push(BatchWarning {
                    code: code::DATA_TOO_SMALL.to_string(),
                    message: format!(
                        "table \"{table}\" has {} rows (< 1000) and was explicitly allowed",
                        tw.rows
                    ),
                });
            } else if inputs.seed_spec.is_none() {
                small_table_unallowed = Some((table.clone(), tw.rows));
                warnings.push(BatchWarning {
                    code: code::DATA_TOO_SMALL.to_string(),
                    message: format!(
                        "table \"{table}\" has {} rows (< 1000) without --seed-data; pass --seed-data or --allow-small-table {table}",
                        tw.rows
                    ),
                });
            }
        }

        let mut summary = CandidateSummary {
            candidate: candidate.label.clone(),
            status: CandidateStatus::Compared,
            improved: 0,
            no_effect: 0,
            regressed: 0,
            mismatch: 0,
            not_judged: 0,
            timeout: 0,
            writes_regressed: 0,
            writes_mismatch: 0,
            writes_not_judged: 0,
            writes_timeout: 0,
            total_variant_rows_read: 0,
            sorts_removed: 0,
            size_increase,
        };

        for (q_idx, query) in loaded.queries.iter().enumerate() {
            if signal_pending() {
                variant.close(Side::Variant, &mut Vec::new(), cleanup_failed);
                baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                return report_interrupted(stderr);
            }
            if let Some(reason) = &baseline_missing[q_idx] {
                err_buf.clear();
                if variant
                    .prepare(&query.sql, &query.binds, Side::Variant, "", &mut err_buf)
                    .is_err()
                {
                    let detail = String::from_utf8_lossy(&err_buf);
                    let _ = write!(
                        stderr,
                        "error: query '{}' cannot run after migration '{}': {}",
                        query.label,
                        candidate.label,
                        detail.trim_start_matches("error: ")
                    );
                    variant.close(Side::Variant, &mut Vec::new(), cleanup_failed);
                    baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                    return ExitCode::Rejected;
                }
                let after = match measure(
                    &mut variant,
                    &query.sql,
                    &query.binds,
                    &mut control,
                    None,
                    Side::Variant,
                    cancellation(),
                    &mut err_buf,
                ) {
                    Ok(m) => m,
                    Err(code) => {
                        stderr.push_str(&String::from_utf8_lossy(&err_buf));
                        variant.close(Side::Variant, &mut Vec::new(), cleanup_failed);
                        baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                        return code;
                    }
                };
                summary.not_judged += 1;
                summary.total_variant_rows_read += u64::from(after.counters.rows_read);
                query_results.push(QueryEntry {
                    query: query.label.clone(),
                    candidate: candidate.label.clone(),
                    verdict: Verdict::NotJudged,
                    result: ResultState::Incomparable,
                    variant_only: true,
                    baseline_rows_read: None,
                    variant_rows_read: after.counters.rows_read,
                    reasons: vec![format!(
                        "variant-only query (baseline cannot prepare before migration: {reason})"
                    )],
                });
                continue;
            }

            err_buf.clear();
            if baseline
                .prepare(&query.sql, &query.binds, Side::Baseline, "", &mut err_buf)
                .is_err()
            {
                stderr.push_str(&String::from_utf8_lossy(&err_buf));
                variant.close(Side::Variant, &mut Vec::new(), cleanup_failed);
                baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                return ExitCode::Rejected;
            }
            if variant
                .prepare(&query.sql, &query.binds, Side::Variant, "", &mut err_buf)
                .is_err()
            {
                let detail = String::from_utf8_lossy(&err_buf);
                let _ = write!(
                    stderr,
                    "error: query '{}' failed to prepare on variant '{}': {}",
                    query.label,
                    candidate.label,
                    detail.trim_start_matches("error: ")
                );
                variant.close(Side::Variant, &mut Vec::new(), cleanup_failed);
                baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                return ExitCode::Rejected;
            }

            let mut rows = RowBuffers::new();
            let keep_rows = !baseline.clues().always_incomparable();
            let before = match measure(
                &mut baseline,
                &query.sql,
                &query.binds,
                &mut control,
                if keep_rows {
                    Some((&mut rows.baseline, &mut rows.budget))
                } else {
                    None
                },
                Side::Baseline,
                cancellation(),
                &mut err_buf,
            ) {
                Ok(m) => m,
                Err(code) => {
                    stderr.push_str(&String::from_utf8_lossy(&err_buf));
                    variant.close(Side::Variant, &mut Vec::new(), cleanup_failed);
                    baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                    return code;
                }
            };
            let after = match measure(
                &mut variant,
                &query.sql,
                &query.binds,
                &mut control,
                if keep_rows && rows.baseline.failure().is_none() {
                    Some((&mut rows.variant, &mut rows.budget))
                } else {
                    None
                },
                Side::Variant,
                cancellation(),
                &mut err_buf,
            ) {
                Ok(m) => m,
                Err(code) => {
                    stderr.push_str(&String::from_utf8_lossy(&err_buf));
                    variant.close(Side::Variant, &mut Vec::new(), cleanup_failed);
                    baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                    return code;
                }
            };

            let outcome = decide(
                &before,
                &after,
                &mut rows.baseline,
                &mut rows.variant,
                Hints {
                    clues: Clues::merge(baseline.clues(), variant.clues()),
                    limit_or_offset: mentions_limit_or_offset(&query.sql),
                },
            );
            let mut judgement = match outcome.state {
                ResultState::Mismatch => {
                    let mut j = Judgement::new(Verdict::Mismatch);
                    j.add("the result rows do not match");
                    j
                }
                ResultState::Incomparable => {
                    let mut j = Judgement::new(Verdict::NotJudged);
                    j.add("the result rows cannot be compared");
                    j
                }
                ResultState::Match => judge_select(&before, &after),
            };
            if outcome.state == ResultState::Match
                && let Some((tbl, count)) = &small_table_unallowed
            {
                judgement.verdict = Verdict::NotJudged;
                judgement.reasons = vec![format!(
                    "table \"{tbl}\" has {count} rows (< 1000) without --seed-data or --allow-small-table {tbl}"
                )];
            }

            if plan_has_temp_btree(&before.plan) && !plan_has_temp_btree(&after.plan) {
                summary.sorts_removed += 1;
            }
            summary.total_variant_rows_read += u64::from(after.counters.rows_read);
            match judgement.verdict {
                Verdict::Improved => summary.improved += 1,
                Verdict::NoEffect => summary.no_effect += 1,
                Verdict::Regressed => summary.regressed += 1,
                Verdict::Mismatch => summary.mismatch += 1,
                Verdict::NotJudged => summary.not_judged += 1,
            }
            query_results.push(QueryEntry {
                query: query.label.clone(),
                candidate: candidate.label.clone(),
                verdict: judgement.verdict,
                result: outcome.state,
                variant_only: false,
                baseline_rows_read: Some(before.counters.rows_read),
                variant_rows_read: after.counters.rows_read,
                reasons: judgement.reasons,
            });
        }
        variant.close(Side::Variant, &mut Vec::new(), cleanup_failed);

        if !loaded.writes.is_empty()
            && let Err(code) = compare_manifest_writes(
                &loaded.writes,
                work.baseline_path(),
                work.variant_path(),
                &candidate.label,
                migration_stmts.is_some(),
                inputs.max_write_increase,
                &small_table_unallowed,
                &mut control,
                &mut summary,
                &mut write_results,
                stderr,
                cleanup_failed,
            )
        {
            baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            return code;
        }

        summaries.push(summary);
    }

    for allowed_name in &allowed_small_tables {
        if allowed_used
            .iter()
            .any(|u| u.eq_ignore_ascii_case(allowed_name))
        {
            continue;
        }
        let exists = baseline
            .database_mut()
            .expect("db open")
            .table_exists(allowed_name, &mut control)
            .unwrap_or(false);
        if !exists {
            warnings.push(BatchWarning {
                code: code::ALLOW_SMALL_TABLE_UNKNOWN.to_string(),
                message: format!(
                    "allow_small_table \"{allowed_name}\" does not match any table in the database"
                ),
            });
        } else {
            warnings.push(BatchWarning {
                code: code::ALLOW_SMALL_TABLE_UNUSED.to_string(),
                message: format!(
                    "allow_small_table \"{allowed_name}\" was not a small table in this comparison"
                ),
            });
        }
    }

    baseline.close(Side::Baseline, &mut Vec::new(), cleanup_failed);

    let ranked = order(&summaries);
    let recommended_idx = if migration_stmts.is_some() {
        None
    } else {
        pick(&summaries, &ranked)
    };
    let writes_summary = summarize_writes(&write_results);
    let summary_sentence = build_summary_sentence(&summaries, &writes_summary);

    let exit_code = compute_batch_exit_code(
        &summaries,
        recommended_idx,
        migration_stmts.is_some(),
        inputs.suggest,
    );

    match inputs.format {
        Format::Json => {
            if write_batch_json(
                stdout,
                inputs,
                &summaries,
                &ranked,
                recommended_idx,
                &query_results,
                &write_results,
                &writes_summary,
                &summary_sentence,
                &allowed_used,
                migration_stmts.as_deref(),
                &warnings,
                exit_code,
            )
            .is_err()
            {
                stderr.push_str("error: the batch report could not be written\n");
                return ExitCode::Rejected;
            }
        }
        Format::Human => {
            write_batch_human(
                stdout,
                inputs,
                &summaries,
                &ranked,
                recommended_idx,
                &query_results,
                &write_results,
                &writes_summary,
                &summary_sentence,
                migration_stmts.as_deref(),
                &warnings,
            );
        }
    }
    exit_code
}

#[allow(clippy::too_many_arguments)]
fn compare_manifest_writes(
    writes: &[ManifestWrite],
    baseline_path: &Path,
    variant_path: &Path,
    candidate_label: &str,
    is_migration: bool,
    max_write_increase: Option<WriteLimit>,
    small_table_unallowed: &Option<(String, u64)>,
    control: &mut StepControl<'_>,
    summary: &mut CandidateSummary,
    results: &mut Vec<WriteEntry>,
    stderr: &mut String,
    cleanup_failed: &mut bool,
) -> Result<(), ExitCode> {
    let mut base = WriteRunner::new();
    let mut var = WriteRunner::new();
    if base.open(baseline_path).is_err() || var.open(variant_path).is_err() {
        stderr.push_str("error: the batch write: cannot open sandbox copies for writing\n");
        let _ = var.close();
        let _ = base.close();
        return Err(ExitCode::Rejected);
    }

    let outcome = (|| {
        for write in writes {
            if signal_pending() {
                return Err(report_interrupted(stderr));
            }
            let write_kind = match classify_sql(&write.sql) {
                StatementKind::Write(k) => k,
                _ => WriteKind::Insert,
            };

            let base_prep_err = base
                .prepare(&write.sql)
                .and_then(|()| {
                    base.bind(&write.binds)
                        .map_err(|_| crate::engine::db::CheckError::StatementInvalid)
                })
                .err();
            if base_prep_err.is_some() {
                if !is_migration {
                    let _ = writeln!(
                        stderr,
                        "error: the batch write '{}': baseline cannot prepare write: {}",
                        write.label,
                        base.message()
                    );
                    return Err(ExitCode::Rejected);
                }
                if var.prepare(&write.sql).is_err() || var.bind(&write.binds).is_err() {
                    let _ = writeln!(
                        stderr,
                        "error: the batch write '{}': variant cannot prepare write after migration '{}': {}",
                        write.label,
                        candidate_label,
                        var.message()
                    );
                    return Err(ExitCode::Rejected);
                }
                let exec = var.execute(control, None).map_err(|err| match err {
                    StepError::Timeout => {
                        let _ = writeln!(
                            stderr,
                            "error: the batch write '{}' exceeded the time limit",
                            write.label
                        );
                        ExitCode::Timeout
                    }
                    StepError::Interrupted => report_interrupted(stderr),
                    StepError::StepFailed => {
                        let _ = writeln!(
                            stderr,
                            "error: the batch write '{}' failed on variant: {}",
                            write.label,
                            var.message()
                        );
                        ExitCode::Rejected
                    }
                })?;
                summary.writes_not_judged += 1;
                results.push(WriteEntry {
                    write: write.label.clone(),
                    candidate: candidate_label.to_string(),
                    verdict: Verdict::NotJudged,
                    result: ResultState::Incomparable,
                    variant_only: true,
                    baseline_rows_read: None,
                    variant_rows_read: exec.counters.rows_read,
                    baseline_rows_written: None,
                    variant_rows_written: exec.counters.rows_written,
                    write_info: None,
                    reasons: vec![
                        "variant-only write (baseline cannot prepare before migration)".to_string(),
                    ],
                });
                continue;
            }

            if var.prepare(&write.sql).is_err() || var.bind(&write.binds).is_err() {
                let _ = writeln!(
                    stderr,
                    "error: the batch write '{}': variant cannot prepare write: {}",
                    write.label,
                    var.message()
                );
                return Err(ExitCode::Rejected);
            }

            let clues = Clues::merge(base.clues(), var.clues());
            if let Some(incomp) = write_incomparable(clues) {
                summary.writes_not_judged += 1;
                results.push(WriteEntry {
                    write: write.label.clone(),
                    candidate: candidate_label.to_string(),
                    verdict: Verdict::NotJudged,
                    result: ResultState::Incomparable,
                    variant_only: false,
                    baseline_rows_read: Some(0),
                    variant_rows_read: 0,
                    baseline_rows_written: Some(0),
                    variant_rows_written: 0,
                    write_info: None,
                    reasons: incomp.reasons.into_iter().map(|r| r.text).collect(),
                });
                continue;
            }

            let mut rows = RowBuffers::new();
            let before_exec = base
                .execute(control, Some((&mut rows.baseline, &mut rows.budget)))
                .map_err(|err| match err {
                    StepError::Timeout => {
                        let _ = writeln!(
                            stderr,
                            "error: the batch write '{}' exceeded the time limit on baseline",
                            write.label
                        );
                        ExitCode::Timeout
                    }
                    StepError::Interrupted => report_interrupted(stderr),
                    StepError::StepFailed => {
                        let _ = writeln!(
                            stderr,
                            "error: the batch write '{}' failed on baseline: {}",
                            write.label,
                            base.message()
                        );
                        ExitCode::Rejected
                    }
                })?;
            let after_exec = var
                .execute(control, Some((&mut rows.variant, &mut rows.budget)))
                .map_err(|err| match err {
                    StepError::Timeout => {
                        let _ = writeln!(
                            stderr,
                            "error: the batch write '{}' exceeded the time limit on variant",
                            write.label
                        );
                        ExitCode::Timeout
                    }
                    StepError::Interrupted => report_interrupted(stderr),
                    StepError::StepFailed => {
                        let _ = writeln!(
                            stderr,
                            "error: the batch write '{}' failed on variant: {}",
                            write.label,
                            var.message()
                        );
                        ExitCode::Rejected
                    }
                })?;

            let before_m = Measurement {
                rows: before_exec.rows,
                plan: crate::engine::db::Plan { rows: Vec::new() },
                counters: before_exec.counters,
                columns: base.column_count(),
                changes: before_exec.changes,
                total_changes: before_exec.total_changes,
                executions: 1,
            };
            let after_m = Measurement {
                rows: after_exec.rows,
                plan: crate::engine::db::Plan { rows: Vec::new() },
                counters: after_exec.counters,
                columns: var.column_count(),
                changes: after_exec.changes,
                total_changes: after_exec.total_changes,
                executions: 1,
            };

            let mut row_outcome: Outcome = decide(
                &before_m,
                &after_m,
                &mut rows.baseline,
                &mut rows.variant,
                Hints::default(),
            );
            let changes_mismatch = before_m.changes != after_m.changes
                || before_m.total_changes != after_m.total_changes;
            if changes_mismatch {
                row_outcome.state = ResultState::Mismatch;
            }

            let (mut judgement, write_info) = if changes_mismatch {
                (write_changes_mismatch(), None)
            } else if row_outcome.state == ResultState::Mismatch {
                let mut j = Judgement::new(Verdict::Mismatch);
                j.add("the RETURNING rows do not match");
                (j, None)
            } else if row_outcome.state == ResultState::Incomparable {
                let mut j = Judgement::new(Verdict::NotJudged);
                j.add("the write results cannot be compared");
                (j, None)
            } else {
                let (j, info) = judge_write(&before_m, &after_m, write_kind, max_write_increase);
                (j, Some(info))
            };

            if row_outcome.state == ResultState::Match
                && let Some((tbl, count)) = small_table_unallowed
            {
                judgement.verdict = Verdict::NotJudged;
                judgement.reasons = vec![format!(
                    "table \"{tbl}\" has {count} rows (< 1000) without --seed-data or --allow-small-table {tbl}"
                )];
            }

            match judgement.verdict {
                Verdict::Regressed => summary.writes_regressed += 1,
                Verdict::Mismatch => summary.writes_mismatch += 1,
                Verdict::NotJudged => summary.writes_not_judged += 1,
                Verdict::Improved | Verdict::NoEffect => {}
            }

            results.push(WriteEntry {
                write: write.label.clone(),
                candidate: candidate_label.to_string(),
                verdict: judgement.verdict,
                result: row_outcome.state,
                variant_only: false,
                baseline_rows_read: Some(before_m.counters.rows_read),
                variant_rows_read: after_m.counters.rows_read,
                baseline_rows_written: Some(before_m.counters.rows_written),
                variant_rows_written: after_m.counters.rows_written,
                write_info,
                reasons: judgement.reasons,
            });
        }
        Ok(())
    })();

    if var.close().is_err() {
        *cleanup_failed = true;
    }
    if base.close().is_err() {
        *cleanup_failed = true;
    }
    outcome
}

fn summarize_writes(writes: &[WriteEntry]) -> WritesSummary {
    let mut s = WritesSummary {
        count: writes.len(),
        improved: 0,
        no_effect: 0,
        regressed: 0,
        mismatch: 0,
        not_judged: 0,
        max_increase_percent: None,
        any_unbounded_increase: false,
        exceeded_limit_count: 0,
        any_write_count_incomplete: false,
    };
    for w in writes {
        match w.verdict {
            Verdict::Improved => s.improved += 1,
            Verdict::NoEffect => s.no_effect += 1,
            Verdict::Regressed => s.regressed += 1,
            Verdict::Mismatch => s.mismatch += 1,
            Verdict::NotJudged => s.not_judged += 1,
        }
        if let Some(info) = w.write_info {
            if info.count_incomplete {
                s.any_write_count_incomplete = true;
            }
            if info.increase.exceeded_limit {
                s.exceeded_limit_count += 1;
            }
            if info.increase.delta > 0 {
                match info.increase.percent {
                    Some(pct) => {
                        s.max_increase_percent = Some(
                            s.max_increase_percent
                                .map_or(pct, |current| current.max(pct)),
                        );
                    }
                    None => s.any_unbounded_increase = true,
                }
            }
        }
    }
    s
}

fn build_summary_sentence(summaries: &[CandidateSummary], writes: &WritesSummary) -> String {
    let any_select_improved = summaries.iter().any(|s| s.improved > 0);
    let any_select_regressed = summaries.iter().any(|s| s.regressed > 0);
    if writes.count == 0 {
        if any_select_regressed {
            return "At least one SELECT query regressed.".to_string();
        }
        if any_select_improved {
            return "SELECT queries improved.".to_string();
        }
        return "No SELECT query read count changed by at least 1%.".to_string();
    }
    let write_increased = writes.max_increase_percent.is_some() || writes.any_unbounded_increase;
    if any_select_improved && write_increased {
        "SELECT queries improved, while write cost increased.".to_string()
    } else if any_select_improved {
        "SELECT queries improved with no write cost increase.".to_string()
    } else if any_select_regressed || writes.regressed > 0 {
        "Regressions were detected in SELECT or write statements.".to_string()
    } else if write_increased {
        "SELECT read counts did not improve, while write cost increased.".to_string()
    } else {
        "Neither SELECT nor write statements changed significantly.".to_string()
    }
}

fn compute_batch_exit_code(
    summaries: &[CandidateSummary],
    recommended_idx: Option<usize>,
    is_migration: bool,
    is_suggest: bool,
) -> ExitCode {
    if summaries
        .iter()
        .any(|s| s.mismatch > 0 || s.writes_mismatch > 0)
    {
        return ExitCode::Mismatch;
    }
    if is_migration {
        if summaries
            .iter()
            .any(|s| s.regressed > 0 || s.writes_regressed > 0)
        {
            return ExitCode::Regression;
        }
        if summaries
            .iter()
            .all(|s| s.improved == 0 && s.no_effect == 0 && s.not_judged > 0)
        {
            return ExitCode::Incomparable;
        }
        return ExitCode::Ok;
    }
    if recommended_idx.is_some() {
        return ExitCode::Ok;
    }
    if summaries
        .iter()
        .any(|s| s.not_judged > 0 || s.writes_not_judged > 0)
    {
        return ExitCode::Incomparable;
    }
    if summaries
        .iter()
        .any(|s| s.regressed > 0 || s.writes_regressed > 0)
    {
        return ExitCode::Regression;
    }
    if is_suggest {
        return ExitCode::Ok;
    }
    ExitCode::Ok
}

fn emit_suggest_none_manifest(
    inputs: &BatchInputs<'_>,
    query_count: usize,
    warnings: &[BatchWarning],
    stdout: &mut String,
    stderr: &mut String,
) -> ExitCode {
    match inputs.format {
        Format::Json => {
            #[derive(Serialize)]
            struct Payload<'a> {
                schema_version: u8,
                command: &'static str,
                ok: bool,
                exit_code: u8,
                index_needed: bool,
                database: &'a str,
                manifest: &'a str,
                queries: usize,
                recommended: Option<&'a str>,
                candidates: Vec<()>,
                warnings: Vec<BatchJsonWarning<'a>>,
                local_measurement_note: &'static str,
            }
            let payload = Payload {
                schema_version: SCHEMA_VERSION,
                command: CommandName::Suggest.as_str(),
                ok: true,
                exit_code: 0,
                index_needed: false,
                database: inputs.database_path,
                manifest: inputs.manifest_path,
                queries: query_count,
                recommended: None,
                candidates: Vec::new(),
                warnings: warnings
                    .iter()
                    .map(|w| BatchJsonWarning {
                        code: &w.code,
                        message: &w.message,
                    })
                    .collect(),
                local_measurement_note: LOCAL_MEASUREMENT_NOTE,
            };
            match serde_json::to_string_pretty(&payload) {
                Ok(text) => {
                    stdout.push_str(&text);
                    stdout.push('\n');
                }
                Err(_) => {
                    stderr.push_str("error: the report could not be written\n");
                    return ExitCode::Rejected;
                }
            }
        }
        Format::Human => {
            let _ = writeln!(
                stdout,
                "suggest: no index needed for {query_count} manifest queries"
            );
            let _ = writeln!(stdout, "database: {}", inputs.database_path);
            let _ = writeln!(stdout, "note: {LOCAL_MEASUREMENT_NOTE}");
        }
    }
    ExitCode::Ok
}

#[allow(clippy::too_many_arguments)]
fn write_batch_human(
    stdout: &mut String,
    inputs: &BatchInputs<'_>,
    summaries: &[CandidateSummary],
    ranked: &[usize],
    recommended_idx: Option<usize>,
    queries: &[QueryEntry],
    writes: &[WriteEntry],
    writes_summary: &WritesSummary,
    summary_sentence: &str,
    migration_stmts: Option<&[MigrationStatement]>,
    warnings: &[BatchWarning],
) {
    let _ = writeln!(
        stdout,
        "{}: {} candidate{}, {} query result{}, {} write result{}",
        inputs.command.as_str(),
        summaries.len(),
        if summaries.len() == 1 { "" } else { "s" },
        queries.len(),
        if queries.len() == 1 { "" } else { "s" },
        writes.len(),
        if writes.len() == 1 { "" } else { "s" }
    );
    let _ = writeln!(
        stdout,
        "database: {}\nsqlite: {}\nwork-dir-parent: {}",
        inputs.database_path,
        libversion(),
        inputs.work_parent
    );
    if let Some(stmts) = migration_stmts {
        stdout.push_str("\nMigration DDL\n");
        for (i, stmt) in stmts.iter().enumerate() {
            let _ = writeln!(stdout, "  {}. [{}] {}", i + 1, stmt.kind.as_str(), stmt.sql);
        }
    }
    if let Some(idx) = recommended_idx {
        let _ = writeln!(stdout, "recommended: {}", summaries[idx].candidate);
    }
    let _ = writeln!(stdout, "summary: {summary_sentence}");

    stdout.push_str("\nCandidates\n");
    for &idx in ranked {
        let s = &summaries[idx];
        let _ = writeln!(
            stdout,
            "  {} [{}]  improved={} no-effect={} regressed={} mismatch={} not-judged={}  size={:+} bytes",
            s.candidate,
            s.status.as_str(),
            s.improved,
            s.no_effect,
            s.regressed,
            s.mismatch,
            s.not_judged,
            s.size_increase
        );
    }

    stdout.push_str("\nQueries\n");
    for q in queries {
        let base_str = q
            .baseline_rows_read
            .map_or_else(|| "n/a".to_string(), |v| v.to_string());
        let _ = writeln!(
            stdout,
            "  {} -> {}  [{}]  rows read: {} -> {}",
            q.query,
            q.candidate,
            q.verdict.as_str(),
            base_str,
            q.variant_rows_read
        );
    }

    if !writes.is_empty() {
        stdout.push_str("\nWrites (rolled back)\n");
        let _ = writeln!(
            stdout,
            "  count={} regressed={} mismatch={} not-judged={} exceeded_limit={}",
            writes_summary.count,
            writes_summary.regressed,
            writes_summary.mismatch,
            writes_summary.not_judged,
            writes_summary.exceeded_limit_count
        );
        for w in writes {
            let br = w
                .baseline_rows_read
                .map_or_else(|| "n/a".to_string(), |v| v.to_string());
            let bw = w
                .baseline_rows_written
                .map_or_else(|| "n/a".to_string(), |v| v.to_string());
            let _ = writeln!(
                stdout,
                "  {} -> {}  [{}]  read: {} -> {}  written: {} -> {}",
                w.write,
                w.candidate,
                w.verdict.as_str(),
                br,
                w.variant_rows_read,
                bw,
                w.variant_rows_written
            );
        }
        if writes_summary.any_write_count_incomplete {
            let _ = writeln!(stdout, "  note: {WRITE_COUNT_INCOMPLETE_NOTE}");
        }
        let _ = writeln!(stdout, "  safety: {WRITE_ROLLBACK_NOTE}");
    }

    let _ = writeln!(stdout, "\nnote: {LOCAL_MEASUREMENT_NOTE}");
    if !warnings.is_empty() {
        stdout.push_str("\nWarnings\n");
        for w in warnings {
            write_human_warning(stdout, &w.code, &w.message);
        }
    }
    let _ = unapplied_migrations_text;
}

#[allow(clippy::too_many_arguments)]
fn write_batch_json(
    stdout: &mut String,
    inputs: &BatchInputs<'_>,
    summaries: &[CandidateSummary],
    ranked: &[usize],
    recommended_idx: Option<usize>,
    queries: &[QueryEntry],
    writes: &[WriteEntry],
    writes_summary: &WritesSummary,
    summary_sentence: &str,
    allowed_used: &[String],
    migration_stmts: Option<&[MigrationStatement]>,
    warnings: &[BatchWarning],
    exit_code: ExitCode,
) -> Result<(), serde_json::Error> {
    let payload = BatchJsonReport {
        schema_version: SCHEMA_VERSION,
        command: inputs.command.as_str(),
        ok: exit_code == ExitCode::Ok,
        exit_code: exit_code.as_u8(),
        database: inputs.database_path,
        manifest: inputs.manifest_path,
        sqlite_version: libversion(),
        work_dir_parent: inputs.work_parent,
        size_metric: if migration_stmts.is_some() {
            "bytes_in_use"
        } else {
            "file_bytes"
        },
        recommended: recommended_idx.map(|i| summaries[i].candidate.as_str()),
        summary_sentence,
        allowed_small_tables: allowed_used,
        migration_statements: migration_stmts.map(|stmts| {
            stmts
                .iter()
                .map(|s| BatchJsonMigrationStmt {
                    kind: s.kind.as_str(),
                    sql: &s.sql,
                })
                .collect()
        }),
        candidates: ranked
            .iter()
            .map(|&idx| {
                let s = &summaries[idx];
                BatchJsonCandidate {
                    candidate: &s.candidate,
                    status: s.status.as_str(),
                    counts: BatchJsonCounts {
                        improved: s.improved,
                        no_effect: s.no_effect,
                        regressed: s.regressed,
                        mismatch: s.mismatch,
                        not_judged: s.not_judged,
                        timeout: s.timeout,
                    },
                    size_increase_bytes: s.size_increase,
                }
            })
            .collect(),
        results: queries
            .iter()
            .map(|q| BatchJsonQueryResult {
                query: &q.query,
                candidate: &q.candidate,
                verdict: q.verdict.as_str(),
                result: q.result.as_str(),
                variant_only: q.variant_only,
                baseline_rows_read: q.baseline_rows_read,
                variant_rows_read: q.variant_rows_read,
                reasons: &q.reasons,
            })
            .collect(),
        writes_summary: (!writes.is_empty()).then_some(BatchJsonWritesSummary {
            count: writes_summary.count,
            improved: writes_summary.improved,
            no_effect: writes_summary.no_effect,
            regressed: writes_summary.regressed,
            mismatch: writes_summary.mismatch,
            not_judged: writes_summary.not_judged,
            max_increase_percent: writes_summary.max_increase_percent,
            any_unbounded_increase: writes_summary.any_unbounded_increase,
            exceeded_limit_count: writes_summary.exceeded_limit_count,
            any_write_count_incomplete: writes_summary.any_write_count_incomplete,
            write_count_incomplete_note: writes_summary
                .any_write_count_incomplete
                .then_some(WRITE_COUNT_INCOMPLETE_NOTE),
            write_rollback_note: WRITE_ROLLBACK_NOTE,
        }),
        writes: writes
            .iter()
            .map(|w| BatchJsonWriteResult {
                write: &w.write,
                candidate: &w.candidate,
                verdict: w.verdict.as_str(),
                result: w.result.as_str(),
                variant_only: w.variant_only,
                baseline_rows_read: w.baseline_rows_read,
                variant_rows_read: w.variant_rows_read,
                baseline_rows_written: w.baseline_rows_written,
                variant_rows_written: w.variant_rows_written,
                write_count_incomplete: w.write_info.map(|i| i.count_incomplete),
                exceeded_limit: w.write_info.map(|i| i.increase.exceeded_limit),
                reasons: &w.reasons,
            })
            .collect(),
        warnings: warnings
            .iter()
            .map(|w| BatchJsonWarning {
                code: &w.code,
                message: &w.message,
            })
            .collect(),
        local_measurement_note: LOCAL_MEASUREMENT_NOTE,
    };
    let text = serde_json::to_string_pretty(&payload)?;
    stdout.push_str(&text);
    stdout.push('\n');
    let _ = Counters::default();
    Ok(())
}

#[derive(Serialize)]
struct BatchJsonMigrationStmt<'a> {
    kind: &'static str,
    sql: &'a str,
}

#[derive(Serialize)]
struct BatchJsonCounts {
    improved: usize,
    no_effect: usize,
    regressed: usize,
    mismatch: usize,
    not_judged: usize,
    timeout: usize,
}

#[derive(Serialize)]
struct BatchJsonCandidate<'a> {
    candidate: &'a str,
    status: &'static str,
    counts: BatchJsonCounts,
    size_increase_bytes: i128,
}

#[derive(Serialize)]
struct BatchJsonQueryResult<'a> {
    query: &'a str,
    candidate: &'a str,
    verdict: &'static str,
    result: &'static str,
    variant_only: bool,
    baseline_rows_read: Option<u32>,
    variant_rows_read: u32,
    reasons: &'a [String],
}

#[derive(Serialize)]
struct BatchJsonWritesSummary {
    count: usize,
    improved: usize,
    no_effect: usize,
    regressed: usize,
    mismatch: usize,
    not_judged: usize,
    max_increase_percent: Option<f64>,
    any_unbounded_increase: bool,
    exceeded_limit_count: usize,
    any_write_count_incomplete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    write_count_incomplete_note: Option<&'static str>,
    write_rollback_note: &'static str,
}

#[derive(Serialize)]
struct BatchJsonWriteResult<'a> {
    write: &'a str,
    candidate: &'a str,
    verdict: &'static str,
    result: &'static str,
    variant_only: bool,
    baseline_rows_read: Option<u32>,
    variant_rows_read: u32,
    baseline_rows_written: Option<u32>,
    variant_rows_written: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    write_count_incomplete: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exceeded_limit: Option<bool>,
    reasons: &'a [String],
}

#[derive(Serialize)]
struct BatchJsonWarning<'a> {
    code: &'a str,
    message: &'a str,
}

#[derive(Serialize)]
struct BatchJsonReport<'a> {
    schema_version: u8,
    command: &'static str,
    ok: bool,
    exit_code: u8,
    database: &'a str,
    manifest: &'a str,
    sqlite_version: &'static str,
    work_dir_parent: &'a str,
    size_metric: &'static str,
    recommended: Option<&'a str>,
    summary_sentence: &'a str,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    allowed_small_tables: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    migration_statements: Option<Vec<BatchJsonMigrationStmt<'a>>>,
    candidates: Vec<BatchJsonCandidate<'a>>,
    results: Vec<BatchJsonQueryResult<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    writes_summary: Option<BatchJsonWritesSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    writes: Vec<BatchJsonWriteResult<'a>>,
    warnings: Vec<BatchJsonWarning<'a>>,
    local_measurement_note: &'static str,
}
