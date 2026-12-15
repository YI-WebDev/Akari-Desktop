# ベースライン（Akari Desktop）

作業開始時と現在の値は Akari の `docs/quality/BASELINE.md`「Akari Desktop」の表にまとめています（両製品を同じ時点で比べるため）。
ここには Desktop だけの補足を書きます。

- 作業開始時の固定: Akari `471314c`（main、PR #37 のマージ）。
- 作業開始時の未測定: Windows での JS テスト、リリースビルド、cargo audit（実行すると脆弱性 4 件）、E2E、実機の操作。
- 79d186a 時点の固定は Akari の作業ブランチの 187f759。当時の [Windows CI](https://github.com/YI-WebDev/Akari-Desktop/actions/runs/48972443361) は Win32 結合テストで停止し、リリースビルドは未実施。現在の固定は `git submodule status vendor/akari` で確認する。
