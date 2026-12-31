# 使い方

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

引数なしで `qenome` を実行するとヘルプを表示して終了コード `0` で終わります。v3 より前の旧形式（サブコマンドなしの呼び出しや、廃止された `--batch`・`--rank`・`--audit-indexes`・`--migration`・`--record`・`--scale`・`--format kv`・`--no-sql-warnings`・`--ignore-sql-warning`・`--n-plus-one-threshold`）は移行ヒント付きで終了コード `2` になります。

`qenome compare` では位置引数が DB・SELECT（または書き込み）ファイル・CREATE INDEX ファイルの順に埋まり、`--db` / `--select` / `--write` / `--index-sql` と混在できます。`--d1` のときは位置引数が SELECT と CREATE INDEX に、`--write` のときは書き込みファイルに入ります。`--` の後ろは `-` で始まるパスもそのまま扱います。

`--sql <SQL>` は SELECT の本文を直接渡し、`-` は標準入力から SELECT を読みます（`qenome compare app.db - index.sql` や `qenome suggest app.db -`）。どちらも単発の `compare` と `suggest` で使え、`--manifest`・`--write`・`migration`・`audit`・`rank`・`record` では拒否します。

`select.sql` には読み取り専用の SELECT を1本、`index.sql` には候補の `CREATE INDEX` を1本書きます。`--write` を付けずに DML 文を渡すと終了コード `1`（`write_flag_required`）で拒否します。複数文を許すのは `qenome migration` だけです。[まとめて比べる](batch.md#まとめて比べる)を参照してください。

共通オプション:

- `--db <PATH>`: 読み取る SQLite データベース（1回だけ。`--d1` とは併用しない）
- `--d1 <BINDING>`: wrangler 設定の `d1_databases` にあるバインディングのローカル D1 データベースを `--db` の代わりに使う。[D1 のローカルデータベース](#d1-のローカルデータベース)を参照
- `--config <PATH>`: `--d1` が読む wrangler 設定（既定はカレントディレクトリの `wrangler.toml` / `wrangler.jsonc` / `wrangler.json`）
- `--seed-data <FILE>`: 比較前に JSON の指定に従ってサンドボックスのテーブルを決まったダミー行で置き換え、`ANALYZE` を実行する。元のデータベースは変更しない。`compare`・`suggest`・`rank`・`migration` で使える。[サンドボックス用のデータを作る](#サンドボックス用のデータを作る)を参照
- `--timeout-ms <MS>`: 操作ごとの制限時間（ミリ秒。既定 `30000`、`0` で無効）。時間切れは終了コード `124`
- `--format <human|json>`: 出力形式（既定 `human`）。[出力形式](output.md#出力形式)を参照
- `--show-binds`: バインド値をレポートに出す（ログ漏洩防止のため既定では非表示）
- `--show-rows`: 不一致時に片方だけの例を最大 5 行出す（既定では非表示）
- `--help`, `-h`: 使い方を表示して終了コード `0` で終了
- `--version`: `Cargo.toml` の版を `qenome <version>` として表示し、終了コード `0` で終了

`compare`・`suggest`・`migration` のオプション:

- `--select <FILE>`: 読み取り専用の `SELECT` を1本書いたファイル（`-` で標準入力。`--write`・`--manifest` とは併用しない）
- `--sql <SQL>`: `--select` の代わりに `SELECT` 本文を直接指定
- `--write <FILE>`: ロールバック付きサンドボックスで比べる `INSERT`・`UPDATE`・`DELETE`・`REPLACE` ファイル。[書き込みを比べる](#書き込みを比べる)を参照
- `--index-sql <FILE>`: 候補の `CREATE INDEX` ファイル
- `--manifest <PATH>`: `queries`・任意の `candidates`・任意の `writes`・任意の `allow_small_tables` を持つ JSON マニフェスト。[まとめて比べる](batch.md#まとめて比べる)を参照
- `--bind <N>:<TYPE>[:<VALUE>]`: パラメータ `N` への型付きバインド（`int` / `real` / `text` / `null`、繰り返し可）。`1..パラメータ数` をちょうど1回ずつ指定する
- `--runs <N>`: 一致後の ABBA 計測ラウンド数（`0..1000`、既定 `10`）。`0` で計時を省いて行数と判定を残す。`--write` ではロールバック実行回数（最低 1 回）
- `--allow-small-table <NAME>`: 1,000 行未満のテーブルを `not-judged`（終了コード `4`）にせず判定を許可する（繰り返し可）
- `--max-write-increase <N%>`: `rows_written` の増加が `+N%` を超えたとき `regressed`（終了コード `6`）にする

値を取るオプションは `--db=app.db` のようにも書けます。

Qenome は元のデータベースを読み取り専用で開き、SQLite の backup API で非公開一時ディレクトリ（Linux/macOS は `0700`）へコピーして baseline と variant を作ります。`--seed-data` があるときは variant を複製する前に baseline へデータ投入と `ANALYZE` を行います。結果の行は多重集合として照合し、終了前（および `SIGINT`・`SIGTERM`・`SIGHUP`・Ctrl+C・Ctrl+Break 時）に必ず一時ディレクトリを削除します。

読んだ行数と書いた行数はローカル D1 と同じ数え方（workerd のパッチ）で、各カウンタは 32 ビット（`4,294,967,295` で一周）です。出どころは `NOTICE` と `vendor/sqlite3/PROVENANCE.txt` に記録しています。

## 書き込みを比べる

`qenome compare app.db --write write.sql --index-sql index.sql` は、`INSERT`・`UPDATE`・`DELETE`・`REPLACE` を1本、候補インデックスの前後で比べます。先頭の `WITH` と末尾の `RETURNING` は使え、`CREATE`・`DROP`・`ALTER`・`PRAGMA`・`ATTACH`・`VACUUM`・複数文は拒否します。`--write` なしで書き込み文を渡すと終了コード `1`（`write_flag_required`）で拒否します。

各サンドボックスコピーで外部キー（`PRAGMA foreign_keys=ON`）を有効にし、トランザクション内で文を実行してカウンタ・`sqlite3_changes`・`sqlite3_total_changes`・`RETURNING` 行を取得したあと必ずロールバックします。元のデータベースは変更しません。`RETURNING` 行・`changes`・`total_changes` のいずれかが違えば `mismatch`（終了コード `3`）になります。

`--runs` は各コピーでのロールバック実行回数です（最低 1 回、`--runs 0` でも 1 回実行）。実行ごとに結果が変わる場合は `not-judged`（終了コード `4`）になります。非決定的な関数（`random()`・`randomblob()`・`changes()`・`last_insert_rowid()`・`total_changes()`）、現在時刻関数（`date()`・`datetime()`・`julianday()`・`strftime()`）、スキーマテーブル（`sqlite_schema`・`sqlite_master`・`sqlite_stat*`）を読む文は実行せず `not-judged`（終了コード `4`）にします。

`--max-write-increase <N%>` を指定すると、`rows_written` の増加率が `+N%` を超えたときに `regressed`（終了コード `6`）にします。同梱のパッチはセカンダリインデックスの削除を数えないため、`DELETE` と `UPDATE` の比較では `write_count_incomplete: true` と注記を出し、実際の保守コストがさらに高い可能性を明示します。

## サンドボックス用のデータを作る

`--seed-data spec.json` は、variant を複製する前にサンドボックスの baseline へ決定的なダミー行を入れ、同じトランザクション内で対象テーブルに `ANALYZE` を実行します。元のデータベースは変更しません。テーブルに 1,000 行以上入れると、`--allow-small-table` なしで `data_too_small`（`not-judged`、終了コード `4`）を解消できます。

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

各列の `kind`:

| `kind` | キー | 意味 |
| --- | --- | --- |
| `fixed` | `value` | すべての行で同じ値 |
| `uniform` | `values` | 候補から均等に選ぶ |
| `ratio` | `value`、`ratio`、任意の `otherwise` | 指定割合（`0`〜`1`）で `value`、残りで `otherwise`（既定 `null`） |
| `sequence` | 任意の `from`（既定 `1`）、任意の `step`（既定 `1`） | 行ごとに `step` 増える整数 |

spec に書いたテーブルは先に空にして正確に `rows` 行を入れ、書かないテーブルはそのまま保ちます。上限は 100 テーブル、1 テーブル 10,000,000 行、合計 20,000,000 行です。トリガーを持つテーブル、大文字小文字だけが異なる名前、制約違反（PRIMARY KEY / UNIQUE / NOT NULL / CHECK）は終了コード `1` で止まります。

## D1 のローカルデータベース

`--d1 <BINDING>` は `--db` の代わりに wrangler 設定のトップレベル `d1_databases` からローカル D1 コピーを探します。

- 既定はカレントディレクトリの `wrangler.toml` / `wrangler.jsonc` / `wrangler.json`。`--config <PATH>` で明示指定できます（JSONC のコメントと末尾カンマに対応）
- データベース id は `preview_database_id` があればそちらを、なければ `database_id` を使います
- ファイルは `<設定ディレクトリ>/.wrangler/state/v3/d1/miniflare-D1DatabaseObject/<id>.sqlite` です

```sh
qenome compare --d1 DB select.sql index.sql
qenome compare --d1 DB select.sql index.sql --config packages/api/wrangler.toml
```

設定がない・複数ある・バインディングが見つからない／重複している・id がない・ローカル `.sqlite` がまだ存在しないなど、1 つに特定できない場合は stdout を空にして終了コード `4` で止まります。

また `migrations_dir`（既定 `migrations`）と `migrations_table`（既定 `d1_migrations`）を読み取り専用で確認し、未適用の `.sql` ファイルがあれば助言として `unapplied_migrations` 警告を出します。`[env.<name>]` と `--persist-to` は読みません。

### サンプルプロジェクトを試す

`examples/d1-toml` と `examples/d1-jsonc` に同じデータベースとクエリのサンプルがあります。`examples/d1-toml` で次を実行します。

```sh
npx wrangler@4.152.0 d1 execute DEMO_DB --local --file schema.sql
qenome compare --d1 DEMO_DB select.sql index.sql --runs 40
```

1 行目で 20 万行を `.wrangler/` に投入し、2 行目で `select.sql` と `index.sql` を比較します。`result` は `match`、`verdict` は `improved`、計画は `SCAN events` から `SEARCH events USING INDEX ix_events_customer_id (customer_id=?)` に変わり、終了コードは `0` です。[Build from source](../../CONTRIBUTING.md#build-from-source) 直後のバイナリは `./target/debug/qenome`（`--release` では `./target/release/qenome`）です。
