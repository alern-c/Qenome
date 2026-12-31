use std::borrow::Cow;

use serde::Serialize;

use crate::compare::timing::{ConfidenceInterval, NoiseBand};
use crate::compare::verdict::same_plan;
use crate::compare::warnings::{
    bind_dependent_partial_index_raw_message, unapplied_migrations_message,
};
use crate::contract::{SCHEMA_VERSION, WARNING_CODES, WARNING_MESSAGES, code};
use crate::engine::db::BindValue;
use crate::engine::result::{Comparison, format_row};
use crate::report::format::{
    D1_CAUTION, MEASURE_CACHE, MEASURE_ORDER, MEASURE_SCOPE, MEASURE_WARMUP, WRITE_MEASURE_CACHE,
    WRITE_MEASURE_ORDER, WRITE_MEASURE_SCOPE, WRITE_MEASURE_WARMUP,
};
use crate::report::model::{
    Header, Measurement, Outcome, Report, Seed, SqlWarning, Stats, TimeSummary, Verdict,
    build_mode_str, plan_kind_str, rust_version_str,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonStyle {
    Indented,
    Minified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonOptions {
    pub style: JsonStyle,
    pub sql_warnings: bool,
}

impl Default for JsonOptions {
    fn default() -> Self {
        Self {
            style: JsonStyle::Indented,
            sql_warnings: true,
        }
    }
}

pub fn escape_json_text(value: &str) -> Cow<'_, str> {
    if !value.contains('\\') {
        return Cow::Borrowed(value);
    }
    Cow::Owned(value.replace('\\', "\\\\"))
}

pub fn write_json_report(
    out: &mut String,
    header: &Header<'_>,
    before: &Measurement,
    after: &Measurement,
    outcome: &Outcome,
    report: &Report<'_>,
) -> Result<(), serde_json::Error> {
    write_json_to(
        out,
        header,
        Some(before),
        after,
        Some(outcome),
        report,
        JsonOptions::default(),
    )?;
    out.push('\n');
    Ok(())
}

pub fn write_json_to(
    out: &mut String,
    header: &Header<'_>,
    before: Option<&Measurement>,
    after: &Measurement,
    outcome: Option<&Outcome>,
    report: &Report<'_>,
    options: JsonOptions,
) -> Result<(), serde_json::Error> {
    let writing = header.write_path.is_some();
    let payload = JsonReport {
        schema_version: SCHEMA_VERSION,
        exit_code: header.exit_code,
        statement: if writing { "write" } else { "select" },
        verdict: report.judgement.verdict.as_str(),
        verdict_reasons: report
            .judgement
            .reasons
            .iter()
            .map(|r| escape_json_text(r))
            .collect(),
        result: outcome.map_or("incomparable", |o| o.verdict.as_str()),
        row_order: outcome.map_or("not-applicable", row_order_text),
        result_reasons: outcome
            .map(|o| {
                o.reasons
                    .iter()
                    .map(|r| JsonReason {
                        text: escape_json_text(&r.text),
                        hint: r.hint.as_deref().map(escape_json_text),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        row_differences: build_row_differences(
            outcome.and_then(|o| o.comparison.as_ref()),
            header.show_rows,
        ),
        plan_changed: before.is_none_or(|b| !same_plan(&b.plan, &after.plan)),
        baseline: before.map(|m| build_measurement(m, writing)),
        variant: build_measurement(after, writing),
        timing: report.timing.map(build_timing),
        warnings: build_warnings(report),
        sql_warnings: if options.sql_warnings {
            Some(
                report
                    .sql_warnings
                    .iter()
                    .map(build_sql_warning)
                    .collect(),
            )
        } else {
            None
        },
        size_bytes: JsonSizeBytes {
            baseline: report.sizes.baseline,
            variant: report.sizes.variant,
            increase: i128::from(report.sizes.variant) - i128::from(report.sizes.baseline),
        },
        inputs: JsonInputs {
            database: escape_json_text(header.database_path),
            write: header.write_path.map(escape_json_text),
            select: if writing {
                None
            } else {
                Some(escape_json_text(header.select_path))
            },
            index_sql: escape_json_text(header.index_path),
        },
        seed_data: header.seed.as_ref().map(build_seed),
        environment: JsonEnvironment {
            qenome_version: header.qenome_version,
            sqlite_version: escape_json_text(header.sqlite_version),
            sqlite_source_id: escape_json_text(header.sqlite_source_id),
            rust_version: rust_version_str(),
            build_mode: build_mode_str(),
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            work_dir_parent: escape_json_text(header.work_parent),
        },
        d1: header.d1.as_ref().map(|d1| JsonD1 {
            binding: escape_json_text(d1.binding),
            config: escape_json_text(d1.config_path),
            database_id: escape_json_text(d1.database_id),
            local_database: escape_json_text(d1.local_path),
            sqlite_version: escape_json_text(d1.sqlite_version),
            sqlite_version_note: Cow::Owned(format!(
                "SQLite {} here (bundled, runs the comparison) and SQLite {} in D1; plans and times can differ",
                header.sqlite_version, d1.sqlite_version
            )),
            caution: D1_CAUTION,
        }),
        measurement: JsonMeasurementMeta {
            runs_per_copy: if writing {
                report.write_runs as usize
            } else {
                report.timing.map_or(0, |t| t.rounds)
            },
            warmup: if writing {
                WRITE_MEASURE_WARMUP
            } else {
                MEASURE_WARMUP
            },
            order: if writing {
                WRITE_MEASURE_ORDER
            } else {
                MEASURE_ORDER
            },
            scope: if writing {
                WRITE_MEASURE_SCOPE
            } else {
                MEASURE_SCOPE
            },
            cache: if writing {
                WRITE_MEASURE_CACHE
            } else {
                MEASURE_CACHE
            },
        },
        binds: build_binds(header),
    };

    let serialized = match options.style {
        JsonStyle::Indented => serde_json::to_string_pretty(&payload)?,
        JsonStyle::Minified => serde_json::to_string(&payload)?,
    };
    out.push_str(&serialized);
    Ok(())
}

fn row_order_text(outcome: &Outcome) -> &'static str {
    if outcome.verdict != Verdict::Match {
        return "not-applicable";
    }
    if outcome
        .comparison
        .as_ref()
        .is_some_and(|comparison| comparison.same_order)
    {
        "same"
    } else {
        "differs"
    }
}

fn build_row_differences(comparison: Option<&Comparison>, show_rows: bool) -> JsonRowDifferences {
    let Some(comparison) = comparison else {
        return JsonRowDifferences {
            baseline_only: 0,
            variant_only: 0,
            baseline_only_examples: Vec::new(),
            variant_only_examples: Vec::new(),
        };
    };
    JsonRowDifferences {
        baseline_only: comparison.baseline_only,
        variant_only: comparison.variant_only,
        baseline_only_examples: if show_rows {
            comparison
                .baseline_examples
                .iter()
                .map(|row| format_row(row))
                .collect()
        } else {
            Vec::new()
        },
        variant_only_examples: if show_rows {
            comparison
                .variant_examples
                .iter()
                .map(|row| format_row(row))
                .collect()
        } else {
            Vec::new()
        },
    }
}

fn build_measurement<'a>(measurement: &'a Measurement, writing: bool) -> JsonMeasurement<'a> {
    JsonMeasurement {
        rows: measurement.rows,
        plan: measurement
            .plan
            .rows
            .iter()
            .map(|row| JsonPlanRow {
                id: row.id,
                parent: row.parent,
                kind: plan_kind_str(row.label.kind),
                covering: row.label.covering,
                automatic: row.label.automatic,
                detail: escape_json_text(&row.detail),
            })
            .collect(),
        counters: JsonCounters {
            rows_read: measurement.counters.rows_read,
            rows_written: measurement.counters.rows_written,
            fullscan_steps: measurement.counters.fullscan_steps,
            vm_steps: measurement.counters.vm_steps,
            sort_ops: measurement.counters.sort_ops,
            autoindex_rows: measurement.counters.autoindex_rows,
        },
        changes: writing.then_some(measurement.changes),
        total_changes: writing.then_some(measurement.total_changes),
        executions: writing.then_some(measurement.executions),
    }
}

fn build_timing(timing: &TimeSummary) -> JsonTiming {
    let ratio = if timing.baseline.median == 0 {
        None
    } else {
        Some((timing.variant.median as f64) / (timing.baseline.median as f64))
    };
    JsonTiming {
        rounds: timing.rounds,
        noise_band: JsonNoiseBand::from(timing.evidence.noise_band),
        confidence_interval: timing
            .evidence
            .confidence_interval
            .map(JsonConfidenceInterval::from),
        median_difference_ns: timing.evidence.median_difference_ns,
        effect: timing.evidence.effect.as_str(),
        unavailable_reason: timing.evidence.unavailable_reason,
        variant_faster_rounds: timing.variant_faster_rounds,
        ratio,
        baseline: JsonStats::from(timing.baseline),
        variant: JsonStats::from(timing.variant),
    }
}

fn build_warnings<'a>(report: &'a Report<'a>) -> Vec<JsonWarning<'a>> {
    let mut warnings = Vec::new();
    let enabled = [
        report.warnings.no_analyze_stats,
        report.warnings.data_too_small,
    ];
    for ((active, warning_code), default_message) in
        enabled.into_iter().zip(WARNING_CODES).zip(WARNING_MESSAGES)
    {
        if !active {
            continue;
        }
        if warning_code == code::DATA_TOO_SMALL
            && let Some(detail) = &report.warnings.small_data
        {
            warnings.push(JsonWarning {
                code: warning_code,
                message: escape_json_text(&detail.message),
                table: Some(escape_json_text(&detail.table)),
                rows: Some(detail.rows),
                full_scan: Some(detail.full_scan),
                next_command: detail.next_command.as_deref().map(escape_json_text),
            });
            continue;
        }
        warnings.push(JsonWarning {
            code: warning_code,
            message: Cow::Borrowed(default_message),
            table: None,
            rows: None,
            full_scan: None,
            next_command: None,
        });
    }
    if let Some(name) = report.warnings.bind_dependent_partial_index.as_deref() {
        let message = bind_dependent_partial_index_raw_message(name);
        warnings.push(JsonWarning {
            code: code::BIND_DEPENDENT_PARTIAL_INDEX,
            message: Cow::Owned(escape_json_text(&message).into_owned()),
            table: None,
            rows: None,
            full_scan: None,
            next_command: None,
        });
    }
    if let Some(pending) = report.warnings.unapplied_migrations.as_ref() {
        let message = unapplied_migrations_message(pending);
        warnings.push(JsonWarning {
            code: code::UNAPPLIED_MIGRATIONS,
            message: Cow::Owned(escape_json_text(&message).into_owned()),
            table: None,
            rows: None,
            full_scan: None,
            next_command: None,
        });
    }
    warnings
}

fn build_sql_warning(warning: &SqlWarning) -> JsonSqlWarning<'_> {
    JsonSqlWarning {
        code: warning.code,
        severity: warning.severity,
        message: escape_json_text(warning.message),
        line: warning.line,
        column: warning.column,
        plan_checked: warning.plan_checked,
    }
}

fn build_seed<'a>(seed: &'a Seed<'a>) -> JsonSeed<'a> {
    JsonSeed {
        path: escape_json_text(seed.path),
        seed: seed.seed,
        rows: seed.rows,
        tables: seed
            .tables
            .iter()
            .map(|table| JsonSeedTable {
                table: escape_json_text(table.table),
                rows: table.rows,
            })
            .collect(),
    }
}

fn build_binds<'a>(header: &'a Header<'a>) -> Vec<JsonBind<'a>> {
    header
        .binds
        .iter()
        .map(|bind| match &bind.value {
            BindValue::Int(value) => JsonBind {
                number: bind.number,
                kind: "int",
                text_bytes: None,
                value: header.show_binds.then_some(JsonBindValue::Int(*value)),
            },
            BindValue::Real(value) => JsonBind {
                number: bind.number,
                kind: "real",
                text_bytes: None,
                value: header.show_binds.then(|| {
                    if value.is_finite() {
                        JsonBindValue::Real(*value)
                    } else if value.is_nan() {
                        JsonBindValue::Text(Cow::Borrowed("nan"))
                    } else if *value > 0.0 {
                        JsonBindValue::Text(Cow::Borrowed("inf"))
                    } else {
                        JsonBindValue::Text(Cow::Borrowed("-inf"))
                    }
                }),
            },
            BindValue::Text(value) => JsonBind {
                number: bind.number,
                kind: "text",
                text_bytes: Some(value.len()),
                value: header
                    .show_binds
                    .then(|| JsonBindValue::Text(escape_json_text(value))),
            },
            BindValue::Null => JsonBind {
                number: bind.number,
                kind: "null",
                text_bytes: None,
                value: header.show_binds.then_some(JsonBindValue::Null),
            },
        })
        .collect()
}

#[derive(Serialize)]
struct JsonReport<'a> {
    schema_version: u8,
    exit_code: u8,
    statement: &'static str,
    verdict: &'static str,
    verdict_reasons: Vec<Cow<'a, str>>,
    result: &'static str,
    row_order: &'static str,
    result_reasons: Vec<JsonReason<'a>>,
    row_differences: JsonRowDifferences,
    plan_changed: bool,
    baseline: Option<JsonMeasurement<'a>>,
    variant: JsonMeasurement<'a>,
    timing: Option<JsonTiming>,
    warnings: Vec<JsonWarning<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sql_warnings: Option<Vec<JsonSqlWarning<'a>>>,
    size_bytes: JsonSizeBytes,
    inputs: JsonInputs<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed_data: Option<JsonSeed<'a>>,
    environment: JsonEnvironment<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    d1: Option<JsonD1<'a>>,
    measurement: JsonMeasurementMeta,
    binds: Vec<JsonBind<'a>>,
}

