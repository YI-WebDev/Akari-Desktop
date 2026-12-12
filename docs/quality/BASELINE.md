# ベースライン（Akari Desktop）

作業開始時と現在の値は Akari の `docs/quality/BASELINE.md`「Akari Desktop」の表にまとめています（両製品を同じ時点で比べるため）。
ここには Desktop だけの補足を書きます。

- 作業開始時の固定: Akari `471314c`（main、PR #37 のマージ）。
- 作業開始時の未測定: Windows での JS テスト、リリースビルド、cargo audit（実行すると脆弱性 4 件）、E2E、実機の操作。
- 現在の固定: Akari の作業ブランチのコミット（PROGRESS.md）。Akari の main に入ったら main のコミットに固定し直す。
