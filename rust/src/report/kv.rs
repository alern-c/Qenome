use std::fmt::Write as _;

use crate::compare::warnings::write_warnings;
use crate::engine::result::format_row;
use crate::report::format::{
    D1_CAUTION, MEASURE_CACHE, MEASURE_ORDER, MEASURE_SCOPE, MEASURE_WARMUP, WRITE_MEASURE_CACHE,
    WRITE_MEASURE_ORDER, WRITE_MEASURE_SCOPE, WRITE_MEASURE_WARMUP, write_bind,
    write_d1_version_note, write_stats_line,
};
use crate::report::model::{
    Header, Measurement, Outcome, Report, Verdict, build_mode_str, plan_kind_str, rust_version_str,
};
use crate::report::time::write_evidence;

pub fn write_summary(
    out: &mut String,
    header: &Header<'_>,
    before: &Measurement,
    after: &Measurement,
    outcome: &Outcome,
    report: &Report<'_>,
) {
    let _ = writeln!(out, "db: {}", header.database_path);
    if let Some(path) = header.write_path {
        let _ = writeln!(out, "write: {path}");
    } else {
        let _ = writeln!(out, "select: {}", header.select_path);
    }
    let _ = writeln!(
        out,
        "index-sql: {}\nmeasured-on: baseline (candidate index not applied)\nrows: {}",
        header.index_path, before.rows
    );
    let _ = writeln!(
        out,
        "sqlite: {}\nsqlite-source-id: {}",
        header.sqlite_version, header.sqlite_source_id
    );
    write_d1_kv(out, header);
    write_plan_and_counters(out, before);
    let _ = writeln!(
        out,
        "measured-on: variant (candidate index applied)\nrows: {}",
        after.rows
    );
    write_plan_and_counters(out, after);

    if header.write_path.is_some() {
        let _ = writeln!(
            out,
            "write-changes-baseline: {}\nwrite-changes-variant: {}\nwrite-total-changes-baseline: {}\nwrite-total-changes-variant: {}\nwrite-runs: {}",
            before.changes,
            after.changes,
            before.total_changes,
            after.total_changes,
            before.executions
        );
        match outcome.verdict {
            Verdict::Match => out.push_str("result: match (RETURNING rows)\n"),
            Verdict::Mismatch => {
                out.push_str("result: mismatch (RETURNING rows; the cause is not determined)\n");
            }
            Verdict::Incomparable => out.push_str("result: incomparable\n"),
        }
        out.push_str("result-kind: returning rows (empty without RETURNING)\n");
    } else {
        match outcome.verdict {
            Verdict::Match => out.push_str("result: match (row multiset)\n"),
            Verdict::Mismatch => {
                out.push_str("result: mismatch (row multiset; the cause is not determined)\n");
            }
            Verdict::Incomparable => out.push_str("result: incomparable\n"),
        }
    }

    for reason in &outcome.reasons {
        let _ = writeln!(out, "incomparable-reason: {}", reason.text);
        if let Some(hint) = &reason.hint {
            let _ = writeln!(out, "incomparable-hint: {hint}");
        }
    }

    if let Some(comparison) = &outcome.comparison
        && !comparison.matched
    {
        let _ = writeln!(
            out,
            "baseline-only-rows: {}\nvariant-only-rows: {}",
            comparison.baseline_only, comparison.variant_only
        );
        if header.show_rows {
            for row in &comparison.baseline_examples {
                let _ = writeln!(out, "baseline-only-row: {}", format_row(row));
            }
            for row in &comparison.variant_examples {
                let _ = writeln!(out, "variant-only-row: {}", format_row(row));
            }
        }
    }

    let order = if outcome.verdict != Verdict::Match {
        "not applicable"
    } else if outcome
        .comparison
        .as_ref()
        .is_some_and(|comparison| comparison.same_order)
    {
        "same (reference only; not part of the result)"
    } else {
        "differs (reference only; rows may change order without ORDER BY or among equal ORDER BY keys, and ORDER BY itself is not checked)"
    };
    let _ = writeln!(out, "row-order: {order}");
    write_facts(out, header, report);
}

