pub const SCHEMA_VERSION: u8 = 2;
pub const BATCH_SCHEMA_VERSION: u8 = 1;
pub const AUDIT_SCHEMA_VERSION: u8 = 1;
pub const RECORD_SCHEMA_VERSION: u8 = 1;
pub const SCALE_SCHEMA_VERSION: u8 = 1;
pub const RANK_SCHEMA_VERSION: u8 = 1;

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

pub mod code {
    pub const NO_ANALYZE_STATS: &str = "no_analyze_stats";
    pub const DATA_TOO_SMALL: &str = "data_too_small";
    pub const BIND_DEPENDENT_PARTIAL_INDEX: &str = "bind_dependent_partial_index";
    pub const UNAPPLIED_MIGRATIONS: &str = "unapplied_migrations";
    pub const SUGGEST_QUERY_SKIPPED: &str = "suggest_query_skipped";
    pub const SUGGESTIONS_TRUNCATED: &str = "suggestions_truncated";
    pub const SUGGESTION_REJECTED: &str = "suggestion_rejected";
    pub const SUGGEST_FAILED: &str = "suggest_failed";
    pub const NO_SUGGESTIONS: &str = "no_suggestions";
    pub const RECORD_LOG_PERMISSIONS: &str = "record_log_permissions";
    pub const RECORD_MANIFEST_BINDS: &str = "record_manifest_binds";
    pub const USAGE_SCALE: &str = "usage_scale";
    pub const IMPROVEMENT_VANISHES_AT_SCALE: &str = "improvement_vanishes_at_scale";
    pub const REGRESSES_AT_SCALE: &str = "regresses_at_scale";
    pub const IMPROVES_ONLY_AT_SCALE: &str = "improves_only_at_scale";
    pub const ONLY_FASTER_AT_SMALL_SIZES: &str = "only_faster_at_small_sizes";
    pub const PLAN_CHANGES_WITH_SCALE: &str = "plan_changes_with_scale";
    pub const GAIN_GROWS_WITH_SCALE: &str = "gain_grows_with_scale";
    pub const GAIN_SHRINKS_WITH_SCALE: &str = "gain_shrinks_with_scale";
    pub const BATCH_WRITE_FAILED: &str = "batch_write_failed";
    pub const BATCH_WRITE_TIMEOUT: &str = "batch_write_timeout";
    pub const NO_INDEX_NEEDED: &str = "no_index_needed";
    pub const SQLITE_TOOBIG: &str = "sqlite_toobig";
    pub const FUNCTION_ON_COLUMN: &str = "function_on_column";
    pub const LEADING_WILDCARD_LIKE: &str = "leading_wildcard_like";
    pub const OR_ACROSS_COLUMNS: &str = "or_across_columns";
    pub const LARGE_OFFSET: &str = "large_offset";
    pub const ORDER_BY_RANDOM: &str = "order_by_random";
    pub const SELECT_STAR: &str = "select_star";
    pub const USAGE_SQL_WARNING: &str = "usage_sql_warning";
}

pub mod sql_warning_severity {
    pub const WARNING: &str = "warning";
    pub const INFO: &str = "info";
}

pub const SQL_WARNING_CODES: [&str; 6] = [
    code::FUNCTION_ON_COLUMN,
    code::LEADING_WILDCARD_LIKE,
    code::OR_ACROSS_COLUMNS,
    code::LARGE_OFFSET,
    code::ORDER_BY_RANDOM,
    code::SELECT_STAR,
];

pub mod sql_warning_messages {
    pub const FUNCTION_ON_COLUMN: &str = "A function or arithmetic on a column in a comparison stops SQLite from using an index on that column. Compare the plain column, or add an expression index for this expression.";
    pub const LEADING_WILDCARD_LIKE: &str = "A LIKE or GLOB pattern that starts with a wildcard cannot use an index. Put a fixed prefix first, or compare the column another way.";
    pub const OR_ACROSS_COLUMNS: &str = "The OR compares different columns, so one index cannot serve every branch. Split it into separate queries, or add an index for each column.";
    pub const LARGE_OFFSET: &str = "A large OFFSET reads and discards every skipped row. Page with WHERE id > ? ORDER BY id LIMIT ? instead.";
    pub const ORDER_BY_RANDOM: &str = "ORDER BY random() reads and sorts the whole result. Order by a column instead, or pick the random rows another way.";
    pub const SELECT_STAR: &str = "SELECT * reads every column, so a covering index cannot serve the query. List the columns you use.";
}

pub const WARNING_CODES: [&str; 2] = [code::NO_ANALYZE_STATS, code::DATA_TOO_SMALL];

pub const WARNING_MESSAGES: [&str; 2] = [
    "The candidate index table has no non-empty sqlite_stat1 entry. Test an ANALYZE'd copy with representative data; this check does not run ANALYZE.",
    "The candidate index table has fewer than 1000 rows. This heuristic does not establish representative performance; test with more representative data.",
];

pub const DATA_TOO_SMALL_FULL_SCAN: &str =
    "A full scan reads every row, so a small count does not mean a missing index is harmless. ";

pub const DATA_TOO_SMALL_SUGGESTED: &str =
    "Save the suggested index as index.sql first; --scale does not run with --suggest. ";

pub const MIN_READ_GAIN_PERCENT: u32 = 1;

pub const BELOW_MIN_READ_GAIN_REASON: &str = "the rows match, and the variant reads fewer rows, but the reduction is below 1% of the baseline rows read";

#[cfg(test)]
mod tests {
    use super::{
        BELOW_MIN_READ_GAIN_REASON, ExitCode, MIN_READ_GAIN_PERCENT, SCHEMA_VERSION,
        SQL_WARNING_CODES, WARNING_CODES, WARNING_MESSAGES,
    };

    #[test]
    fn warning_codes_pair_with_one_message_each() {
        assert_eq!(WARNING_CODES.len(), WARNING_MESSAGES.len());
        assert_eq!(SQL_WARNING_CODES.len(), 6);
        assert!(BELOW_MIN_READ_GAIN_REASON.contains("below 1%"));
    }

    #[test]
    fn exit_codes_keep_documented_values() {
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
        assert_eq!(SCHEMA_VERSION, 2);
        assert_eq!(MIN_READ_GAIN_PERCENT, 1);
    }
}
