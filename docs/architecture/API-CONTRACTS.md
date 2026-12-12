# API 契約（Akari Desktop）

## Akari の公開 API を使う側として

正本は `vendor/akari/api/public-api.json`、説明は Akari の `docs/architecture/API-CONTRACTS.md`。
Desktop 側の検査は `tests/unit/akari-contract.test.mjs`（6 件）:

1. 固定した Akari に契約ファイルがある。
2. `desktop/` の import が、列挙したモジュールと名前だけ。
3. `desktop/` が読む Akari のグローバルのメンバーが、列挙したものだけ。
4. picker が menuView に渡す引数が、公開された引数だけ。
5. shim が、契約に書かれたストレージのメソッドを全部持つ。
6. import の読み取り方そのもののテスト。

エラーの「新しい版のデータ」は `details.newer` を見て、古い Akari のために `e.newer` とメッセージの正規表現にも頼る（`desktop/views/restore-core.js`、D-DESK-3）。

## ページ ↔ Rust（Tauri のコマンド）

コマンドは `src-tauri/src/commands.rs` と `appfill_commands.rs` に定義し、権限は `src-tauri/capabilities/` で窓ごとに限る。
ページから使える面はこのコマンドだけで、プラグインの JS API は与えていない（D-6）。
