pub use crate::compare::pair::{PairReport, Sizes};
pub use crate::compare::timing::{Stats, TimeEffect, TimeSummary};
pub use crate::compare::verdict::{Judgement, Measurement, Outcome, ResultState, WriteInfo};
pub use crate::compare::warnings::Warnings;
pub use crate::contract::{CommandName, Verdict};
pub use crate::engine::db::{BindArg, Plan, PlanKind, PlanRow};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct D1<'a> {
    pub binding: &'a str,
    pub config_path: &'a str,
    pub database_id: &'a str,
    pub local_path: &'a str,
    pub sqlite_version: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedTable<'a> {
    pub table: &'a str,
    pub rows: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seed<'a> {
    pub path: &'a str,
    pub seed: u64,
    pub rows: u64,
    pub tables: &'a [SeedTable<'a>],
}

#[derive(Debug, Clone)]
pub struct Header<'a> {
    pub command: CommandName,
    pub database_path: &'a str,
    pub select_path: &'a str,
    pub write_path: Option<&'a str>,
    pub index_path: &'a str,
    pub work_parent: &'a str,
    pub sqlite_version: &'a str,
    pub sqlite_source_id: &'a str,
    pub qenome_version: &'a str,
    pub binds: &'a [BindArg],
    pub show_binds: bool,
    pub show_rows: bool,
    pub exit_code: u8,
    pub d1: Option<D1<'a>>,
    pub seed: Option<Seed<'a>>,
}

#[derive(Debug, Clone)]
pub struct Report<'a> {
    pub timing: Option<&'a TimeSummary>,
    pub sizes: Sizes,
    pub judgement: &'a Judgement,
    pub warnings: &'a Warnings,
    pub write_info: Option<WriteInfo>,
    pub write_runs: u32,
}

impl<'a> Report<'a> {
    pub fn from_pair(pair: &'a PairReport) -> Self {
        Self {
            timing: pair.timing.as_ref(),
            sizes: pair.sizes,
            judgement: &pair.judgement,
            warnings: &pair.warnings,
            write_info: pair.write_info,
            write_runs: pair.write_runs,
        }
    }
}

pub const fn plan_kind_str(kind: PlanKind) -> &'static str {
    match kind {
        PlanKind::Scan => "scan",
        PlanKind::Search => "search",
        PlanKind::TempBtree => "temp_btree",
        PlanKind::Other => "other",
    }
}

pub const fn build_mode_str() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    }
}

pub const fn rust_version_str() -> &'static str {
    env!("RUSTC_VERSION")
}