#[derive(Serialize)]
struct JsonReason<'a> {
    text: Cow<'a, str>,
    hint: Option<Cow<'a, str>>,
}

#[derive(Serialize)]
struct JsonRowDifferences {
    baseline_only: usize,
    variant_only: usize,
    baseline_only_examples: Vec<String>,
    variant_only_examples: Vec<String>,
}

#[derive(Serialize)]
struct JsonMeasurement<'a> {
    rows: u64,
    plan: Vec<JsonPlanRow<'a>>,
    counters: JsonCounters,
    #[serde(skip_serializing_if = "Option::is_none")]
    changes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_changes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    executions: Option<u32>,
}

#[derive(Serialize)]
struct JsonPlanRow<'a> {
    id: i64,
    parent: i64,
    kind: &'static str,
    covering: bool,
    automatic: bool,
    detail: Cow<'a, str>,
}

#[derive(Serialize)]
struct JsonCounters {
    rows_read: u32,
    rows_written: u32,
    fullscan_steps: u32,
    vm_steps: u32,
    sort_ops: u32,
    autoindex_rows: u32,
}

#[derive(Serialize)]
struct JsonNoiseBand {
    method: &'static str,
    pairs: usize,
    threshold_ns: u64,
}

impl From<NoiseBand> for JsonNoiseBand {
    fn from(value: NoiseBand) -> Self {
        Self {
            method: value.method,
            pairs: value.pairs,
            threshold_ns: value.threshold_ns,
        }
    }
}

