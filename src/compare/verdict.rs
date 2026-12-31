use std::fmt;

use crate::contract::{
    BELOW_MIN_READ_GAIN_REASON, BELOW_MIN_READ_REGRESSION_REASON, ExitCode, MIN_READ_GAIN_PERCENT,
    MIN_READ_REGRESSION_PERCENT, Verdict,
};
use crate::engine::db::{Clues, Counters, Plan};
use crate::engine::result::{CollectFailure, Comparison, MAX_RESULT_BYTES, RowCollector, compare};
use crate::sql::classify::WriteKind;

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
pub enum ResultState {
    Match,
    Mismatch,
    Incomparable,
}

impl ResultState {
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
    pub state: ResultState,
    pub comparison: Option<Comparison>,
    pub reasons: Vec<Reason>,
}

impl Outcome {
    const MAX_REASONS: usize = 5;

    pub fn new(state: ResultState) -> Self {
        Self {
            state,
            comparison: None,
            reasons: Vec::new(),
        }
    }

    pub fn add_reason(&mut self, text: impl Into<String>, hint: Option<String>) {
        if self.reasons.len() == Self::MAX_REASONS {
            return;
        }
        self.reasons.push(Reason {
            text: text.into(),
            hint,
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WriteLimit {
    pub max_percent: f64,
}

impl WriteLimit {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let Some(number_str) = trimmed.strip_suffix('%') else {
            return Err(format!(
                "--max-write-increase expects a non-negative percentage ending with '%', such as 50% (got '{raw}')"
            ));
        };
        if number_str.is_empty() || number_str.starts_with('+') || number_str.starts_with('-') {
            return Err(format!(
                "--max-write-increase expects a non-negative percentage ending with '%', such as 50% (got '{raw}')"
            ));
        }
        let value: f64 = number_str.parse().map_err(|_| {
            format!(
                "--max-write-increase expects a non-negative percentage ending with '%', such as 50% (got '{raw}')"
            )
        })?;
        if !value.is_finite() || value < 0.0 {
            return Err(format!(
                "--max-write-increase expects a non-negative percentage ending with '%', such as 50% (got '{raw}')"
            ));
        }
        Ok(Self { max_percent: value })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WriteIncrease {
    pub baseline: u32,
    pub variant: u32,
    pub delta: i64,
    pub percent: Option<f64>,
    pub exceeded_limit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WriteInfo {
    pub kind: WriteKind,
    pub count_incomplete: bool,
    pub increase: WriteIncrease,
}

pub fn write_incomparable(clues: Clues) -> Option<Outcome> {
    let mut outcome = Outcome::new(ResultState::Incomparable);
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
    let mut outcome = Outcome::new(ResultState::Incomparable);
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
    let mut judgement = Judgement::new(Verdict::Mismatch);
    judgement.add(
        "the two copies changed a different number of rows, so the write results do not match",
    );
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
    let mut outcome = Outcome::new(ResultState::Incomparable);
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
        outcome.state = ResultState::Match;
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
        outcome.state = ResultState::Mismatch;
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Judgement {
    pub verdict: Verdict,
    pub reasons: Vec<String>,
}

impl Judgement {
    const MAX_REASONS: usize = 5;

    pub fn new(verdict: Verdict) -> Self {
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

fn meaningful_read_regression(baseline: u32, variant: u32) -> bool {
    if variant <= baseline {
        return false;
    }
    if baseline == 0 {
        return true;
    }
    let added = u64::from(variant - baseline);
    added * 100 >= u64::from(baseline) * u64::from(MIN_READ_REGRESSION_PERCENT)
}

pub fn judge_select(before: &Measurement, after: &Measurement) -> Judgement {
    let baseline = before.counters.rows_read;
    let variant = after.counters.rows_read;
    if meaningful_read_reduction(baseline, variant) {
        return Judgement::new(Verdict::Improved);
    }
    if meaningful_read_regression(baseline, variant) {
        let mut judgement = Judgement::new(Verdict::Regressed);
        judgement.add(format!(
            "the rows match, but rows read increased from {baseline} to {variant}"
        ));
        return judgement;
    }
    let mut judgement = Judgement::new(Verdict::NoEffect);
    if variant < baseline {
        judgement.add(format!(
            "{BELOW_MIN_READ_GAIN_REASON} ({baseline} -> {variant})"
        ));
    } else if variant > baseline {
        judgement.add(format!(
            "{BELOW_MIN_READ_REGRESSION_REASON} ({baseline} -> {variant})"
        ));
    }
    judgement
}

pub fn judge_write(
    before: &Measurement,
    after: &Measurement,
    kind: WriteKind,
    limit: Option<WriteLimit>,
) -> (Judgement, WriteInfo) {
    let base_written = before.counters.rows_written;
    let var_written = after.counters.rows_written;
    let delta = i64::from(var_written) - i64::from(base_written);
    let percent = if base_written == 0 {
        if var_written == 0 { Some(0.0) } else { None }
    } else {
        Some((delta as f64) * 100.0 / f64::from(base_written))
    };

    let exceeded_limit = match limit {
        None => false,
        Some(limit) => {
            if base_written == 0 {
                var_written > 0
            } else if var_written <= base_written {
                false
            } else {
                let added = f64::from(var_written - base_written);
                added * 100.0 > f64::from(base_written) * limit.max_percent
            }
        }
    };

    let mut judgement = judge_select(before, after);
    if exceeded_limit {
        judgement.verdict = Verdict::Regressed;
        let limit_text = limit.map_or(0.0, |l| l.max_percent);
        match percent {
            Some(pct) => judgement.add(format!(
                "rows written increased from {base_written} to {var_written} (+{delta}, +{pct:.1}%), exceeding --max-write-increase {limit_text}%"
            )),
            None => judgement.add(format!(
                "rows written increased from 0 to {var_written} (n/a%), exceeding --max-write-increase {limit_text}%"
            )),
        }
    } else if var_written > base_written {
        match percent {
            Some(pct) => judgement.add(format!(
                "rows written increased from {base_written} to {var_written} (+{delta}, +{pct:.1}%)"
            )),
            None => judgement.add(format!(
                "rows written increased from 0 to {var_written} (+{delta}, n/a%)"
            )),
        }
    } else if var_written < base_written {
        let pct = percent.unwrap_or(0.0);
        judgement.add(format!(
            "rows written decreased from {base_written} to {var_written} ({delta}, {pct:.1}%)"
        ));
    }

    let info = WriteInfo {
        kind,
        count_incomplete: kind.count_incomplete(),
        increase: WriteIncrease {
            baseline: base_written,
            variant: var_written,
            delta,
            percent,
            exceeded_limit,
        },
    };
    (judgement, info)
}

pub const fn exit_code_for(verdict: Verdict) -> ExitCode {
    verdict.exit_code()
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
    use crate::contract::{ExitCode, Verdict};
    use crate::engine::db::{Counters, Plan};
    use crate::sql::classify::WriteKind;

    use super::{Measurement, WriteLimit, exit_code_for, judge_select, judge_write};

    fn meas(rows_read: u32, rows_written: u32) -> Measurement {
        Measurement {
            rows: 1,
            plan: Plan { rows: Vec::new() },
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

    #[test]
    fn select_judgement_uses_1_percent_threshold_and_ignores_writes() {
        assert_eq!(
            judge_select(&meas(100, 0), &meas(99, 0)).verdict,
            Verdict::Improved
        );
        let tiny_gain = judge_select(&meas(101, 0), &meas(100, 0));
        assert_eq!(tiny_gain.verdict, Verdict::NoEffect);
        assert!(tiny_gain.reasons[0].contains("101 -> 100"));

        let tiny_loss = judge_select(&meas(1000, 0), &meas(1005, 0));
        assert_eq!(tiny_loss.verdict, Verdict::NoEffect);
        assert!(tiny_loss.reasons[0].contains("1000 -> 1005"));

        assert_eq!(
            judge_select(&meas(100, 0), &meas(101, 0)).verdict,
            Verdict::Regressed
        );
        assert_eq!(
            judge_select(&meas(0, 0), &meas(0, 0)).verdict,
            Verdict::NoEffect
        );
        assert_eq!(
            judge_select(&meas(0, 0), &meas(1, 0)).verdict,
            Verdict::Regressed
        );
        assert_eq!(
            judge_select(&meas(1000, 0), &meas(100, 50)).verdict,
            Verdict::Improved
        );
    }

    #[test]
    fn write_judgement_handles_limits_zero_baseline_and_incomplete_flag() {
        let (j_no_limit, info_no_limit) =
            judge_write(&meas(10, 2), &meas(10, 5), WriteKind::Insert, None);
        assert_eq!(j_no_limit.verdict, Verdict::NoEffect);
        assert!(!info_no_limit.count_incomplete);
        assert!(!info_no_limit.increase.exceeded_limit);
        assert_eq!(info_no_limit.increase.delta, 3);
        assert_eq!(info_no_limit.increase.percent, Some(150.0));

        let limit = WriteLimit::parse("50%").unwrap();
        let (j_over, info_over) =
            judge_write(&meas(100, 2), &meas(10, 4), WriteKind::Update, Some(limit));
        assert_eq!(j_over.verdict, Verdict::Regressed);
        assert!(info_over.count_incomplete);
        assert!(info_over.increase.exceeded_limit);
        assert_eq!(exit_code_for(j_over.verdict), ExitCode::Regression);

        let (j_zero_to_one, info_zero) =
            judge_write(&meas(10, 0), &meas(10, 1), WriteKind::Delete, Some(limit));
        assert_eq!(j_zero_to_one.verdict, Verdict::Regressed);
        assert!(info_zero.count_incomplete);
        assert_eq!(info_zero.increase.percent, None);
        assert!(info_zero.increase.exceeded_limit);

        let (j_zero_stay, info_zero_stay) =
            judge_write(&meas(10, 0), &meas(10, 0), WriteKind::Delete, Some(limit));
        assert_eq!(j_zero_stay.verdict, Verdict::NoEffect);
        assert_eq!(info_zero_stay.increase.percent, Some(0.0));
        assert!(!info_zero_stay.increase.exceeded_limit);
    }

    #[test]
    fn parse_max_write_increase_validates_percentage_syntax() {
        assert_eq!(WriteLimit::parse("50%").unwrap().max_percent, 50.0);
        assert_eq!(WriteLimit::parse("0%").unwrap().max_percent, 0.0);
        assert_eq!(WriteLimit::parse("12.5%").unwrap().max_percent, 12.5);
        assert!(WriteLimit::parse("50").is_err());
        assert!(WriteLimit::parse("-5%").is_err());
        assert!(WriteLimit::parse("NaN%").is_err());
        assert!(WriteLimit::parse("%").is_err());
    }
}
