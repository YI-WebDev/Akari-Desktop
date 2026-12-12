# ロールバック（Akari Desktop）

- コード: `git revert`（履歴を書き換えない）。Akari の変更だけを戻すなら `vendor/akari` の固定を前のコミットに戻す。
- データ: Akari のデータ形式（`DATA_SCHEMA`）を上げた版から戻すと、古い版は「新しい版のデータ」と表示して開かない（データは守られる）。
  詳しくは Akari の `docs/operations/ROLLBACK.md`。
- 前の版のインストーラーで上書きインストールできる。`%APPDATA%\Akari\` は消えない。
