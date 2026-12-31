use std::fmt::Write as _;

use crate::compare::verdict::{parent_line, same_plan};
use crate::compare::warnings::{
    any_warnings, bind_dependent_partial_index_message, unapplied_migrations_text,
};
use crate::contract::{WARNING_CODES, WARNING_MESSAGES, code};
use crate::engine::result::format_row;
use crate::report::format::{
    D1_CAUTION, LINE_WIDTH, VALUE_COLUMN, write_bind, write_count, write_d1_version_note,
    write_duration, write_field, write_indent, write_label, write_mebibytes, write_signed,
    write_wrapped,
};
use crate::report::model::{
    Header, Measurement, Outcome, Plan, PlanRow, Report, RowVerdict, SqlWarning, TimeEffect,
    Verdict, Warnings, plan_kind_str,
};

const IMPROVED_SELECT: &str = "improved: the rows match and at least 1% fewer rows were read";
const IMPROVED_WRITE: &str =
    "improved: the RETURNING rows match and at least 1% fewer rows were read";
const BELOW_MIN_SELECT: &str = "no-effect: the rows match, but the read reduction is below 1%";
const BELOW_MIN_WRITE: &str =
    "no-effect: the RETURNING rows match, but the read reduction is below 1%";
const DEBUG_NOTE: &str =
    "  debug build (no optimization): the times are slower than a release build\n";
const ROW_ORDER_DIFFERS: &str = "differs (reference only; rows may change order without ORDER BY or among equal ORDER BY keys, and ORDER BY itself is not checked)";

fn write_human_warnings(out: &mut String, warnings: &Warnings) {
    if !any_warnings(warnings) {
        return;
    }
    out.push_str("\nWarnings\n");
    let enabled = [warnings.no_analyze_stats, warnings.data_too_small];
    for ((active, warning_code), default_message) in
        enabled.into_iter().zip(WARNING_CODES).zip(WARNING_MESSAGES)
    {
        if !active {
            continue;
        }
        let text = if warning_code == code::DATA_TOO_SMALL {
            warnings
                .small_data
                .as_ref()
                .map_or(default_message, |detail| detail.message.as_str())
        } else {
            default_message
        };
        write_human_warning(out, warning_code, text);
    }
    if let Some(name) = warnings.bind_dependent_partial_index.as_deref() {
        let message = bind_dependent_partial_index_message(name);
        write_human_warning(out, code::BIND_DEPENDENT_PARTIAL_INDEX, &message);
    }
    if let Some(pending) = warnings.unapplied_migrations.as_ref() {
        let message = unapplied_migrations_text(pending);
        write_human_warning(out, code::UNAPPLIED_MIGRATIONS, &message);
    }
}

pub fn write_human_warning(out: &mut String, warning_code: &str, message: &str) {
    let line = format!("warning: {warning_code}: {message}");
    write_indent(out, 2);
    write_wrapped(out, &line, 2, 4);
    out.push('\n');
}

fn write_sql_warnings(out: &mut String, path: &str, warnings: &[SqlWarning]) {
    if warnings.is_empty() {
        return;
    }
    out.push_str("\nSQL warnings\n");
    for warning in warnings {
        write_sql_warning_line(out, "", path, warning);
    }
}

pub fn write_sql_warning_line(out: &mut String, prefix: &str, path: &str, warning: &SqlWarning) {
    let line = format!(
        "{prefix}{path}:{}:{}: {}: {}: {}",
        warning.line, warning.column, warning.severity, warning.code, warning.message
    );
    write_indent(out, 2);
    write_wrapped(out, &line, 2, 4);
    out.push('\n');
}

fn write_d1_human(out: &mut String, header: &Header<'_>) {
    let Some(d1) = &header.d1 else {
        return;
    };
    out.push_str("\nD1\n");
    write_field(out, "binding", d1.binding);
    write_field(out, "config", d1.config_path);
    write_field(out, "database id", d1.database_id);
    write_field(out, "local file", d1.local_path);
    let mut note = String::new();
    write_d1_version_note(&mut note, header.sqlite_version, d1.sqlite_version);
    write_field(out, "sqlite", &note);
    write_field(out, "caution", D1_CAUTION);
}

