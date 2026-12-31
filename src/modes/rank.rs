use std::cmp::Ordering;
use std::fmt::Write as _;
use std::path::Path;

use serde::Serialize;

use crate::cli::args::Format;
use crate::cli::control::{cancel_flag, cancellation, report_interrupted, signal_pending};
use crate::compare::pair::{QuerySession, open_error_message};
use crate::compare::verdict::Side;
use crate::compare::warnings::{
    PendingMigrations, append_token, unapplied_migrations_message, unapplied_migrations_text,
};
use crate::contract::{CommandName, ExitCode, LOCAL_MEASUREMENT_NOTE, SCHEMA_VERSION, code};
use crate::engine::db::{ExplainPlanError, PlanRow, StepControl, StepError};
use crate::engine::result::write_escaped_text;
use crate::modes::manifest::ManifestQuery;
use crate::report::human::write_human_warning;
use crate::sqlite::libversion;

pub const NOTE_TEXT: &str = "rows read x runs is a relative indicator, not a bill";
const COROUTINE_PREFIX: &str = "CO-ROUTINE ";

pub struct RankInputs<'a> {
    pub database_path: &'a str,
    pub baseline_path: &'a Path,
    pub unapplied_migrations: Option<&'a PendingMigrations>,
    pub timeout_ms: u64,
    pub format: Format,
    pub work_parent: &'a str,
    pub seed_path: Option<&'a str>,
}

struct Measured {
    label: String,
    rows_read: u64,
    rows_returned: u64,
    fullscan_steps: u64,
    scan_steps: Vec<String>,
    likely_full_scan: bool,
    executions: Option<u64>,
    relative_rows: Option<u64>,
    input_index: usize,
}

pub fn run(
    inputs: &RankInputs<'_>,
    queries: &[ManifestQuery],
    stdout: &mut String,
    stderr: &mut String,
    cleanup_failed: &mut bool,
) -> ExitCode {
    if signal_pending() {
        return report_interrupted(stderr);
    }

    let mut session = QuerySession::new();
    let mut err_buf = Vec::new();
    if let Err(code) = session.open_database(inputs.baseline_path, Side::Baseline, &mut err_buf) {
        stderr.push_str(&String::from_utf8_lossy(&err_buf));
        return code;
    }

    let mut control = StepControl::new(inputs.timeout_ms, cancel_flag());
    let mut measured = Vec::with_capacity(queries.len());
    for (index, query) in queries.iter().enumerate() {
        if signal_pending() {
            session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            return report_interrupted(stderr);
        }
        err_buf.clear();
        if session
            .prepare(&query.sql, &query.binds, Side::Baseline, "", &mut err_buf)
            .is_err()
        {
            let detail = String::from_utf8_lossy(&err_buf);
            let _ = write!(
                stderr,
                "error: the rank query '{}': {}",
                query.label,
                detail.trim_start_matches("error: ")
            );
            session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
            return ExitCode::Rejected;
        }
        match measure_query(
            &mut session,
            &mut control,
            inputs.timeout_ms,
            query,
            index,
            stderr,
        ) {
            Ok(row) => measured.push(row),
            Err(code) => {
                session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);
                return code;
            }
        }
    }
    session.close(Side::Baseline, &mut Vec::new(), cleanup_failed);

    measured.sort_by(rank_order);
    let likely = measured.iter().filter(|r| r.likely_full_scan).count();
    let exit_code = if likely == 0 {
        ExitCode::Ok
    } else {
        ExitCode::LikelyFullScan
    };

    match inputs.format {
        Format::Json => {
            if write_json(stdout, inputs, &measured, likely, exit_code).is_err() {
                stderr.push_str("error: the rank report could not be written\n");
                return ExitCode::Rejected;
            }
        }
        Format::Human => write_human(stdout, inputs, &measured, likely),
    }
    exit_code
}

fn rank_order(left: &Measured, right: &Measured) -> Ordering {
    let lw = weight_of(left);
    let rw = weight_of(right);
    if lw != rw {
        return rw.cmp(&lw);
    }
    if left.likely_full_scan != right.likely_full_scan {
        return right.likely_full_scan.cmp(&left.likely_full_scan);
    }
    if read_ratio_ranks_before(
        left.rows_read,
        left.rows_returned,
        right.rows_read,
        right.rows_returned,
    ) {
        return Ordering::Less;
    }
    if read_ratio_ranks_before(
        right.rows_read,
        right.rows_returned,
        left.rows_read,
        left.rows_returned,
    ) {
        return Ordering::Greater;
    }
    left.input_index.cmp(&right.input_index)
}

fn weight_of(row: &Measured) -> u128 {
    let reads = u128::from(row.rows_read);
    match row.executions {
        Some(count) => reads * u128::from(count),
        None => reads,
    }
}

pub fn read_ratio_ranks_before(
    left_read: u64,
    left_returned: u64,
    right_read: u64,
    right_returned: u64,
) -> bool {
    if left_returned == 0 {
        return false;
    }
    if right_returned == 0 {
        return true;
    }
    u128::from(left_read) * u128::from(right_returned)
        > u128::from(right_read) * u128::from(left_returned)
}

