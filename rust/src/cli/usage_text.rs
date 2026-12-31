pub const USAGE_LINE: &str = "usage: qenome <DB> <SELECT_FILE> <INDEX_FILE> [options]";
pub const D1_USAGE_LINE: &str = "       qenome --d1 <BINDING> <SELECT_FILE> <INDEX_FILE> [options]";
pub const SQL_USAGE_LINE: &str = "       qenome <DB> --sql <SQL> <INDEX_FILE> [options]";
pub const BATCH_USAGE_LINE: &str = "       qenome <DB> --batch <FILE> [options]";
pub const D1_BATCH_USAGE_LINE: &str = "       qenome --d1 <BINDING> --batch <FILE> [options]";
pub const AUDIT_USAGE_LINE: &str = "       qenome <DB> --batch <FILE> --audit-indexes [options]";
pub const D1_AUDIT_USAGE_LINE: &str =
    "       qenome --d1 <BINDING> --batch <FILE> --audit-indexes [options]";
pub const RANK_USAGE_LINE: &str = "       qenome <DB> --batch <FILE> --rank [options]";
pub const D1_RANK_USAGE_LINE: &str = "       qenome --d1 <BINDING> --batch <FILE> --rank [options]";
pub const MIGRATION_USAGE_LINE: &str =
    "       qenome <DB> --batch <FILE> --migration <FILE> [options]";
pub const D1_MIGRATION_USAGE_LINE: &str =
    "       qenome --d1 <BINDING> --batch <FILE> --migration <FILE> [options]";
pub const SUGGEST_USAGE_LINE: &str = "       qenome <DB> <SELECT_FILE> --suggest [options]";
pub const SQL_SUGGEST_USAGE_LINE: &str = "       qenome <DB> --sql <SQL> --suggest [options]";
pub const D1_SUGGEST_USAGE_LINE: &str =
    "       qenome --d1 <BINDING> <SELECT_FILE> --suggest [options]";
pub const WRITE_USAGE_LINE: &str = "       qenome <DB> --write <FILE> --index-sql <FILE> [options]";
pub const D1_WRITE_USAGE_LINE: &str =
    "       qenome --d1 <BINDING> --write <FILE> --index-sql <FILE> [options]";
pub const RECORD_USAGE_LINE: &str = "       qenome --record <FILE> --out <DIR>";
pub const SKILL_SYNOPSIS: &str = "       qenome skill <print|install|uninstall|status> [options]";

pub const BODY: &str = r#"Compares one read-only SELECT before and after one candidate CREATE INDEX
on a local SQLite database, without changing the database. With --write,
it compares one INSERT, UPDATE, DELETE, or REPLACE instead.

options (a value may also be written as --option=value):
  --db <PATH>          SQLite database file (required, once; not with --d1)
  --select <FILE>      file holding one read-only SELECT (required, once;
                       not with --write). - reads the SELECT from stdin
  --sql <SQL>          the SELECT text itself, instead of --select, for
                       one comparison
  --index-sql <FILE>   file holding one candidate CREATE INDEX (required, once)
  --bind <N>:<TYPE>[:<VALUE>]
                       typed value bound to parameter N, repeatable;
                       N is SQLite's parameter number; named parameters
                       share the number of their first appearance and
                       ?NNN uses NNN; TYPE is int, real, text or null
                       (null takes no value); every number in 1..parameter
                       count must be given exactly once
  --timeout-ms <MS>    time limit for the index build and each SELECT run;
                       0 disables it (default 30000)
  --runs <N>           timed rounds after a match, each timing the SELECT
                       once per copy plus two baseline A/A runs; 0 skips
                       the timing but keeps the row counts and verdict
                       (default 10, at most 1000); a timing that takes
                       longer than a second reports its progress on stderr
  --format <FORMAT>    human (default), kv or json
  --show-binds         print the bind values: human lists them in the
                       summary, and kv and json add them after the
                       number and type; without it, human leaves the
                       binds out and kv and json print only their
                       numbers, types and text lengths, so that the
                       values stay out of logs
  --show-rows          print the example rows that only one copy
                       returned, in human, kv and json. Without it,
                       only the counts are printed, so row values stay
                       out of logs. Human says to rerun with this flag
  --no-sql-warnings    turn the SQL warnings off. A warning never changes
                       the verdict or the exit status
  --ignore-sql-warning <CODE>
                       turn one SQL warning code off; repeatable. CODE
                       is function_on_column, leading_wildcard_like,
                       or_across_columns, large_offset, order_by_random,
                       or select_star
  --version            print the version and exit with status 0
  --help, -h           print this message and exit with status 0

The three paths may also be given by position: database, SELECT file,
CREATE INDEX file. They fill the first role not yet given.
Use -- before a path that starts with '-'.

examples:
  qenome app.db select.sql index.sql
  qenome app.db select.sql index.sql --bind 1:int:1234
  qenome --db app.db --select select.sql --index-sql index.sql --format kv
  qenome app.db select.sql index.sql --format json
  qenome app.db --sql "SELECT a FROM t WHERE a = 1" index.sql
  qenome app.db - index.sql

exit status: 0 result rows match, 1 rejected, 2 usage error,
3 result rows differ, 4 results cannot be compared, 5 cleanup failure,
124 time limit reached,
129 / 130 / 143 interrupted by SIGHUP / SIGINT / SIGTERM
"#;

pub fn write_usage(out: &mut String) {
    for line in [
        USAGE_LINE,
        D1_USAGE_LINE,
        SQL_USAGE_LINE,
        BATCH_USAGE_LINE,
        D1_BATCH_USAGE_LINE,
        AUDIT_USAGE_LINE,
        D1_AUDIT_USAGE_LINE,
        RANK_USAGE_LINE,
        D1_RANK_USAGE_LINE,
        MIGRATION_USAGE_LINE,
        D1_MIGRATION_USAGE_LINE,
        SUGGEST_USAGE_LINE,
        SQL_SUGGEST_USAGE_LINE,
        D1_SUGGEST_USAGE_LINE,
        WRITE_USAGE_LINE,
        D1_WRITE_USAGE_LINE,
        RECORD_USAGE_LINE,
        SKILL_SYNOPSIS,
    ] {
        out.push_str(line);
        out.push('\n');
    }
    out.push('\n');
    out.push_str(BODY);
}
