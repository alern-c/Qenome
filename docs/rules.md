# Rules

- Do not change the original database (open it read-only). `--write` and manifest `writes` run only on sandbox copies, inside a transaction that is always rolled back.
- Never report a result that cannot be compared, or a table below 1,000 rows without `--allow-small-table` or `--seed-data`, as a pass (`not-judged`, exit `4`).
- Judge from the row counts, not from the time. `improved` needs a read reduction of at least 1% of the baseline rows read; a read increase of at least 1% or a write increase above `--max-write-increase` is `regressed` (exit `6`); smaller changes are `no-effect`.
- Check the verdict against the known-answer corpus in [testdata/accuracy/](../testdata/accuracy/): every change must keep `python3 scripts/check_accuracy.py` green, and a new rule needs a case.
- The size delta is the increase of the whole database file, not the size of the index alone. `qenome migration` measures the bytes in use instead, so a dropped index reports the freed bytes as a negative value.
- Reject multiple statements, DML outside `--write` / manifest `writes`, and dangerous DDL. `qenome migration` is the one exception for multiple statements, accepting only `CREATE INDEX`, `CREATE UNIQUE INDEX`, `DROP INDEX`, `CREATE TABLE` (not `AS SELECT`), and `ALTER TABLE` (ADD / RENAME / DROP COLUMN and RENAME TO). Data changes, `DROP TABLE`, `ATTACH`, `PRAGMA`, and other statements are rejected.
- Clean up connections and temporary files on success, failure, and interruption.
- Do not guess a D1 database file: stop with exit `4` when the binding does not resolve to exactly one file.