pub fn write_human_summary(
    out: &mut String,
    header: &Header<'_>,
    before: &Measurement,
    after: &Measurement,
    outcome: &Outcome,
    report: &Report<'_>,
) {
    write_overview(out, header, before, after, outcome, report);
    if header.d1.is_some() {
        write_d1_human(out, header);
    }
    out.push('\n');
    write_side_by_side(out, before, after, report, header.write_path.is_some());
    out.push_str("\nQuery plan\n");
    out.push_str("  baseline (candidate index not applied)\n");
    write_plan(out, &before.plan);
    out.push_str("  variant (candidate index applied)\n");
    write_plan(out, &after.plan);
    if outcome.verdict != Verdict::Match
        || outcome
            .comparison
            .as_ref()
            .is_some_and(|comparison| !comparison.same_order)
    {
        out.push_str("\nResult rows\n");
        write_rows_detail(out, outcome, header.show_rows);
    }
    write_human_warnings(out, report.warnings);
    write_sql_warnings(
        out,
        header.write_path.unwrap_or(header.select_path),
        report.sql_warnings,
    );
}

fn write_overview(
    out: &mut String,
    header: &Header<'_>,
    before: &Measurement,
    after: &Measurement,
    outcome: &Outcome,
    report: &Report<'_>,
) {
    out.push_str("Summary\n");
    if let Some(path) = header.write_path {
        write_field(out, "write", path);
    }
    write_field(
        out,
        "result rows",
        match outcome.verdict {
            Verdict::Match => "match (the same rows on both copies)",
            Verdict::Mismatch => "MISMATCH (the rows differ; the cause is not determined)",
            Verdict::Incomparable => "INCOMPARABLE (the rows cannot be compared; see Result rows)",
        },
    );

    let writing = header.write_path.is_some();
    if writing {
        let mut text = String::new();
        write_row_pair(&mut text, before.rows, after.rows);
        write_field(out, "returning rows", &text);
    }

    let mut text = String::new();
    write_row_pair(
        &mut text,
        u64::from(before.counters.rows_read),
        u64::from(after.counters.rows_read),
    );
    write_field(out, "rows read", &text);

    text.clear();
    write_row_pair(
        &mut text,
        u64::from(before.counters.rows_written),
        u64::from(after.counters.rows_written),
    );
    write_field(out, "rows written", &text);

    if writing {
        text.clear();
        write_row_pair(&mut text, before.changes, after.changes);
        write_field(out, "rows changed", &text);

        text.clear();
        write_row_pair(&mut text, before.total_changes, after.total_changes);
        write_field(out, "total changed", &text);

        text.clear();
        let _ = write!(
            &mut text,
            "{} per copy (each run rolled back)",
            before.executions
        );
        write_field(out, "write runs", &text);
    }

    let same_reads = before.counters.rows_read == after.counters.rows_read;
    write_field(
        out,
        "verdict",
        match report.judgement.verdict {
            RowVerdict::Improved => {
                if writing {
                    IMPROVED_WRITE
                } else {
                    IMPROVED_SELECT
                }
            }
            RowVerdict::NoEffect => {
                if writing && same_reads {
                    "no-effect: the RETURNING rows match, and both copies read and write the same rows"
                } else if writing {
                    BELOW_MIN_WRITE
                } else if same_reads {
                    "no-effect: the rows match, and the variant reads the same rows"
                } else {
                    BELOW_MIN_SELECT
                }
            }
            RowVerdict::NeedsCheck => "needs-check:",
            RowVerdict::Regressed => "regressed:",
            RowVerdict::NotJudged => "not-judged:",
        },
    );

    for reason in &report.judgement.reasons {
        write_indent(out, VALUE_COLUMN);
        out.push_str("- ");
        write_wrapped(out, reason, VALUE_COLUMN + 2, VALUE_COLUMN + 2);
        out.push('\n');
    }

    if let Some(detail) = &report.warnings.small_data {
        let scan = if detail.full_scan {
            " A full scan reads every row, so this count does not mean a missing index is harmless."
        } else {
            ""
        };
        let data_line = format!(
            "{} has {} rows, fewer than 1000 rows.{scan}",
            detail.table, detail.rows
        );
        if data_line.len() <= 768 {
            write_field(out, "data", &data_line);
        } else {
            write_field(out, "data", "TOO SMALL: fewer than 1000 rows");
        }
        if let Some(next_command) = &detail.next_command {
            write_field(out, "next", next_command);
        }
    }

    write_field(
        out,
        "query plan",
        if same_plan(&before.plan, &after.plan) {
            "the same on both copies"
        } else {
            "changed on the variant"
        },
    );

    if let Some(seed) = &header.seed {
        write_field(out, "seed data", seed.path);
        let table_word = if seed.tables.len() == 1 {
            "table"
        } else {
            "tables"
        };
        let seed_text = format!(
            "seed {}, {} rows in {} {table_word}",
            seed.seed,
            seed.rows,
            seed.tables.len()
        );
        write_field(out, "seed", &seed_text);
    }

    text.clear();
    if let Some(timing) = report.timing {
        text.push_str("median ");
        write_duration(&mut text, timing.baseline.median);
        text.push_str(" -> ");
        write_duration(&mut text, timing.variant.median);
        text.push_str("; ");
        write_time_assessment(
            &mut text,
            timing.baseline.median,
            timing.variant.median,
            timing.evidence.effect,
        );
    } else if writing {
        text.push_str(
            "not timed (write mode; every run is rolled back and no timing rounds are run)",
        );
    } else {
        text.push_str("not measured (0 rounds; reference only)");
    }
    write_field(out, "time", &text);

    if let Some(timing) = report.timing {
        text.clear();
        text.push_str("A/A p95 ");
        write_duration(&mut text, timing.evidence.noise_band.threshold_ns);
        let _ = write!(
            &mut text,
            " over {} pairs (empirical; reference only)",
            timing.evidence.noise_band.pairs
        );
        write_field(out, "time noise", &text);
    }

    text.clear();
    let increase = i128::from(report.sizes.variant) - i128::from(report.sizes.baseline);
    write_signed(&mut text, increase);
    text.push_str(" bytes (");
    write_mebibytes(&mut text, increase);
    text.push_str("; the whole database file, not the index alone)");
    write_field(out, "db size", &text);

    if header.show_binds && !header.binds.is_empty() {
        write_label(out, "binds");
        for (at, bind) in header.binds.iter().enumerate() {
            if at != 0 {
                out.push_str(", ");
            }
            write_bind(out, bind, true);
        }
        out.push('\n');
    }

    if cfg!(debug_assertions) {
        out.push_str(DEBUG_NOTE);
    }
}

