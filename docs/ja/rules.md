# 守るルール

- 元のデータベースを変更しない（読み取り専用で開く）。`--write` とマニフェストの `writes` もサンドボックスのコピーだけで、必ずロールバックするトランザクションの中で実行する
- 比較できない結果や、`--allow-small-table`・`--seed-data` なしで 1,000 行未満のテーブルを合格にしない（`not-judged`、終了コード `4`）
- 改善かどうかは行数で判定し、時間では判定しない。`improved` には baseline の読んだ行数の 1% 以上の減少が必要で、1% 以上の読み取り増加または `--max-write-increase` を超える書き込み増加は `regressed`（終了コード `6`）、それ未満の変化は `no-effect` とする
- 判定は [testdata/accuracy/](../../testdata/accuracy/) の既知の答えを持つコーパスで検査する。変更のたびに `python3 scripts/check_accuracy.py` を緑に保ち、新しい規則には事例を足す
- 容量はデータベース全体の増分であり、インデックス単体のサイズではない。`qenome migration` は使用中のバイト数を測るので、落としたインデックスの解放量が負の値で出る
- 複数文・`--write` / マニフェスト `writes` 以外の書込・危険な DDL は拒否する。`qenome migration` のファイルだけは複数文を許すが、`CREATE INDEX`・`CREATE UNIQUE INDEX`・`DROP INDEX`・`CREATE TABLE`（`AS SELECT` を除く）・`ALTER TABLE`（ADD / RENAME / DROP COLUMN と RENAME TO）に限る。データ変更・`DROP TABLE`・`ATTACH`・`PRAGMA`・その他の文は拒否する
- 正常・失敗・中断のどの経路でも、接続と一時ファイルを後片付けする
- D1 のデータベースファイルを推測しない。バインディングがちょうど1つのファイルに決まらないときは終了コード `4` で止まる
