# 品質ゲート（Akari Desktop）

`.github/workflows/ci.yml`。すべて `windows-latest`、権限は `contents: read`。checkout の前に `core.autocrlf false`（バイト単位の検査のため）。

| ジョブ | 内容 | 落ちる条件 |
|---|---|---|
| js | `build-frontend.mjs`（submodule の固定と未改変の確認）、`npm test`（契約・shim・picker・文書の整合） | 1 件でも |
| rust | `cargo fmt --all --check`、`clippy -D warnings`、`cargo test --workspace --locked`、`cargo build --release` | 1 件でも |
| audit | `npm audit --audit-level=moderate`、`cargo audit`（D-DEP-1 の警告は許可） | 脆弱性 1 件でも |
| akari-main（参考） | `vendor/akari` を Akari の main に進めて js のテスト。週 1 回と push ごと | 失敗しても CI 全体は落とさない（`continue-on-error`） |

ブランチ保護の推奨設定は Akari の `docs/quality/QUALITY-GATES.md` と同じ手順で、必須チェックを js・rust・audit にする（**未適用**）。

## Windows 結合テストの実行権限

[GitHub ホストの Windows 環境](https://docs.github.com/en/actions/reference/runners/github-hosted-runners) では管理者権限で実行される。
アプリが管理者からの入力を拒むため（D-6）、`cargo test --workspace --locked` では [Cargo の runner](https://doc.rust-lang.org/cargo/reference/config.html#targettriplerunner) に `scripts/run-ci-test.ps1` を指定する。
Win32 結合テストの実行ファイルだけを一時的な標準ユーザーで起動し、終了後にそのユーザーを削除する。
起動・テスト・後片付けの失敗はジョブに伝える。テストの除外や製品側の権限判定の変更は行わない（D-DESK-7）。
