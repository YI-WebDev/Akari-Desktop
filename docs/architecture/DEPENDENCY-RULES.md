# 依存の規則（Akari Desktop）

- **Desktop → Akari**: Akari の `api/public-api.json` に載ったものだけ。`vendor/akari` は submodule で固定し、`npm run update-akari` でだけ進める。
- **Akari → Desktop**: なし。違いは `__akariPlatform` と shim で吸収する。
- **ページ → Rust**: Tauri のコマンドだけ（`src-tauri/src/commands.rs`、`appfill_commands.rs`）。プラグインの JS API は使わない（DEVELOPMENT.md「Tauri のプラグイン」）。
- **src-tauri → crates**: `akari-store` と `akari-appfill` は互いに依存しない。OS に触れる部分は `akari-appfill/src/win/` と `ports.rs` の差し替え口の向こうに置き、判定はテストで偽物（`fakes.rs`）に差し替える。
- **外部のクレート・npm パッケージ**: 足すときは理由・保守状況・ライセンスを書く。Tauri 本体は CVE-2026-42184 の修正のため 2.11.1 以上（DEVELOPMENT.md）。`Cargo.lock` はコミットし、CI は `--locked` でビルドする。
