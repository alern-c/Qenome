# Check a local D1

Use this when the database is a local Cloudflare D1 and you want a verdict before merging an index. You need Node.js for `npx`, a wrangler project, and two SQL files: one `SELECT`, one `CREATE INDEX`.

If the local database does not exist yet, create it once. `DB` is the `d1_databases` binding name:

```sh
npx wrangler d1 execute DB --local --command "SELECT 1"
```

From that project directory:

```sh
npx qenome compare --d1 DB select.sql index.sql --runs 0 --format json
```

`--runs 0` skips the timing and still returns the verdict. Exit status `0` means the result rows match and the candidate did not regress. Read `verdict` in the JSON (`schema_version` 3): `improved` means the variant read at least 1% fewer rows, `no-effect` means the change was within ±1%, `regressed` (exit `6`) means it read at least 1% more rows or exceeded `--max-write-increase`, `mismatch` (exit `3`) means the results differed, and `not-judged` (exit `4`) means the results could not be compared or the table has fewer than 1,000 rows without `--allow-small-table` or `--seed-data`. The numbers use the same counting as local D1 (workerd patch) and have not been checked against production D1.

`--config <PATH>` names a wrangler file outside the current directory. The lookup rules are in [D1 local databases](usage.md#d1-local-databases). The JSON fields are in [docs/json.md](json.md).

A worked sample with a `wrangler.toml` is in [Try the sample project](usage.md#try-the-sample-project).
