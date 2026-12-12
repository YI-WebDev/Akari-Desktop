# AGENTS.md — Akari Desktop で作業する人と AI エージェントへの指示

この文書が開発ルールの **唯一の正本** です。`CLAUDE.md` はここを指すだけにします。
Akari（ブラウザ拡張機能）と共通の規則は Akari の `AGENTS.md` にあり、ここではそれに加える Desktop 固有の規則を書きます。

## 1. このリポジトリ

- Windows 11 向けのデスクトップ版（Tauri 2、Rust ＋ WebView2）。
- 画面と保管庫の処理は Akari の `extension/src/` を `vendor/akari`（submodule、特定のコミットに固定）から **変えずに** 読み込み、
  `desktop/shim/` で `chrome.*` を置き換えます。Akari の内部で使ってよいのは、Akari の `api/public-api.json` に載っているものだけです。
- Rust: `src-tauri/`（アプリ本体）、`crates/akari-store`（保存・DPAPI の keep.bin・移行）、`crates/akari-appfill`（ほかのアプリへの入力、UI Automation）。
- 構成: docs/architecture/ARCHITECTURE.md、MODULE-MAP.md。

## 2. 絶対に守ること

1. Akari の `AGENTS.md` §2 の 9 項目（互換性、セキュリティ不変条件、テストを弱めない、失敗を黙って捨てない、秘密をログに出さない、本物の秘密を使わない、依存を足さない、main に直接 push しない、相手のリポジトリへの影響を確かめる）。
2. `vendor/akari` の中のファイルを書き換えない。Akari を変える必要があるなら Akari のリポジトリで変える。
3. Akari の非公開の名前を使わない（`tests/unit/akari-contract.test.mjs` が検出する）。
4. docs/architecture/SECURITY-INVARIANTS.md の D-1〜D-6 を弱めない。
5. `unsafe` には `// SAFETY:` で前提を書く。
6. ほかのアプリへの入力は「入れない側に倒す」（確かめられないときは入れない）。

## 3. 承認が必要な変更

Akari の `AGENTS.md` §3 に加えて:
- 保存先・ファイル形式（`%APPDATA%\Akari\` の各ファイル、`keep.bin` の保護方式）の変更。
- ほかのアプリへの入力の対象を広げる変更（ブラウザ・管理者権限のアプリ・別のユーザーのアプリなど、docs/architecture/THREAT-MODEL.md の「入れない相手」）。
- Tauri の権限（capabilities）・CSP・プラグインの追加。
- `vendor/akari` の固定を、Akari の main に入っていないコミットへ進めること（作業ブランチでの検証は除く）。

## 4. 作業手順（12 ステップ）

1. **読む**: この文書、Akari の AGENTS.md、関係する不変条件と ADR。
2. **範囲を決める**: Rust / JS / Akari のどこを変えるか。Akari の変更が要るなら Akari 側で先に行う。
3. **基準を取る**: `npm test`（Linux でも可）。Rust は Windows で `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
4. **テストを先に書く**: 不具合なら、修正前に失敗するテストを書く（Rust は `#[cfg(test)]`、JS は `tests/unit/*.test.mjs`）。
5. **最小の変更で実装する**: shim と Rust の既存の仕組みを再利用する。
6. **正本を一つに保つ**（§5）。
7. **型**: Rust の型で状態を表す。JS は Akari の型（`shared/types.d.ts`）に合わせる。
8. **ゲートを通す**: CI（`.github/workflows/ci.yml`）の全ジョブ。Windows でしか動かないものは CI の結果を確かめる。
9. **数値を下げない**: clippy の警告 0、`cargo audit` の脆弱性 0、`rustfmt` の差 0。
10. **例外は記録する**: docs/quality/TECHNICAL-DEBT.md に理由・範囲・解消条件を書く。
11. **文書を直す**: 振る舞いが変わったら同じコミットで DEVELOPMENT.md、TESTING.md、docs を直す。
12. **報告する**: 実行した検証と、実行していない検証（Windows 実機の操作、E2E など）を分けて書く。

## 5. 正本の場所

| 規則 | 正本 |
|---|---|
| Akari から使ってよいもの | `vendor/akari/api/public-api.json` |
| 固定している Akari の版 | `vendor/akari` の submodule のコミット（`scripts/build-frontend.mjs` が一致を確かめる） |
| 保存ファイルと keep.bin | `crates/akari-store/src/{file,keep,desktop,migrate}.rs` |
| 入力してよい相手の判定 | `crates/akari-appfill/src/judge.rs` |
| Tauri のコマンドと権限 | `src-tauri/src/commands.rs`, `src-tauri/capabilities/` |
| 書式 | `rustfmt.toml` |

## 6. Akari への影響の確かめ方

- Akari 側の変更を取り込むときは `npm run update-akari`（DEVELOPMENT.md「Akari の取り込み」）。取り込み後に `npm test` と CI。
- CI の `akari-main` ジョブ（参考、週 1 回）が、Akari の最新の main と組み合わせて契約テストを動かします。

## 7. コマンド

```bash
npm ci
npm test                                # JS（shim、契約、ビルドスクリプト）
node scripts/build-frontend.mjs         # dist/ を作る（Rust のビルドの前に必要）
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings   # Windows。Linux では --target x86_64-pc-windows-msvc
cargo test --workspace                  # Windows（Linux では crates だけ）
```

## 8. 引き継ぎ

進行中の作業・決定・残り作業は docs/quality/PROGRESS.md に書きます。
