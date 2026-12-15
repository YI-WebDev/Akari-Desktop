# ロールバック（Akari Desktop）

- コード: `git revert`（履歴を書き換えない）。Akari の変更だけを戻すなら `vendor/akari` の固定を前のコミットに戻す。
- データ: Akari のデータ形式（`DATA_SCHEMA`）を上げた版から戻すと、古い版は「新しい版のデータ」と表示して開かない（データは守られる）。
  詳しくは Akari の `docs/operations/ROLLBACK.md`。
- 旧版は失効印 `keep.revoked` を認識しない。戻す前に暗号化バックアップを確認し、アプリをトレイから終了する。`%APPDATA%\Akari\keep.bin` が残っていれば、[復旧手順](RECOVERY.md) に沿って鍵ファイルを削除する。削除を確認できるまで旧版を起動しない。
- 鍵の削除を確認後、前の版のインストーラーで上書きインストールできる。`%APPDATA%\Akari\` は消えない。
