<div align="center">

# 灯 Akari Desktop

**Akari の灯りを、Windows のデスクトップにも。**
パスワードマネージャー [Akari](https://github.com/YI-WebDev/Akari) の、Windows 11 用デスクトップアプリです。

<p>
  <img alt="Windows 11" src="https://img.shields.io/badge/Windows-11-FF7A45?style=for-the-badge&labelColor=1A1511" />
  <img alt="Tauri 2" src="https://img.shields.io/badge/Tauri-2-FF7A45?style=for-the-badge&labelColor=1A1511" />
  <img alt="Offline" src="https://img.shields.io/badge/Network-offline-FF7A45?style=for-the-badge&labelColor=1A1511" />
</p>

<p>
  <a href="#特徴">特徴</a>
  ·
  <a href="#インストール">インストール</a>
  ·
  <a href="#使い方">使い方</a>
  ·
  <a href="#安全性">安全性</a>
  ·
  <a href="#開発">開発</a>
</p>

</div>

<hr />

> [!NOTE]
> 開発中です。実機で手で確かめることが残っています（[`TESTING.md`](TESTING.md)）。

## 特徴

| 機能 | できること |
| --- | --- |
| **Akari と同じ画面** | 拡張機能の Akari の画面をそのまま使う。保管庫・パスワード作成・診断・認証コード・インポート／エクスポートなど、Akari の機能はすべて使える |
| **ほかのアプリへの入力** | `Ctrl+Shift+F9` で、Windows アプリのログイン欄にユーザー名・パスワード・認証コードを入れる。送信はしない |
| **クイック検索** | `Ctrl+Shift+F8` で、どのアプリからでも検索の小さなウィンドウを出し、パスワード・ユーザー名・認証コードをコピー |
| **常駐** | 通知領域（トレイ）に常駐。ウィンドウを閉じても終了しない。サインイン時の起動も選べる（既定はオフ） |
| **自動ロック** | Akari の自動ロックに加えて、Windows のロック（`Win+L`）・リモートの切断・スリープで、すぐにロック |
| **履歴に残らないコピー** | コピーした秘密は、クリップボードの履歴とクラウドに残さない。設定の秒数（既定 30 秒）がたつと消す |
| **拡張機能から移行** | 初回の画面の「Akari のバックアップから始める」で、拡張機能のバックアップをそのまま取り込む（ゴミ箱の添付と設定も） |
| **ファイルに保存** | 保管庫は `%APPDATA%\Akari\` に保存。書き出しは Windows の保存ダイアログで |
| **表示言語・テーマ** | Akari の設定に従う。画面の「ブラウザ」の文言は「PC」「アプリ」に変わる |

## インストール

配布用のインストーラーは、手元でビルドして作ります（[`DEVELOPMENT.md`](DEVELOPMENT.md) の準備のあと）。

```powershell
npm run build
```

`target\release\bundle\nsis\Akari_<版>_x64-setup.exe` ができます。

- 管理者権限は要りません。今のユーザーにだけ入ります。
- WebView2 Runtime が無い PC では、インストーラーが Microsoft の配布元から取ってきて入れます。
- 署名がないので、開くと Windows SmartScreen の警告が出ます。

## 使い方

### ほかのアプリへの入力

1. 入れたいアプリの入力欄（ユーザー名かパスワード）にカーソルを置く
2. **`Ctrl+Shift+F9`** を押すと、欄の近くに候補が出る
3. 文字を打って絞り込み、`↑` `↓` で選んで `Enter`（またはクリック）
4. Akari が元のウィンドウを前に戻して、値を入れる

- ユーザー名の欄で選ぶと、ユーザー名と、決まればパスワードも入れます。パスワードの欄ではパスワードだけ、認証コードの行ではコードを入れます。
- ロック中なら Akari のロック画面が前に出て、解除すると候補が出ます。
- 入れない相手もあります。確かめられないときは、入れない側に倒します。

| 相手 | 動き |
| --- | --- |
| ブラウザ、アプリの中のウェブページ（Electron のアプリ、Slack・Discord・VS Code のサインインなど） | 入れない。ブラウザでは拡張機能の Akari を使う |
| ストアアプリなど、入力欄を別のプロセスが描いているアプリ | 入れない |
| 管理者として動いているアプリ、応答していないアプリ、値を直接入れられない欄 | 入れない。一覧から**コピー**はできる |
| Akari 自身、別のユーザーのアプリ、UAC の確認画面、読み取り専用の欄 | 入れない |

### クイック検索

1. どのアプリを使っていても、**`Ctrl+Shift+F8`** を押す
2. 文字を打って、タイトル・ユーザー名・サイトで絞り込む
3. `Enter` でパスワード（認証コードの行ではコード）、`Shift+Enter` でユーザー名をコピー
4. 貼り付けたいアプリをクリックすると閉じる（`Esc` か、もう一度 `Ctrl+Shift+F8` でも閉じる）

コピーだけで、入力はしません。前にあるアプリには何も問い合わせません。

### 設定

Akari の設定の「デスクトップ」のページで変えられます。

- ほかのアプリへの入力・クイック検索のオン／オフと、それぞれのキー（2 つは別のキーにする）
- Windows のロック・スリープでロックするか
- サインイン時に起動するか（起動してもウィンドウは出さず、トレイに入る）

## 安全性

- **保管庫の暗号** — Akari と同じ（PBKDF2-SHA256 → AES-256-GCM）。詳しくは [Akari の安全性](https://github.com/YI-WebDev/Akari#安全性)
- **鍵の置き場所** — 解除中の鍵はメモリだけ。自動ロック「しない」のときだけ `keep.bin` に置き、Windows の DPAPI（今のユーザー）で包む
- **候補と検索のウィンドウ** — パスワードも認証コードも渡さない。出てから 0.5 秒は選べない。30 秒たつ・ほかのウィンドウに移る・ロック・スリープで取り消す
- **入力のしかた** — UI Automation で欄に値を直接入れるだけ。キー入力のまねはしない。選んでいるあいだに入力先が変わったら、何も入れない
- **権限** — 管理者としては起動しない。配布用のビルドは、デバッグ用のポートを開かせる `WEBVIEW2_*` の環境変数を消して起動する
- **外部通信なし** — アプリは通信しない。通信するのは、WebView2 Runtime が無いときのインストーラーだけ

## 開発

```powershell
git clone --recurse-submodules https://github.com/YI-WebDev/Akari-Desktop.git
npm install
npm run dev      # デバッグ版を、別の保管庫（%TEMP%\akari-dev）で起動
npm run check    # JS と Rust のテスト、clippy
```

- 準備・コマンド・しくみ・Akari の取り込み・配布 — [`DEVELOPMENT.md`](DEVELOPMENT.md)
- 自動のテスト・テスト用の切り替え・手で確かめること — [`TESTING.md`](TESTING.md)

## まだ無いもの

- 「このアプリに紐付ける」（いまは、どのログインも全体の一覧から選ぶ）
- コピーの案内での `Shift+Enter`（ユーザー名のコピー）
- 候補のウィンドウのアプリのアイコン

## ライセンス

- Akari Desktop は MIT ライセンス
- 画面は [Akari](https://github.com/YI-WebDev/Akari)（MIT）を `vendor/akari` から変えずに読み込んでいる。同梱している第三者のコンポーネントは、それぞれのライセンスに従う（[`vendor/akari/THIRD_PARTY_NOTICES.md`](vendor/akari/THIRD_PARTY_NOTICES.md)）