#[derive(Serialize)]
struct JsonConfidenceInterval {
    method: &'static str,
    level: f64,
    coverage: f64,
    lower_ns: f64,
    upper_ns: f64,
}

impl From<ConfidenceInterval> for JsonConfidenceInterval {
    fn from(value: ConfidenceInterval) -> Self {
        Self {
            method: value.method,
            level: value.level,
            coverage: value.coverage,
            lower_ns: value.lower_ns,
            upper_ns: value.upper_ns,
        }
    }
}

#[derive(Serialize)]
struct JsonTiming {
    rounds: usize,
    noise_band: JsonNoiseBand,
    confidence_interval: Option<JsonConfidenceInterval>,
    median_difference_ns: f64,
    effect: &'static str,
    unavailable_reason: Option<&'static str>,
    variant_faster_rounds: usize,
    ratio: Option<f64>,
    baseline: JsonStats,
    variant: JsonStats,
}

#[derive(Serialize)]
struct JsonStats {
    median_ns: u64,
    p25_ns: u64,
    p75_ns: u64,
    min_ns: u64,
    max_ns: u64,
}

impl From<Stats> for JsonStats {
    fn from(value: Stats) -> Self {
        Self {
            median_ns: value.median,
            p25_ns: value.p25,
            p75_ns: value.p75,
            min_ns: value.min,
            max_ns: value.max,
        }
    }
}

