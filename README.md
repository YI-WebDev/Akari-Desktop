# Akari Desktop

ブラウザ拡張のパスワードマネージャー [Akari（灯）](https://github.com/YI-WebDev/Akari) の、Windows 11 用デスクトップアプリです（Tauri 2＋WebView2）。

- UI は拡張と同じものです。Akari の `extension/src/` を submodule（`vendor/akari`）から変えずに読み込み、`chrome.*` を shim（`desktop/shim/`）で置き換えます。
- いまはフェーズ 1（骨組み）です。
  - 保存先はメモリだけなので、アプリを終了すると保管庫は消えます。
  - ファイルへの保存、移行、保存ダイアログは、フェーズ 2 で入れます。

## 開発を始める（Windows 11、PowerShell）

管理者権限が要るのは、1 の Visual Studio Build Tools だけです（UAC の確認が出ます）。

1. **Rust、Node.js、Visual Studio Build Tools を入れる。** Build Tools には「C++ によるデスクトップ開発」が要ります。

   ```powershell
   winget install --id Rustlang.Rustup
   winget install --id OpenJS.NodeJS.LTS
   winget install --id Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   ```

2. **WebView2 Runtime が入っているか確かめる。** Windows 11 には含まれますが、入っていない端末もあります。版番号が出れば入っています。

   ```powershell
   (Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' -ErrorAction SilentlyContinue).pv
   ```

3. **リポジトリと submodule を取ってくる。**

   ```powershell
   git clone --recurse-submodules <このリポジトリの URL>
   ```

   取ってきたあとに submodule を足すときは、次を実行します。

   ```powershell
   git submodule update --init
   ```

4. **依存を入れて起動する。**

   ```powershell
   npm install
   npm run tauri dev
   ```

Git Bash から `cargo` を動かすと、Git 付属の `link` が MSVC のリンカーより先に見つかって、ビルドに失敗することがあります。そのときは PowerShell から動かしてください。

## テスト

| コマンド | 中身 |
|---|---|
| `npm test` | JS のテスト。ビルドの差し込み、desktop.css の禁止事項、shim。shim のテストは、偽の Tauri の上で本物の vault-service を動かします |
| `cargo test --workspace` | Rust のテスト。保存のキーの許可リストと上限、session、自動ロックのタイマー、URL の検査 |
| `npm run e2e` | WebView2 の E2E。デバッグ版を起動し、Playwright の `connectOverCDP` で Akari の画面を操作します |

## Akari の更新を取り込む

```powershell
node scripts/update-akari.mjs origin/main
```

submodule を進めて、変わったファイルと見直す場所を出します。コミットはしません。ビルドとテストを通してから、`vendor/akari` をコミットしてください。

## 使っている Tauri のプラグインとその理由

| プラグイン | 理由 |
|---|---|
| opener 2.7.3 | 外部のリンク（http / https だけ）を既定のブラウザで開くため。Rust の側からだけ使い、JS には権限を与えていません |

本体は `tauri` 2.12.7 です。CVE-2026-42184（GHSA-7gmj-67g7-phm9）は 2.11.1 で直っているので、2.11.1 以上が必須です。

## 設計の文書

`docs/` の設計文書（ARCHITECTURE、UI-SHARING、upstream-changes、APP-FILL）は、手元だけに置いています（`.gitignore`）。

## 配布について

署名のないインストーラーを開くと、Windows SmartScreen の警告が出ます。
