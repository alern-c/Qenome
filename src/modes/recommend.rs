use crate::engine::db::{Plan, PlanKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateStatus {
    Compared,
    IndexRejected,
    IndexTimeout,
}

impl CandidateStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Compared => "compared",
            Self::IndexRejected => "index_rejected",
            Self::IndexTimeout => "index_timeout",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CandidateSummary {
    pub candidate: String,
    pub status: CandidateStatus,
    pub improved: usize,
    pub no_effect: usize,
    pub regressed: usize,
    pub mismatch: usize,
    pub not_judged: usize,
    pub timeout: usize,
    pub writes_regressed: usize,
    pub writes_mismatch: usize,
    pub writes_not_judged: usize,
    pub writes_timeout: usize,
    pub total_variant_rows_read: u64,
    pub sorts_removed: u64,
    pub size_increase: i128,
}

pub fn plan_has_temp_btree(plan: &Plan) -> bool {
    plan.rows
        .iter()
        .any(|row| row.label.kind == PlanKind::TempBtree)
}

pub fn is_eligible(summary: &CandidateSummary) -> bool {
    summary.status == CandidateStatus::Compared
        && summary.mismatch == 0
        && summary.not_judged == 0
        && summary.regressed == 0
        && summary.timeout == 0
        && summary.writes_mismatch == 0
        && summary.writes_regressed == 0
        && summary.writes_timeout == 0
        && summary.improved >= 1
}

pub fn order(summaries: &[CandidateSummary]) -> Vec<usize> {
    let mut eligible: Vec<usize> = summaries
        .iter()
        .enumerate()
        .filter_map(|(i, s)| is_eligible(s).then_some(i))
        .collect();
    eligible.sort_by(|&a, &b| {
        let left = &summaries[a];
        let right = &summaries[b];
        left.total_variant_rows_read
            .cmp(&right.total_variant_rows_read)
            .then_with(|| right.sorts_removed.cmp(&left.sorts_removed))
            .then_with(|| left.size_increase.cmp(&right.size_increase))
            .then_with(|| a.cmp(&b))
    });

    let mut ranked = eligible;
    for (i, s) in summaries.iter().enumerate() {
        if s.status == CandidateStatus::Compared && !is_eligible(s) {
            ranked.push(i);
        }
    }
    for (i, s) in summaries.iter().enumerate() {
        if s.status != CandidateStatus::Compared {
            ranked.push(i);
        }
    }
    ranked
}

pub fn pick(summaries: &[CandidateSummary], ranked: &[usize]) -> Option<usize> {
    ranked.iter().copied().find(|&i| is_eligible(&summaries[i]))
}
