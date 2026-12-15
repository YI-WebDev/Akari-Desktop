# 技術的負債の台帳（Akari Desktop）

Akari と共通の負債は Akari の `docs/quality/TECHNICAL-DEBT.md` にもあります。`tests/unit/agents-doc.test.mjs` が、ここに無い負債 ID の引用を検出します。

| ID | 内容 | 範囲 | 理由 | 解消条件 | 優先度 |
|---|---|---|---|---|---|
| D-CI-1 | Actions をメジャー版（`@v4`）で参照 | `.github/workflows/ci.yml` | GitHub 自身の actions に限定 | SHA に固定して更新を自動化 | 中 |
| D-DESK-1 | 失効印の未対応版や保存先が変更をすべて拒む場合には、削除できなかった鍵を再起動後に使うおそれ | `crates/akari-store/src/keep.rs` | 対応版は `keep.revoked` で失効を記録し削除を再試行する | 保存先の障害を解消し、旧版に戻す前に `keep.bin` の削除を確認する | 中 |
| D-DESK-2 | Windows 専用のテスト（DPAPI、削除失敗、1 件の JS テスト）は Windows CI でしか動かない | テスト | Linux で実行できない | Windows CI の結果を毎回確かめる | 低 |
| D-DESK-3 | `isNewer()` が `details.newer` に加えて `e.newer` とメッセージの正規表現を見ている | `desktop/views/restore-core.js` | 古い Akari を固定していた期間の互換 | `details.newer` を持つ Akari が main に入り、それに固定した後で正規表現を消す | 低 |
| D-DESK-4 | `unsafe` のうち約 15 か所に `// SAFETY:` の説明が無い（監査の P3-10） | `crates/akari-appfill/src/win/*`, `signer.rs` | 既存のコード | 説明を書き、`clippy::undocumented_unsafe_blocks` を有効にする | 中 |
| D-DESK-5 | コードのコメントが、リポジトリに無い手元の設計文書（docs 直下の ARCHITECTURE.md、UI-SHARING.md、APP-FILL.md、upstream-changes.md）を約 100 か所で参照している | Rust・JS のコメント | 所有者の手元にだけある文書。この作業では中身を確かめられない | 所有者がそれらを `docs/architecture/` に入れるか、参照を差し替える | 中 |
| D-DESK-6 | E2E（`npm run e2e`）が CI に無い | `scripts/e2e.mjs` | Windows のデスクトップ操作が要る | windows-latest で動くか確かめ、CI に入れる | 中 |
| D-DESK-7 | Win32 結合テストには標準ユーザーの実行環境が必要 | Windows CI | 管理者からの入力を拒むため 22 件失敗（D-6）。標準ユーザーで全件成功の表示後に異常終了した例もある（実行 49551426079） | GitHub ホストで `scripts/run-ci-test.ps1` を使い、テストの終了コードと後続のビルドを確認する | 高 |
| D-DEP-1 | `cargo audit` の警告 6 件（保守終了 5 件、`glib` 0.18.5 の安全性に関する [RUSTSEC-2024-0429](https://rustsec.org/advisories/RUSTSEC-2024-0429.html) 1 件） | `Cargo.lock` | 6 件とも Windows 向けの依存ツリーには含まれない | 依存更新時に警告の解消と対象環境を再確認する | 低 |
