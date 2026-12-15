# データモデル（Akari Desktop）

保管庫の中身の形式は Akari と同じです（Akari の `docs/architecture/DATA-MODEL.md`）。Desktop は保存先だけが違います。

| Akari の保存キー | Desktop のファイル（`%APPDATA%\Akari\`） | 中身 |
|---|---|---|
| `akari.vault` | `vault.json` | 暗号化した記録 |
| `akari.settings` | `settings.json` | 設定 |
| `akari.backup` | `backup.json` | バックアップの催促 |
| `akari.att.<id>` | `att\<uuid>.json` | 暗号化した添付 |
| `akari.keep` | `keep.bin` | DPAPI（今のユーザー）で包んだ DEK（D-1） |
| `akari.session` | なし（Rust のメモリ） | 解除中の DEK |
| — | `desktop.json` | デスクトップだけの設定 |

- 書き込みは一時ファイルに書いてから置き換える（`crates/akari-store/src/file.rs`）。
- ブラウザ拡張機能からの初回の移行（`migrate.rs`）は、ゴミ箱の添付と設定も引き継ぐ。「ロックしない」だけは引き継がず 15 分にする。
- 保存キーの対応表の正本は `contracts.test.mjs` が検査する Desktop のコード。Akari がキーを足すとテストが落ちる。
