# Comparing many queries and candidates

## Batch comparisons

`qenome compare <DB> --manifest manifest.json` compares every `SELECT` (and optional `writes`) in a JSON manifest against every candidate `CREATE INDEX`, and `qenome migration <DB> manifest.json migration.sql` compares the same manifest against a migration file:

```json
{
  "allow_small_tables": ["lookup_codes"],
  "queries": [
    { "select": "queries/orders.sql", "binds": ["1:int:1234"] },
    { "select": "queries/recent.sql" }
  ],
  "writes": [
    { "write": "writes/mark.sql", "binds": ["1:int:1234"] }
  ],
  "candidates": [
    { "index_sql": "candidates/a.sql" },
    { "index_sql": "candidates/b.sql" }
  ]
}
```

- `queries` holds 1 to 100 entries. `candidates` holds 1 to 100 entries for `compare --manifest`, and may be omitted (or `[]`) for `suggest --manifest`, `migration`, `rank`, and `audit`.
- `writes` holds 0 to 100 write entries (`INSERT`, `UPDATE`, `DELETE`, or `REPLACE`, with optional `WITH` and `RETURNING`) and is evaluated in both `compare --manifest` and `migration`, producing a side-by-side `Writes (rolled back)` summary (`writes_summary` and `writes` in JSON). Every write runs inside a rolled-back transaction on the sandbox copies so the original database and subsequent statements are untouched.
- `allow_small_tables` is an optional list of table names that may be judged even when they have fewer than 1,000 rows (equivalent to repeating `--allow-small-table <NAME>` on the CLI).
- `select`, `write`, and `index_sql` paths are resolved relative to the manifest directory and must not contain duplicate paths within the same list. Each SQL file is at most 1 MiB.
- `binds` is optional and uses `N:TYPE:VALUE` syntax per query or write. `executions` is optional on a query (`>= 1`); `qenome record` writes it and `qenome rank` multiplies rows read by it.

`qenome migration <DB> manifest.json migration.sql` applies a multi-statement DDL file (up to 1 MiB) to the variant only. It allows only `CREATE INDEX`, `CREATE UNIQUE INDEX`, `DROP INDEX`, `CREATE TABLE` (column list, not `AS SELECT`), and `ALTER TABLE` (`ADD COLUMN`, `RENAME COLUMN`, `DROP COLUMN`, `RENAME TO`). Data changes (`INSERT`, `UPDATE`, `DELETE`), `DROP TABLE`, `ATTACH`, `PRAGMA`, and other statements are rejected before touching the variant with exit `1` (`migration_statement_rejected`).

In `qenome migration`:

- Size deltas measure **bytes in use**, `(page_count - freelist_count) * page_size`, so `DROP INDEX` reports freed space as a negative delta instead of `0`.
- A query or write that references a column or table added by the migration cannot be prepared on the baseline; Qenome measures it on the variant only and marks it `not-judged` (`variant_only: true`). If every query is variant-only, `migration` exits `4`; otherwise variant-only entries do not fail the run.
- Any query or write whose rows match but that reads at least 1% more rows (or exceeds `--max-write-increase`) is `regressed`, and `qenome migration` exits `6`. A `mismatch` exits `3`.

Two recordings illustrate multi-candidate comparison and migration regression gating (using `examples/d1-toml` and `docs/demo`):

<img src="demo-candidates.gif" width="1200" alt="qenome compare --d1 DEMO_DB --manifest candidates.json compares select.sql with a composite index and with index.sql: the composite index is no-effect at 200000 -> 200000 rows read, index.sql is improved at 200000 -> 101, and recommended is index.sql">

<img src="demo-migration.gif" width="1200" alt="qenome migration --d1 DEMO_DB queries.json 0002_reindex.sql applies the migration to the variant copy: select.sql is regressed at 101 -> 200000 rows read, failed.sql is improved at 101 -> 35, and the shell reports exit=6">

## Index audit (audit)

`qenome audit <DB> manifest.json` (or `qenome audit --d1 DB manifest.json`) inspects the query plans of every manifest `SELECT` on a read-only sandbox copy and reports three groups:

| List | What it holds |
| --- | --- |
| `Unused in this manifest` | Plain indexes that no manifest plan named (partial and expression indexes are annotated) |
| `Redundant candidates` | Plain indexes whose key columns are a prefix of another index or `INTEGER PRIMARY KEY` with matching collation and sort order |
| `Kept for constraints` | `UNIQUE` and `PRIMARY KEY` constraint indexes (never listed as removal candidates) |

