# 品質ゲート（Akari Desktop）

`.github/workflows/ci.yml`。すべて `windows-latest`、権限は `contents: read`。checkout の前に `core.autocrlf false`（バイト単位の検査のため）。

| ジョブ | 内容 | 落ちる条件 |
|---|---|---|
| js | `build-frontend.mjs`（submodule の固定と未改変の確認）、`npm test`（契約・shim・picker・文書の整合） | 1 件でも |
| rust | `cargo fmt --all --check`、`clippy -D warnings`、`cargo test --workspace --locked`、`cargo build --release` | 1 件でも |
| audit | `npm audit --audit-level=moderate`、`cargo audit`（D-DEP-1 の警告は許可） | 脆弱性 1 件でも |
| akari-main（参考） | `vendor/akari` を Akari の main に進めて js のテスト。週 1 回と push ごと | 失敗しても CI 全体は落とさない（`continue-on-error`） |

ブランチ保護の推奨設定は Akari の `docs/quality/QUALITY-GATES.md` と同じ手順で、必須チェックを js・rust・audit にする（**未適用**）。

## 現在の状態（2026-12）

rust ジョブは赤です。`cargo test --workspace` の中の `akari-appfill` の結合テストが、管理者で動く実行環境のため設計どおり入力を断って失敗します（D-DESK-7）。fmt と clippy は通過しています。テストの範囲を変えるかどうかは所有者の判断を待っています。