pub fn is_table_scan(detail: &str, coroutines: &[String]) -> bool {
    let Some(name) = detail.strip_prefix("SCAN ") else {
        return false;
    };
    if detail.contains(" USING ") {
        return false;
    }
    if name.ends_with("CONSTANT ROW")
        || name.ends_with("VALUES CLAUSE")
        || name.starts_with("SUBQUERY ")
        || name.starts_with("(subquery-")
    {
        return false;
    }
    !coroutines.iter().any(|c| c == name)
}

fn collect_coroutines(rows: &[PlanRow]) -> Vec<String> {
    rows.iter()
        .filter_map(|row| {
            let name = row.detail.strip_prefix(COROUTINE_PREFIX)?.trim();
            (!name.is_empty()).then(|| name.to_string())
        })
        .collect()
}

fn measure_query(
    session: &mut QuerySession,
    control: &mut StepControl<'_>,
    timeout_ms: u64,
    query: &ManifestQuery,
    input_index: usize,
    stderr: &mut String,
) -> Result<Measured, ExitCode> {
    let plan = session
        .database_mut()
        .expect("db open")
        .explain_plan(&query.sql, &query.binds, Some(control))
        .map_err(|err| match err {
            ExplainPlanError::Step(StepError::Interrupted) => report_interrupted(stderr),
            ExplainPlanError::Step(StepError::Timeout) => {
                let _ = writeln!(
                    stderr,
                    "error: the rank query '{}' exceeded the time limit of {timeout_ms} ms; raise --timeout-ms, or use --timeout-ms 0 to wait for the SELECT",
                    query.label
                );
                ExitCode::Timeout
            }
            _ => {
                let detail = session.message();
                let _ = writeln!(stderr, "error: the rank query '{}': {detail}", query.label);
                ExitCode::Rejected
            }
        })?;

    let rows_returned = session.run(control, None).map_err(|err| match err {
        StepError::Interrupted => {
            let mut buf = Vec::new();
            let code = cancellation().report_interrupted(&mut buf);
            stderr.push_str(&String::from_utf8_lossy(&buf));
            code
        }
        StepError::Timeout => {
            let _ = writeln!(
                stderr,
                "error: the rank query '{}' exceeded the time limit of {timeout_ms} ms; raise --timeout-ms, or use --timeout-ms 0 to wait for the SELECT",
                query.label
            );
            ExitCode::Timeout
        }
        StepError::StepFailed => {
            let detail = session.message();
            let msg = if detail.is_empty() {
                "the SELECT failed"
            } else {
                &detail
            };
            let _ = writeln!(stderr, "error: the rank query '{}': {msg}", query.label);
            ExitCode::Rejected
        }
    })?;

    let coroutines = collect_coroutines(&plan.rows);
    let counters = session.counters();
    let scan_steps: Vec<String> = plan
        .rows
        .iter()
        .filter(|row| is_table_scan(&row.detail, &coroutines))
        .map(|row| row.detail.clone())
        .collect();
    let rows_read = u64::from(counters.rows_read);
    let fullscan_steps = u64::from(counters.fullscan_steps);
    let relative_rows = query.executions.and_then(|c| rows_read.checked_mul(c));
    Ok(Measured {
        label: query.label.clone(),
        rows_read,
        rows_returned,
        fullscan_steps,
        likely_full_scan: fullscan_steps > 0 || !scan_steps.is_empty(),
        scan_steps,
        executions: query.executions,
        relative_rows,
        input_index,
    })
}

fn next_suggest_command(label: &str) -> String {
    let mut cmd = String::from("qenome suggest <DB>");
    append_token(&mut cmd, label);
    cmd
}

