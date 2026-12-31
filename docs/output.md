# Output formats

## human (default)

`--format human` prints what a decision needs:

- a Summary: whether the result rows match, how many rows each copy read and wrote, the unified verdict (`improved`, `no-effect`, `regressed`, `mismatch`, or `not-judged`) with its reasons, whether the plan changed, with `--seed-data` the `seed data` and `seed` lines, the median times with the direction from paired rounds and the `time noise` line when timed (reference only; see [`timing.noise_band`](#timing-evidence-and-advisory-warnings)), the size increase, and the local sandbox measurement note. With `--write`, the Summary adds the `write` file, `returning rows`, `rows changed`, `total changed`, `write runs`, the rollback confirmation note, and for `DELETE`/`UPDATE` the incomplete write-count note;
- a side-by-side table of baseline and variant: rows read, rows written, result rows, full-scan steps, VM steps, sort operations and autoindex rows when non-zero, p25/p75 times when timed, and database bytes;
- the query plan for both copies, with `kind`, `covering`, and `automatic` hints;
- a `Warnings` section with `warning: <code>: <message>` lines when an advisory warning applies;
- with `--d1`, a D1 block: binding, config, database id, local file, SQLite version note, and production D1 caution.

When the rows differ, cannot be compared, or come in another order, human output adds an explanation and one-sided counts. Example rows appear only with `--show-rows`, and bind values appear only with `--show-binds`.

## json

`--format json` prints one JSON object (`schema_version` 3) with a trailing newline on stdout when a command finishes. Every subcommand (`compare`, `suggest`, `rank`, `audit`, `migration`, `record`) shares the common v3 envelope: `schema_version: 3`, `command`, `ok`, and `exit_code`. Full payload definitions and JSON Schema links live in [docs/json.md](json.md).

When an input is rejected, a usage error occurs, a time limit is reached, or the run is interrupted before a report exists, stdout stays empty and stderr holds one minified JSON error object (`schema_version: 3`, `command`, `ok: false`, `exit_code`, and `error: {code, message, hint}`).

The unified 5-value verdict in `verdict`:

| `verdict` | Exit | Meaning |
| --- | --- | --- |
| `improved` | `0` | Rows match, variant reads at least 1% fewer rows than baseline, and no write increase limit is exceeded |
| `no-effect` | `0` | Rows match, and read change stays within ±1% without exceeding write limits (a gain below 1% is noted in `verdict_reasons`) |
| `regressed` | `6` | Rows match, and variant reads at least 1% more rows or exceeds `--max-write-increase` |
| `mismatch` | `3` | Result rows differ, or `--write` `changes` / `total_changes` / `RETURNING` rows differ |
| `not-judged` | `4` | Results cannot be compared, a table has fewer than 1,000 rows without `--allow-small-table` or `--seed-data`, or a write was not executed |

The verdict uses `rows_read` and `rows_written` with local D1 (workerd patch) counting. Times are reference-only, so `--runs 0` keeps the verdict. See [Minimum meaningful improvement](accuracy.md#minimum-meaningful-improvement).

Print only the verdict:

```sh
qenome compare app.db select.sql index.sql --format json | jq -r .verdict
```

In CI, keep the index only when `ok` is true and `verdict` is `improved`:

```sh
if qenome compare app.db select.sql index.sql --format json | jq -e '.ok and .verdict == "improved"' > /dev/null; then
  echo "keep the index"
fi
```

<details>
<summary>Main keys and string escaping</summary>

Main keys of `qenome compare --format json`:

| Key | Contents |
| --- | --- |
| `schema_version` | `3` |
| `command` | `"compare"` (or `"suggest"` when embedded inside a `suggest` candidate) |
| `ok` | `true` when `exit_code == 0`, `false` otherwise |
| `exit_code` | `0`, `3`, `4`, or `6` (cleanup failure after `0` makes the process exit `5`) |
| `statement` | `"select"` or `"write"` |
| `verdict` / `verdict_reasons` | Unified 5-value verdict (`improved`, `no-effect`, `regressed`, `mismatch`, `not-judged`) and reasons |
| `result` / `row_order` | `match` / `mismatch` / `incomparable`, and `same` / `differs` / `not-applicable` |
| `result_reasons` / `row_differences` | Incomparable reasons and one-sided row counts (`--show-rows` adds up to 5 examples per side) |
| `plan_changed` | Whether the query plan differs between baseline and variant |
| `baseline` / `variant` | `rows`, `plan`, `counters` (`rows_read`, `rows_written`, `fullscan_steps`, `vm_steps`, `sort_ops`, `autoindex_rows`), plus `changes`, `total_changes`, `executions` for `--write` |
| `write_increase` / `write_count_incomplete` / `write_rollback_note` | Emitted for `--write`: write delta/percent/limit check, `DELETE`/`UPDATE` incompleteness flag + note, and rollback confirmation |
| `allowed_small_tables` | Small tables explicitly allowed via `--allow-small-table` or manifest `allow_small_tables` |
| `timing` | Timed ABBA stats and timing evidence (`noise_band`, `confidence_interval`, `median_difference_ns`, `effect`, `unavailable_reason`), or `null` when untimed |
| `size_bytes` | `baseline`, `variant`, and signed `increase` (whole file size for `compare`; bytes in use for `migration`) |
| `inputs` / `environment` / `d1` / `seed_data` | Input paths, versions (`qenome_version` from `Cargo.toml`, `sqlite_version`, `rust_version`, `build_mode`, `os`, `arch`), optional D1 metadata, optional seed summary |
| `local_measurement_note` | Reminder that numbers come from a local sandbox copy, not production D1 |
| `measurement` / `binds` / `warnings` | Measurement metadata, redacted or shown binds (`--show-binds`), and advisory warnings |

Backslashes are written as `\\` and non-UTF-8 bytes as `\xNN` before JSON escaping. Without `--show-binds`, bind values are omitted; without `--show-rows`, example row arrays remain empty.

</details>

## Exit status

| Code | Meaning |
| --- | --- |
| `0` | Success (`improved` / `no-effect`, `suggest` no index needed, `audit`, `record`, `skill`, no-arg help, `--help`, `--version`) |
| `1` | Input rejected (unreadable file, invalid or disallowed SQL/DDL, bind mismatch, index build failure, or DML passed without `--write`) |
| `2` | Usage error or removed legacy command syntax |
| `3` | Result rows differ, or `--write` made a different change (`changes` / `total_changes` / `RETURNING`) |
| `4` | Not judged: results cannot be compared, `data_too_small` (`< 1000` rows) without `--allow-small-table` or `--seed-data`, a write was not executed, or `--d1` could not uniquely locate one local database |
| `5` | Cleanup failed after exit `0` (every non-zero exit code is kept) |
| `6` | Regression detected (`rows_read` increased by at least 1%, or `rows_written` exceeded `--max-write-increase`) |
| `7` | `qenome rank` found at least one likely full scan (exit `0` when none) |
| `124` | Time limit reached (`--timeout-ms`) |
| `129` / `130` / `143` | Interrupted by `SIGHUP` / `SIGINT` / `SIGTERM` (POSIX) |

For how the counters are built and what each verdict means for production D1, see [Accuracy and production D1](accuracy.md).

## Timing evidence and advisory warnings

<details>
<summary>Timing evidence and advisory warnings in detail</summary>

Each timed round first runs the baseline SELECT twice (A/A), then runs one baseline/variant pair, alternating AB and BA. Both sessions are already warm from the compared run. Because each round runs the baseline SELECT three times, pass `--runs 0` on large tables when you only need row counts and the verdict. Measured counters always come strictly from the first compared run; diagnostics and timed executions never enter them.

`timing.noise_band` reports the empirical 95th percentile of absolute differences between the two baseline A/A durations (`ceil(0.95*n)`). `timing.median_difference_ns` is the median of per-round `variant_i - baseline_i`, and `confidence_interval` uses the symmetric binomial sign interval (`level: 0.95`, requiring at least 6 non-zero varying rounds; otherwise `effect` is `insufficient-samples`). `effect` is `faster` or `slower` only when the interval excludes zero and `|median_difference_ns|` exceeds the A/A noise band. Timing evidence never changes `verdict` or `exit_code`.

`warnings` is always an array. `no_analyze_stats` flags a candidate table without a non-empty `sqlite_stat1` entry in the baseline snapshot. `data_too_small` flags a candidate table with fewer than 1,000 rows (checked via bounded `SELECT 1 ... LIMIT 1000`); without `--allow-small-table <table>` (or `--seed-data`), it results in `verdict: "not-judged"` (`exit_code: 4`) and records `table`, `rows`, `full_scan`, and `next_command`. `allow_small_table_unknown` and `allow_small_table_unused` warn when `--allow-small-table` names a nonexistent or already-large table. `bind_dependent_partial_index` warns when the variant plan uses a partial index only because of the bound values. `unapplied_migrations` warns under `--d1` when local D1 has not applied all `.sql` files in `migrations_dir`.

</details>
