use std::fmt;

use crate::contract::{BELOW_MIN_READ_GAIN_REASON, ExitCode, MIN_READ_GAIN_PERCENT};
use crate::engine::db::{Clues, Counters, Plan};
use crate::engine::result::{CollectFailure, Comparison, MAX_RESULT_BYTES, RowCollector, compare};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Baseline,
    Variant,
}

impl Side {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Variant => "variant",
        }
    }
}

impl fmt::Display for Side {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Measurement {
    pub rows: u64,
    pub plan: Plan,
    pub counters: Counters,
    pub columns: i32,
    pub changes: u64,
    pub total_changes: u64,
    pub executions: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Match,
    Mismatch,
    Incomparable,
}

impl Verdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::Mismatch => "mismatch",
            Self::Incomparable => "incomparable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub text: String,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub verdict: Verdict,
    pub comparison: Option<Comparison>,
    pub reasons: Vec<Reason>,
}

impl Outcome {
    const MAX_REASONS: usize = 5;

    pub fn new(verdict: Verdict) -> Self {
        Self {
            verdict,
            comparison: None,
            reasons: Vec::new(),
        }
    }

    fn add_reason(&mut self, text: impl Into<String>, hint: Option<String>) {
        if self.reasons.len() == Self::MAX_REASONS {
            return;
        }
        self.reasons.push(Reason {
            text: text.into(),
            hint,
        });
    }
}

pub fn write_incomparable(clues: Clues) -> Option<Outcome> {
    let mut outcome = Outcome::new(Verdict::Incomparable);
    if let Some(name) = clues.nondeterministic_function {
        outcome.add_reason(
            format!("the write calls {name}(), whose result changes between runs"),
            Some(format!("compare the write without {name}()")),
        );
    }
    if let Some(name) = clues.time_function {
        outcome.add_reason(
            format!("the write calls {name}(), which reads the current time"),
            Some("remove the time function or bind a fixed value instead".to_string()),
        );
    }
    if let Some(name) = clues.schema_table {
        outcome.add_reason(
            format!("the write reads {name}, which differs when the candidate index exists"),
            Some("writes that read the schema tables are not compared".to_string()),
        );
    }
    if outcome.reasons.is_empty() {
        None
    } else {
        Some(outcome)
    }
}

pub fn write_repeat_mismatch(side: Side) -> Outcome {
    let mut outcome = Outcome::new(Verdict::Incomparable);
    let reason = match side {
        Side::Baseline => {
            "the repeated runs on the baseline reported different counts, so the write is not repeatable from the same rows"
        }
        Side::Variant => {
            "the repeated runs on the variant reported different counts, so the write is not repeatable from the same rows"
        }
    };
    outcome.add_reason(
        reason,
        Some(
            "use --runs 0 to measure one run, or remove the value that changes between runs"
                .to_string(),
        ),
    );
    outcome
}

