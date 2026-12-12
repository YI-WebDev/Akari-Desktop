# アーキテクチャ規則（Akari Desktop、機械で検査するもの）

| 規則 | 検査 | CI ジョブ |
|---|---|---|
| Akari から使うのは公開 API の名前・グローバル・menuView の引数・ストレージのメソッドだけ | `tests/unit/akari-contract.test.mjs` | js |
| Akari の保存キー・アラーム名を Desktop が全部扱える | `tests/unit/contracts.test.mjs` | js |
| `vendor/akari` は記録したコミットに固定され、書き換えられていない。`dist/` は Akari をそのまま写し、popup.html に 2 行足すだけ | `scripts/build-frontend.mjs`、`tests/unit/build-frontend.test.mjs` | js, rust |
| リリースビルドに、コミットしていない `desktop/` のファイルを入れない | `build-frontend.test.mjs` | js |
| `services.js` は Desktop で動くサービスだけを読み込む | `build-frontend.test.mjs` | js |
| Desktop の JS で `innerHTML` とインラインのスタイルを使わない | `build-frontend.test.mjs` | js |
| Rust の書式 | `cargo fmt --all --check`（`rustfmt.toml`） | rust |
| Rust の lint（警告 0） | `cargo clippy --workspace --all-targets -- -D warnings` | rust |
| 依存の脆弱性 | `npm audit`、`cargo audit`（許可した警告は D-DEP-1） | audit |
| 文書の整合（CLAUDE.md が AGENTS.md を指す、文書のパスが存在する、負債 ID が台帳にある） | `tests/unit/agents-doc.test.mjs` | js |

Akari 側の層の規則（Akari の `ARCHITECTURE-RULES.md`）は `vendor/akari` の中身に対して Akari の CI が守ります。

## 検出の確認

非公開のモジュールの import と、非公開のグローバルのメンバーの使用をわざと入れ、`akari-contract.test.mjs` が落ちることを確かめた（ff9337c の作業中）。
