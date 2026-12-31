# Accuracy and production D1

Qenome compares a sandbox copy of a local database. It never changes the original database, and it does not read production D1 metrics. This page says how far to trust a result: how the row counters are built, what each verdict means, what is guaranteed and what is not, what can differ from production D1, and how to check a result against production yourself.

The numbers use the same counting as local D1 (workerd patch), but they come from your local data and statistics. They have not yet been checked against production D1. Use them to compare a query before and after an index on the same copy, not as a production measurement. The full JSON v3 contract is in [docs/json.md](json.md).

## How rows are counted

Qenome builds the bundled SQLite (3.54.1 in this tree) with Cloudflare's row-count patch from `workerd`; [NOTICE](../NOTICE) names the patch and [vendor/sqlite3/PROVENANCE.txt](../vendor/sqlite3/PROVENANCE.txt) records its hashes and how to apply it again. The patch adds two prepared-statement counters, `LIBSQL_STMTSTATUS_ROWS_READ` (1025) and `LIBSQL_STMTSTATUS_ROWS_WRITTEN` (1026), and Qenome reports them as `rows_read` and `rows_written`. Local D1 runs the same patch, so the report uses the same counting as local D1 (workerd patch).

Local D1 already reports those two fields for one statement. Under `wrangler dev`, `run` and `all` (documented as aliases) and `batch` return `rows_read` and `rows_written` on the result `meta`. `raw`, `first`, and `exec` do not. To read the counters yourself, run one request through a Worker bound to the local D1 database:

1. Name the database in the wrangler config, with `DB` as the binding:

   ```toml
   name = "acc-steps-repro"
   main = "src/index.js"
   compatibility_date = "2024-09-01"

   [[d1_databases]]
   binding = "DB"
   database_name = "repro"
   database_id = "00000000-0000-0000-0000-000000000000"
   ```

2. Run this minimal Worker (`src/index.js`):

   ```js
   export default {
     async fetch(request, env) {
       const r = await env.DB.prepare("SELECT SUM(customer_id) AS total FROM events").all();
       return Response.json(r.meta, { headers: { "cache-control": "no-store" } });
     },
   };
   ```

3. Load the local database (`schema.sql` with 5,000 rows in `events`):

   ```sql
   -- schema.sql
   CREATE TABLE events (id INTEGER PRIMARY KEY, customer_id INTEGER, note TEXT);
   CREATE INDEX idx_customer ON events (customer_id);
   WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 5000)
   INSERT INTO events SELECT n, n % 97, 'n' || n FROM seq;
   ```

   ```sh
   npx wrangler d1 execute DB --local --file schema.sql
   ```

4. Start the dev server and request `/` once:

   ```sh
   npx wrangler dev --local
   curl -s http://localhost:8787/
   ```

   ```json
   {"served_by":"miniflare.db","served_by_primary":true,"total_attempts":1,"timings":{"sql_duration_ms":1},"duration":1,"changes":0,"last_row_id":0,"changed_db":false,"size_after":143360,"rows_read":5000,"rows_written":0}
   ```

`wrangler d1 execute --local --json` returns only `{ "duration": N }` on its `meta`: it redacts row counters from the local CLI result. Neither local D1 nor Qenome is a production D1 bill; see [Why not ...](why-not.md).

The patch increments the read counter in `OP_Count`, `OP_Seek*`, `OP_NotExists`, `OP_SeekRowid`, `OP_Last`, `OP_Rewind`, `OP_Next`, and `OP_VNext`, and increments the write counter in `OP_Insert`, `OP_IdxInsert`, `OP_Delete`, `OP_Clear`, and `OP_VUpdate` (skipping ephemeral cursors):

- **Rows read** counts the rows and index entries a scan steps over. Positioning operations add one for the attempt, even when no row matches; `OP_Count` adds the returned count.
- **Rows written** counts table rows and secondary-index entries inserted, plus rows inserted or deleted by triggers and foreign-key actions. Deleted table rows are counted, while secondary-index deletions are **not** counted; for `DELETE` and `UPDATE`, Qenome emits `write_count_incomplete: true` with an explicit note.
- Both counters are 32-bit and wrap past `4,294,967,295`.

## What is guaranteed and what is not