fn write_side_by_side(
    out: &mut String,
    before: &Measurement,
    after: &Measurement,
    report: &Report<'_>,
    writing: bool,
) {
    let _ = writeln!(
        out,
        "{:<22}{:>16}{:>16}{:>16}",
        "Baseline vs variant", "baseline", "variant", "change"
    );
    write_count_row(
        out,
        "rows read",
        u64::from(before.counters.rows_read),
        u64::from(after.counters.rows_read),
    );
    write_count_row(
        out,
        "rows written",
        u64::from(before.counters.rows_written),
        u64::from(after.counters.rows_written),
    );
    if writing {
        write_count_row(out, "rows changed", before.changes, after.changes);
        write_count_row(
            out,
            "total changed",
            before.total_changes,
            after.total_changes,
        );
    }
    write_count_row(
        out,
        if writing {
            "returning rows"
        } else {
            "result rows"
        },
        before.rows,
        after.rows,
    );
    write_count_row(
        out,
        "fullscan-steps",
        u64::from(before.counters.fullscan_steps),
        u64::from(after.counters.fullscan_steps),
    );
    write_count_row(
        out,
        "vm-steps",
        u64::from(before.counters.vm_steps),
        u64::from(after.counters.vm_steps),
    );
    if before.counters.sort_ops != 0 || after.counters.sort_ops != 0 {
        write_count_row(
            out,
            "sort-ops",
            u64::from(before.counters.sort_ops),
            u64::from(after.counters.sort_ops),
        );
    }
    if before.counters.autoindex_rows != 0 || after.counters.autoindex_rows != 0 {
        write_count_row(
            out,
            "autoindex-rows",
            u64::from(before.counters.autoindex_rows),
            u64::from(after.counters.autoindex_rows),
        );
    }
    if let Some(timing) = report.timing {
        write_time_row(out, "time p25", timing.baseline.p25, timing.variant.p25, "");
        write_time_row(out, "time p75", timing.baseline.p75, timing.variant.p75, "");
    }
    write_count_row(
        out,
        "db file bytes",
        report.sizes.baseline,
        report.sizes.variant,
    );
}