fn write_human(stdout: &mut String, inputs: &RankInputs<'_>, measured: &[Measured], likely: usize) {
    let qword = if measured.len() == 1 {
        "query"
    } else {
        "queries"
    };
    let _ = writeln!(stdout, "baseline rank: {} {qword}", measured.len());
    let _ = writeln!(
        stdout,
        "database: {}\nsqlite: {}\nwork-dir-parent: {}",
        inputs.database_path,
        libversion(),
        inputs.work_parent
    );
    if let Some(seed) = inputs.seed_path {
        let _ = writeln!(stdout, "seed data: {seed}");
    }
    let _ = writeln!(stdout, "likely full scans: {likely}");
    let _ = writeln!(stdout, "note: {NOTE_TEXT}");
    let _ = writeln!(stdout, "local note: {LOCAL_MEASUREMENT_NOTE}\n");

    for (index, row) in measured.iter().enumerate() {
        let _ = write!(stdout, "#{}  ", index + 1);
        write_escaped_text(stdout, row.label.as_bytes());
        stdout.push('\n');
        if row.likely_full_scan {
            stdout.push_str("  flag: likely full scan\n");
        }
        let _ = writeln!(stdout, "  rows read: {}", row.rows_read);
        let _ = writeln!(stdout, "  rows returned: {}", row.rows_returned);
        stdout.push_str("  rows read / rows returned: ");
        if row.rows_returned == 0 {
            stdout.push_str("n/a\n");
        } else if row.rows_read.is_multiple_of(row.rows_returned) {
            let _ = writeln!(stdout, "{}", row.rows_read / row.rows_returned);
        } else {
            let _ = writeln!(stdout, "{}/{}", row.rows_read, row.rows_returned);
        }
        let _ = writeln!(stdout, "  fullscan steps: {}", row.fullscan_steps);
        stdout.push_str("  scan: ");
        if row.scan_steps.is_empty() {
            stdout.push_str("none\n");
        } else {
            for (i, step) in row.scan_steps.iter().enumerate() {
                if i != 0 {
                    stdout.push_str(", ");
                }
                write_escaped_text(stdout, step.as_bytes());
            }
            stdout.push('\n');
        }
        if let Some(count) = row.executions {
            let _ = writeln!(stdout, "  runs: {count}");
            match row.relative_rows {
                Some(prod) => {
                    let _ = writeln!(stdout, "  rows read x runs (not a bill): {prod}");
                }
                None => stdout.push_str("  rows read x runs (not a bill): n/a\n"),
            }
        }
        if index + 1 != measured.len() {
            stdout.push('\n');
        }
    }

    let top = &measured[0];
    let _ = writeln!(stdout, "\nnext: {}", next_suggest_command(&top.label));
    if let Some(pending) = inputs.unapplied_migrations {
        stdout.push_str("\nWarnings\n");
        let msg = unapplied_migrations_text(pending);
        write_human_warning(stdout, code::UNAPPLIED_MIGRATIONS, &msg);
    }
}

fn write_json(
    stdout: &mut String,
    inputs: &RankInputs<'_>,
    measured: &[Measured],
    likely: usize,
    exit_code: ExitCode,
) -> Result<(), serde_json::Error> {
    let warnings = inputs
        .unapplied_migrations
        .map(|pending| {
            vec![RankWarning {
                code: code::UNAPPLIED_MIGRATIONS,
                message: unapplied_migrations_message(pending),
            }]
        })
        .unwrap_or_default();
    let next_cmd = next_suggest_command(&measured[0].label);
    let payload = RankJson {
        schema_version: SCHEMA_VERSION,
        command: CommandName::Rank.as_str(),
        ok: exit_code == ExitCode::Ok,
        exit_code: exit_code.as_u8(),
        database: inputs.database_path,
        sqlite_version: libversion(),
        work_dir_parent: inputs.work_parent,
        seed_data: inputs.seed_path,
        likely_full_scans: likely,
        note: NOTE_TEXT,
        local_measurement_note: LOCAL_MEASUREMENT_NOTE,
        next: RankNext {
            select: &measured[0].label,
            command: &next_cmd,
            hint: "Run qenome suggest with this SELECT. The path is relative to the manifest.",
        },
        queries: measured
            .iter()
            .enumerate()
            .map(|(i, row)| RankJsonQuery {
                rank: i + 1,
                select: &row.label,
                rows_read: row.rows_read,
                rows_returned: row.rows_returned,
                read_ratio: if row.rows_returned == 0 {
                    None
                } else {
                    Some((row.rows_read as f64) / (row.rows_returned as f64))
                },
                fullscan_steps: row.fullscan_steps,
                scan_steps: &row.scan_steps,
                likely_full_scan: row.likely_full_scan,
                executions: row.executions,
                relative_rows: row.relative_rows,
            })
            .collect(),
        warnings,
    };
    let text = serde_json::to_string_pretty(&payload)?;
    stdout.push_str(&text);
    stdout.push('\n');
    let _ = open_error_message;
    Ok(())
}

#[derive(Serialize)]
struct RankWarning {
    code: &'static str,
    message: String,
}

#[derive(Serialize)]
struct RankNext<'a> {
    select: &'a str,
    command: &'a str,
    hint: &'static str,
}

#[derive(Serialize)]
struct RankJsonQuery<'a> {
    rank: usize,
    select: &'a str,
    rows_read: u64,
    rows_returned: u64,
    read_ratio: Option<f64>,
    fullscan_steps: u64,
    scan_steps: &'a [String],
    likely_full_scan: bool,
    executions: Option<u64>,
    relative_rows: Option<u64>,
}

#[derive(Serialize)]
struct RankJson<'a> {
    schema_version: u8,
    command: &'static str,
    ok: bool,
    exit_code: u8,
    database: &'a str,
    sqlite_version: &'static str,
    work_dir_parent: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed_data: Option<&'a str>,
    likely_full_scans: usize,
    note: &'static str,
    local_measurement_note: &'static str,
    next: RankNext<'a>,
    queries: Vec<RankJsonQuery<'a>>,
    warnings: Vec<RankWarning>,
}
