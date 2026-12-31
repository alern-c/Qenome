---
name: qenome
description: >
  Decide whether a CREATE INDEX helps a local Cloudflare D1 or SQLite query
  before merging. Compares one read-only SELECT, one write, or a manifest of
  queries and writes before and after candidate indexes or a migration on
  sandbox copies, and reports rows read and written, the 5-value verdict, the
  exit code, and a JSON report (schema_version 3). Use when a D1 or SQLite
  query is slow, when its plan reads many rows, when the user asks whether an
  index helps or which index is missing, when a manifest of queries should be
  ranked or audited, or when a migration must be checked before merge. Needs a
  wrangler d1_databases binding or a SQLite file. Does not modify the original
  database.
---

# Qenome

Qenome compares queries against candidate indexes or migrations on read-only snapshots and isolated sandbox copies. The original database is never modified, and write comparisons (`--write` or manifest `writes`) always run in a transaction and roll back.

The contract is [docs/json.md](../../docs/json.md). This skill expects `schema_version` 3. Before telling a user what a result means for production, read [docs/accuracy.md](../../docs/accuracy.md): how rows are counted, what each verdict means, and what can differ from production D1.

## Install this skill

`qenome skill install` copies this file into an AI agent's skills directory: Claude Code `~/.claude/skills/qenome/`, or the cross-agent `~/.agents/skills/qenome/` that Codex, Cursor, and Gemini CLI read. `--project` writes under the current directory, `qenome skill status` shows whether the installed copy is up to date, and `qenome skill uninstall` removes it. `qenome skill print` writes the file to stdout. The links below point at the repository; when you read an installed copy, use https://github.com/alern-c/Qenome for them.

## Subcommands

| Command | Purpose |
| --- | --- |
| `qenome compare` | Compare one SELECT, one `--write`, or a `--manifest` against candidate indexes |
| `qenome suggest` | Ask SQLite expert for candidate indexes and compare them |
| `qenome rank` | Rank manifest queries by rows read (and `executions`) without candidates |
| `qenome audit` | List unused, redundant, and constraint indexes for a manifest |
| `qenome migration` | Apply a migration SQL file to the variant and compare manifest queries and writes |
| `qenome record` | Convert a `qenome/d1` record log into a manifest directory |
| `qenome skill` | Print, install, uninstall, or inspect the bundled Agent Skill |

Running `qenome` with no arguments prints help and exits `0`. Legacy flag-only invocations (`--batch`, `--suggest`, `--rank`, `--audit-indexes`, `--migration`, `--record`, `--scale`, `--format kv`) exit `2` with a migration hint.

## Install and invoke

On a D1 project:

```sh
npx qenome --version
```

The package is published on npm as `qenome`, so `npx qenome` downloads it. If the command does not resolve, build this repository with `cargo build` and call `target/debug/qenome`. The commands below use `npx qenome`.

## Compare a SELECT (`qenome compare`)

1. Work in the wrangler project with `--d1 <BINDING>` (or `--config path/to/wrangler.toml`), or pass a local SQLite file path (or `--db <PATH>`).
2. If the local D1 database does not exist yet, create it once:

```sh
npx wrangler d1 execute DB --local --command "SELECT 1"
```

3. Run with `--runs 0 --format json` for fast deterministic verdicts:

```sh
npx qenome compare --d1 DB select.sql index.sql --runs 0 --format json
npx qenome compare app.db select.sql index.sql --bind 1:int:1234 --runs 0 --format json
npx qenome compare app.db --sql "SELECT id FROM events WHERE customer_id = 1" index.sql --runs 0 --format json
```

- `--bind <N>:<TYPE>[:<VALUE>]`: repeatable; `TYPE` is `int`, `real`, `text`, or `null`.
- Use `--runs 40` only when the user asks for timing reference. Timing never changes the verdict.
- Tables with fewer than 1,000 rows trigger `data_too_small` and return verdict `not-judged` (exit `4`) unless `--seed-data` populates representative rows or `--allow-small-table <TABLE>` explicitly allows judging that table.

