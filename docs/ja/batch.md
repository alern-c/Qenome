# 複数のクエリと候補を比べる

## まとめて比べる

`qenome compare <DB> --manifest manifest.json` は、JSON マニフェストの全 `SELECT`（および任意の `writes`）を全候補 `CREATE INDEX` と比べます。`qenome migration <DB> manifest.json migration.sql` は同じマニフェストに対してマイグレーションファイルを検証します。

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

- `queries` は 1〜100 件。`candidates` は `compare --manifest` で 1〜100 件、`suggest --manifest`・`migration`・`rank`・`audit` では省略（または `[]`）できます。
- `writes` は 0〜100 件の書き込み文（`INSERT`・`UPDATE`・`DELETE`・`REPLACE`、任意の `WITH` / `RETURNING`）で、`compare --manifest` と `migration` の両方で評価され、`Writes (rolled back)`（JSON では `writes_summary` と `writes`）に並列表示されます。各文はサンドボックス上で必ずロールバックされるため、元のデータベースにも後続の文にも影響しません。
- `allow_small_tables` は 1,000 行未満でも判定を許可するテーブル名の任意リストです（CLI の `--allow-small-table <NAME>` と同等）。
- `select`・`write`・`index_sql` のパスはマニフェストのディレクトリ基準で解決され、同じ配列内の重複は拒否します。各 SQL ファイルは最大 1 MiB です。
- `binds` はクエリ・書き込みごとの `N:TYPE:VALUE` 形式の任意配列、`executions` はクエリの実行回数（`1` 以上、`qenome record` が記録し `qenome rank` が重みに使います）です。

`qenome migration <DB> manifest.json migration.sql` は複数の DDL 文を含むマイグレーションファイル（最大 1 MiB）を variant にだけ適用します。許可するのは `CREATE INDEX`・`CREATE UNIQUE INDEX`・`DROP INDEX`・`CREATE TABLE`（`AS SELECT` を除く）・`ALTER TABLE`（`ADD COLUMN` / `RENAME COLUMN` / `DROP COLUMN` / `RENAME TO`）だけです。データ変更（`INSERT`・`UPDATE`・`DELETE`）・`DROP TABLE`・`ATTACH`・`PRAGMA`・その他の文は variant に触れる前に終了コード `1`（`migration_statement_rejected`）で拒否します。

`qenome migration` のルール:

- 容量の増減は **使用中バイト数** `(page_count - freelist_count) * page_size` で測るため、`DROP INDEX` で解放された容量が負の値として表れます。
- マイグレーションが追加した列やテーブルを参照するクエリ／書き込みは baseline で準備できないため、variant のみで計測して `not-judged`（`variant_only: true`）とします。全クエリが variant のみだった場合は終了コード `4`、それ以外は実行失敗にしません。
- 結果が一致しても読んだ行数が 1% 以上増えた（または `--max-write-increase` を超えた）クエリ／書き込みが 1 件でもあれば `regressed` となり、終了コード `6` で終わります。結果の不一致は終了コード `3` です。

複数候補の比較とマイグレーション退行ゲートの録画例（`examples/d1-toml` と `docs/demo` を使用）:

<img src="../demo-candidates.gif" width="1200" alt="qenome compare --d1 DEMO_DB --manifest candidates.json で select.sql を複合インデックスと index.sql の2本と比べるターミナル。複合インデックスは読んだ行数 200000 -> 200000 の no-effect、index.sql は 200000 -> 101 の improved で、recommended は index.sql">

<img src="../demo-migration.gif" width="1200" alt="qenome migration --d1 DEMO_DB queries.json 0002_reindex.sql で、variant のコピーにマイグレーションを適用するターミナル。select.sql は読んだ行数 101 -> 200000 の regressed、failed.sql は 101 -> 35 の improved で、シェルには exit=6 と出る">

## インデックスの監査（audit）

`qenome audit <DB> manifest.json`（または `qenome audit --d1 DB manifest.json`）は、読み取り専用のサンドボックス上でマニフェストの全 `SELECT` の実行計画を調べ、3 つの一覧を出します。

| 一覧 | 内容 |
| --- | --- |
| `Unused in this manifest` | どの実行計画にも名前が出なかった通常インデックス（部分インデックス・式インデックスは注記付き） |
| `Redundant candidates` | キー列が同じテーブルの別インデックスまたは `INTEGER PRIMARY KEY` の先頭列と照合順序・昇降順まで一致する通常インデックス |
| `Kept for constraints` | `UNIQUE` / `PRIMARY KEY` 制約インデックス（削除候補にしない） |

