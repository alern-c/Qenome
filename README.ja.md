<div align="center">

<img src="docs/logo.svg" width="96" height="96" alt="Qenome のロゴ。2回ねじれる DNA 二重らせんと、1か所だけ色の違う塩基対">

# Qenome

**手元で読んだ行数や書いた行数は増えていませんか。マージする前にインデックスを確かめましょう。**

[![npm の版](https://img.shields.io/npm/v/qenome?style=flat-square)](https://www.npmjs.com/package/qenome)
[![ライセンス: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue?style=flat-square)](LICENSE)
[![品質検査](https://github.com/alern-c/Qenome/actions/workflows/quality.yml/badge.svg)](https://github.com/alern-c/Qenome/actions/workflows/quality.yml)

[English](README.md) | 日本語

<img src="docs/demo-suggest.gif" width="1200" alt="D1 のサンプルプロジェクトで qenome suggest --d1 DEMO_DB select.sql を実行するターミナル。SQLite が提案したインデックス1本を比べ、結果の行が一致し、読んだ行数が 200000 から 101 に減り、おすすめが suggested:1 になっている">

</div>

<p align="center"><sub>この録画は <a href="docs/ja/usage.md#サンプルプロジェクトを試す"><code>examples/d1-toml</code></a> のもの。サンプルは手元でコマンド2本で再現できます。</sub></p>

ローカルの D1 データベースがある wrangler プロジェクトで、次の1コマンドを実行すると、SQLite に候補のインデックスを尋ね、サンドボックスのコピーで比べます。

```sh
npx qenome suggest --d1 DEMO_DB select.sql
```

サンプルプロジェクト（`examples/d1-toml`）では、次の結果になります。

```text
suggest: 1 candidate for select.sql
database: <local D1 path>
recommended: suggested:1

  suggested:1  [improved]  rows read: 200000 -> 101  size: +... bytes
    sql: CREATE INDEX events_idx_... ON events(customer_id);
```

読んだ行数は 200,000 から 101 に減り、終了コードは 0 です。元のデータベースは変更しません。セットアップの2コマンドは[サンプルプロジェクトを試す](docs/ja/usage.md#サンプルプロジェクトを試す)を参照してください。

`qenome compare` に読み取り専用の `SELECT`（または `--write` で `INSERT`・`UPDATE`・`DELETE`・`REPLACE`）を1本と候補の `CREATE INDEX` を1本渡すか、`--manifest` で複数のクエリと候補をまとめて比べます。ローカルの SQLite ファイルまたは Cloudflare D1（`--d1 <BINDING>`、`--config`）をサンドボックスへコピーして比較し、元のデータベースは決して変更しません。

## インストール

Linux と macOS の x64 と arm64 では、次の1回でコマンドをインストールできます。

```sh
npm install -g qenome
qenome --version
```

インストールせずに試すときは `npx qenome` で実行できます。Windows は npm の対象外なので、[Releases](https://github.com/alern-c/Qenome/releases) のビルド済みバイナリを `SHA256SUMS` で確認してから使ってください。全プラットフォームの手順とソースからのビルドは[インストール](docs/ja/installation.md)にあります。

AI エージェントには `qenome skill install` で同梱スキルを導入し、`qenome skill status` で確認します。対象の選択やプロジェクト側への導入は [AI エージェントと使う](docs/ja/agents.md)を参照してください。

## 特徴

- **元のデータベースは変更しません。** 読み取り専用で開き、サンドボックスのコピーで比較するので、ローカルの行数が減らない候補はマージの前に捨てられます。
- **行数に基づく統一5値判定。** カウンタはローカル D1 と同じ数え方（workerd のパッチ）です。判定は `improved`（読んだ行数が 1% 以上減少）・`no-effect`・`regressed`（終了コード 6）・`mismatch`（終了コード 3）・`not-judged`（終了コード 4。1,000 行未満のテーブルは `--allow-small-table` または `--seed-data` がない限り `not-judged`）に統一されています。`--runs 0` は計時を省いて判定を残します。
- **結果の行も照合します。** 2つのコピーが同じ行を同じ回数返すかを多重集合として比べ、一致しない・比較できない結果は合格にせず報告します。
- **インデックスが書き込みで増やす行数も見られます。** `qenome compare --write` は `INSERT`・`UPDATE`・`DELETE`・`REPLACE` を各コピーでロールバック付きトランザクションの中で実行し、`--max-write-increase <N%>` による閾値判定や `DELETE`/`UPDATE` の計上漏れ注記も出します。[書き込みを比べる](docs/ja/usage.md#書き込みを比べる)を参照してください。
- **決定的なダミーデータを生成できます。** `--seed-data <FILE>` はサンドボックスに再現性のある行を入れて `ANALYZE` を実行し、元のデータベースを変えずに少量テーブルの `not-judged` を解消できます。[サンドボックス用のデータを作る](docs/ja/usage.md#サンドボックス用のデータを作る)を参照してください。
- **ローカル D1 のバインディングだけで試せます。** `--d1 <BINDING>` が wrangler の設定からローカルデータベースを探し、`--config` で設定ファイルを指定できます。
- **用途ごとのサブコマンド。** `compare`（単発・`--manifest`）、`suggest`（SQLite expert の提案）、`rank`（baseline 順位付け・likely full scan は終了コード 7）、`audit`（未使用・冗長・制約インデックス一覧）、`migration`（許可 DDL のみ適用・使用中バイト差・クエリと書き込み検証）、`record`（`qenome/d1` ログからマニフェスト生成）、`skill` を備えます。[まとめて比べる](docs/ja/batch.md#まとめて比べる)を参照してください。
- **AI エージェントと CI 向けの統一 JSON v3。** `--format json` は全サブコマンドと stderr エラーで `schema_version` 3 と共通フィールド（`command`・`ok`・`exit_code`）を出力します。
- **判定の根拠も同じレポートに。** 実行計画、時間の中央値、容量の増分、助言の警告を出します。

> この行数は、D1 の行数カウントのパッチを Qenome のビルドで測った、手元の比較です。本番 D1 とはまだ照合していません。`wrangler dev` の結果 `meta` にある `rows_read` とも違うことがあり、D1 の請求でもありません。手元の行数が減っても、請求が下がるとは限りません。数え方と違い得る点は[精度と本番 D1](docs/ja/accuracy.md)を参照してください。

## 目次

- [インストール](#インストール): Linux と macOS の npm、インストールせずに `npx qenome`
- [特徴](#特徴)
- [インストールの詳細](docs/ja/installation.md): npm、ビルド済みバイナリ、チェックサム、ソースからのビルド
- [ローカル D1 を調べる](docs/ja/local-d1.md): wrangler プロジェクトでの最初の比較
- [D1 の請求が跳ねたとき](docs/bill-spiked.md): 読んだ行数の跳ねから足りないインデックスを探す。本文は英語です
- [AI エージェントと使う](docs/ja/agents.md): スキル、JSON v3 レポート、インストールのコマンド
- [なぜ他の方法ではないのか](docs/ja/why-not.md): EXPLAIN QUERY PLAN、`wrangler dev`、`d1 insights` がすでに渡すもの
- [使い方](docs/ja/usage.md): サブコマンド、オプション、書き込み、シードデータ、D1 のローカルデータベース
- [まとめて比べる](docs/ja/batch.md): マニフェスト、マイグレーション、インデックスの監査、記録、順位付け、提案
- [出力形式](docs/ja/output.md): human、json、終了コード、時間の根拠
- [精度と本番 D1](docs/ja/accuracy.md): 行数の数え方、判定の意味、本番 D1 との違い
- [守るルール](docs/ja/rules.md): Qenome が守るものと拒否するもの
- [コントリビュート](#コントリビュート)
- [ライセンス](#ライセンス)

この README から、D1 の開発者またはその AI エージェントは、ローカル D1 でその比較を実行できます。[ローカル D1 を調べる](docs/ja/local-d1.md)と [AI エージェントと使う](docs/ja/agents.md)を見てください。

## コントリビュート

ソースからのクイックスタート、開発時の検査、golden 出力の更新方法は [CONTRIBUTING.md](CONTRIBUTING.md) にあります。

## ライセンス

Qenome は Apache License 2.0 で公開しています。全文は [LICENSE](LICENSE) を参照してください。

同梱の SQLite amalgamation はパブリックドメインのままで、`vendor/sqlite3/patches` の行数カウントのパッチは独自の帰属表示を保ちます。どちらも [NOTICE](NOTICE) に記録しています。
