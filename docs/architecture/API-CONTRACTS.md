# API 契約（Akari Desktop）

## Akari の公開 API を使う側として

正本は `vendor/akari/api/public-api.json`、説明は Akari の `docs/architecture/API-CONTRACTS.md`。
Desktop 側では `tests/unit/akari-contract.test.mjs` と `tests/unit/shim.test.mjs` で次を検査する。

1. 固定した Akari に契約ファイルがある。
2. `desktop/` の import が、列挙したモジュールと名前だけ。
3. `desktop/` が読む Akari のグローバルのメンバーが、列挙したものだけ。
4. picker が menuView に渡す引数と、戻り値で参照する `key` などの名前が公開済み。
5. shim の `local` と `session` に `get`、`set`、`remove` があり、`local` には `getKeys` もある。全件取得の `get(null)` は未対応。
6. 名前付き、既定、名前空間、副作用だけの import、文字列リテラルの動的 import と再エクスポートの読み取り。

Desktop 内部では `events_subscribe` が初期表示用の `lockNote`（入力先の案内）と `keepWarning`（保存した鍵の警告）を返す。
以降の同名イベントは各表示を個別に更新する。警告を優先し、失効解消時に残っている案内へ戻す。古いロック応答で新しい通知を上書きしない。
`alarm_create` と `alarm_clear` が受け付けるのは自動ロックだけ。失効した鍵の削除を再試行するタイマーは Rust 内部専用とする。
ページのロック完了を待つ間に自動ロックが再予約された場合、古いロックの後処理はその予約を消さない。期限到達後に取り消し・再予約された場合も、配信前に予約番号を照合して古い通知を破棄する。

エラーの「新しい版のデータ」は `details.newer` を見て、古い Akari のために `e.newer` とメッセージの正規表現にも頼る（`desktop/views/restore-core.js`、D-DESK-3）。

## ページ ↔ Rust（Tauri のコマンド）

コマンドは `src-tauri/src/commands.rs` と `appfill_commands.rs` に定義し、権限は `src-tauri/capabilities/` で窓ごとに限る。
ページから使える面はこのコマンドだけで、プラグインの JS API は与えていない（D-6）。
