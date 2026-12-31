pub const HELP_TEXT: &str = "\
usage: qenome <COMMAND> [options]

Qenome compares whether a candidate index or migration improves local SQLite /
Cloudflare D1 queries using a read-only snapshot and sandbox copies. The
original database is never modified; writes (--write / manifest writes) run in
a transaction on a sandbox copy and are always rolled back.

First command to try:
  qenome suggest --d1 DEMO_DB select.sql

Commands:
  compare    Compare one SELECT / --write or a --manifest against candidate indexes
  suggest    Ask SQLite expert for candidate indexes and compare them
  rank       Rank manifest queries by rows read (and executions) without candidates
  audit      List unused, redundant, and constraint indexes for a manifest
  migration  Compare a migration SQL file against manifest queries and writes
  record     Convert a qenome/d1 record log into a manifest directory
  skill      Show, install, uninstall, or check the bundled Agent Skill

Common options:
  --d1 <BINDING>             Resolve local D1 SQLite file from wrangler config
  --config <PATH>            Explicit wrangler.toml / wrangler.jsonc / wrangler.json
  --db <PATH>                Explicit local SQLite database path
  --seed-data <PATH>         Seed deterministic dummy data into sandbox copies
  --timeout-ms <MS>          Per-operation timeout in ms (default: 30000; 0 disables)
  --format human|json        Output format (default: human)
  --show-binds               Print bound parameter values in reports
  --show-rows                Print differing row examples on mismatch
  --help, -h                 Show help
  --version                  Show version

Compare / suggest / migration options:
  --allow-small-table <NAME> Allow judging a table with < 1000 rows (repeatable)
  --max-write-increase <N%>  Fail with exit 6 when rows written exceeds +N%
  --write <PATH>             Compare one INSERT/UPDATE/DELETE/REPLACE (rolled back)
  --manifest <PATH>          Run against a JSON manifest (queries, candidates, writes)
  --sql <SQL>                Inline SELECT statement instead of a file
  --bind <N>:<TYPE>[:<VAL>]  Bind parameter value (int, real, text, null)
  --runs <N>                 Timed ABBA rounds (0..1000; default: 10)

Exit codes:
  0  ok (or suggest found no index needed / no regression)
  1  rejected input, SQL error, disallowed DDL, or --write missing for DML
  2  CLI usage error or removed legacy syntax
  3  result or write-change mismatch
  4  not judged (incomparable, unresolved D1, or data_too_small without allowance)
  5  temporary directory cleanup failed
  6  regression detected (rows read >= +1% or write increase over limit)
  7  rank found at least one likely full scan
  124 timeout, 129/130/143 signal
";
