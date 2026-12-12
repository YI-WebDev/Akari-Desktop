# 作業の記録と引き継ぎ（Akari Desktop）

全体の記録は Akari の `docs/quality/PROGRESS.md` と `FINAL-ASSESSMENT.md` にあります（両製品の最終評価を 1 つにまとめた）。

## 2026-12（ブランチ `claude/brave-galileo-gapzsj`）

| コミット | 内容 |
|---|---|
| 564fb5b | keep.bin の削除失敗を成功扱いしない（再試行と失効、テスト 5 件） |
| ff9337c | Akari の公開 API だけを使い、契約テストで検査。`details.newer` に対応 |
| 2e2e960 | rustfmt（整形だけ） |
| 3d75123 | Windows CI |
| 59beeee | RustSec 4 件（serde_json、cookie）を修正。取り下げられた版を更新 |
| bcdf832 | CI の改行設定 |
| （このコミット） | AGENTS.md・CLAUDE.md・docs 一式、文書の整合テスト、`vendor/akari` を Akari の 187f759 に進める |

## 残っていること

ROADMAP.md の表。特に、`vendor/akari` は Akari の作業ブランチのコミットに固定しているので、Akari の main に入った後で固定し直すこと。
