# 精度と本番 D1

[English](../accuracy.md)

Qenome はローカルのデータベースのサンドボックスのコピーを比較します。元のデータベースは変更せず、本番 D1 のメトリクスも読みません。このページでは、結果をどこまで信頼できるかを説明します。行数の数え方、各判定の意味、保証する範囲としない範囲、本番 D1 と異なる点、自分の手で本番と照合する手順です。

数値はローカル D1 と同じ数え方（workerd のパッチ）ですが、手元のデータと統計から出たものです。まだ本番 D1 と照合していません。同じコピーでインデックスの前後を比べるために使い、本番の測定値としては使わないでください。JSON v3 の契約は [docs/json.md](../json.md) にあります。

## 行数の数え方

Qenome は同梱の SQLite（このツリーでは 3.54.1）を、Cloudflare の `workerd` の行数カウントのパッチ付きでビルドします。[NOTICE](../../NOTICE) がパッチを、[vendor/sqlite3/PROVENANCE.txt](../../vendor/sqlite3/PROVENANCE.txt) がハッシュと当て直し方を記録しています。パッチはプリペアドステートメントのカウンタを 2 つ、`LIBSQL_STMTSTATUS_ROWS_READ`（1025）と `LIBSQL_STMTSTATUS_ROWS_WRITTEN`（1026）を追加し、Qenome はそれを `rows_read` と `rows_written` として報告します。ローカル D1 も同じパッチで動くため、レポートはローカル D1 と同じ数え方になります。

ローカル D1 も `wrangler dev` の `run`・`all`・`batch` で `meta` に `rows_read` と `rows_written` を返します（`raw`・`first`・`exec` は返しません）。自分で確認する手順:

1. wrangler の設定に `DB` バインディングを書きます:

   ```toml
   name = "acc-steps-repro"
   main = "src/index.js"
   compatibility_date = "2024-09-01"

   [[d1_databases]]
   binding = "DB"
   database_name = "repro"
   database_id = "00000000-0000-0000-0000-000000000000"
   ```

2. 最小の Worker（`src/index.js`）を用意します:

   ```js
   export default {
     async fetch(request, env) {
       const r = await env.DB.prepare("SELECT SUM(customer_id) AS total FROM events").all();
       return Response.json(r.meta, { headers: { "cache-control": "no-store" } });
     },
   };
   ```

3. 5,000 行の `events` をローカル DB に投入します:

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

4. dev サーバを起動し、`/` へ 1 回リクエストします:

   ```sh
   npx wrangler dev --local
   curl -s http://localhost:8787/
   ```

   ```json
   {"served_by":"miniflare.db","served_by_primary":true,"total_attempts":1,"timings":{"sql_duration_ms":1},"duration":1,"changes":0,"last_row_id":0,"changed_db":false,"size_after":143360,"rows_read":5000,"rows_written":0}
   ```

`wrangler d1 execute --local --json` の `meta` は `{ "duration": N }` のみを返し、行カウンタを含みません。ローカル D1 も Qenome も本番 D1 の請求額ではありません。[なぜ他の方法ではないのか](why-not.md)を参照してください。

パッチは読み取りカウンタを `OP_Count`・`OP_Seek*`・`OP_NotExists`・`OP_SeekRowid`・`OP_Last`・`OP_Rewind`・`OP_Next`・`OP_VNext` で増やし、書き込みカウンタを `OP_Insert`・`OP_IdxInsert`・`OP_Delete`・`OP_Clear`・`OP_VUpdate` で増やします（ephemeral カーソルを除く）。

- **読んだ行数**はスキャンがたどる行とインデックスエントリを数えます。位置決め操作は一致が無くても試行 1 回につき 1 を加えます。
- **書いた行数**は挿入するテーブル行・セカンダリインデックスエントリ・トリガー・外部キー動作を数えます。削除したテーブル行は数えますが、セカンダリインデックスの削除は数えません。そのため `DELETE` と `UPDATE` では `write_count_incomplete: true` と注記を出力します。
- どちらのカウンタも 32 ビットで、`4,294,967,295` を超えると一周します。

## 保証する範囲としない範囲

