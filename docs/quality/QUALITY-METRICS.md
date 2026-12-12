# 品質の数値（Akari Desktop）

| 数値 | 測り方 | 現在 |
|---|---|---|
| JS テスト | `npm test` | Linux 79 / 80（1 件は Windows 専用）。Windows CI で全件 |
| Rust テスト | `cargo test --workspace` | Windows CI で全件。Linux では akari-store 41・akari-appfill 169 |
| clippy の警告 | `-D warnings` | 0 |
| rustfmt の差 | `--check` | 0 |
| 脆弱性 | `npm audit`、`cargo audit` | 0（許可した警告 6、D-DEP-1） |

測っていないもの: Rust のカバレッジ、E2E（D-DESK-6）、実機での性能。
