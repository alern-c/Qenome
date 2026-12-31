# Usage

```sh
qenome
qenome compare app.db select.sql index.sql
qenome compare app.db select.sql index.sql --bind 1:int:1234
qenome compare app.db select.sql index.sql --format json
qenome compare app.db select.sql index.sql --seed-data seed.json
qenome compare app.db select.sql index.sql --allow-small-table events
qenome compare app.db --write update.sql --index-sql index.sql --max-write-increase 100%
qenome compare --d1 DB select.sql index.sql
qenome compare app.db --manifest manifest.json
qenome suggest app.db select.sql
qenome suggest app.db --sql "SELECT id FROM events WHERE customer_id = 1"
qenome suggest --d1 DB --manifest manifest.json
qenome compare app.db - index.sql
qenome rank app.db manifest.json
qenome audit app.db manifest.json
qenome migration app.db manifest.json 0002_replace_index.sql
qenome record qenome-record.log --out qenome-manifest
qenome skill install
```

Running `qenome` with no arguments prints the usage summary and exits `0`. Legacy pre-v3 invocations (passing a database path directly without a subcommand, or removed flags such as `--batch`, `--rank`, `--audit-indexes`, `--migration`, `--record`, `--scale`, `--format kv`, `--no-sql-warnings`, `--ignore-sql-warning`, and `--n-plus-one-threshold`) exit `2` with a migration hint.

In `qenome compare`, positional paths fill the roles in order: database, SELECT (or write) file, CREATE INDEX file. Each role can also be given with `--db`, `--select`/`--write`, or `--index-sql`, and the two forms can be mixed. With `--d1`, the positional paths fill the SELECT and CREATE INDEX roles. With `--write`, a positional path fills the write file instead of the SELECT file. After `--`, every argument is treated as a path, including paths that start with `-`.

`--sql <SQL>` passes the SELECT text inline instead of a file, and `-` reads the SELECT from stdin (`qenome compare app.db - index.sql` or `qenome suggest app.db -`). Both work for single `compare` and `suggest`. They are rejected for `--manifest`, `--write`, `migration`, `audit`, `rank`, and `record`.