fn write_count_row(out: &mut String, label: &str, baseline: u64, variant: u64) {
    let mut baseline_text = String::new();
    let mut variant_text = String::new();
    let mut change_text = String::new();
    write_count(&mut baseline_text, u128::from(baseline));
    write_count(&mut variant_text, u128::from(variant));
    if baseline == variant {
        change_text.push_str("same");
    } else {
        write_signed(&mut change_text, i128::from(variant) - i128::from(baseline));
    }
    write_table_row(out, label, &baseline_text, &variant_text, &change_text);
}

fn write_time_row(out: &mut String, label: &str, baseline: u64, variant: u64, change: &str) {
    let mut baseline_text = String::new();
    let mut variant_text = String::new();
    write_duration(&mut baseline_text, baseline);
    write_duration(&mut variant_text, variant);
    write_table_row(out, label, &baseline_text, &variant_text, change);
}

fn write_table_row(out: &mut String, label: &str, baseline: &str, variant: &str, change: &str) {
    let _ = write!(out, "  {label:<20}{baseline:>16}{variant:>16}");
    if !change.is_empty() {
        let _ = write!(out, "{change:>16}");
    }
    out.push('\n');
}

fn write_row_pair(out: &mut String, baseline: u64, variant: u64) {
    write_count(out, u128::from(baseline));
    out.push_str(" -> ");
    write_count(out, u128::from(variant));
}

pub fn write_time_assessment(out: &mut String, baseline: u64, variant: u64, effect: TimeEffect) {
    match effect {
        TimeEffect::Faster | TimeEffect::Slower => {
            let direction = if effect == TimeEffect::Faster {
                "faster"
            } else {
                "slower"
            };
            if baseline == variant {
                let _ = write!(
                    out,
                    "{direction} in the paired rounds (the medians are equal; reference only)"
                );
                return;
            }
            let same_direction = if effect == TimeEffect::Faster {
                variant < baseline
            } else {
                variant > baseline
            };
            if !same_direction {
                let _ = write!(
                    out,
                    "{direction} in the paired rounds (the medians differ in the other direction; reference only)"
                );
                return;
            }
            write_ratio_magnitude(out, baseline, variant);
            let _ = write!(out, " {direction} (reference only)");
        }
        TimeEffect::NoDifference => {
            out.push_str("no clear difference in the paired rounds (reference only)");
        }
        TimeEffect::InsufficientSamples => {
            if baseline == 0 || variant == 0 {
                out.push_str(
                    "median ratio n/a (the paired rounds cannot judge the direction; reference only)",
                );
                return;
            }
            out.push_str("median ratio ");
            write_ratio_magnitude(out, baseline, variant);
            out.push_str(" (the paired rounds cannot judge the direction; reference only)");
        }
    }
}

fn write_ratio_magnitude(out: &mut String, baseline: u64, variant: u64) {
    let larger = baseline.max(variant);
    let smaller = baseline.min(variant);
    let ratio = (larger as f64) / (smaller as f64);
    if ratio >= 10.0 {
        let _ = write!(out, "{ratio:.0}x");
    } else if ratio >= 2.0 {
        let _ = write!(out, "{ratio:.1}x");
    } else {
        let _ = write!(out, "{ratio:.2}x");
    }
}

