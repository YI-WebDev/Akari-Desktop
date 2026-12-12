# 技術的負債の台帳（Akari Desktop）

Akari と共通の負債は Akari の `docs/quality/TECHNICAL-DEBT.md` にもあります。`tests/unit/agents-doc.test.mjs` が、ここに無い負債 ID の引用を検出します。

| ID | 内容 | 範囲 | 理由 | 解消条件 | 優先度 |
|---|---|---|---|---|---|
| D-CI-1 | Actions をメジャー版（`@v4`）で参照 | `.github/workflows/ci.yml` | GitHub 自身の actions に限定 | SHA に固定して更新を自動化 | 中 |
| D-DESK-1 | `keep.bin` を消せず失効させた状態が、アプリの再起動で失われる | `crates/akari-store/src/keep.rs` | 失効の永続化は同じ削除失敗の問題を持つ | 設計を決める（承認が必要） | 中 |
| D-DESK-2 | Windows 専用のテスト（DPAPI、削除失敗、1 件の JS テスト）は Windows CI でしか動かない | テスト | Linux で実行できない | Windows CI の結果を毎回確かめる | 低 |
| D-DESK-3 | `isNewer()` が `details.newer` に加えて `e.newer` とメッセージの正規表現を見ている | `desktop/views/restore-core.js` | 古い Akari を固定していた期間の互換 | `details.newer` を持つ Akari が main に入り、それに固定した後で正規表現を消す | 低 |
| D-DESK-4 | `unsafe` のうち約 15 か所に `// SAFETY:` の説明が無い（監査の P3-10） | `crates/akari-appfill/src/win/*`, `signer.rs` | 既存のコード | 説明を書き、`clippy::undocumented_unsafe_blocks` を有効にする | 中 |
| D-DESK-5 | コードのコメントが、リポジトリに無い手元の設計文書（docs 直下の ARCHITECTURE.md、UI-SHARING.md、APP-FILL.md、upstream-changes.md）を約 100 か所で参照している | Rust・JS のコメント | 所有者の手元にだけある文書。この作業では中身を確かめられない | 所有者がそれらを `docs/architecture/` に入れるか、参照を差し替える | 中 |
| D-DESK-6 | E2E（`npm run e2e`）が CI に無い | `scripts/e2e.mjs` | Windows のデスクトップ操作が要る | windows-latest で動くか確かめ、CI に入れる | 中 |
| D-DESK-7 | CI の rust ジョブで `akari-appfill` の結合テスト（`crates/akari-appfill/tests/win32_app.rs`）が 22 件失敗し、その後ステップが止まる | Windows CI | GitHub の Windows 実行環境は管理者で動き、入力側は管理者からの入力を設計上断る（D-6）ため `SelfElevated` で失敗する（実行 48969867843）。テストの範囲を変えるかは所有者の判断（未変更） | 管理者でない実行環境を用意する、または結合テストを CI から外すことを所有者が決める | 高 |
| D-DEP-1 | `cargo audit` で許可した警告 6 件（保守されていない・取り下げられたクレート。脆弱性ではない） | `Cargo.lock` | Tauri の依存の奥 | Tauri の更新で消えたら許可を外す | 低 |