保証する: ステートメント単位の行カウントがローカル D1 と同じ Cloudflare パッチに基づくこと（[行数の数え方](#行数の数え方)）、および元のデータベースを変更せず分離されたサンドボックスコピーで比較すること。

保証しない: 本番 D1 の請求額、応答時間、別データ・別統計・別ビルドオプション下での SQLite 実行計画の一致（[本番 D1 と異なる点](#本番-d1-と異なる点)）。

## 判定の意味

結果の行は多重集合として比較します（`--write` では `RETURNING` 行・`sqlite3_changes`・`sqlite3_total_changes` の一致も必要です）。すべての比較モードで統一 5 値判定を使います。

| 判定 | 終了コード | 意味 |
| --- | --- | --- |
| `improved` | `0` | 結果が一致し、variant の読んだ行数が baseline より 1% 以上少なく、書き込み上限も超えていない。 |
| `no-effect` | `0` | 結果が一致し、読み取り変化が ±1% 以内で書き込み上限も超えていない。1% 未満の減少は `verdict_reasons` に書く。 |
| `regressed` | `6` | 結果が一致するが、variant の読んだ行数が 1% 以上増えた（`(variant - baseline) * 100 >= baseline`）、または書き込みが `--max-write-increase` を超えた。 |
| `mismatch` | `3` | 結果の行が違う、または `--write` の `changes` / `total_changes` / `RETURNING` 行が違う。 |
| `not-judged` | `4` | 比較不能、`--allow-small-table` や `--seed-data` なしでテーブルが 1,000 行未満、マイグレーションの variant 専用クエリ、または未実行の書き込み。 |

`result` フィールドは行比較の結果（`match`・`mismatch`・`incomparable`）を示します。

警告コードは [src/contract.rs](../../src/contract.rs) で定義しています。

| コード | 意味 | 対処 |
| --- | --- | --- |
| `no_analyze_stats` | 候補インデックスのテーブルに baseline 上で空でない `sqlite_stat1` が無い。 | `ANALYZE` 済みのコピーで試すか、`--seed-data`（自動で `ANALYZE` を実行）を使う。 |
| `data_too_small` | 候補インデックスのテーブルが 1,000 行未満。 | そのままでは `not-judged`（終了コード `4`）になる。`--seed-data` で代表的な行数を生成するか、本当に少量のマスタ表なら `--allow-small-table <table>`（またはマニフェストの `allow_small_tables`）を指定する。[testdata/accuracy/small-data/](../../testdata/accuracy/small-data/) と [testdata/accuracy/small-data-allowed/](../../testdata/accuracy/small-data-allowed/) を参照。 |
| `allow_small_table_unknown` | `--allow-small-table` で指定したテーブルがデータベースに存在しない。 | テーブル名のスペルを確認する。 |
| `allow_small_table_unused` | `--allow-small-table` で指定したテーブルが既に 1,000 行以上あるか検査対象外だった。 | 不要な許可指定を外す。 |
| `bind_dependent_partial_index` | バインド値が `WHERE` 句を満たすためだけに部分インデックスが使われている。 | 本番で使うバインド値でも確認する。別の値ではインデックスが使われないことがある。 |
| `unapplied_migrations` | ローカル D1 に wrangler 設定の未適用マイグレーションがある。 | `npx wrangler d1 migrations apply <BINDING> --local` を実行して再比較する。 |

## 意味のある最小の改善

`improved` には整数比較 `(baseline - variant) * 100 >= baseline`（1% 以上の減少）が必要です。同様に `regressed` は `(variant - baseline) * 100 >= baseline`（1% 以上の増加）または `--max-write-increase` 超過で発火します。±1% 未満の変化は `no-effect` となり、`verdict_reasons` に理由を残します。

精度コーパスの既知ケース:

- [testdata/accuracy/one-row-gain-of-50000/](../../testdata/accuracy/one-row-gain-of-50000/): 50,000 → 49,999 行は `no-effect`。
- [testdata/accuracy/one-percent-gain-of-50000/](../../testdata/accuracy/one-percent-gain-of-50000/): 50,000 → 49,500 行（ちょうど 1%）は `improved`。
- [testdata/accuracy/clear-gain-equality/](../../testdata/accuracy/clear-gain-equality/): 同じ 50,000 行テーブルでの等値検索は `improved`。

## 本番 D1 と異なる点

- **データの大きさと分布。** ローカルや `--seed-data` のデータは本番の件数・偏りと異なります。
- **統計。** `sqlite_stat1` の有無や内容が異なります（Qenome は `--seed-data` の対象テーブルにのみ `ANALYZE` を実行します）。
- **SQLite の版とビルド。** 同梱ビルドとローカル／本番 D1 はコンパイルオプションが異なります。
- **クエリプランナー。** データや統計が変わると別の計画が選ばれることがあります。
- **実際のトラフィック。** `d1 insights` の `avgRowsRead` は全実行の平均であり、1 組のバインド値での測定とは異なります。
- **書き込み。** セカンダリインデックスの削除はパッチで計上されません（`DELETE` / `UPDATE` では `write_count_incomplete: true`）。
- **スキーマ。** ローカル D1 に未適用マイグレーションがある場合があります（`unapplied_migrations`）。
- **請求。** D1 は本番側のカウンタで課金するため、ローカルの `rows_read` 減少は請求削減を保証しません。

## 本番と自分で照合する方法

1. `wrangler d1 insights`（**Account Analytics: Read** 権限が必要）で上位クエリを確認します。

   ```sh
   npx wrangler d1 insights <database> --sort-by=reads --sort-type=avg --time-period=7d --json
   ```

2. `avgRowsRead`、`avgRowsWritten`、`numberOfTimesRun` を控えます。
3. 代表的なバインド値で Qenome をローカル実行し、`baseline.counters.rows_read` と比べます。

   ```sh
   npx qenome compare --d1 <BINDING> select.sql index.sql --bind 1:int:1234 --runs 0 --format json
   ```

4. 必要に応じて `npx wrangler d1 execute <database> --remote --json --command "SELECT ..."` で本番の単発 `rows_read` を確認します。
5. デプロイ後、同じ期間長で `d1 insights` を再実行して `avgRowsRead` を比較します。

## 回帰を示す例

`qenome migration` は、既存インデックスの削除を含むスキーマ変更を検証します。精度コーパスの [testdata/accuracy/migration-regressed/](../../testdata/accuracy/migration-regressed/) が既知ケースです。

- `select.sql`: `SELECT id, note FROM events WHERE customer_id = ?;`
- `migration.sql`: `DROP INDEX idx_customer;`

変更前は `idx_customer` を使い、変更後は `SCAN events` に退行します。結果の行は一致しますが `verdict` は `regressed`、`recommended` は `null`、終了コードは `6` になります。