## Compare a write (`--write`)

Use `--write` when comparing one `INSERT`, `UPDATE`, `DELETE`, or `REPLACE` (rolled back in a transaction on each sandbox copy):

```sh
npx qenome compare app.db --write update.sql --index-sql index.sql --bind 1:int:1234 --runs 0 --format json
npx qenome compare app.db --write insert.sql --index-sql index.sql --max-write-increase 50% --runs 0 --format json
```

- Passing a DML file without `--write` is rejected with exit `1`.
- Both copies must report the same `RETURNING` rows, `changes`, and `total_changes`; a difference is `mismatch` (exit `3`).
- Without `--max-write-increase`, an increase in `rows_written` alone is reported in `write_increase` without failing the verdict; with `--max-write-increase <N%>`, exceeding the budget produces `regressed` (exit `6`).
- For `DELETE` and `UPDATE`, `write_count_incomplete` is `true` because the bundled D1 counting patch does not count secondary-index deletes. State this clearly; never claim index deletes are free.

## Fill sandbox data (`--seed-data`)

Use `--seed-data spec.json` when the local database is empty or too small (`< 1,000` rows). It replaces the listed tables in the sandbox copy and runs `ANALYZE`, leaving the original database untouched:

```json
{ "seed": 7,
  "tables": { "events": { "rows": 50000, "columns": {
    "id": { "kind": "sequence" },
    "status": { "kind": "ratio", "value": "ok", "ratio": 0.5, "otherwise": "failed" } } } } }
```

```sh
npx qenome compare app.db select.sql index.sql --seed-data seed.json --runs 0 --format json
```

## Find candidates (`qenome suggest`)

Use `suggest` when the user has a SELECT (or `--manifest`) but no candidate index:

```sh
npx qenome suggest app.db select.sql --bind 1:int:1 --format json
npx qenome suggest --d1 DB --manifest manifest.json --format json
```

- Proposals are labelled `suggested:1`, `suggested:2`, ... (up to 20).
- When no index is needed, `suggest` exits `0` with `index_needed: false` and `recommended: null`.
- Do not use `suggest` as a CI gate; compare named indexes or a migration there.

## Compare a manifest (`qenome compare --manifest`)

```json
{ "queries": [ { "select": "select.sql", "binds": ["1:int:1"] } ],
  "candidates": [ { "index_sql": "index.sql" }, { "index_sql": "index2.sql" } ],
  "writes": [ { "write": "insert.sql", "binds": ["1:int:1"] } ],
  "allow_small_tables": [] }
```

```sh
npx qenome compare app.db --manifest manifest.json --format json
npx qenome compare --d1 DB --manifest manifest.json --max-write-increase 50% --format json
```

## Rank, audit, migration, and record

- **Rank**: `npx qenome rank app.db manifest.json --format json` measures each query on the baseline and exits `7` when any query is a likely full scan (`0` otherwise). `relative_rows` (`rows_read * executions`) is a relative indicator, never a bill. Follow `next.command` (`qenome suggest <DB> <select>`).
- **Audit**: `npx qenome audit app.db manifest.json --format json` lists indexes unused in the manifest, redundant candidates (`redundant_by`), and constraint indexes (`unique` / `primary_key`). Never drop an index automatically.
- **Migration**: `npx qenome migration app.db manifest.json 0002.sql --format json` applies allowed DDL (`CREATE INDEX`, `DROP INDEX`, `CREATE TABLE`, `ALTER TABLE`) to the variant only, measures `bytes_in_use` size delta, marks variant-only queries `not-judged`, and exits `6` on regression.
- **Record**: wrap local D1 with `wrapD1(env.DB)` from `qenome/d1`, capture logs in a private file (`umask 077`), and run `npx qenome record qenome-record.log --out qenome-manifest --format json` (`0700`/`0600` permissions; keep manifests out of version control).

