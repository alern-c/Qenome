# Architecture

The dependency order is:

`contract → sqlite → sql → engine → compare → write_runner / seed / suggest → modes → report → cli → main`

A lower layer never imports a higher one. `d1/` and `skill/` are independent components outside the main chain: each sits at the rank of the layer it may import, and the layers above that rank may import it. Only `report/`, `modes/`, `skill/`, and `cli/` format stdout or stderr output; `engine/` and `compare/` stay pure data and SQLite operations.

Folders and files at the crate root (`Cargo.toml`, `build.rs`, `src/`):

| Layer | Path |
| --- | --- |
| contract | `src/contract.rs` |
| sqlite | `src/sqlite.rs` |
| sql | `src/sql/` (`mod.rs`, `lexer.rs`, `classify.rs`) |
| engine | `src/engine/` (`mod.rs`, `db.rs`, `result.rs`, `sandbox.rs`, `catalog.rs`, `migration.rs`) |
| compare | `src/compare/` (`mod.rs`, `pair.rs`, `timing.rs`, `verdict.rs`, `warnings.rs`) |
| helpers | `src/write_runner.rs`, `src/seed.rs`, `src/suggest.rs` |
| d1 (independent) | `src/d1/` (`mod.rs`, `config.rs`, `migrations.rs`) |
| skill (independent) | `src/skill/` (`mod.rs`, `diff.rs`, `skill.rs`) |
| modes | `src/modes/` (`mod.rs`, `manifest.rs`, `batch.rs`, `rank.rs`, `audit.rs`, `record.rs`, `recommend.rs`) |
| report | `src/report/` (`mod.rs`, `model.rs`, `format.rs`, `human.rs`, `json.rs`, `time.rs`) |
| cli | `src/cli/` (`mod.rs`, `args.rs`, `control.rs`, `sql_input.rs`, `suggest_cmd.rs`, `usage_text.rs`) |
| main | `src/lib.rs`, `src/main.rs` |

`build.rs` compiles the vendored SQLite amalgamation (`vendor/sqlite3/sqlite3.c` with the Cloudflare D1 row-count patch) and `vendor/sqlite3/sqlite3expert.c` via the `cc` crate and links them statically into the binary. `src/skill/skill.rs` embeds `skills/qenome/SKILL.md` at compile time via `include_str!`.

`src/report/` holds `model.rs` (plain report data), `format.rs` (counts, durations, sizes, escaping, and shared labels), `human.rs`, `json.rs` (the unified `schema_version` 3 writer), and `time.rs`.

These layer boundaries, import directions, output-formatting ownership, and file layout are repository conventions maintained through Rust module visibility and code review. Update the folder table above when you add or move a file or folder.

The contract values (`SCHEMA_VERSION`, `ExitCode`, `CommandName`, `Verdict`, warning codes, and standard notes) are defined only in `src/contract.rs`. Import them from `crate::contract` instead of defining them elsewhere.
