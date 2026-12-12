# 開発環境

正本は [DEVELOPMENT.md](../../DEVELOPMENT.md)「準備（Windows 11、PowerShell）」です。ここには Linux での部分的な作業だけを書きます。

- Linux では `npm test`（JS）と、`crates/` の Rust テストの一部が動く。`src-tauri` は Windows 専用の依存があるのでビルドできない。
- clippy は `rustup target add x86_64-pc-windows-msvc` のうえで、先に `node scripts/build-frontend.mjs` で `dist/` を作り、
  `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` で確かめられる。
- Windows でしか動かない検証（DPAPI、UI Automation、リリースビルド、E2E）は CI（windows-latest）か実機で行う。