`select.sql` holds one read-only `SELECT`; `index.sql` holds one candidate `CREATE INDEX`. Passing a DML statement without `--write` is rejected with exit `1` (`write_flag_required`). `qenome migration` is the one exception that accepts multiple DDL statements; see [Batch comparisons](batch.md#batch-comparisons).

Common options:

- `--db <PATH>`: the SQLite database to read (once; not with `--d1`)
- `--d1 <BINDING>`: the local D1 database of this `d1_databases` binding in a wrangler config, instead of `--db`. See [D1 local databases](#d1-local-databases)
- `--config <PATH>`: the wrangler config for `--d1` (default: `wrangler.toml`, `wrangler.jsonc`, or `wrangler.json` in the current directory)
- `--seed-data <FILE>`: replace the tables listed in this JSON spec with deterministic dummy rows in the sandbox copy and run `ANALYZE` before comparing; the original database is not changed. Works with `compare`, `suggest`, `rank`, and `migration`. See [Generating sandbox data](#generating-sandbox-data)
- `--timeout-ms <MS>`: per-operation time limit in milliseconds (default `30000`; `0` disables the limit). Timeout exits `124`
- `--format <human|json>`: output format (default `human`). See [Output formats](output.md#output-formats)
- `--show-binds`: print bound parameter values in reports (omitted by default to keep secrets out of logs)
- `--show-rows`: print up to 5 differing example rows per side on mismatch (omitted by default)
- `--help`, `-h`: print usage and exit `0`
- `--version`: print the version from `Cargo.toml` as `qenome <version>` and exit `0`

Compare, suggest, and migration options:

- `--select <FILE>`: file holding one read-only `SELECT` (`-` reads from stdin; not with `--write` or `--manifest`)
- `--sql <SQL>`: inline `SELECT` text instead of `--select`
- `--write <FILE>`: file holding one `INSERT`, `UPDATE`, `DELETE`, or `REPLACE` to compare in a rolled-back sandbox transaction. See [Comparing a write](#comparing-a-write)
- `--index-sql <FILE>`: file holding one candidate `CREATE INDEX`
- `--manifest <PATH>`: JSON manifest holding `queries`, optional `candidates`, optional `writes`, and optional `allow_small_tables`; see [Batch comparisons](batch.md#batch-comparisons)
- `--bind <N>:<TYPE>[:<VALUE>]`: typed parameter binding (`int`, `real`, `text`, or `null`; repeatable). Every parameter in `1..count` must be bound once
- `--runs <N>`: timed ABBA rounds after a match (`0..1000`, default `10`). `0` skips timing and keeps the row counts and verdict. With `--write`, `N` is the number of rolled-back executions per copy (at least 1)
- `--allow-small-table <NAME>`: allow judging a table with fewer than 1,000 rows instead of returning `not-judged` (exit `4`); repeatable
- `--max-write-increase <N%>`: fail with `regressed` (exit `6`) when `rows_written` increases by more than `+N%`

Options that take a value can also be written as `--db=app.db`.

Qenome opens the original database read-only and copies it via SQLite's backup API into a private directory (`0700` on Linux and macOS) under `$TMPDIR` (default `/tmp`, or `%TMP%` / `%TEMP%` / `%USERPROFILE%` on Windows). The first copy is the baseline; a second copy becomes the variant where the candidate index or migration is applied. With `--seed-data`, Qenome seeds and analyzes the baseline before cloning the variant. Result rows are compared as a multiset. The private directory is always removed before exit, including on `SIGINT`, `SIGTERM`, `SIGHUP`, Ctrl+C, or Ctrl+Break.

Rows read and rows written use the same counting as local D1 (workerd patch). Both counters are 32-bit and wrap past `4,294,967,295`. `NOTICE` and `vendor/sqlite3/PROVENANCE.txt` record the patch provenance.

## Comparing a write

`qenome compare app.db --write write.sql --index-sql index.sql` compares one `INSERT`, `UPDATE`, `DELETE`, or `REPLACE` before and after the candidate index. A leading `WITH` and a trailing `RETURNING` are allowed; `CREATE`, `DROP`, `ALTER`, `PRAGMA`, `ATTACH`, `VACUUM`, and multiple statements are rejected. Passing a write statement without `--write` is rejected with exit `1` (`write_flag_required`).

On each sandbox copy, Qenome enables foreign keys (`PRAGMA foreign_keys=ON`), starts a transaction, runs the statement, collects counters, `sqlite3_changes`, `sqlite3_total_changes`, and `RETURNING` rows, and rolls the transaction back. The original database is never modified. A difference in `RETURNING` rows, `changes`, or `total_changes` is a `mismatch` (exit `3`).

`--runs` controls how many rolled-back executions run per copy (at least 1; `--runs 0` still runs once). If repeated executions produce different counts, the comparison is `not-judged` (exit `4`). Statements calling nondeterministic functions (`random()`, `randomblob()`, `changes()`, `last_insert_rowid()`, `total_changes()`), current-time functions (`date()`, `datetime()`, `julianday()`, `strftime()`), or reading schema tables (`sqlite_schema`, `sqlite_master`, `sqlite_stat*`) are not executed and report `not-judged` (exit `4`).

Pass `--max-write-increase <N%>` to fail with `regressed` (exit `6`) when `rows_written` grows by more than `+N%`. Because SQLite's row-count patch does not count secondary-index deletions, `DELETE` and `UPDATE` comparisons emit `write_count_incomplete: true` with an explanatory note so callers do not mistake an unchanged `rows_written` for zero index-maintenance cost.

## Generating sandbox data

`--seed-data spec.json` fills the sandbox baseline copy with deterministic dummy rows and runs `ANALYZE` on every listed table in the same transaction before cloning the variant. The original database is never changed. Populating at least 1,000 rows in a table eliminates `data_too_small` (`not-judged`, exit `4`) without needing `--allow-small-table`.

```json
{
  "seed": 7,
  "tables": {
    "events": {
      "rows": 50000,
      "columns": {
        "id": { "kind": "sequence" },
        "customer_id": { "kind": "sequence" },
        "status": { "kind": "ratio", "value": "ok", "ratio": 0.5, "otherwise": "failed" },
        "note": { "kind": "fixed", "value": null }
      }
    }
  }
}
```

Each column has one `kind`:

| `kind` | Keys | Meaning |
| --- | --- | --- |
| `fixed` | `value` | the same value on every row |
| `uniform` | `values` | one of the values, with equal probability |
| `ratio` | `value`, `ratio`, optional `otherwise` | `value` on the given fraction (`0`..`1`), and `otherwise` (default `null`) on the rest |
| `sequence` | optional `from` (default `1`), optional `step` (default `1`) | an integer increasing by `step` per row |

Listed tables are emptied first so their count is exactly `rows`; unlisted tables stay unchanged. Limits are 100 tables, 10,000,000 rows per table, and 20,000,000 rows in total. Listed tables with triggers, case-colliding table/column names, or constraint violations (PRIMARY KEY, UNIQUE, NOT NULL, CHECK) stop the run with exit `1`.

## D1 local databases

`--d1 <BINDING>` resolves the local copy of a Cloudflare D1 database from the top-level `d1_databases` entries of a wrangler config instead of `--db`:

- default config lookup checks `wrangler.toml`, `wrangler.jsonc`, or `wrangler.json` in the current directory; `--config <PATH>` selects one explicit file (JSONC comments and trailing commas are supported);
- the database id uses `preview_database_id` when set, otherwise `database_id`;
- the local file is `<config directory>/.wrangler/state/v3/d1/miniflare-D1DatabaseObject/<id>.sqlite`.

```sh
qenome compare --d1 DB select.sql index.sql
qenome compare --d1 DB select.sql index.sql --config packages/api/wrangler.toml
```

Qenome exits `4` with empty stdout when `--d1` cannot uniquely resolve one readable local database (no config, multiple configs, missing or duplicate binding, missing id, or missing `.sqlite` file).

Qenome also checks `migrations_dir` (default `migrations`) against `migrations_table` (default `d1_migrations`) read-only and emits an advisory `unapplied_migrations` warning when unapplied `.sql` files exist. Sections under `[env.<name>]` and custom `--persist-to` paths are not read.

### Try the sample project

`examples/d1-toml` and `examples/d1-jsonc` hold the same database and queries with `wrangler.toml` and `wrangler.jsonc` respectively. Run these commands in `examples/d1-toml`:

```sh
npx wrangler@4.152.0 d1 execute DEMO_DB --local --file schema.sql
qenome compare --d1 DEMO_DB select.sql index.sql --runs 40
```

The first command loads 200,000 rows into `.wrangler/`. The second compares `select.sql` with `index.sql`: `result` is `match`, `verdict` is `improved`, the plan changes from `SCAN events` to `SEARCH events USING INDEX ix_events_customer_id (customer_id=?)`, and exit status is `0`. Right after [Build from source](../CONTRIBUTING.md#build-from-source), the built binary is `./target/debug/qenome` (or `./target/release/qenome` with `--release`).