Guaranteed: statement-by-statement row counts use the same Cloudflare row-count patch as local D1 ([How rows are counted](#how-rows-are-counted)), and every comparison runs on isolated read-only-cloned sandboxes without modifying the original database.

Not guaranteed: agreement with production D1 billing, latency, or SQLite's query plan on different data, statistics, or compile options ([What can differ from production D1](#what-can-differ-from-production-d1)).

## What the verdicts mean

Result rows are compared as a multiset (with `--write`, `RETURNING` rows, `sqlite3_changes`, and `sqlite3_total_changes` must also match). Every comparison mode uses the unified 5-value verdict:

| Verdict | Exit | Meaning |
| --- | --- | --- |
| `improved` | `0` | Rows match, variant reads at least 1% fewer rows than baseline, and no write limit is exceeded. |
| `no-effect` | `0` | Rows match, and read change is within ±1% without exceeding write limits. A smaller gain is noted in `verdict_reasons`. |
| `regressed` | `6` | Rows match, and variant reads at least 1% more rows (`(variant - baseline) * 100 >= baseline`), or a write exceeds `--max-write-increase`. |
| `mismatch` | `3` | Result rows differ, or `--write` `changes` / `total_changes` / `RETURNING` rows differ. |
| `not-judged` | `4` | Results cannot be compared, a table has `< 1000` rows without `--allow-small-table` or `--seed-data`, a variant-only migration query has no baseline, or a write was not run. |

The `result` field reports row comparison (`match`, `mismatch`, or `incomparable`).

Warning codes are defined in [src/contract.rs](../src/contract.rs):

| Code | Meaning | What to do |
| --- | --- | --- |
| `no_analyze_stats` | The candidate index's table has no non-empty `sqlite_stat1` entry in the baseline copy. | Test an `ANALYZE`'d copy or use `--seed-data` (which runs `ANALYZE` automatically). |
| `data_too_small` | The candidate index's table has fewer than 1,000 rows. | Causes `not-judged` (exit `4`) unless mitigated. Populate representative rows with `--seed-data`, or pass `--allow-small-table <table>` (or manifest `allow_small_tables`) for genuinely small lookup tables. See [testdata/accuracy/small-data/](../testdata/accuracy/small-data/) and [testdata/accuracy/small-data-allowed/](../testdata/accuracy/small-data-allowed/). |
| `allow_small_table_unknown` | `--allow-small-table` named a table that does not exist in the database. | Check the table spelling. |
| `allow_small_table_unused` | `--allow-small-table` named a table that already has `>= 1000` rows or was not checked. | Remove the unused allowance flag. |
| `bind_dependent_partial_index` | The variant plan uses a partial index only because the bound values satisfy its `WHERE` clause. | Test production bind values; another value may not use the partial index. |
| `unapplied_migrations` | The local D1 database has unapplied migrations from the wrangler config. | Run `npx wrangler d1 migrations apply <BINDING> --local` and compare again. |

## Minimum meaningful improvement

`improved` requires the variant to read at least 1% fewer rows than the baseline using integer arithmetic: `(baseline - variant) * 100 >= baseline`. Similarly, `regressed` triggers when the variant reads at least 1% more rows: `(variant - baseline) * 100 >= baseline` (or when `--max-write-increase` is exceeded). Changes below 1% land in `no-effect` and are explained in `verdict_reasons`.

The accuracy corpus keeps three known answers for this rule:

- [testdata/accuracy/one-row-gain-of-50000/](../testdata/accuracy/one-row-gain-of-50000/) reads 50,000 rows on baseline and 49,999 on variant: `no-effect`.
- [testdata/accuracy/one-percent-gain-of-50000/](../testdata/accuracy/one-percent-gain-of-50000/) reads 50,000 rows on baseline and 49,500 on variant (exactly 1%): `improved`.
- [testdata/accuracy/clear-gain-equality/](../testdata/accuracy/clear-gain-equality/) is an equality lookup on the same 50,000-row table: `improved`.

## What can differ from production D1

- **Data size and distribution.** Local or seeded rows differ from production traffic and cardinality.
- **Statistics.** `sqlite_stat1` contents can differ; Qenome only runs `ANALYZE` on tables listed in `--seed-data`.
- **SQLite version and build.** Bundled SQLite and local/production D1 use different compile options.
- **The query planner.** Different data or statistics can pick another index, join order, or full scan.
- **Real traffic.** `avgRowsRead` in `d1 insights` averages across all bind values and runs, unlike one parameterized run.
- **Writes.** Secondary-index deletions are not counted by the patch (`write_count_incomplete: true` for `DELETE` / `UPDATE`).
- **Schema.** Local D1 can lag behind pending migrations (`unapplied_migrations`).
- **Billing.** D1 bills on production counters; a lower local `rows_read` is not a bill guarantee.

## How to check against production yourself

1. List top queries with `wrangler d1 insights` (requires **Account Analytics: Read**):

   ```sh
   npx wrangler d1 insights <database> --sort-by=reads --sort-type=avg --time-period=7d --json
   ```

2. Note `avgRowsRead`, `avgRowsWritten`, and `numberOfTimesRun`.
3. Run Qenome locally against a representative copy or `--seed-data`:

   ```sh
   npx qenome compare --d1 <BINDING> select.sql index.sql --bind 1:int:1234 --runs 0 --format json
   ```

4. Optionally check one production execution with `npx wrangler d1 execute <database> --remote --json --command "SELECT ..."`.
5. After deploying the index, rerun `d1 insights` over the same period length to compare `avgRowsRead`.

## Showing a regression

`qenome migration` checks a schema change, including one that drops an index a query relies on. The accuracy corpus verifies this at [testdata/accuracy/migration-regressed/](../testdata/accuracy/migration-regressed/):

- `select.sql`: `SELECT id, note FROM events WHERE customer_id = ?;`
- `migration.sql`: `DROP INDEX idx_customer;`

Before the migration the plan uses `idx_customer`; after it, SQLite falls back to `SCAN events`. Result rows still match, `verdict` is `regressed`, `recommended` is `null`, and `qenome migration` exits `6`.
