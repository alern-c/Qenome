<div align="center">

<img src="docs/logo.svg" width="96" height="96" alt="Qenome logo: a two-twist DNA double helix, with one amber base pair marking a single change">

# Qenome

**Did the local rows read or written spike? Check the index before you merge it.**

[![npm version](https://img.shields.io/npm/v/qenome?style=flat-square)](https://www.npmjs.com/package/qenome)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue?style=flat-square)](LICENSE)
[![Quality workflow](https://github.com/alern-c/Qenome/actions/workflows/quality.yml/badge.svg)](https://github.com/alern-c/Qenome/actions/workflows/quality.yml)

English | [日本語](README.ja.md)

<img src="docs/demo-suggest.gif" width="1200" alt="The D1 sample project: qenome suggest --d1 DEMO_DB select.sql proposes one index, matches the result rows, reads 200000 -> 101 rows, and recommends suggested:1">

</div>

<p align="center"><sub>The recording comes from <a href="docs/usage.md#try-the-sample-project"><code>examples/d1-toml</code></a>; the sample runs on your machine with two commands.</sub></p>

From a wrangler project with a local D1 database, one command asks SQLite for a candidate index and compares it on a sandbox copy:

```sh
npx qenome suggest --d1 DEMO_DB select.sql
```

The sample project (`examples/d1-toml`) returns this result:

```text
suggest: 1 candidate for select.sql
database: <local D1 path>
recommended: suggested:1

  suggested:1  [improved]  rows read: 200000 -> 101  size: +... bytes
    sql: CREATE INDEX events_idx_... ON events(customer_id);
```

Rows read fell from 200,000 to 101, and the exit status is 0. The original database is not changed. See [Try the sample project](docs/usage.md#try-the-sample-project) for the two setup commands.

Run `qenome compare` with one read-only `SELECT` (or `--write` for one `INSERT`, `UPDATE`, `DELETE`, or `REPLACE`) and one candidate `CREATE INDEX`, or pass `--manifest` for many queries and candidates. It copies a local SQLite file, or a local Cloudflare D1 database (`--d1 <BINDING>`, `--config`), into sandbox snapshots and compares them. The original database is never modified.

## Install

On Linux and macOS, for x64 and arm64, install the command once:

```sh
npm install -g qenome
qenome --version
```

To try Qenome without installing it, run `npx qenome`. Windows is not an npm target: use a prebuilt binary from [Releases](https://github.com/alern-c/Qenome/releases), after checking it against `SHA256SUMS`. The install steps for every platform and a build from source are in [Installation](docs/installation.md).

For an AI agent, run `qenome skill install`, then `qenome skill status`. See [Use with AI agents](docs/agents.md) for targets and project installs.

## Features

- **Your database stays untouched.** Qenome opens the original read-only and compares sandbox copies, so a candidate that does not lower the local row counts can be dropped before the merge.
- **Unified 5-value verdict from row counts.** Rows read and rows written use the same counting as local D1 (workerd patch). Verdicts are `improved` (at least 1% fewer rows read), `no-effect`, `regressed` (exit 6), `mismatch` (exit 3), and `not-judged` (exit 4, including tables below 1,000 rows unless `--allow-small-table` or `--seed-data` is used). `--runs 0` keeps the verdict and skips timing.
- **The result rows are checked too.** Both copies must return the same rows as a multiset; a mismatch or an incomparable result is reported instead of a pass.
- **See how many extra rows an index writes.** `qenome compare --write` runs one `INSERT`, `UPDATE`, `DELETE`, or `REPLACE` in a rolled-back transaction on each copy, reports `rows_written` and optional `--max-write-increase <N%>` thresholds, and marks `DELETE`/`UPDATE` write counts as incomplete; see [Comparing a write](docs/usage.md#comparing-a-write).
- **Seed deterministic sandbox data.** `--seed-data <FILE>` fills sandbox copies with reproducible rows and runs `ANALYZE`, eliminating small-table `not-judged` results without touching the original database; see [Generating sandbox data](docs/usage.md#generating-sandbox-data).
- **A local D1 binding is enough.** `--d1 <BINDING>` finds the local database from a wrangler config, and `--config` names the config.
- **Subcommands for every workflow.** `compare` (single or `--manifest`), `suggest` (SQLite expert proposals), `rank` (rank baseline queries, exit 7 on likely full scan), `audit` (unused, redundant, and constraint indexes), `migration` (DDL allowlist + bytes-in-use size delta + queries and writes), `record` (convert a `qenome/d1` log into a manifest), and `skill`; see [Batch comparisons](docs/batch.md#batch-comparisons).
- **Unified JSON v3 for AI agents and CI.** `--format json` emits `schema_version` 3 with `command`, `ok`, and `exit_code` across all subcommands and stderr errors.
- **The evidence stays next to the verdict.** The query plan, the median times, the size delta, and advisory warnings are in the report.

> The row numbers are a local comparison on Qenome's build of the D1 row-count patch. They have not been checked against production D1, they can differ from the `rows_read` in a `wrangler dev` result `meta`, and they are not a D1 bill. A lower local count does not mean the bill will fall. See [Accuracy and production D1](docs/accuracy.md).

## Contents

- [Install](#install): npm on Linux and macOS, or `npx qenome` without installing
- [Features](#features)
- [Installation details](docs/installation.md): npm, prebuilt binaries, checksums, and a build from source
- [Check a local D1](docs/local-d1.md): the first comparison, from a wrangler project
- [My D1 bill spiked](docs/bill-spiked.md): find the missing index from a rows-read jump
- [Use with AI agents](docs/agents.md): the skill, the JSON v3 report, and the install commands
- [Why not ...](docs/why-not.md): what EXPLAIN QUERY PLAN, `wrangler dev`, and `d1 insights` already give you
- [Usage](docs/usage.md): subcommands, options, writes, seed data, and D1 local databases
- [Batch comparisons](docs/batch.md): manifests, migrations, index audit, recording, ranking, and suggestions
- [Output formats](docs/output.md): human, json, exit status, and timing evidence
- [Accuracy and production D1](docs/accuracy.md): how rows are counted, what the verdicts mean, and what can differ from production D1
- [Rules](docs/rules.md): what Qenome guarantees and rejects
- [Contributing](#contributing)
- [License](#license)

From this README, a D1 developer or their AI agent can run that comparison on a local D1. See [Check a local D1](docs/local-d1.md) and [Use with AI agents](docs/agents.md).

## Contributing

The build-from-source Quick start, the development checks, and how to update the golden test output are in [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Qenome is licensed under the Apache License 2.0. See [LICENSE](LICENSE) for the full text.

The bundled SQLite amalgamation stays in the public domain, and the row-count patch in `vendor/sqlite3/patches` keeps its own notices. See [NOTICE](NOTICE) for both.