## Read the JSON (schema_version 3)

Every JSON report shares the v3 common envelope:

- `schema_version`: always `3` (stop and report a mismatch if not `3`)
- `command`: `"compare"`, `"suggest"`, `"rank"`, `"audit"`, `"migration"`, or `"record"`
- `ok`: `true` when `exit_code == 0`, otherwise `false`
- `exit_code`: mirrors the process exit code (still trust the process exit code if cleanup fails with `5`)
- On failure with `--format json`, stdout is empty and stderr is one JSON line with `schema_version: 3`, `ok: false`, `exit_code`, and `error: { code, message, hint }`.

Unified 5-value verdict:

| Verdict | Exit | Meaning |
| --- | :---: | --- |
| `improved` | `0` | Rows match and variant reads at least 1% fewer rows without regressing |
| `no-effect` | `0` | Rows match and read reduction is below 1% (or unchanged) |
| `regressed` | `6` | Rows match, but variant reads more rows or exceeds `--max-write-increase` |
| `mismatch` | `3` | Result rows (or `changes` / `total_changes`) differ between baseline and variant |
| `not-judged` | `4` | Incomparable (`random()`, `sqlite_schema`, budget overflow), `data_too_small` without allowance, or variant-only migration query |

Other exit codes: `1` rejected input / SQL error / missing `--write`, `2` usage error or removed legacy syntax, `5` temporary directory cleanup failure, `7` `rank` found a likely full scan, `124` timeout, `129`/`130`/`143` interrupted by signal.

Always report `local_measurement_note`: measurements use the bundled SQLite with the local D1 counting patch and have not been checked against production D1.

## Examples checked in CI

`scripts/check_skill_examples.py` runs every `sh` line tagged `# qenome-ci: run` against `testdata/skill/app.db` built from `testdata/skill/schema.sql`.

```sh
npx qenome compare testdata/skill/app.db testdata/skill/select.sql testdata/skill/index.sql --bind 1:int:1 --runs 0 --format json  # qenome-ci: run exit=0 stdout=report verdict=improved result=match fields=schema_version,command,ok,exit_code,verdict,result,baseline.counters.rows_read,baseline.counters.rows_written,variant.counters.rows_read,variant.counters.rows_written,timing
```

```sh
npx qenome compare --d1 MISSING testdata/skill/select.sql testdata/skill/index.sql --format json  # qenome-ci: run exit=4 stdout=empty error=d1_config_not_found
```

```sh
npx qenome compare --d1 DB select.sql index.sql --runs 0 --format json  # qenome-ci: pending TODO(d1-fixture): needs the project's local D1. The testdata/skill command above checks the same comparison fields.
```

```sh
npx qenome compare testdata/skill/app.db testdata/skill/select.sql testdata/skill/index.sql --bind 1:int:1 --runs 6 --format json  # qenome-ci: run exit=0 stdout=report verdict=improved result=match fields=schema_version,command,ok,exit_code,verdict,warnings,timing.noise_band,timing.confidence_interval,timing.median_difference_ns,timing.effect,timing.unavailable_reason
```

```sh
npx qenome compare testdata/skill/app.db --manifest testdata/skill/batch.json --format json  # qenome-ci: run exit=0 stdout=report fields=schema_version,command,ok,exit_code,recommended,candidates
```

```sh
npx qenome suggest testdata/skill/app.db testdata/skill/select.sql --bind 1:int:1 --format json  # qenome-ci: run exit=0 stdout=report fields=schema_version,command,ok,exit_code,recommended,candidates,warnings
```

```sh
npx qenome rank testdata/skill/app.db testdata/skill/rank.json --format json  # qenome-ci: run exit=7 stdout=report fields=schema_version,command,ok,exit_code,likely_full_scans,queries.0.rows_read,queries.0.likely_full_scan,next.select
```
