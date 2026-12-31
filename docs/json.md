# JSON contract (schema_version 3)

`--format json` is the machine-readable interface. This file is the contract for `schema_version` 3. Every subcommand (`compare`, `suggest`, `rank`, `audit`, `migration`, `record`) and every stderr error payload shares the same v3 envelope:

- `schema_version`: `3`
- `command`: `"compare"`, `"suggest"`, `"rank"`, `"audit"`, `"migration"`, `"record"`, or `null` (when an error happens before a subcommand is resolved)
- `ok`: boolean (`true` when `exit_code` is `0`, `false` otherwise)
- `exit_code`: integer exit status

The JSON Schema files next to this page validate each payload: [qenome-report.schema.json](qenome-report.schema.json) for single `compare`, [qenome-batch.schema.json](qenome-batch.schema.json) for manifest `compare` / `suggest` / `migration`, [qenome-index-audit.schema.json](qenome-index-audit.schema.json) for `audit`, [qenome-rank.schema.json](qenome-rank.schema.json) for `rank`, [qenome-record.schema.json](qenome-record.schema.json) for `record`, and [qenome-error.schema.json](qenome-error.schema.json) for stderr errors.

Row counts use the same counting as local D1 (workerd patch). The numbers have not been checked against production D1.

## Two payloads

| Where | When | What |
| --- | --- | --- |
| stdout | A command finished and produced a report | One JSON object (`schema_version: 3`) and a trailing newline |
| stderr | `--format json` and the run failed before a report exists | One minified JSON error object (`schema_version: 3`, `ok: false`) and a trailing newline. stdout is empty |
| stderr | `--format json`, a report was written, and cleanup failed | The JSON error object for the cleanup failure. stdout still holds the report. Process exit is `5` only when the report exit would have been `0` |
| stderr | `--format human` | Text lines starting with `error:` (and optional `hint:`) |

`progress:` lines may appear on stderr before a JSON error object when a timing round takes longer than a second. They are not JSON. With `--runs 0` there are no progress lines.

## Single comparison (`qenome compare`)

`qenome compare <DB> <SELECT> <INDEX> --format json` (or `--write <WRITE>`) writes one indented JSON object and a trailing newline.

| Key | Type | Meaning |
| --- | --- | --- |
| `schema_version` | number | `3` |
| `command` | string | `"compare"` (or `"suggest"` when embedded inside a `suggest` candidate) |
| `ok` | boolean | `true` when `exit_code == 0` |
| `exit_code` | number | `0`, `3`, `4`, or `6` (cleanup failure may still make process exit `5` after writing `0`) |
| `statement` | string | `"select"` or `"write"` |
| `verdict` | string | Unified 5-value verdict: `"improved"`, `"no-effect"`, `"regressed"`, `"mismatch"`, or `"not-judged"` |
| `verdict_reasons` | array of strings | Human-readable explanations for the verdict |
| `result` | string | `"match"`, `"mismatch"`, or `"incomparable"` |
| `row_order` | string | `"same"`, `"differs"`, or `"not-applicable"` (reference only) |
| `result_reasons` | array of `{text, hint}` | Why results could not be compared (`hint` is string or `null`) |
| `row_differences` | object | `baseline_only`, `variant_only`, `baseline_only_examples`, `variant_only_examples` (examples empty unless `--show-rows`) |
| `plan_changed` | boolean | Whether the baseline and variant query plans differ |
| `baseline`, `variant` | object or `null` | `rows`, `plan` (`id`, `parent`, `kind`, `covering`, `automatic`, `detail`), `counters` (`rows_read`, `rows_written`, `fullscan_steps`, `vm_steps`, `sort_ops`, `autoindex_rows`). For `--write`, also `changes`, `total_changes`, `executions`. `baseline` is `null` only for variant-only migration queries |
| `write_increase` | object (optional) | Present for `--write`: `baseline`, `variant`, `delta`, `percent` (number or `null`), `exceeded_limit` (boolean) |
| `write_count_incomplete` | boolean (optional) | Present for `--write`: `true` for `DELETE` / `UPDATE` where SQLite's patch does not count secondary-index deletions |
| `write_count_incomplete_note` | string (optional) | Present when `write_count_incomplete` is `true` |
| `write_rollback_note` | string (optional) | Present for `--write`: confirms the write ran in a rolled-back sandbox transaction |
| `allowed_small_tables` | array of strings (optional) | Present when `--allow-small-table` applied to one or more small tables |
| `timing` | object or `null` | `rounds`, `noise_band`, `confidence_interval`, `median_difference_ns`, `effect`, `unavailable_reason`, `variant_faster_rounds`, `ratio`, `baseline`, `variant`. `null` when `--runs 0`, `--write`, or non-match |
| `warnings` | array | `{ "code", "message" }` entries (plus `table`, `rows`, `full_scan`, `next_command` on `data_too_small`) |
| `size_bytes` | object | `baseline`, `variant`, `increase` (signed). Whole file size for `compare`; bytes in use `(page_count - freelist_count) * page_size` for `migration` |
| `inputs` | object | `database`, `select` (or `write`), `index_sql` |
| `seed_data` | object (optional) | Present only with `--seed-data`: `path`, `seed`, `rows`, `tables` (`[{table, rows}]`) |
| `environment` | object | `qenome_version`, `sqlite_version`, `sqlite_source_id`, `rust_version`, `build_mode`, `os`, `arch`, `work_dir_parent` |
| `d1` | object (optional) | Present only with `--d1`: `binding`, `config`, `database_id`, `local_database`, `sqlite_version`, `sqlite_version_note`, `caution` |
| `local_measurement_note` | string | Fixed reminder that measurements run on a local sandbox copy and do not guarantee production D1 latency or billing |
| `measurement` | object | `runs_per_copy`, `warmup`, `order`, `scope`, `cache` |
| `binds` | array | `number`, `type`, optional `text_bytes`, and `value` only with `--show-binds` |

