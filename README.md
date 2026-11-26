# Akari Desktop

ブラウザ拡張のパスワードマネージャー [Akari（灯）](https://github.com/YI-WebDev/Akari) の、Windows 11 用デスクトップアプリです（Tauri 2＋WebView2）。

- UI は拡張と同じものです。Akari の `extension/src/` を submodule（`vendor/akari`）から変えずに読み込み、`chrome.*` を shim（`desktop/shim/`）で置き換えます。
- いまはフェーズ 2（保存と移行）です。
  - 保管庫は `%APPDATA%\Akari\` にファイルで保存します（`vault.json`、`settings.json`、`backup.json`、`att\<uuid>.json`）。どれも暗号文か平文の設定だけで、書き込みは一時ファイルから置き換えます。
  - 自動ロック「しない」の鍵は `keep.bin` に、Windows の DPAPI（今のユーザー）で包んで置きます。
  - 初回の画面の「Akari のバックアップから始める」で、拡張のバックアップをそのまま取り込めます。
  - 書き出しは Windows の保存ダイアログで保存します。秘密のコピーは、クリップボードの履歴とクラウドに残らない形式を付けます。
  - 上の 2 つ（と初回の入口）は、Akari 側の platform 層（`shared/platform.js`）が要ります。Akari にまだ入っていないので、今は `vendor/akari` に手元の変更を当てて動かしています（下の「既知の制限」）。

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
| `npm run e2e` | WebView2 の E2E。デバッグ版を起動し、Playwright の `connectOverCDP` で Akari の画面を操作します。保存先は一時フォルダ（デバッグ版だけが読む `AKARI_DESKTOP_DATA_DIR`）です。既定は目立たないモードで、窓を画面の外に出し、前に出さず、タスクバーにも出しません（デバッグ版だけが読む `AKARI_DESKTOP_E2E_QUIET`）。窓を前に出す必要がある F5 のテストと、必ず前に出る保存ダイアログのテストは、このモードでは飛ばします。クリップボードを書き換えますが、終わったら元の文字を戻します（文字以外は戻せません）。ほかの Akari Desktop を閉じてから動かしてください（単一インスタンス） |
| `npm run e2e:visible` | 同じ E2E を、窓を画面に出して前に出す形で動かします。F5 と保存ダイアログのテストも含めて、すべてのテストを流します |

## Akari の更新を取り込む

```powershell
node scripts/update-akari.mjs origin/main
```

submodule を進めて、変わったファイルと見直す場所を出します。コミットはしません。ビルドとテストを通してから、`vendor/akari` をコミットしてください。

## 使っている Tauri のプラグインとその理由

| プラグイン | 理由 |
|---|---|
| single-instance 2.5.5 | 2 つ目の起動で、前からある窓を前に出すため（要件）。JS の API はありません |
| window-state 2.5.0 | 窓の大きさ・位置・最大化を覚えるため（要件）。表示中かどうかは覚えません。Rust の側からだけ使い、JS には権限を与えていません |
| dialog 2.8.4 | 書き出しの保存ダイアログを Rust から出すため。保存先は利用者がダイアログで選び、JS はパスを渡せません。JS には権限を与えていません |
| opener 2.7.3 | 外部のリンク（http / https だけ）を既定のブラウザで開くため。Rust の側からだけ使い、JS には権限を与えていません |

本体は `tauri` 2.12.7 です。CVE-2026-42184（GHSA-7gmj-67g7-phm9）は 2.11.1 で直っているので、2.11.1 以上が必須です。

## 設計の文書

`docs/` の設計文書（ARCHITECTURE、UI-SHARING、upstream-changes、APP-FILL）は、手元だけに置いています（`.gitignore`）。

## 既知の制限（フェーズ 2）

- platform 層（Akari の upstream 変更 U1）は、Akari の別の作業ツリーで作ってあり、まだ Akari に入っていません。`vendor/akari` には、その変更をコミットせずに当てています。この状態では厳しいビルド（`node scripts/build-frontend.mjs`）は止まり、`--allow-dirty` のビルドだけが通ります。Akari に入ったら submodule をその commit に進めます。
- 新しく足したデスクトップの文言（初回の移行の画面）は、Akari の i18n に入るまで画面の中に日本語と英語を持っています。

## 配布について

署名のないインストーラーを開くと、Windows SmartScreen の警告が出ます。