#[derive(Serialize)]
struct JsonWarning<'a> {
    code: &'a str,
    message: Cow<'a, str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    table: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rows: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_scan: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_command: Option<Cow<'a, str>>,
}

#[derive(Serialize)]
struct JsonSqlWarning<'a> {
    code: &'a str,
    severity: &'a str,
    message: Cow<'a, str>,
    line: u32,
    column: u32,
    plan_checked: bool,
}

#[derive(Serialize)]
struct JsonSizeBytes {
    baseline: u64,
    variant: u64,
    increase: i128,
}

#[derive(Serialize)]
struct JsonInputs<'a> {
    database: Cow<'a, str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    write: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    select: Option<Cow<'a, str>>,
    index_sql: Cow<'a, str>,
}

#[derive(Serialize)]
struct JsonSeed<'a> {
    path: Cow<'a, str>,
    seed: u64,
    rows: u64,
    tables: Vec<JsonSeedTable<'a>>,
}

#[derive(Serialize)]
struct JsonSeedTable<'a> {
    table: Cow<'a, str>,
    rows: u64,
}

#[derive(Serialize)]
struct JsonEnvironment<'a> {
    qenome_version: &'a str,
    sqlite_version: Cow<'a, str>,
    sqlite_source_id: Cow<'a, str>,
    rust_version: &'static str,
    build_mode: &'static str,
    os: &'static str,
    arch: &'static str,
    work_dir_parent: Cow<'a, str>,
}

