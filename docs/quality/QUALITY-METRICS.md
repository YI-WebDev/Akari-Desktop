# 品質の数値（Akari Desktop）

| 数値 | 測り方 | 現在 |
|---|---|---|
| JS テスト | `npm test` | Windows 97 件通過 |
| Rust テスト | `cargo test --workspace --locked` | Windows 354 件通過、対象外 11 件（うち .NET 連携 6 件は別途通過） |
| clippy の警告 | `-D warnings` | 0 |
| rustfmt の差 | `--check` | 0 |
| 脆弱性 | `npm audit`、`cargo audit` | 0（許可した警告 6、D-DEP-1） |

WebView2 の実行範囲は PROGRESS.md を参照。E2E は CI の対象外（D-DESK-6）。Rust のカバレッジと実機での性能は未測定。
