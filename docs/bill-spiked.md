# My D1 bill spiked: find and fix the missing index

A jump in rows read is often one statement scanning a table. This page finds that statement on a local copy, asks SQLite for one index, and gates the migration so it cannot regress another query. Qenome does not read a Cloudflare bill, and a green run here does not lower one. `rows read x runs` is a relative indicator, not a bill. [Accuracy and production D1](accuracy.md) explains how these numbers can differ from production D1.

The commands below run from the repository root with the built `qenome` on the fixture in `testdata/accuracy/rank-full-scan-above-indexed` (200 rows in `events`, an index on `customer_id`, none on `note`). The database, the log, and the manifest live under `testdata/generated/bill-spiked/`, which is not committed. The manifest holds bind values. Do not commit it.

`rank`, `suggest`, `compare`, and `migration` accept `--d1 <BINDING>` in place of a database path. That form is documented in [Check a local D1](local-d1.md). The walkthrough below uses a database file.

## Spot the jump

D1's own rows-read metric is a billing input. These Cloudflare pages are the source for where to look. This guide adds no dashboard steps beyond what those pages describe.

- Per database, [Metrics and analytics](https://developers.cloudflare.com/d1/observability/metrics-analytics/) says: in the Cloudflare dashboard, open the D1 page, select the database, then the Metrics tab. `rowsRead` is the count of rows scanned. The time window defaults to the last 24 hours.
- For the account, [Billing](https://developers.cloudflare.com/d1/observability/billing/) says: open Billing, then Billable Usage. That history is kept for at most 30 days.
- [Pricing](https://developers.cloudflare.com/d1/platform/pricing/) defines rows read as rows a query scans. [Find slow and expensive queries](https://developers.cloudflare.com/d1/observability/find-expensive-queries/) is the longer walkthrough on that site.

The metrics page also documents `wrangler d1 insights`. It is experimental, it reads remote D1, and an API token needs the Account Analytics Read permission. The invocation this repository documents is:

```sh
npx wrangler d1 insights <database> --sort-by=reads --sort-type=avg --time-period=7d --json
```

`<database>` is the database name, binding, or id. Omit it to list queries across the account; each row then includes `databaseId`. Do not paste an account id or a database id into a guide or a commit. The command groups by query text and does not return bind values. `avgRowsRead` is an average over the period, not Qenome's `rows_read` for one value. See [How to check against production yourself](accuracy.md#how-to-check-against-production-yourself).

## Record the queries

Insights names the SQL text. Qenome also needs the bind values, in a manifest. `qenome/d1` records both from a local D1. The Worker steps are in [Recording the queries your app runs (record)](batch.md#recording-the-queries-your-app-runs-record). Use the wrapper only for local development and tests, and do not ship it to production.

The commands below call `wrapD1` on a stand-in database so the later commands have a manifest. It runs the unindexed statement 40 times and the indexed statement once. `umask 077` keeps the log readable only by you.

```sh
rm -rf testdata/generated/bill-spiked
mkdir -p testdata/generated/bill-spiked
sqlite3 testdata/generated/bill-spiked/app.db < testdata/accuracy/rank-full-scan-above-indexed/schema.sql
(umask 077; node --input-type=module <<'EOF' > testdata/generated/bill-spiked/record.log
import { wrapD1 } from "./npm/qenome/lib/d1.mjs";
const db = wrapD1({
  prepare(sql) {
    const statement = {
      bind() { return statement; },
      async all() { return { results: [] }; },
    };
    return statement;
  },
});
const scan = "SELECT note FROM events WHERE note = 'missing'";
const lookup = "SELECT note FROM events WHERE customer_id = ?";
for (let i = 0; i < 40; i++) await db.prepare(scan).all();
await db.prepare(lookup).bind(1).all();
EOF
)
qenome record testdata/generated/bill-spiked/record.log --out testdata/generated/bill-spiked/manifest
```

`qenome record` exits `0` and writes `manifest.json` and `queries/q001.sql`..`queries/q002.sql` with mode `0700`/`0600`, plus the `record_manifest_binds` warning reminding you not to commit bind values. `executions` is how many times that statement ran. Comparison modes ignore it; `qenome rank` multiplies rows read by it.

## Rank the manifest

```sh
qenome rank testdata/generated/bill-spiked/app.db testdata/generated/bill-spiked/manifest/manifest.json
```

Exit status `7`: the report was written, and at least one query is a likely full scan. Exit `0` would mean none were. The top query is `queries/q001.sql` (`200` rows read × `40` runs = `8000` relative rows, `SCAN events`), and the closing line points to:

```text
next: qenome suggest <DB> queries/q001.sql
```

`8000` orders the list; it is not a charge. The `next` path is relative to the manifest file. See [Ranking queries on the baseline (rank)](batch.md#ranking-queries-on-the-baseline-rank).

## Suggest an index

Because `events` has only 200 rows (fewer than 1,000), a plain run flags `data_too_small` and reports `not-judged` (exit `4`) unless you pass `--allow-small-table events` or populate realistic sandbox rows with `--seed-data`. To preview the suggestion on the 200-row fixture right away:

```sh
qenome suggest testdata/generated/bill-spiked/app.db testdata/generated/bill-spiked/manifest/queries/q001.sql --allow-small-table events
```

Exit status `0`. SQLite proposes `CREATE INDEX events_idx_000160d6 ON events(note);`, recommends `suggested:1`, and reports `improved` (`200 -> 0`). For a CI gate, copy the `CREATE INDEX` line into a migration file and compare that file with `qenome compare` or `qenome migration`, so a later change in SQLite's advice cannot change the build. See [Suggesting candidate indexes](batch.md#suggesting-candidate-indexes).

`improved` needs at least 1% fewer rows read than the baseline. The same count and a smaller reduction are both `no-effect`, and `verdict_reasons` names the minimum. See [Accuracy](accuracy.md#minimum-meaningful-improvement).

`queries/q002.sql` already uses `idx_events_customer`, so SQLite proposes nothing and exits `0` with `no index needed`:

```sh
qenome suggest testdata/generated/bill-spiked/app.db testdata/generated/bill-spiked/manifest/queries/q002.sql --bind 1:int:1
```

## Gate the migration

Save the suggested statement and run `qenome migration`:

```sh
printf '%s\n' "CREATE INDEX events_idx_000160d6 ON events(note);" > testdata/generated/bill-spiked/0002_note.sql
qenome migration testdata/generated/bill-spiked/app.db testdata/generated/bill-spiked/manifest/manifest.json testdata/generated/bill-spiked/0002_note.sql --allow-small-table events
```

Exit status `0`. `queries/q001.sql` is `improved` (`200 -> 0`), `queries/q002.sql` is `no-effect` (`2 -> 2`), and the original database is not changed.

A migration that makes any listed query read at least 1% more rows is `regressed`, and `qenome migration` exits `6`. Dropping the index the second query uses does that:

```sh
printf '%s\n' "DROP INDEX idx_events_customer;" > testdata/generated/bill-spiked/drop_customer.sql
qenome migration testdata/generated/bill-spiked/app.db testdata/generated/bill-spiked/manifest/manifest.json testdata/generated/bill-spiked/drop_customer.sql --allow-small-table events
```

Exit status `6`. `queries/q002.sql` is `regressed` (`2 -> 200`), `queries/q001.sql` is `no-effect` (`200 -> 200`), and `recommended` is `null`. Point CI at the migration you intend to merge and fail the job on exit `6`. See [Batch comparisons](batch.md#batch-comparisons).

To rank the schema after the index, apply `0002_note.sql` to a copy and run `qenome rank`:

```sh
cp testdata/generated/bill-spiked/app.db testdata/generated/bill-spiked/indexed.db
sqlite3 testdata/generated/bill-spiked/indexed.db < testdata/generated/bill-spiked/0002_note.sql
qenome rank testdata/generated/bill-spiked/indexed.db testdata/generated/bill-spiked/manifest/manifest.json
```

Exit status `0`. `likely full scans: 0`.

## Check again after deploy

After the migration is on the remote database, read the same metrics again. [How to check against production yourself](accuracy.md#how-to-check-against-production-yourself) says to run `d1 insights` for the same period length and compare `avgRowsRead`. Traffic changes between the two periods, so a lower average is a check. It is not proof that the index caused the change, and it is not proof that the bill went down.

## When the local table is too small

Two hundred rows still show `flag: likely full scan` in `rank`, while a comparison on fewer than 1,000 rows triggers `data_too_small` and reports `not-judged` (exit `4`). That prevents small dev fixtures from hiding what a scan costs at real sizes.

You have two explicit ways forward:

1. **Seed representative sandbox data (`--seed-data`, recommended)**: replace `events` in the sandbox copy with 10,000 deterministic rows and run `ANALYZE` automatically, eliminating `data_too_small` without touching `app.db`:

```sh
cat > testdata/generated/bill-spiked/seed.json <<'EOF'
{
  "seed": 7,
  "tables": {
    "events": {
      "rows": 10000,
      "columns": {
        "id": { "kind": "sequence" },
        "customer_id": { "kind": "sequence" },
        "note": { "kind": "fixed", "value": "n" }
      }
    }
  }
}
EOF
qenome compare testdata/generated/bill-spiked/app.db testdata/generated/bill-spiked/manifest/queries/q001.sql testdata/generated/bill-spiked/0002_note.sql --seed-data testdata/generated/bill-spiked/seed.json --runs 0
```

Exit status `0`. At 10,000 rows, the baseline reads `10,000`, the variant reads `0`, `data_too_small` is gone, and the verdict is `improved`. See [Generating sandbox data](usage.md#generating-sandbox-data).

2. **Explicitly allow a genuinely small lookup table (`--allow-small-table`)**: if a table is intentionally small in production (for example a lookup table with 50 rows), pass `--allow-small-table <table>` on the CLI or `"allow_small_tables": ["<table>"]` in the manifest. Qenome records the allowance in the report (`allowed_small_tables`) and judges the comparison normally.
