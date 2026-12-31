# 出力形式

## human（既定）

`--format human` は判断に必要な情報を出します。

- Summary: 結果の行が一致したか、コピーごとの読んだ行数と書いた行数、統一5値判定（`improved`・`no-effect`・`regressed`・`mismatch`・`not-judged`）とその理由、計画が変わったか、`--seed-data` の `seed data` と `seed`、計時したときの時間の中央値・向き・`time noise`（参考値。[英語版 `timing.noise_band`](../output.md#timing-evidence-and-advisory-warnings) を参照）、容量の増分、ローカルサンドボックス測定である注記。`--write` では `write`、`returning rows`、`rows changed`、`total changed`、`write runs`、ロールバック確認注記、さらに `DELETE`/`UPDATE` では書き込み計上漏れ注記も出ます
- baseline と variant の左右比較表: 読んだ行数、書いた行数、結果の行数、フルスキャンステップ数、VM ステップ数、0 でないときのソート回数と autoindex 行数、計時したときの p25 / p75 時間、データベースのバイト数
- 両方のコピーの実行計画（`kind` / `covering` / `automatic` のヒント付き）
- 助言の警告があるときの `Warnings` 節（`warning: <code>: <message>`）
- `--d1` のときの D1 ブロック（バインディング、設定ファイル、データベース id、ローカルファイル、SQLite 版の注記、本番 D1 への注意）

行が一致しない・比較できない・行順が異なる場合は説明と片方だけの件数を出します。例の行は `--show-rows`、バインド値は `--show-binds` を付けたときだけ表示します。

## json

`--format json` はコマンド完了時に `schema_version` 3 の JSON オブジェクトを 1 つ（末尾改行付きで）stdout に出します。全サブコマンド（`compare`・`suggest`・`rank`・`audit`・`migration`・`record`）が共通の v3 エンベロープ（`schema_version: 3`、`command`、`ok`、`exit_code`）を持ちます。仕様の全文と JSON Schema は [docs/json.md](../json.md) にあります。

入力拒否・引数エラー・時間切れ・中断などでレポートを作る前に止まったときは stdout を空にし、stderr に 1 行の JSON エラーオブジェクト（`schema_version: 3`、`command`、`ok: false`、`exit_code`、`error: {code, message, hint}`）を出します。

トップレベル `verdict` の統一 5 値:

| `verdict` | 終了コード | 意味 |
| --- | --- | --- |
| `improved` | `0` | 結果が一致し、variant の読んだ行数が baseline より 1% 以上少なく、書き込み上限も超えていない |
| `no-effect` | `0` | 結果が一致し、読み取り変化が ±1% 以内で書き込み上限も超えていない（1% 未満の減少は `verdict_reasons` に記載） |
| `regressed` | `6` | 結果が一致するが、variant の読んだ行数が 1% 以上増えたか、`--max-write-increase` を超えた |
| `mismatch` | `3` | 結果の行が違う、または `--write` の `changes` / `total_changes` / `RETURNING` 行が違う |
| `not-judged` | `4` | 比較不能、`--allow-small-table` や `--seed-data` なしでテーブルが 1,000 行未満、または書き込みが未実行 |

判定はローカル D1 と同じ数え方（workerd のパッチ）の `rows_read` と `rows_written` で決まります。時間は参考値なので `--runs 0` でも判定は残ります。[意味のある最小の改善](accuracy.md#意味のある最小の改善)を参照してください。

`verdict` だけを読む例:

```sh
qenome compare app.db select.sql index.sql --format json | jq -r .verdict
```

CI で `ok` かつ `improved` のときだけ通す例:

```sh
if qenome compare app.db select.sql index.sql --format json | jq -e '.ok and .verdict == "improved"' > /dev/null; then
  echo "keep the index"
fi
```

<details>
<summary>主なキーと文字列のエスケープ規則</summary>

`qenome compare --format json` の主なキー:

| キー | 内容 |
| --- | --- |
| `schema_version` | `3` |
| `command` | `"compare"`（`suggest` 候補内の埋め込み時は `"suggest"`） |
| `ok` | `exit_code == 0` のとき `true`、それ以外は `false` |
| `exit_code` | `0` / `3` / `4` / `6`（`0` のあとに後片付け失敗するとプロセス終了コードは `5`） |
| `statement` | `"select"` または `"write"` |
| `verdict` / `verdict_reasons` | 統一 5 値判定（`improved` / `no-effect` / `regressed` / `mismatch` / `not-judged`）と理由 |
| `result` / `row_order` | `match` / `mismatch` / `incomparable`、および `same` / `differs` / `not-applicable` |
| `result_reasons` / `row_differences` | 比較不能の理由と片方だけの件数（`--show-rows` で各最大 5 件の例を追加） |
| `plan_changed` | baseline と variant で実行計画が変わったか |
| `baseline` / `variant` | `rows`・`plan`・`counters`（`rows_read` / `rows_written` / `fullscan_steps` / `vm_steps` / `sort_ops` / `autoindex_rows`）。`--write` では `changes` / `total_changes` / `executions` も含む |
| `write_increase` / `write_count_incomplete` / `write_rollback_note` | `--write` 時に出力: 書き込み増分・増加率・上限超過判定、`DELETE`/`UPDATE` の計上漏れフラグと注記、ロールバック確認注記 |
| `allowed_small_tables` | `--allow-small-table` またはマニフェスト `allow_small_tables` で許可された少量テーブル |
| `timing` | ABBA 計時統計と時間根拠（`noise_band` / `confidence_interval` / `median_difference_ns` / `effect` / `unavailable_reason`）。非計時は `null` |
| `size_bytes` | `baseline` / `variant` / 符号付き `increase`（`compare` はファイル全体、`migration` は使用中バイト数） |
| `inputs` / `environment` / `d1` / `seed_data` | 入力パス、版情報（`Cargo.toml` の `qenome_version`、`sqlite_version`、`rust_version`、`build_mode`、`os`、`arch`）、任意の D1 情報、任意のシード情報 |
| `local_measurement_note` | ローカルサンドボックスでの測定であり本番 D1 の請求や速度を保証しない旨の注記 |
| `measurement` / `binds` / `warnings` | 測定条件、秘匿または表示されたバインド（`--show-binds`）、助言の警告 |

バックスラッシュは `\\`、非 UTF-8 バイトは `\xNN` としてから JSON エスケープされます。`--show-binds` なしではバインド値を伏せ、`--show-rows` なしでは例の行配列を空に保ちます。

</details>

## 終了コード

| コード | 意味 |
| --- | --- |
| `0` | 成功（`improved` / `no-effect`、`suggest` でインデックス不要、`audit`、`record`、`skill`、引数なしヘルプ、`--help`、`--version`） |
| `1` | 入力拒否（読めないファイル、不正／不許可 SQL・DDL、バインド不一致、インデックス作成失敗、`--write` なしの DML） |
| `2` | 引数エラーまたは廃止された旧形式コマンド |
| `3` | 結果の行が違う、または `--write` の変更内容（`changes` / `total_changes` / `RETURNING`）が違う |
| `4` | 未判定: 比較不能、`--allow-small-table` / `--seed-data` なしで `data_too_small`（1,000 行未満）、書き込み未実行、または `--d1` がローカル DB を 1 つに特定できない |
| `5` | 終了コード `0` のあとの後片付けに失敗（非 0 コードはそのまま保持） |
| `6` | 退行を検出（`rows_read` が 1% 以上増加、または `rows_written` が `--max-write-increase` を超過） |
| `7` | `qenome rank` が 1 件以上の likely full scan を検出（0 件なら `0`） |
| `124` | 制限時間に達した（`--timeout-ms`） |
| `129` / `130` / `143` | `SIGHUP` / `SIGINT` / `SIGTERM` による中断（POSIX） |

行数の数え方と判定の意味は [精度と本番 D1](accuracy.md) を参照してください。

## 時間のぶれ・信頼区間・警告

<details>
<summary>時間のぶれ・信頼区間・警告の詳細</summary>

各計測ラウンドでは最初に baseline の A/A を 2 回実行し、次に AB・BA 交互に baseline / variant を計時します。比較済みの実行がウォームアップになるため、大きなテーブルで行数と判定だけが必要なときは `--runs 0` を指定してください。行カウンタは常に最初の比較実行からだけ取得し、診断や計時は混入させません。

`timing.noise_band` は baseline A/A 絶対時間差の経験的 95 パーセンタイル（`ceil(0.95*n)`）、`timing.median_difference_ns` はラウンドごとの `variant_i - baseline_i` の中央値、`confidence_interval` は二項順位区間（`level: 0.95`、6 ラウンド以上の変動が必要。満たさない場合は `effect: insufficient-samples`）です。時間の根拠は参考値であり、`verdict` や `exit_code` を変えません。

`warnings` は常に配列です。`no_analyze_stats` は対象テーブルに `sqlite_stat1` が無いこと、`data_too_small` は対象テーブルが 1,000 行未満であることを示します（`--allow-small-table <table>` または `--seed-data` が無ければ `verdict: "not-judged"`・`exit_code: 4` になり、`table`・`rows`・`full_scan`・`next_command` を持ちます）。`allow_small_table_unknown` と `allow_small_table_unused` は存在しないテーブルや既に 1,000 行以上のテーブルを指定したときの警告です。`bind_dependent_partial_index` はバインド値のおかげでのみ部分インデックスが使われていること、`unapplied_migrations` は `--d1` で `migrations_dir` に未適用 `.sql` ファイルがあることを示します。

</details>