pub fn write_facts(out: &mut String, header: &Header<'_>, report: &Report<'_>) {
    if header.binds.is_empty() {
        out.push_str("bind: none\n");
    }
    for bind in header.binds {
        out.push_str("bind: ");
        write_bind(out, bind, header.show_binds);
        out.push('\n');
    }

    let rounds = report.timing.map_or(0, |timing| timing.rounds);
    if header.write_path.is_some() {
        let _ = writeln!(
            out,
            "measure-runs: {} per copy (each run in a transaction and rolled back)\nmeasure-warmup: {WRITE_MEASURE_WARMUP}\nmeasure-order: {WRITE_MEASURE_ORDER}\nmeasure-scope: {WRITE_MEASURE_SCOPE}\nmeasure-cache: {WRITE_MEASURE_CACHE}\nwork-dir-parent: {}\nrust: {}\nbuild-mode: {}\nos-arch: {}-{}",
            report.write_runs,
            header.work_parent,
            rust_version_str(),
            build_mode_str(),
            std::env::consts::OS,
            std::env::consts::ARCH,
        );
    } else {
        let _ = writeln!(
            out,
            "measure-runs: {rounds} per copy\nmeasure-warmup: {MEASURE_WARMUP}\nmeasure-order: {MEASURE_ORDER}\nmeasure-scope: {MEASURE_SCOPE}\nmeasure-cache: {MEASURE_CACHE}\nwork-dir-parent: {}\nrust: {}\nbuild-mode: {}\nos-arch: {}-{}",
            header.work_parent,
            rust_version_str(),
            build_mode_str(),
            std::env::consts::OS,
            std::env::consts::ARCH,
        );
    }

    if let Some(seed) = &header.seed {
        let _ = writeln!(
            out,
            "seed-data: {}\nseed: {}\nseed-rows: {}\nseed-tables: {}",
            seed.path,
            seed.seed,
            seed.rows,
            seed.tables.len()
        );
        for table in seed.tables {
            let _ = writeln!(out, "seed-table: {} rows={}", table.table, table.rows);
        }
    }

    if let Some(timing) = report.timing {
        write_stats_line(
            out,
            "time-baseline-ns",
            timing.baseline.median,
            timing.baseline.p25,
            timing.baseline.p75,
            timing.baseline.min,
            timing.baseline.max,
        );
        write_stats_line(
            out,
            "time-variant-ns",
            timing.variant.median,
            timing.variant.p25,
            timing.variant.p75,
            timing.variant.min,
            timing.variant.max,
        );
        if timing.baseline.median == 0 {
            out.push_str("time-ratio: n/a (the baseline median is 0)\n");
        } else {
            let ratio = (timing.variant.median as f64) / (timing.baseline.median as f64);
            let _ = writeln!(
                out,
                "time-ratio: {ratio:.3} (variant median / baseline median)"
            );
        }
        write_evidence(out, &timing.evidence);
        let _ = writeln!(
            out,
            "variant-faster-rounds: {}/{}",
            timing.variant_faster_rounds, timing.rounds
        );
    }

    let mut warning_bytes = Vec::new();
    let _ = write_warnings(&mut warning_bytes, report.warnings);
    if let Ok(warning_text) = String::from_utf8(warning_bytes) {
        out.push_str(&warning_text);
    }

    for warning in report.sql_warnings {
        let _ = writeln!(
            out,
            "sql-warning: {} {} {}:{}:{} {}",
            warning.code,
            warning.severity,
            header.write_path.unwrap_or(header.select_path),
            warning.line,
            warning.column,
            warning.message,
        );
    }

    let increase = i128::from(report.sizes.variant) - i128::from(report.sizes.baseline);
    let _ = writeln!(
        out,
        "db-bytes-baseline: {} (the snapshot file)\ndb-bytes-variant: {} (the snapshot file with the candidate index)\ndb-bytes-increase: {increase} (the whole database file, not the index alone)\nverdict: {}",
        report.sizes.baseline,
        report.sizes.variant,
        report.judgement.verdict.as_str(),
    );
    for reason in &report.judgement.reasons {
        let _ = writeln!(out, "verdict-reason: {reason}");
    }
}