fn write_plan(out: &mut String, plan: &Plan) {
    if plan.rows.is_empty() {
        out.push_str("    (no plan lines)\n");
        return;
    }
    let nested = plan_nested(plan);
    for row in &plan.rows {
        let indent = 4 + 2 * plan_depth(plan, row);
        let mut labels = String::new();
        let _ = write!(&mut labels, "[{}", plan_kind_str(row.label.kind));
        if row.label.covering {
            labels.push_str(", covering");
        }
        if row.label.automatic {
            labels.push_str(", automatic");
        }
        if nested {
            let _ = write!(&mut labels, "; id {}, parent {}", row.id, row.parent);
        }
        labels.push(']');

        write_indent(out, indent);
        out.push_str(&row.detail);
        if indent + row.detail.len() + 2 + labels.len() > LINE_WIDTH {
            out.push('\n');
            write_indent(out, indent + 2);
        } else {
            out.push_str("  ");
        }
        out.push_str(&labels);
        out.push('\n');
    }
}

fn plan_nested(plan: &Plan) -> bool {
    plan.rows.iter().any(|row| plan_depth(plan, row) != 0)
}

pub fn plan_depth(plan: &Plan, row: &PlanRow) -> usize {
    let mut depth = 0usize;
    let mut parent = row.parent;
    while depth < plan.rows.len() {
        let Some(line) = parent_line(plan, parent) else {
            break;
        };
        depth += 1;
        parent = plan.rows[line].parent;
    }
    depth
}

fn write_rows_detail(out: &mut String, outcome: &Outcome, show_rows: bool) {
    if outcome.verdict == Verdict::Match {
        write_field(out, "row order", ROW_ORDER_DIFFERS);
        return;
    }
    write_indent(out, 2);
    let intro = match outcome.verdict {
        Verdict::Mismatch => {
            "MISMATCH: the rows differ, compared as a multiset; the cause is not determined"
        }
        Verdict::Incomparable => "INCOMPARABLE: the rows of the two copies cannot be compared",
        Verdict::Match => unreachable!(),
    };
    write_wrapped(out, intro, 2, 4);
    out.push('\n');
    for reason in &outcome.reasons {
        out.push_str("  - ");
        write_wrapped(out, &reason.text, 4, 4);
        out.push('\n');
        if let Some(hint) = &reason.hint {
            out.push_str("    try: ");
            write_wrapped(out, hint, 9, 9);
            out.push('\n');
        }
    }
    if let Some(comparison) = &outcome.comparison
        && !comparison.matched
    {
        write_examples(
            out,
            "baseline only",
            comparison.baseline_only,
            &comparison.baseline_examples,
            show_rows,
        );
        write_examples(
            out,
            "variant only",
            comparison.variant_only,
            &comparison.variant_examples,
            show_rows,
        );
        if !show_rows
            && (!comparison.baseline_examples.is_empty() || !comparison.variant_examples.is_empty())
        {
            write_field(out, "examples", "rerun with --show-rows to see them");
        }
    }
}

