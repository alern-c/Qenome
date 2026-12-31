pub const SCHEMA_VERSION: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ExitCode {
    Ok = 0,
    Rejected = 1,
    Usage = 2,
    Mismatch = 3,
    Incomparable = 4,
    Cleanup = 5,
    Regression = 6,
    LikelyFullScan = 7,
    Timeout = 124,
    Hangup = 129,
    Interrupted = 130,
    Terminated = 143,
}

impl ExitCode {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandName {
    Compare,
    Suggest,
    Rank,
    Audit,
    Migration,
    Record,
    Skill,
}

impl CommandName {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Compare => "compare",
            Self::Suggest => "suggest",
            Self::Rank => "rank",
            Self::Audit => "audit",
            Self::Migration => "migration",
            Self::Record => "record",
            Self::Skill => "skill",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "compare" => Some(Self::Compare),
            "suggest" => Some(Self::Suggest),
            "rank" => Some(Self::Rank),
            "audit" => Some(Self::Audit),
            "migration" => Some(Self::Migration),
            "record" => Some(Self::Record),
            "skill" => Some(Self::Skill),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Improved,
    NoEffect,
    Regressed,
    Mismatch,
    NotJudged,
}

impl Verdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Improved => "improved",
            Self::NoEffect => "no-effect",
            Self::Regressed => "regressed",
            Self::Mismatch => "mismatch",
            Self::NotJudged => "not-judged",
        }
    }

    pub const fn exit_code(self) -> ExitCode {
        match self {
            Self::Improved | Self::NoEffect => ExitCode::Ok,
            Self::Regressed => ExitCode::Regression,
            Self::Mismatch => ExitCode::Mismatch,
            Self::NotJudged => ExitCode::Incomparable,
        }
    }
}

pub mod code {
    pub const NO_ANALYZE_STATS: &str = "no_analyze_stats";
    pub const DATA_TOO_SMALL: &str = "data_too_small";
    pub const ALLOW_SMALL_TABLE_UNKNOWN: &str = "allow_small_table_unknown";
    pub const ALLOW_SMALL_TABLE_UNUSED: &str = "allow_small_table_unused";
    pub const BIND_DEPENDENT_PARTIAL_INDEX: &str = "bind_dependent_partial_index";
    pub const UNAPPLIED_MIGRATIONS: &str = "unapplied_migrations";
    pub const SUGGEST_QUERY_SKIPPED: &str = "suggest_query_skipped";
    pub const SUGGESTIONS_TRUNCATED: &str = "suggestions_truncated";
    pub const SUGGESTION_REJECTED: &str = "suggestion_rejected";
    pub const SUGGEST_FAILED: &str = "suggest_failed";
    pub const NO_SUGGESTIONS: &str = "no_suggestions";
    pub const RECORD_LOG_PERMISSIONS: &str = "record_log_permissions";
    pub const RECORD_MANIFEST_BINDS: &str = "record_manifest_binds";
    pub const BATCH_WRITE_FAILED: &str = "batch_write_failed";
    pub const BATCH_WRITE_TIMEOUT: &str = "batch_write_timeout";
    pub const NO_INDEX_NEEDED: &str = "no_index_needed";
    pub const SQLITE_TOOBIG: &str = "sqlite_toobig";
}

pub const WARNING_CODES: [&str; 2] = [code::NO_ANALYZE_STATS, code::DATA_TOO_SMALL];

pub const WARNING_MESSAGES: [&str; 2] = [
    "The candidate index table has no non-empty sqlite_stat1 entry. Test an ANALYZE'd copy with representative data; this check does not run ANALYZE.",
    "The candidate index table has fewer than 1000 rows. This heuristic does not establish representative performance; test with more representative data.",
];

pub const DATA_TOO_SMALL_FULL_SCAN: &str =
    "A full scan reads every row, so a small count does not mean a missing index is harmless. ";

pub const LOCAL_MEASUREMENT_NOTE: &str =
    "Measured on a local sandbox copy; this does not guarantee production D1 latency or billing.";

pub const WRITE_ROLLBACK_NOTE: &str =
    "The write ran on a sandbox copy and was rolled back; the original database was not changed.";

pub const WRITE_COUNT_INCOMPLETE_NOTE: &str = "Actual write cost may be higher; SQLite does not count secondary index deletions for DELETE or UPDATE.";

pub const MIN_READ_GAIN_PERCENT: u32 = 1;
pub const MIN_READ_REGRESSION_PERCENT: u32 = 1;

pub const BELOW_MIN_READ_GAIN_REASON: &str = "the rows match, and the variant reads fewer rows, but the reduction is below 1% of the baseline rows read";

pub const BELOW_MIN_READ_REGRESSION_REASON: &str = "the rows match, and the variant reads more rows, but the increase is below 1% of the baseline rows read";

#[cfg(test)]
mod tests {
    use super::{
        BELOW_MIN_READ_GAIN_REASON, CommandName, ExitCode, MIN_READ_GAIN_PERCENT, SCHEMA_VERSION,
        Verdict, WARNING_CODES, WARNING_MESSAGES,
    };

    #[test]
    fn warning_codes_pair_with_one_message_each() {
        assert_eq!(WARNING_CODES.len(), WARNING_MESSAGES.len());
        assert!(BELOW_MIN_READ_GAIN_REASON.contains("below 1%"));
    }

    #[test]
    fn exit_codes_and_verdicts_keep_documented_values() {
        assert_eq!(ExitCode::Ok.as_u8(), 0);
        assert_eq!(ExitCode::Rejected.as_u8(), 1);
        assert_eq!(ExitCode::Usage.as_u8(), 2);
        assert_eq!(ExitCode::Mismatch.as_u8(), 3);
        assert_eq!(ExitCode::Incomparable.as_u8(), 4);
        assert_eq!(ExitCode::Cleanup.as_u8(), 5);
        assert_eq!(ExitCode::Regression.as_u8(), 6);
        assert_eq!(ExitCode::LikelyFullScan.as_u8(), 7);
        assert_eq!(ExitCode::Timeout.as_u8(), 124);
        assert_eq!(ExitCode::Hangup.as_u8(), 129);
        assert_eq!(ExitCode::Interrupted.as_u8(), 130);
        assert_eq!(ExitCode::Terminated.as_u8(), 143);
        assert_eq!(SCHEMA_VERSION, 3);
        assert_eq!(MIN_READ_GAIN_PERCENT, 1);
        assert_eq!(Verdict::Improved.as_str(), "improved");
        assert_eq!(Verdict::NoEffect.as_str(), "no-effect");
        assert_eq!(Verdict::Regressed.as_str(), "regressed");
        assert_eq!(Verdict::Mismatch.as_str(), "mismatch");
        assert_eq!(Verdict::NotJudged.as_str(), "not-judged");
        assert_eq!(Verdict::Regressed.exit_code(), ExitCode::Regression);
        assert_eq!(Verdict::Mismatch.exit_code(), ExitCode::Mismatch);
        assert_eq!(Verdict::NotJudged.exit_code(), ExitCode::Incomparable);
        assert_eq!(CommandName::parse("compare"), Some(CommandName::Compare));
        assert_eq!(CommandName::parse("suggest"), Some(CommandName::Suggest));
        assert_eq!(CommandName::parse("unknown"), None);
    }
}