If any manifest `SELECT` uses `INDEXED BY`, redundancy is not judged (`redundancy_judged: false`). The report covers only the manifest `SELECT`s and is not an automatic drop instruction. `qenome audit` exits `0` when the report is written (with optional `unapplied_migrations` warning under `--d1`), and emits `schema_version` 3 JSON with `--format json`; see [docs/json.md](json.md#index-audit-report-qenome-audit).

## Recording the queries your app runs (record)

`qenome/d1` records the `SELECT` statements and bind values your app executes against local D1, and `qenome record` turns that log into a manifest directory. Use it only in local development and tests — never ship `wrapD1` to production.

1. Add `qenome` as a dev dependency:

```sh
npm install -D qenome
```

2. Wrap the D1 binding in your local/test Worker entry:

```js
import { wrapD1 } from "qenome/d1";

export default {
  async fetch(request, env) {
    const db = wrapD1(env.DB);
    const { results } = await db
      .prepare("SELECT id FROM events WHERE customer_id = ?")
      .bind(1234)
      .all();
    return Response.json(results);
  },
};
```

3. Run the app or tests with `umask 077` so recorded bind values stay private:

```sh
(umask 077; npx wrangler dev --local 2>&1 | tee qenome-record.log)
```

4. Convert the log into a new `--out` directory (created with mode `0700`, files with `0600`):

```sh
npx qenome record qenome-record.log --out qenome-manifest
```

`qenome record` deduplicates whitespace-equivalent `SELECT` statements, counts `executions` per query, skips writes / `exec` / BLOBs / unsupported binds / NUL bytes / oversized SQL (reported in `skipped`), warns on loose log permissions (`record_log_permissions`) and captured bind values (`record_manifest_binds`), and prints `next: qenome rank <DB> <out>/manifest.json`. Keep the generated manifest local, never commit bind values, and delete the record log once done.

5. Rank or suggest from the recorded manifest:

```sh
npx qenome rank --d1 DB qenome-manifest/manifest.json
npx qenome suggest --d1 DB --manifest qenome-manifest/manifest.json
```

## Ranking queries on the baseline (rank)

`qenome rank <DB> manifest.json` (or `qenome rank --d1 DB manifest.json`) runs every manifest `SELECT` once on the baseline copy and ranks queries by weight (`rows_read * executions` when `executions` is set, otherwise `rows_read`). Ties prefer likely full scans, then higher `rows_read / rows_returned`, then manifest order.

A query is flagged `likely full scan` when `fullscan_steps > 0` or its plan contains a bare table `SCAN` (excluding `USING`, co-routines, constant row sets, and `VALUES`). The closing `next:` line points to `qenome suggest <DB> <top-select>`.

`qenome rank` exits `7` when at least one query is a likely full scan, and `0` when none is. `rows read x runs` is a relative indicator, not a D1 bill. With `--format json`, it emits `schema_version` 3 (`command: "rank"`); see [docs/json.md](json.md#baseline-rank-report-qenome-rank).

## Suggesting candidate indexes

`qenome suggest` asks SQLite's vendored `sqlite3expert` for candidate indexes and compares them on sandbox copies without needing a hand-written index file:

```sh
qenome suggest app.db select.sql
qenome suggest --d1 DB select.sql --bind 1:int:1234
qenome suggest app.db --manifest manifest.json
```

Before calling `sqlite3expert`, Qenome validates every `sqlite_schema` entry (rejecting malformed or disallowed entries with `suggest_schema_rejected`, exit `1`) and installs a temporary authorizer + `SQLITE_LIMIT_ATTACHED = 0` guard denying `ATTACH`/`DETACH` and restricting PRAGMAs to `index_list`/`index_xinfo`. Proposals are validated as single `CREATE INDEX` statements, labelled `suggested:1`, `suggested:2`, … (up to 20 proposals, 100 total candidates with manifest entries), and evaluated through the same comparison engine.

When SQLite proposes nothing because the current plan already needs no index, `qenome suggest` exits `0` with `index_needed: false` in JSON (`schema_version` 3) and `suggest: no index needed` in human output.

Use `qenome suggest` to discover candidates; for deterministic CI gates, save the chosen `CREATE INDEX` into a SQL file and run `qenome compare` or `qenome migration`.
