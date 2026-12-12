# テスト（Akari Desktop）

正本は [TESTING.md](../../TESTING.md) です。CI との対応:

| 種類 | 実行 | CI |
|---|---|---|
| JS（shim、契約、picker、ビルドスクリプト、文書の整合） | `npm test` | js |
| Rust（全クレート） | `cargo test --workspace --locked` | rust（Windows） |
| E2E（実際のアプリを操作） | `npm run e2e` | なし（Windows 実機。未自動化） |
| 手で確かめること | TESTING.md | なし |

本物のパスワード・鍵・保管庫は使わない。テスト用の切り替え（`AKARI_DESKTOP_*`）は TESTING.md を参照。