fn write_d1_kv(out: &mut String, header: &Header<'_>) {
    let Some(d1) = &header.d1 else {
        return;
    };
    let _ = write!(
        out,
        "d1-binding: {}\nd1-config: {}\nd1-database-id: {}\nd1-local-database: {}\nd1-sqlite-version: {}\nd1-sqlite-version-note: ",
        d1.binding, d1.config_path, d1.database_id, d1.local_path, d1.sqlite_version
    );
    write_d1_version_note(out, header.sqlite_version, d1.sqlite_version);
    let _ = writeln!(out, "\nd1-caution: {D1_CAUTION}");
}

pub fn write_plan_and_counters(out: &mut String, measurement: &Measurement) {
    for row in &measurement.plan.rows {
        let _ = writeln!(
            out,
            "plan: id={} parent={} kind={} covering={} automatic={} detail={}",
            row.id,
            row.parent,
            plan_kind_str(row.label.kind),
            row.label.covering,
            row.label.automatic,
            row.detail,
        );
    }
    let _ = writeln!(
        out,
        "rows-read: {}\nrows-written: {}\nfullscan-steps: {}\nvm-steps: {}\nsort-ops: {}\nautoindex-rows: {}",
        measurement.counters.rows_read,
        measurement.counters.rows_written,
        measurement.counters.fullscan_steps,
        measurement.counters.vm_steps,
        measurement.counters.sort_ops,
        measurement.counters.autoindex_rows,
    );
}

#[cfg(test)]
mod tests {
    use super::write_summary;
    use crate::compare::sql_warnings::SqlWarning;
    use crate::compare::timing::{Evidence, Stats, TimeSummary};
    use crate::compare::verdict::{Judgement, Measurement, Outcome, RowVerdict, Verdict};
    use crate::compare::warnings::Warnings;
    use crate::engine::db::{BindArg, BindValue, Counters, Plan, PlanKind, PlanLabel, PlanRow};
    use crate::engine::result::Comparison;
    use crate::report::model::{Header, Report, Sizes};

    #[test]
    fn kv_summary_preserves_block_order_secrecy_and_sql_warnings() {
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
        let measurement = Measurement {
            rows: 2,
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
            evidence: Evidence::default(),
        };
        let judgement = Judgement::new(RowVerdict::Improved);
        let warnings = Warnings::default();
        let sql_warnings = [SqlWarning {
            code: "function_on_column",
            severity: "warning",
            message: "A function on a column stops an index.",
            line: 3,
            column: 7,
            plan_checked: true,
        }];
        let report = Report {
            timing: Some(&timing),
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
        write_summary(
            &mut out,
            &header,
            &measurement,
            &measurement,
            &outcome,
            &report,
        );
        assert!(out.contains("db: db.sqlite\nselect: select.sql\nindex-sql: index.sql\n"));
        assert!(out.contains("bind: 1:int\nbind: 2:text (6 bytes)\n"));
        assert!(!out.contains("secret"));
        assert!(out.contains("time-ratio: 0.009 (variant median / baseline median)\n"));
        assert!(out.contains("time-confidence-interval-ns: unavailable (too-few-rounds)\n"));
        assert!(out.contains("sql-warning: function_on_column warning select.sql:3:7 A function on a column stops an index.\n"));
        assert!(out.contains("verdict: improved\n"));
    }
}