### Unified 5-value verdict

| `verdict` | Exit | Meaning |
| --- | --- | --- |
| `improved` | `0` | Rows match, variant reads at least 1% fewer rows (`(baseline - variant) * 100 >= baseline`), and no write increase limit is exceeded |
| `no-effect` | `0` | Rows match, and read change is within ±1% without exceeding write limits |
| `regressed` | `6` | Rows match, and variant reads at least 1% more rows (`(variant - baseline) * 100 >= baseline`), or a `--write` exceeds `--max-write-increase` |
| `mismatch` | `3` | Result rows differ, or `--write` `changes` / `total_changes` / `RETURNING` rows differ |
| `not-judged` | `4` | Results are incomparable, a table has `< 1000` rows without `--allow-small-table` or `--seed-data`, or a write could not be executed |

## Manifest, suggest, and migration reports

### Manifest `compare`, `suggest --manifest`, and `migration`

`qenome compare --manifest`, `qenome suggest --manifest`, and `qenome migration` write one v3 JSON report with:

| Key | Type | Meaning |
| --- | --- | --- |
| `schema_version` | number | `3` |
| `command` | string | `"compare"`, `"suggest"`, or `"migration"` |
| `ok` | boolean | `true` when `exit_code == 0` |
| `exit_code` | number | `0`, `3`, `4`, or `6` (heaviest outcome across queries and writes) |
| `database` | string | Resolved database path |
| `manifest` | string | Manifest path |
| `sqlite_version` | string | Bundled SQLite version |
| `work_dir_parent` | string | Temporary workspace parent |
| `size_metric` | string | `"file_bytes"` for `compare` / `suggest`; `"bytes_in_use"` for `migration` |
| `recommended` | string or `null` | Winning candidate label, or `null` when none qualifies |
| `summary_sentence` | string | One-line side-by-side summary of SELECT and write impact |
| `allowed_small_tables` | array of strings (optional) | Small tables allowed via CLI or manifest |
| `migration_statements` | array (optional) | Present for `migration`: `[{kind, sql}]` where `kind` is `create_index`, `drop_index`, `create_table`, or `alter_table` |
| `candidates` | array | Ranked candidate summaries: `{candidate, status, counts: {improved, no_effect, regressed, mismatch, not_judged, timeout}, size_increase_bytes}` |
| `results` | array | Per-query results: `{query, candidate, verdict, result, variant_only, baseline_rows_read, variant_rows_read, reasons}` |
| `writes_summary` | object (optional) | Present when manifest has `writes`: `count`, `improved`, `no_effect`, `regressed`, `mismatch`, `not_judged`, `max_increase_percent`, `any_unbounded_increase`, `exceeded_limit_count`, `any_write_count_incomplete`, optional `write_count_incomplete_note`, `write_rollback_note` |
| `writes` | array (optional) | Per-write results: `{write, candidate, verdict, result, variant_only, baseline_rows_read, variant_rows_read, baseline_rows_written, variant_rows_written, write_count_incomplete, exceeded_limit, reasons}` |
| `warnings` | array | `{code, message}` entries (e.g. `unapplied_migrations`, `allow_small_table_unknown`, `allow_small_table_unused`, `suggest_*`) |
| `local_measurement_note` | string | Local sandbox caution |

### Single-SELECT `qenome suggest`

