# 開発

Akari Desktop の開発の準備、コマンド、しくみ、Akari の取り込み、配布をまとめています。テストは [`TESTING.md`](TESTING.md) にあります。

- [準備](#準備windows-11powershell)
- [npm のコマンド](#npm-のコマンド)
- [しくみ](#しくみ)
- [Akari の取り込み](#akari-の取り込み)
- [Tauri のプラグイン](#tauri-のプラグイン)
- [配布](#配布)

## 準備（Windows 11、PowerShell）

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

3. **リポジトリと submodule を取ってくる。** submodule を後から足すときは `git submodule update --init`。

   ```powershell
   git clone --recurse-submodules https://github.com/YI-WebDev/Akari-Desktop.git
   ```

4. **依存を入れて起動する。**

   ```powershell
   npm install
   npm run dev
   ```

> [!TIP]
> Git Bash から `cargo` を動かすと、Git 付属の `link` が MSVC のリンカーより先に見つかって、ビルドに失敗することがあります。そのときは PowerShell から動かしてください。

## npm のコマンド

| コマンド | 中身 |
| --- | --- |
| `npm run dev` | デバッグ版をビルドして起動。保管庫は `%TEMP%\akari-dev` に別に作り、本物の `%APPDATA%\Akari` は読まない。サインイン時の起動も、テスト用のキー（`HKCU\Software\Akari-Desktop-Test\dev\Run`）に書く。トレイの「終了」まで戻らない |
| `npm run dev -- --fresh` | 同じ。先に `%TEMP%\akari-dev` を空にする（新しい保管庫から始める） |
| `npm run dev:real` | 本物の保管庫（`%APPDATA%\Akari`）でデバッグ版を起動。サインイン時の起動も本物の `Run` に書くので、オンにするとインストールした版の値を置き換える |
| `npm run build` | インストーラーを作る（[配布](#配布)） |
| `npm run testapp` | 手の確認に使う Win32 のテスト用アプリ（ログイン欄があるだけ）を起動 |
| `npm test` | JS のテスト |
| `npm run test:rust` | Rust のテスト（`cargo test --workspace`） |
| `npm run lint` | `cargo clippy`。警告があれば失敗 |
| `npm run check` | 上の 3 つを続けて動かす |
| `npm run e2e`／`npm run e2e:visible` | WebView2 の E2E（[`TESTING.md`](TESTING.md)） |
| `npm run update-akari` | Akari の版を進める（[Akari の取り込み](#akari-の取り込み)） |

- `npm run dev` は、作業中のファイル（コミットしていないものも）で画面を組み立てます。インストーラーは、コミットしたファイルだけで組み立てます。
- `npm run dev` と `dev:real` は、ほかの Akari Desktop が動いていると止まります（2 つ目の起動は、動いている方を前に出すだけなので）。シェルに残ったテスト用の `AKARI_DESKTOP_*` は、アプリに渡しません。
- `tauri dev` は使いません。`devUrl` が無いと Tauri の CLI が `dist/` を自分の localhost のサーバーから出しますが、アプリは自分のページ（`https://tauri.localhost`）しか開かないためです。

## しくみ

### 画面

- 画面は Akari の `extension/src/` を、submodule（`vendor/akari`）から変えずに読み込みます。`chrome.*` は shim（`desktop/shim/`）で置き換えます。
- 書き出し・コピー・初回の「Akari のバックアップから始める」・設定の「デスクトップ」のページ・ロック画面の一文は、Akari 側の platform 層（`shared/platform.js`）を使います。

### 保存

- 保管庫は `%APPDATA%\Akari\` にファイルで保存します（`vault.json`、`settings.json`、`backup.json`、`att\<uuid>.json`）。どれも暗号文か平文の設定だけで、書き込みは一時ファイルから置き換えます。
- デスクトップだけの設定は `desktop.json` に置きます。
- 自動ロック「しない」の鍵は `keep.bin` に、Windows の DPAPI（今のユーザー）で包んで置きます。
- ロック時に削除できなかった鍵の失効は、同じフォルダーの `keep.revoked` で記録します。鍵や保管庫の内容は含みません。失効中は起動時・鍵の取得時・終了時に加え、常駐中も約 1 分ごとに削除を再試行します。通常の保存データの変換は不要です。旧版へ戻す前にはアプリを終了し、`keep.bin` が残っていないことを確認します。
- 初回の移行では、ゴミ箱の添付と設定も引き継ぎます。自動ロック「しない」だけは引き継がず、15 分にして画面で知らせます。

### 常駐

- トレイのメニューは「開く／ロック／終了」で、左クリックは「開く」です。文言は Akari の言語の設定に合わせます。
- ウィンドウを閉じても終了しません。終了は、トレイの「終了」からだけです。「終了」はロックしてから終わります（自動ロックが「しない」のときは `keep.bin` を残します）。
- ロックしていてウィンドウが隠れているときは、ウィンドウごと破棄して、WebView2 のプロセスを 0 にします。開き直すと、ロック画面から始まります。
  - マスターパスワードがある場合、「ロックしている」は、解除中の鍵がメモリに無く、有効な `keep.bin` も無いことです。
  - 解除中に隠したときは、いまは WebView を残します（開き直しが速い。メモリの使い方を測ってから見直します）。
- ロックの合図にページが 2 秒以内に応えないときは、Rust がロックを済ませて、ページを作り直します。
- Windows のロック（`Win+L`）、リモートの切断、スリープでは、ページを待たずにすぐロックします（設定で切れます。自動ロックが「しない」のときはロックしません）。
- サインイン時の起動は、`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` の値 `Akari` に `"<exe のパス>" --minimized` を書くだけです。状態はレジストリだけに置きます。`--minimized` で起動すると、ウィンドウも WebView も作りません。アンインストールすると、この値を消します。
- 起動のときに、管理者として実行されていないこと・WebView2 Runtime があることを確かめます。だめなときは、メッセージを出して終わります。
- 右クリックのメニューは、入力欄と選んだ文字の上でだけ出し、切り取り・コピー・貼り付け・すべて選択だけにしています。

### ほかのアプリへの入力

- 入れる方法は、UI Automation で欄に値を直接入れる方法だけです。キーを打ったことにする方法は使いません。対象を確かめられないときは、入れない側に倒します。
- ユーザー名の欄で選ぶと、ユーザー名を入れ、パスワードの欄が 1 つに決まればパスワードも入れます。決まらないとき（新規登録の画面など）は、パスワードの欄でもう一度同じ操作をします。
- 候補は出てから 0.5 秒たつまで選べません。30 秒選ばないと閉じ、ほかのウィンドウを押しても閉じます。ロック中は Akari のロック画面が前に出て、解除すると候補が出ます（90 秒以内）。
- 候補のウィンドウは、上のアプリ名の部分か、下のキーの案内の部分をつかんで動かせます。
- 選んでいるあいだに入力先が変わったら（別の欄にカーソルが移った、別のウィンドウが前に出た、など）、何も入れずに止めます。

入力しない相手と、その理由:

| 相手 | 動き | 理由 |
| --- | --- | --- |
| ブラウザ（Chrome、Edge、Firefox など） | 入れない。案内だけ | ページの出どころを確かめられないため |
| アプリの中のウェブページ（Electron のアプリ、WebView2 を埋め込んだアプリ） | 入れない。案内だけ | 同じ理由。アプリに同梱されたローカルの画面（`file:`）だけは入れる |
| ストアアプリ（UWP）など、入力欄を別のプロセスが描いているアプリ | 入れない。案内だけ | 入力欄の持ち主を、前面のアプリと結び付けられないため |
| 管理者として動いているアプリ、権限を確かめられないアプリ | 入れない。一覧からコピーはできる | 高い権限のアプリには触らない |
| 応答していないアプリ、値を直接入れる方法に対応していない欄 | 入れない。一覧からコピーはできる | 入れたかどうかを確かめられないため |
| Akari 自身、別のユーザーのアプリ、UAC の確認画面、入力欄でない場所、無効・読み取り専用の欄 | 入れない。案内だけ | — |

### クイック検索

- 候補と同じウィンドウを、入力先のない「コピーだけの候補」として出します。守りは候補と同じです（0.5 秒、出てから 30 秒（コピーしたあとも数える）、ほかのウィンドウ・ロック・スリープで閉じる）。
- 一覧は保管庫のログイン全部（最近使った順）です。アプリへの紐付けは見ません。パスワードの無いログインでは、`Enter` でユーザー名をコピーします。
- 前にあるアプリのウィンドウは、モニターを決めるのに位置を見るだけです。
- ロック中は「検索するには、ロックを解除してください」とロック画面に出て、解除すると検索が出ます（90 秒以内）。
- 候補が出ているあいだは検索のキーは何もしません。検索が出ているあいだの `Ctrl+Shift+F9` も同じです。
- 2 つのショートカットは同じキーにできません。古い版で入力のキーを `Ctrl+Shift+F8` にしていたときは、検索のキーは登録せず、設定のページで知らせます。
- ほかのアプリへの入力がオフでもクイック検索がオンなら、最初に検索を使ったときから、UI Automation の作業スレッドが起動したままになります。
- UI Automation の最後の利用者が終了するときは、待機中のスレッドが要素を解放して COM の後片付けを終えるまで最大 1 秒待ちます。応答期限を過ぎて切り離したスレッドは待ちません。

### ショートカット

- キーは、Ctrl か Alt と F1〜F11・F13〜F24、または Ctrl+Shift か Shift+Alt と英字・数字の組み合わせだけです（`Alt+F4` のように Windows やアプリがよく使うキーは選べません）。
- 新しいキーは登録してから保存します。ほかのアプリが使っていて登録できないときは保存せず、前のキーが残ります。

### 文言

- デスクトップだけの画面の文言（初回の移行、設定の「デスクトップ」のページ、候補・検索のウィンドウの理由と結果）は、画面の中に日本語と英語を持っています。

### 設計の文書

- 開発ルールは [AGENTS.md](AGENTS.md)、設計・不変条件・品質ゲートは `docs/architecture/`、`docs/development/`、`docs/operations/`、`docs/quality/` にあります（リポジトリで管理）。
- `docs/` 直下の設計文書（ARCHITECTURE、UI-SHARING、upstream-changes、APP-FILL）は、手元だけに置いています（`.gitignore`）。コードのコメントがそれらを参照している点は docs/quality/TECHNICAL-DEBT.md の D-DESK-5 です。

## Akari の取り込み

```powershell
node scripts/update-akari.mjs origin/main
```

submodule を進めて、変わったファイルと見直す場所を出します。コミットはしません。ビルドとテストを通してから、`vendor/akari` をコミットしてください。

- `vendor/akari` は Akari の main にマージされたコミットに固定します。[Akari PR #40](https://github.com/YI-WebDev/Akari/pull/40) から、メニューの「セキュリティダッシュボード」でパスワード診断を開けます。
- パスワード診断の「2FA を追加」で Enter を押し続けても、編集画面に移った直後にアイテムを保存しません。キーを離してから押し直す操作は従来どおりです。
- インポートの「ZIPを選ぶ」から、他のアプリで書き出した ZIP を展開せずに選べます。確認画面の「対象外の添付ファイルを確認」を開くと、保存する前にファイル名と除外理由が分かります。
- 対応形式、重複参照の扱い、容量の上限は [Akari の手順](https://github.com/YI-WebDev/Akari/blob/e42798eacd301005b100b3fe2132c9919a5864f0/README.md#他のアプリから添付ファイルごと取り込む)を参照してください。Desktop では通常の添付と同じく、暗号化したファイルを `att/` に保存します。
- 固定先を更新したら、`git add vendor/akari` で新しい参照先を記録してから `npm run build:frontend` を実行します。ビルドはインデックスとサブモジュールの先端が一致するか確認します。
- #36 の候補ウィンドウ用の部品のうち、`Shift+Enter` はクイック検索でだけ使っています。紐付けのチェックボックスは、まだ使っていません。

## Tauri のプラグイン

| プラグイン | 理由 |
| --- | --- |
| single-instance 2.5.5 | 2 つ目の起動で、前からある窓を前に出すため。JS の API はない |
| window-state 2.5.0 | 窓の大きさ・位置・最大化を覚えるため。表示中かどうかは覚えない。Rust からだけ使う |
| dialog 2.8.4 | 書き出しの保存ダイアログを Rust から出すため。保存先は利用者がダイアログで選び、JS はパスを渡せない |
| opener 2.7.3 | 外部のリンク（http / https だけ）を既定のブラウザで開くため。Rust からだけ使う |
| global-shortcut 2.4.1 | ほかのアプリへの入力とクイック検索のショートカットを登録するため。Rust からだけ使う |

- どのプラグインも、JS には権限を与えていません。
- トレイは Tauri 本体の機能（`tray-icon`）です。サインイン時の起動とクリップボードは、プラグインを使わずに自前で書いています（HKCU だけに書くため、秘密を履歴に残さない形式を付けるため）。
- 本体は `tauri` 2.12.7 です。CVE-2026-42184（GHSA-7gmj-67g7-phm9）は 2.11.1 で直っているので、2.11.1 以上が必須です。

## 配布

インストーラーは NSIS で作ります（Tauri の標準）。

```powershell
npm run build
```

- できるもの: `target\release\bundle\nsis\Akari_<版>_x64-setup.exe`
- 画面のファイルは、`desktop/` のうちコミットしたものだけを使います。`desktop/` にコミットしていない変更や新しいファイルがあると、ビルドはそこで止まります。`.gitignore` で無視したファイルは入りません。
- 入れた版は、本物の `%APPDATA%\Akari` を使います（`AKARI_DESKTOP_DATA_DIR` は読みません）。
- 管理者権限は要りません。今のユーザーにだけ入れます（`installMode` は `currentUser`）。
- 自動の更新はありません。新しいインストーラーを手で入れると、古い版を消してから入れるので、サインイン時の起動はオフに戻ります。オンにし直してください（`src-tauri/windows/hooks.nsh`）。
- インストーラーの画面は英語と日本語です。Windows の表示言語で決まります。
- WebView2 Runtime が無い PC では、インストーラーが Microsoft の配布元から取ってきて入れます（`downloadBootstrapper`）。
- 配布用のビルドは、起動のときに `WEBVIEW2_*` の環境変数を自分のプロセスから消します（デバッグ用のポートを開かせないため）。
- 初めてビルドするときは、Tauri が NSIS 本体を GitHub（tauri-apps）から取ってきます。
- 署名のないインストーラーを開くと、Windows SmartScreen の警告が出ます。