#[derive(Serialize)]
struct JsonD1<'a> {
    binding: Cow<'a, str>,
    config: Cow<'a, str>,
    database_id: Cow<'a, str>,
    local_database: Cow<'a, str>,
    sqlite_version: Cow<'a, str>,
    sqlite_version_note: Cow<'a, str>,
    caution: &'static str,
}

#[derive(Serialize)]
struct JsonMeasurementMeta {
    runs_per_copy: usize,
    warmup: &'static str,
    order: &'static str,
    scope: &'static str,
    cache: &'static str,
}

#[derive(Serialize)]
struct JsonBind<'a> {
    number: u64,
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    text_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<JsonBindValue<'a>>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum JsonBindValue<'a> {
    Int(i64),
    Real(f64),
    Text(Cow<'a, str>),
    Null,
}

#[cfg(test)]
mod tests {
    use super::{JsonOptions, JsonStyle, escape_json_text, write_json_report, write_json_to};
    use crate::compare::sql_warnings::SqlWarning;
    use crate::compare::verdict::{Judgement, Measurement, Outcome, RowVerdict, Verdict};
    use crate::compare::warnings::Warnings;
    use crate::engine::db::{BindArg, BindValue, Counters, Plan, PlanKind, PlanLabel, PlanRow};
    use crate::engine::result::Comparison;
    use crate::report::model::{Header, Report, Sizes};

    #[test]
    fn json_report_matches_schema_and_hides_binds_by_default() {
        let binds = [
            BindArg {
                number: 1,
                value: BindValue::Int(7),
            },
            BindArg {
                number: 2,
                value: BindValue::Text("secret".to_string()),
            },
        ];
        let header = Header {
            database_path: "db.sqlite",
            select_path: "select.sql",
            write_path: None,
            index_path: "index.sql",
            work_parent: "/tmp",
            sqlite_version: "3.54.1",
            sqlite_source_id: "test-source",
            qenome_version: "0.4.3",
            binds: &binds,
            show_binds: false,
            show_rows: false,
            exit_code: 0,
            d1: None,
            seed: None,
        };
        let measurement = Measurement {
            rows: 100,
            plan: Plan {
                rows: vec![PlanRow {
                    id: 2,
                    parent: 0,
                    label: PlanLabel {
                        kind: PlanKind::Scan,
                        covering: false,
                        automatic: false,
                    },
                    detail: "SCAN events".to_string(),
                }],
            },
            counters: Counters {
                rows_read: 200_000,
                rows_written: 0,
                fullscan_steps: 199_999,
                vm_steps: 600_407,
                sort_ops: 0,
                autoindex_rows: 0,
            },
            columns: 1,
            changes: 0,
            total_changes: 0,
            executions: 0,
        };
        let outcome = Outcome {
            verdict: Verdict::Match,
            comparison: Some(Comparison {
                matched: true,
                same_order: true,
                baseline_only: 0,
                variant_only: 0,
                baseline_examples: Vec::new(),
                variant_examples: Vec::new(),
            }),
            reasons: Vec::new(),
        };
        let judgement = Judgement::new(RowVerdict::Improved);
        let warnings = Warnings {
            no_analyze_stats: true,
            ..Warnings::default()
        };
        let sql_warnings = [SqlWarning {
            code: "select_star",
            severity: "info",
            message: "SELECT * reads every column.",
            line: 1,
            column: 8,
            plan_checked: false,
        }];
        let report = Report {
            timing: None,
            sizes: Sizes {
                baseline: 5_087_232,
                variant: 7_258_112,
            },
            judgement: &judgement,
            warnings: &warnings,
            sql_warnings: &sql_warnings,
            write_runs: 0,
        };

        let mut out = String::new();
        write_json_report(
            &mut out,
            &header,
            &measurement,
            &measurement,
            &outcome,
            &report,
        )
        .unwrap();
        assert!(out.ends_with('\n'));
        assert!(!out.contains("secret"));
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["schema_version"], 2);
        assert_eq!(parsed["verdict"], "improved");
        assert!(parsed["environment"]["rust_version"].is_string());
        assert_eq!(parsed["binds"][1]["text_bytes"], 6);
        assert!(parsed["binds"][1].get("value").is_none());
        assert_eq!(parsed["sql_warnings"][0]["code"], "select_star");

        let mut compact = String::new();
        write_json_to(
            &mut compact,
            &header,
            Some(&measurement),
            &measurement,
            Some(&outcome),
            &report,
            JsonOptions {
                style: JsonStyle::Minified,
                sql_warnings: false,
            },
        )
        .unwrap();
        assert!(!compact.contains("sql_warnings"));
        assert_eq!(escape_json_text("a\\b"), "a\\\\b");
    }
}