fn write_examples(
    out: &mut String,
    label: &str,
    count: usize,
    examples: &[Vec<u8>],
    show_rows: bool,
) {
    let mut text = String::new();
    write_count(&mut text, count as u128);
    text.push_str(if count == 1 { " row" } else { " rows" });
    if show_rows && !examples.is_empty() {
        let _ = write!(&mut text, ", the first {} below", examples.len());
    }
    write_field(out, label, &text);
    if !show_rows {
        return;
    }
    for row in examples {
        write_indent(out, VALUE_COLUMN);
        out.push_str(&format_row(row));
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::{plan_depth, write_human_summary, write_time_assessment};
    use crate::compare::timing::{Evidence, NoiseBand, Stats, TimeEffect, TimeSummary};
    use crate::compare::verdict::{Judgement, Measurement, Outcome, RowVerdict, Verdict};
    use crate::compare::warnings::Warnings;
    use crate::engine::db::{BindArg, BindValue, Counters, Plan, PlanKind, PlanLabel, PlanRow};
    use crate::engine::result::Comparison;
    use crate::report::format::LINE_WIDTH;
    use crate::report::model::{Header, Report, Sizes};

    #[test]
    fn time_assessment_matches_zig_cases() {
        let cases = [
            (
                TimeEffect::Faster,
                230_000,
                1_000,
                "230x faster (reference only)",
            ),
            (
                TimeEffect::Slower,
                1_000,
                1_800,
                "1.80x slower (reference only)",
            ),
            (
                TimeEffect::Faster,
                1_000,
                990,
                "1.01x faster (reference only)",
            ),
            (
                TimeEffect::Faster,
                1_000,
                1_200,
                "faster in the paired rounds (the medians differ in the other direction; reference only)",
            ),
            (
                TimeEffect::Slower,
                1_000,
                1_000,
                "slower in the paired rounds (the medians are equal; reference only)",
            ),
            (
                TimeEffect::NoDifference,
                1_000,
                1_200,
                "no clear difference in the paired rounds (reference only)",
            ),
            (
                TimeEffect::InsufficientSamples,
                1_000,
                1_200,
                "median ratio 1.20x (the paired rounds cannot judge the direction; reference only)",
            ),
            (
                TimeEffect::InsufficientSamples,
                0,
                1_200,
                "median ratio n/a (the paired rounds cannot judge the direction; reference only)",
            ),
        ];
        for (effect, baseline, variant, expected) in cases {
            let mut out = String::new();
            write_time_assessment(&mut out, baseline, variant, effect);
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn plan_depth_terminates_on_cycles() {
        let plan = Plan {
            rows: vec![
                PlanRow {
                    id: 2,
                    parent: 3,
                    label: PlanLabel {
                        kind: PlanKind::Scan,
                        covering: false,
                        automatic: false,
                    },
                    detail: "SCAN a".to_string(),
                },
                PlanRow {
                    id: 3,
                    parent: 2,
                    label: PlanLabel {
                        kind: PlanKind::Scan,
                        covering: false,
                        automatic: false,
                    },
                    detail: "SCAN b".to_string(),
                },
            ],
        };
        assert_eq!(plan_depth(&plan, &plan.rows[0]), 2);
    }

    #[test]
    fn human_summary_fits_80_columns_and_matches_layout() {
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
            sqlite_version: "0.0.0",
            sqlite_source_id: "test-source-id",
            qenome_version: "0.0.0",
            binds: &binds,
            show_binds: false,
            show_rows: false,
            exit_code: 0,
            d1: None,
            seed: None,
        };
        let before = Measurement {
            rows: 1200,
            plan: Plan {
                rows: vec![PlanRow {
                    id: 2,
                    parent: 0,
                    label: PlanLabel {
                        kind: PlanKind::Scan,
                        covering: false,
                        automatic: false,
                    },
                    detail: "SCAN t".to_string(),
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
        let after = Measurement {
            rows: 1200,
            plan: Plan {
                rows: vec![PlanRow {
                    id: 3,
                    parent: 0,
                    label: PlanLabel {
                        kind: PlanKind::Search,
                        covering: true,
                        automatic: false,
                    },
                    detail: "SEARCH t USING COVERING INDEX idx_a (a=?)".to_string(),
                }],
            },
            counters: Counters {
                rows_read: 201,
                rows_written: 0,
                fullscan_steps: 0,
                vm_steps: 710,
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
        let timing = TimeSummary {
            baseline: Stats {
                median: 4_331_750,
                p25: 4_158_324,
                p75: 4_364_397,
                min: 4_098_250,
                max: 4_465_958,
            },
            variant: Stats {
                median: 37_292,
                p25: 33_198,
                p75: 40_417,
                min: 28_583,
                max: 71_583,
            },
            rounds: 10,
            variant_faster_rounds: 10,
            evidence: Evidence {
                noise_band: NoiseBand::default(),
                confidence_interval: None,
                median_difference_ns: 0.0,
                effect: TimeEffect::Faster,
                unavailable_reason: None,
            },
        };
        let judgement = Judgement::new(RowVerdict::Improved);
        let warnings = Warnings::default();
        let report = Report {
            timing: Some(&timing),
            sizes: Sizes {
                baseline: 5_087_232,
                variant: 7_258_112,
            },
            judgement: &judgement,
            warnings: &warnings,
            sql_warnings: &[],
            write_runs: 0,
        };
        let mut out = String::new();
        write_human_summary(&mut out, &header, &before, &after, &outcome, &report);
        assert!(out.starts_with("Summary\n  result rows   match"));
        assert!(out.contains("  time          median 4.33 ms -> 37.29 us; 116x faster"));
        for line in out.lines() {
            assert!(line.len() <= LINE_WIDTH, "line too long: {line}");
        }
    }
}