When SQLite expert proposes candidate indexes for a single `SELECT`, `qenome suggest` emits `schema_version: 3`, `command: "suggest"`, `ok`, `exit_code`, `index_needed: true`, `database`, `select`, `recommended`, `candidates` (each with `candidate`, `sql`, `verdict`, `result`, `baseline_rows_read`, `variant_rows_read`, `size_increase_bytes`, `reasons`, and embedded `comparison`), `warnings`, and `local_measurement_note`.

When the current plan already needs no index, `qenome suggest` exits `0` with `index_needed: false`, `recommended: null`, `candidates: []`, `warnings`, `local_measurement_note`, and (for a single SELECT) `rows` and `rows_read` (or `manifest` and `queries` count for `--manifest`).

## Index audit report (`qenome audit`)

`qenome audit <DB> <manifest.json> --format json` writes:

| Key | Type | Meaning |
| --- | --- | --- |
| `schema_version` | number | `3` |
| `command` | string | `"audit"` |
| `ok` | boolean | `true` |
| `exit_code` | number | `0` (process may exit `5` if cleanup fails) |
| `database` | string | Resolved database path |
| `queries` | number | Number of manifest queries planned (`1..100`) |
| `redundancy_judged` | boolean | `false` when any manifest SELECT uses `INDEXED BY` |
| `indexes` | array | `{name, table, columns, unique, partial, expression, constraint, used, redundant_by}` ordered by table then name |
| `warnings` | array | `{code, message}` entries (`unapplied_migrations` with `--d1`) |
| `local_measurement_note` | string | Local sandbox caution |

## Baseline rank report (`qenome rank`)

`qenome rank <DB> <manifest.json> --format json` writes:

| Key | Type | Meaning |
| --- | --- | --- |
| `schema_version` | number | `3` |
| `command` | string | `"rank"` |
| `ok` | boolean | `true` when `exit_code == 0`, `false` when `exit_code == 7` |
| `exit_code` | number | `0` when no query is a likely full scan; `7` when at least one is |
| `database` | string | Resolved database path |
| `sqlite_version` | string | Bundled SQLite version |
| `work_dir_parent` | string | Temporary workspace parent |
| `seed_data` | string (optional) | Present only with `--seed-data` |
| `likely_full_scans` | number | Count of flagged queries |
| `note` | string | `"rows read x runs is a relative indicator, not a bill"` |
| `local_measurement_note` | string | Local sandbox caution |
| `next` | object | `{select, command, hint}` pointing to `qenome suggest <DB> <select>` |
| `queries` | array | `{rank, select, rows_read, rows_returned, read_ratio, fullscan_steps, scan_steps, likely_full_scan, executions, relative_rows}` |
| `warnings` | array | `{code, message}` entries (`unapplied_migrations` with `--d1`) |

## Record report (`qenome record`)

`qenome record <log> --out <dir> --format json` writes:

| Key | Type | Meaning |
| --- | --- | --- |
| `schema_version` | number | `3` |
| `command` | string | `"record"` |
| `ok` | boolean | `true` |
| `exit_code` | number | `0` |
| `log` | string | Input log path |
| `out_dir` | string | Created output directory (`0700`) |
| `manifest` | string | Path to `<out_dir>/manifest.json` (`0600`) |
| `records` | number | Total record lines read |
| `executions` | number | Total read-only query executions counted |
| `distinct_queries` | number | Number of distinct read-only queries written |
| `queries` | array | `{select, executions, binds}` in `queries/qNNN.sql` order |
| `skipped` | object | `{writes, exec, other, blob, unsupported, nul, large, malformed, version}` |
| `warnings` | array | `{code, message}` entries (`record_log_permissions`, `record_manifest_binds`) |

## Error object

Emitted on stderr only with `--format json`. One line of minified JSON and a trailing newline:

```json
{"schema_version":3,"command":"compare","ok":false,"exit_code":4,"error":{"code":"d1_config_not_found","message":"--d1 DB: no wrangler config in the current directory","hint":"Pass --config <PATH>, or run qenome in the wrangler project directory."}}
```

| Key | Type | Meaning |
| --- | --- | --- |
| `schema_version` | number | `3` |
| `command` | string or `null` | Subcommand name, or `null` when parsing failed before subcommand dispatch |
| `ok` | boolean | Always `false` |
| `exit_code` | number | Process exit code |
| `error` | object | `{code, message, hint}` |
| `also` | array (optional) | Additional `{code, message, hint}` entries (for example cleanup failure) |

## Exit codes

Defined in [src/contract.rs](../src/contract.rs):