pub fn write_changes_mismatch() -> Judgement {
    let mut judgement = Judgement::new(RowVerdict::NotJudged);
    judgement
        .add("the two copies changed a different number of rows, so the row counts are not judged");
    judgement
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hints {
    pub clues: Clues,
    pub limit_or_offset: bool,
}

pub fn decide(
    before: &Measurement,
    after: &Measurement,
    baseline_rows: &mut RowCollector,
    variant_rows: &mut RowCollector,
    hints: Hints,
) -> Outcome {
    let mut outcome = Outcome::new(Verdict::Incomparable);
    if let Some(name) = hints.clues.nondeterministic_function {
        outcome.add_reason(
            format!("the SELECT calls {name}(), whose result changes between runs"),
            Some(format!("compare the SELECT without {name}()")),
        );
    }
    if let Some(name) = hints.clues.schema_table {
        outcome.add_reason(
            format!("the SELECT reads {name}, which describes the database itself"),
            Some("SELECTs that read the schema tables are not compared".to_string()),
        );
    }
    if !outcome.reasons.is_empty() {
        return outcome;
    }

    if let Some(failure) = baseline_rows.failure().or_else(|| variant_rows.failure()) {
        match failure {
            CollectFailure::OverBudget => outcome.add_reason(
                format!(
                    "the result rows exceed the {} MiB kept for the comparison",
                    MAX_RESULT_BYTES / (1024 * 1024)
                ),
                Some("narrow the rows with WHERE (not LIMIT) and run again".to_string()),
            ),
            CollectFailure::OutOfMemory => {
                outcome.add_reason("out of memory while keeping the result rows", None);
            }
            CollectFailure::TooBig => outcome.add_reason(
                "a string or blob in the result exceeds SQLite's length limit",
                Some("select fewer or shorter columns, then run again".to_string()),
            ),
        }
        return outcome;
    }
    if before.columns != after.columns {
        outcome.add_reason("the column count differs between the copies", None);
        return outcome;
    }

    let comparison = compare(baseline_rows, variant_rows);
    let matched = comparison.matched;
    outcome.comparison = Some(comparison);
    if matched {
        outcome.verdict = Verdict::Match;
        return outcome;
    }

    if let Some(name) = hints.clues.time_function {
        outcome.add_reason(
            format!(
                "the rows differ, and the SELECT calls {name}(), which can read the current time ('now' or no argument)"
            ),
            Some(
                "if the SELECT reads the current time, bind a fixed time instead and run again"
                    .to_string(),
            ),
        );
    }
    if let Some(name) = hints.clues.order_dependent_function {
        outcome.add_reason(
            format!(
                "the rows differ, and the SELECT calls {name}(), whose result can depend on the order rows are read in"
            ),
            Some(order_hint(name)),
        );
    }
    if hints.limit_or_offset {
        outcome.add_reason(
            "the rows differ, and the SELECT has LIMIT or OFFSET, which can pick other rows when the order changes",
            Some(
                "to compare, end the ORDER BY next to the LIMIT with a unique NOT NULL column, or drop LIMIT and OFFSET; then check that the plan still uses the candidate index"
                    .to_string(),
            ),
        );
    }
    if hints.clues.view_or_cte {
        outcome.add_reason(
            "the rows differ, and the SELECT reads through a view or a WITH clause, which may pick rows by their order",
            Some("compare the SELECT inside the view or the WITH clause directly".to_string()),
        );
    }
    if outcome.reasons.is_empty() {
        outcome.verdict = Verdict::Mismatch;
    }
    outcome
}

pub fn order_hint(name: &str) -> String {
    const SUMS: &[&str] = &["sum", "avg", "total"];
    const WINDOWS: &[&str] = &[
        "row_number",
        "ntile",
        "first_value",
        "last_value",
        "nth_value",
        "lag",
        "lead",
    ];
    if SUMS.contains(&name) {
        return format!(
            "{name}() adds REAL values in the order they are read, so the results may differ only in the last digits; rerun with --show-rows to see the rows"
        );
    }
    if WINDOWS.contains(&name) {
        return format!(
            "end the ORDER BY in OVER (...) of {name}() with a unique column, so that every row has a fixed place"
        );
    }
    format!("add ORDER BY inside {name}(...), so that the rows are joined in a fixed order")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowVerdict {
    Improved,
    NoEffect,
    NeedsCheck,
    Regressed,
    NotJudged,
}

impl RowVerdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Improved => "improved",
            Self::NoEffect => "no-effect",
            Self::NeedsCheck => "needs-check",
            Self::Regressed => "regressed",
            Self::NotJudged => "not-judged",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Worsening {
    NeedsCheck,
    Regressed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Judgement {
    pub verdict: RowVerdict,
    pub reasons: Vec<String>,
}

impl Judgement {
    const MAX_REASONS: usize = 3;

    pub fn new(verdict: RowVerdict) -> Self {
        Self {
            verdict,
            reasons: Vec::new(),
        }
    }

    pub fn add(&mut self, reason: impl Into<String>) {
        if self.reasons.len() == Self::MAX_REASONS {
            return;
        }
        self.reasons.push(reason.into());
    }
}

fn meaningful_read_reduction(baseline: u32, variant: u32) -> bool {
    if variant >= baseline {
        return false;
    }
    let saved = u64::from(baseline - variant);
    saved * 100 >= u64::from(baseline) * u64::from(MIN_READ_GAIN_PERCENT)
}

fn apply_read_reduction(judgement: &mut Judgement, baseline_read: u32, variant_read: u32) {
    if meaningful_read_reduction(baseline_read, variant_read) {
        judgement.verdict = RowVerdict::Improved;
        return;
    }
    judgement.verdict = RowVerdict::NoEffect;
    if variant_read < baseline_read {
        judgement.add(BELOW_MIN_READ_GAIN_REASON);
    }
}

pub fn judge_rows(before: &Measurement, after: &Measurement) -> Judgement {
    judge_rows_with(before, after, Worsening::NeedsCheck)
}

pub fn judge_migration_write(before: &Measurement, after: &Measurement) -> Judgement {
    let mut judgement = Judgement::new(RowVerdict::Regressed);
    let baseline = before.counters;
    let variant = after.counters;
    if variant.rows_read > baseline.rows_read {
        judgement.add("the rows match, but the variant reads more rows than the baseline");
        return judgement;
    }
    if variant.rows_written > baseline.rows_written {
        judgement.add(
            "the rows match, but the variant writes more rows; rows written is reported and does not change the verdict",
        );
    } else if variant.rows_written < baseline.rows_written {
        judgement.add(
            "the rows match, and the variant writes fewer rows; rows written is reported and does not change the verdict",
        );
    }
    apply_read_reduction(&mut judgement, baseline.rows_read, variant.rows_read);
    judgement
}

pub fn judge_rows_with(
    before: &Measurement,
    after: &Measurement,
    worsening: Worsening,
) -> Judgement {
    let mut judgement = Judgement::new(match worsening {
        Worsening::NeedsCheck => RowVerdict::NeedsCheck,
        Worsening::Regressed => RowVerdict::Regressed,
    });
    let baseline = before.counters;
    let variant = after.counters;
    if variant.rows_read > baseline.rows_read {
        judgement.add("the rows match, but the variant reads more rows than the baseline");
        return judgement;
    }
    if variant.rows_written > baseline.rows_written {
        if variant.rows_read == baseline.rows_read {
            judgement.add(
                "the rows match and both copies read the same number of rows, but the variant writes more rows",
            );
        } else {
            judgement.add(
                "the rows match and the variant reads fewer rows, but the variant writes more rows",
            );
        }
        return judgement;
    }
    apply_read_reduction(&mut judgement, baseline.rows_read, variant.rows_read);
    judgement
}

pub const fn comparison_exit_code(verdict: Verdict) -> ExitCode {
    match verdict {
        Verdict::Match => ExitCode::Ok,
        Verdict::Mismatch => ExitCode::Mismatch,
        Verdict::Incomparable => ExitCode::Incomparable,
    }
}

pub fn same_plan(before: &Plan, after: &Plan) -> bool {
    if before.rows.len() != after.rows.len() {
        return false;
    }
    for (b, a) in before.rows.iter().zip(after.rows.iter()) {
        if b.detail != a.detail {
            return false;
        }
        if parent_line(before, b.parent) != parent_line(after, a.parent) {
            return false;
        }
    }
    true
}

pub fn parent_line(plan: &Plan, parent: i64) -> Option<usize> {
    plan.rows.iter().position(|row| row.id == parent)
}

#[cfg(test)]
mod tests {
    use crate::contract::ExitCode;
    use crate::engine::db::{Clues, Counters, Plan, PlanKind, PlanLabel, PlanRow};
    use crate::engine::result::{Budget, CollectFailure, RowCollector};

    use super::{
        Hints, Judgement, Measurement, RowVerdict, Verdict, Worsening, comparison_exit_code,
        decide, judge_migration_write, judge_rows, judge_rows_with, order_hint, same_plan,
    };

    fn scan_plan() -> Plan {
        Plan {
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
        }
    }

    fn search_plan() -> Plan {
        Plan {
            rows: vec![PlanRow {
                id: 3,
                parent: 0,
                label: PlanLabel {
                    kind: PlanKind::Search,
                    covering: false,
                    automatic: false,
                },
                detail: "SEARCH t USING INDEX idx_a (a=?)".to_string(),
            }],
        }
    }

    fn test_measurement(rows_read: u32, rows_written: u32) -> Measurement {
        Measurement {
            rows: 1,
            plan: scan_plan(),
            counters: Counters {
                rows_read,
                rows_written,
                fullscan_steps: 0,
                vm_steps: 0,
                sort_ops: 0,
                autoindex_rows: 0,
            },
            columns: 1,
            changes: 0,
            total_changes: 0,
            executions: 0,
        }
    }

    fn expect_judgement(expected: RowVerdict, reason: Option<&str>, judgement: Judgement) {
        assert_eq!(judgement.verdict, expected);
        match reason {
            Some(text) => {
                assert_eq!(judgement.reasons.len(), 1);
                assert!(
                    judgement.reasons[0].contains(text),
                    "expected `{text}` in `{}`",
                    judgement.reasons[0]
                );
            }
            None => assert!(judgement.reasons.is_empty()),
        }
    }

    #[test]
    fn order_dependent_hints_follow_function_kind() {
        let avg = order_hint("avg");
        assert!(avg.starts_with("avg() adds REAL values in the order they are read"));
        assert!(avg.contains("--show-rows"));
        assert!(!avg.contains("baseline-only-row"));
        assert!(
            order_hint("lag")
                .starts_with("end the ORDER BY in OVER (...) of lag() with a unique column")
        );
        assert!(
            order_hint("json_group_array").starts_with("add ORDER BY inside json_group_array(...)")
        );
    }

    #[test]
    fn judge_rows_threshold_and_worsening_rules_match_zig() {
        expect_judgement(
            RowVerdict::Improved,
            None,
            judge_rows(&test_measurement(100_000, 0), &test_measurement(201, 0)),
        );
        expect_judgement(
            RowVerdict::Improved,
            None,
            judge_rows(&test_measurement(201, 4), &test_measurement(1, 0)),
        );
        expect_judgement(
            RowVerdict::NoEffect,
            Some("below 1%"),
            judge_rows(&test_measurement(50_000, 0), &test_measurement(49_999, 0)),
        );
        expect_judgement(
            RowVerdict::NoEffect,
            Some("below 1%"),
            judge_rows(&test_measurement(50_000, 0), &test_measurement(49_501, 0)),
        );
        expect_judgement(
            RowVerdict::NoEffect,
            Some("below 1%"),
            judge_rows(&test_measurement(101, 0), &test_measurement(100, 0)),
        );
        expect_judgement(
            RowVerdict::NoEffect,
            Some("below 1%"),
            judge_rows_with(
                &test_measurement(50_000, 0),
                &test_measurement(49_999, 0),
                Worsening::Regressed,
            ),
        );
        expect_judgement(
            RowVerdict::Improved,
            None,
            judge_rows(&test_measurement(50_000, 0), &test_measurement(49_500, 0)),
        );
        expect_judgement(
            RowVerdict::Improved,
            None,
            judge_rows(&test_measurement(100, 0), &test_measurement(99, 0)),
        );
        expect_judgement(
            RowVerdict::Improved,
            None,
            judge_rows(&test_measurement(200, 0), &test_measurement(198, 0)),
        );
        expect_judgement(
            RowVerdict::NeedsCheck,
            Some("writes more"),
            judge_rows(&test_measurement(50_000, 0), &test_measurement(49_999, 1)),
        );
        expect_judgement(
            RowVerdict::NoEffect,
            None,
            judge_rows(&test_measurement(1000, 0), &test_measurement(1000, 0)),
        );
        expect_judgement(
            RowVerdict::NoEffect,
            None,
            judge_rows(&test_measurement(1000, 7), &test_measurement(1000, 2)),
        );
        expect_judgement(
            RowVerdict::NeedsCheck,
            Some("reads more rows"),
            judge_rows(&test_measurement(1000, 0), &test_measurement(1001, 0)),
        );
        expect_judgement(
            RowVerdict::NeedsCheck,
            Some("but the variant writes more"),
            judge_rows(&test_measurement(1000, 0), &test_measurement(10, 1)),
        );
        expect_judgement(
            RowVerdict::NeedsCheck,
            Some("the variant writes more"),
            judge_rows(&test_measurement(1000, 5), &test_measurement(1000, 6)),
        );
        expect_judgement(
            RowVerdict::Regressed,
            Some("reads more rows"),
            judge_rows_with(
                &test_measurement(1000, 0),
                &test_measurement(1001, 0),
                Worsening::Regressed,
            ),
        );
        expect_judgement(
            RowVerdict::Regressed,
            Some("the variant writes more"),
            judge_rows_with(
                &test_measurement(1000, 5),
                &test_measurement(1000, 6),
                Worsening::Regressed,
            ),
        );
    }

    #[test]
    fn judge_migration_write_and_plan_comparison_match_zig() {
        expect_judgement(
            RowVerdict::NoEffect,
            Some("below 1%"),
            judge_migration_write(&test_measurement(50_000, 1), &test_measurement(49_999, 1)),
        );
        expect_judgement(
            RowVerdict::Improved,
            None,
            judge_migration_write(&test_measurement(50_000, 1), &test_measurement(49_500, 1)),
        );
        expect_judgement(
            RowVerdict::Regressed,
            Some("reads more rows"),
            judge_migration_write(&test_measurement(10, 1), &test_measurement(2000, 1)),
        );
        expect_judgement(
            RowVerdict::NoEffect,
            Some("writes more rows"),
            judge_migration_write(&test_measurement(10, 1), &test_measurement(10, 3)),
        );
        expect_judgement(
            RowVerdict::NoEffect,
            Some("writes fewer rows"),
            judge_migration_write(&test_measurement(10, 3), &test_measurement(10, 1)),
        );
        expect_judgement(
            RowVerdict::Improved,
            None,
            judge_migration_write(&test_measurement(2000, 1), &test_measurement(10, 1)),
        );
        expect_judgement(
            RowVerdict::NoEffect,
            None,
            judge_migration_write(&test_measurement(10, 0), &test_measurement(10, 0)),
        );

        let before = test_measurement(1000, 0);
        let mut after = test_measurement(10, 0);
        after.plan = search_plan();
        expect_judgement(RowVerdict::Improved, None, judge_rows(&before, &after));
        assert!(!same_plan(&before.plan, &after.plan));
        assert!(same_plan(&before.plan, &scan_plan()));
        assert_eq!(comparison_exit_code(Verdict::Match), ExitCode::Ok);
        assert_eq!(comparison_exit_code(Verdict::Mismatch), ExitCode::Mismatch);
        assert_eq!(
            comparison_exit_code(Verdict::Incomparable),
            ExitCode::Incomparable
        );
    }

    #[test]
    fn collector_failure_and_always_incomparable_clues_produce_incomparable() {
        let cases = [
            (
                CollectFailure::OverBudget,
                "the result rows exceed the 64 MiB",
            ),
            (
                CollectFailure::OutOfMemory,
                "out of memory while keeping the result rows",
            ),
            (CollectFailure::TooBig, "exceeds SQLite's length limit"),
        ];
        for (failure, expected_reason) in cases {
            let mut budget = Budget::default();
            let mut baseline = RowCollector::new();
            baseline.fail(failure, &mut budget);
            let mut variant = RowCollector::new();

            let outcome = decide(
                &test_measurement(10, 0),
                &test_measurement(1, 0),
                &mut baseline,
                &mut variant,
                Hints::default(),
            );
            assert_eq!(outcome.verdict, Verdict::Incomparable);
            assert!(outcome.comparison.is_none());
            assert_eq!(outcome.reasons.len(), 1);
            assert!(outcome.reasons[0].text.contains(expected_reason));
        }

        let mut baseline = RowCollector::new();
        let mut variant = RowCollector::new();
        let clues = Clues {
            nondeterministic_function: Some("random"),
            schema_table: Some("sqlite_schema"),
            ..Clues::default()
        };
        let outcome = decide(
            &test_measurement(10, 0),
            &test_measurement(1, 0),
            &mut baseline,
            &mut variant,
            Hints {
                clues,
                limit_or_offset: false,
            },
        );
        assert_eq!(outcome.verdict, Verdict::Incomparable);
        assert_eq!(outcome.reasons.len(), 2);
        assert!(outcome.reasons[0].text.contains("random()"));
        assert!(outcome.reasons[1].text.contains("sqlite_schema"));
    }

    #[test]
    fn decide_covers_match_mismatch_column_diff_and_difference_clues() {
        let _guard = crate::sqlite::test_lock();
        let before = test_measurement(10, 0);
        let mut diff_cols = test_measurement(10, 0);
        diff_cols.columns = 2;
        let mut b = RowCollector::new();
        let mut v = RowCollector::new();
        let col_outcome = decide(&before, &diff_cols, &mut b, &mut v, Hints::default());
        assert_eq!(col_outcome.verdict, Verdict::Incomparable);
        assert_eq!(
            col_outcome.reasons[0].text,
            "the column count differs between the copies"
        );

        let same_outcome = decide(&before, &before, &mut b, &mut v, Hints::default());
        assert_eq!(same_outcome.verdict, Verdict::Match);
        assert!(same_outcome.comparison.as_ref().unwrap().matched);
        assert!(same_outcome.comparison.as_ref().unwrap().same_order);

        let mut dir = std::env::temp_dir();
        dir.push(format!("qenome-rust-verdict-{}.db", std::process::id()));
        crate::engine::db::create_test_database(
            &dir,
            "CREATE TABLE t(a INTEGER); INSERT INTO t VALUES (1), (2);",
        )
        .unwrap();
        let mut db = crate::engine::db::Db::open_read_only(&dir).unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut control = crate::engine::db::StepControl::new(0, &cancel);

        let collect_pair =
            |db: &mut crate::engine::db::Db, control: &mut crate::engine::db::StepControl<'_>| {
                let mut budget = Budget::default();
                let mut left = RowCollector::new();
                let mut right = RowCollector::new();
                let mut s1 = db.prepare_select("SELECT a FROM t WHERE a = 1").unwrap();
                db.step_all(&mut s1, control, Some((&mut left, &mut budget)))
                    .unwrap();
                let mut s2 = db.prepare_select("SELECT a FROM t WHERE a = 2").unwrap();
                db.step_all(&mut s2, control, Some((&mut right, &mut budget)))
                    .unwrap();
                (left, right)
            };

        let (mut left, mut right) = collect_pair(&mut db, &mut control);
        let mismatch = decide(&before, &before, &mut left, &mut right, Hints::default());
        assert_eq!(mismatch.verdict, Verdict::Mismatch);
        assert!(mismatch.reasons.is_empty());

        let (mut left, mut right) = collect_pair(&mut db, &mut control);
        let clue_outcome = decide(
            &before,
            &before,
            &mut left,
            &mut right,
            Hints {
                clues: Clues {
                    time_function: Some("datetime"),
                    order_dependent_function: Some("group_concat"),
                    view_or_cte: true,
                    ..Clues::default()
                },
                limit_or_offset: true,
            },
        );
        assert_eq!(clue_outcome.verdict, Verdict::Incomparable);
        assert_eq!(clue_outcome.reasons.len(), 4);
        assert!(clue_outcome.reasons[0].text.contains("datetime()"));
        assert!(clue_outcome.reasons[1].text.contains("group_concat()"));
        assert!(clue_outcome.reasons[2].text.contains("LIMIT or OFFSET"));
        assert!(
            clue_outcome.reasons[3]
                .text
                .contains("view or a WITH clause")
        );

        db.close().unwrap();
        let _ = std::fs::remove_file(&dir);
    }
}