マニフェスト内の `SELECT` に `INDEXED BY` があるときは冗長性を判定しません（`redundancy_judged: false`）。この報告はマニフェストの `SELECT` だけに基づく事実であり、自動的な削除指示ではありません。報告を書けたときの終了コードは `0`（`--d1` で未適用マイグレーションがあれば `unapplied_migrations` 警告付き）で、`--format json` は `schema_version` 3 の JSON を出します。[docs/json.md](../json.md#index-audit-report-qenome-audit) を参照してください。

## 実際に実行されたクエリを記録する（record）

`qenome/d1` はローカル D1 に実際に発行された `SELECT` とバインド値を記録し、`qenome record` がそのログからマニフェストディレクトリを生成します。ローカル開発とテスト専用であり、`wrapD1` は本番へ入れないでください。

1. `qenome` を開発依存として追加します。

```sh
npm install -D qenome
```

2. 開発／テスト用 Worker の入口で D1 バインディングを `wrapD1` で包みます。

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

3. `umask 077` を付けて実行し、バインド値が他の利用者から読めないようにします。

```sh
(umask 077; npx wrangler dev --local 2>&1 | tee qenome-record.log)
```

4. ログから新しい `--out` ディレクトリ（権限 `0700`、ファイルは `0600`）を生成します。

```sh
npx qenome record qenome-record.log --out qenome-manifest
```

`qenome record` は空白だけが異なる `SELECT` を 1 件にまとめて `executions` を数え、書き込み・`exec`・BLOB・非対応バインド・NUL バイト・過大 SQL はスキップ内訳（`skipped`）に出し、ログ権限の緩さ（`record_log_permissions`）とバインド値含有（`record_manifest_binds`）を警告して `next: qenome rank <DB> <out>/manifest.json` を案内します。生成したマニフェストは commit せず、使い終わったらログも削除してください。

5. 生成したマニフェストを `rank` や `suggest` に渡します。

```sh
npx qenome rank --d1 DB qenome-manifest/manifest.json
npx qenome suggest --d1 DB --manifest qenome-manifest/manifest.json
```

## baseline の読み取りを順位づける（rank）

`qenome rank <DB> manifest.json`（または `qenome rank --d1 DB manifest.json`）は、マニフェストの全 `SELECT` を baseline 上で 1 回ずつ実行し、重み（`executions` があれば `rows_read * executions`、なければ `rows_read`）の高い順に並べます。同順位は likely full scan、`rows_read / rows_returned` の大きさ、マニフェスト順で決めます。

`fullscan_steps > 0`、または計画に素のテーブル `SCAN`（`USING`・コルーチン・定数行・`VALUES` を除く）があるクエリは `likely full scan` と印を付けます。末尾の `next:` 行は `qenome suggest <DB> <先頭 SELECT>` を案内します。

`likely full scan` が 1 件以上あれば終了コード `7`、なければ `0` です。`rows read x runs` は相対指標であり、D1 の請求額ではありません。`--format json` は `schema_version` 3（`command: "rank"`）を出力します。[docs/json.md](../json.md#baseline-rank-report-qenome-rank) を参照してください。

## 候補のインデックスを提案させる

`qenome suggest` は同梱の `sqlite3expert` に候補インデックスを提案させ、インデックスファイルなしでサンドボックス比較を行います。

```sh
qenome suggest app.db select.sql
qenome suggest --d1 DB select.sql --bind 1:int:1234
qenome suggest app.db --manifest manifest.json
```

`sqlite3expert` を呼ぶ前に `sqlite_schema` の全エントリを検査し（不正なスキーマは `suggest_schema_rejected`、終了コード `1`）、一時的な authorizer と `SQLITE_LIMIT_ATTACHED = 0` のガードで `ATTACH`/`DETACH` を拒否し、PRAGMA を `index_list`/`index_xinfo` に限定します。提案は単一 `CREATE INDEX` 検査を通したうえで `suggested:1`, `suggested:2`, … として最大 20 件（マニフェスト候補と合計最大 100 件）比較します。

現在の計画にインデックスが不要で提案が 0 件のときは終了コード `0` となり、JSON（`schema_version` 3）では `index_needed: false`、human 出力では `suggest: no index needed` を出します。

`qenome suggest` は候補発見用です。再現性が必要な CI ゲートでは、選んだ `CREATE INDEX` を SQL ファイルへ保存して `qenome compare` または `qenome migration` で検査してください。