| Code | Name | Meaning |
| --- | --- | --- |
| `0` | `ok` | Success (`improved` / `no-effect`, `suggest` no index needed, `audit`, `record`, `skill`, `--help`, `--version`) |
| `1` | `rejected` | Unreadable file, SQL error, disallowed DDL, bind mismatch, index build failure, or DML passed without `--write` |
| `2` | `usage` | Invalid CLI usage or removed legacy command syntax |
| `3` | `mismatch` | Result rows or write `changes` / `total_changes` / `RETURNING` rows differ |
| `4` | `incomparable` | Not judged: incomparable result, `data_too_small` without `--allow-small-table`/`--seed-data`, or `--d1` did not resolve uniquely |
| `5` | `cleanup` | Temporary directory cleanup failed after exit `0` |
| `6` | `regression` | Regression detected (`rows_read >= +1%` or write increase over `--max-write-increase`) |
| `7` | `likely_full_scan` | `qenome rank` found at least one likely full scan |
| `124` | `timeout` | `--timeout-ms` was reached |
| `129` / `130` / `143` | `hangup` / `interrupted` / `terminated` | `SIGHUP` / `SIGINT` / `SIGTERM` |

## Error codes

Classified in [src/cli/control.rs](../src/cli/control.rs):

- **Usage (exit 2)**: `usage_legacy_command`, `usage_unknown_option`, `usage_missing_value`, `usage_missing`, `usage_duplicate`, `usage_format`, `usage_runs`, `usage_timeout`, `usage_bind`, `usage_max_write_increase`, `usage_allow_small_table`, `usage_conflicting_database`, `usage_config_requires_d1`.
- **Input / SQL / write (exit 1)**: `write_flag_required`, `write_unreadable`, `write_rejected`, `write_failed`, `write_plan_unreadable`, `select_unreadable`, `index_unreadable`, `statement_rejected`, `indexed_by_rejected`, `bind_rejected`, `index_rejected`, `select_failed`, `plan_unreadable`, `database_unreadable`, `snapshot_locked`, `snapshot_failed`, `manifest_unreadable`, `manifest_invalid`, `manifest_sql_unreadable`, `batch_write_failed`, `migration_unreadable`, `migration_empty`, `migration_statement_rejected`, `migration_failed`, `seed_data_unreadable`, `seed_data_invalid`, `seed_data_apply_failed`, `suggest_failed`, `suggest_schema_rejected`, `no_candidates`, `rank_query_failed`, `audit_query_failed`, `audit_catalog_unreadable`, `record_log_unreadable`, `record_log_invalid`, `record_output_failed`, `sqlite_toobig`.
- **D1 resolution (exit 4)**: `d1_config_not_found`, `d1_config_ambiguous`, `d1_config_unreadable`, `d1_config_unsupported`, `d1_config_invalid`, `d1_binding_not_found`, `d1_binding_ambiguous`, `d1_database_id_missing`, `d1_local_file_missing`, `d1_local_file_unreadable`.
- **Timeout / cleanup / signal**: `index_timeout`, `select_timeout`, `write_timeout`, `batch_write_timeout`, `rank_query_timeout`, `audit_query_timeout`, `audit_catalog_timeout` (`124`), `cleanup_failed` (`5`), `hangup` (`129`), `interrupted` (`130`), `terminated` (`143`), `unclassified`.

## Timing evidence and advisory warnings

Timed rounds run baseline A/A pairs followed by alternating AB/BA pairs. `timing.noise_band` reports the empirical p95 of baseline A/A absolute differences (`baseline-aa-absolute-difference-p95`). `timing.confidence_interval` computes the symmetric binomial sign interval (`paired-sign-median`, `level: 0.95`) for the median of `variant_i - baseline_i` when at least 6 non-zero, varying rounds exist; otherwise `effect` is `insufficient-samples`. Timing evidence is strictly reference-only and never changes `verdict` or `exit_code`.

Advisory warnings in `warnings` (defined in [src/contract.rs](../src/contract.rs)):

- `no_analyze_stats`: candidate table has no non-empty `sqlite_stat1` entry.
- `data_too_small`: candidate table has `< 1000` rows. Without `--allow-small-table <table>` (or `--seed-data`), the comparison becomes `verdict: "not-judged"` (`exit_code: 4`).
- `allow_small_table_unknown`: `--allow-small-table` named a table that does not exist in the database.
- `allow_small_table_unused`: `--allow-small-table` named a table that already has `>= 1000` rows or was not checked.
- `bind_dependent_partial_index`: the variant plan uses a partial index only because of the bound parameter values.
- `unapplied_migrations`: local D1 database has unapplied `.sql` files in `migrations_dir`.
