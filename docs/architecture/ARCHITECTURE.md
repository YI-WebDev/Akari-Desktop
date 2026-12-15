# アーキテクチャ（Akari Desktop）

```
 ┌──────────── WebView2（https://tauri.localhost） ────────────┐   ┌──── 候補・検索のウィンドウ（picker） ────┐
 │ vendor/akari/extension/src（popup・background を変えずに）   │   │ desktop/picker/ ＋ Akari の menuView    │
 │ desktop/shim/chrome.js  … chrome.* の置き換え                 │   │  （__akariMenuView, __akariShadowUi）     │
 │ desktop/shim/services.js … Akari の service worker の読み込み │   └──────────────┬───────────────────────────┘
 │ desktop/views/           … 復元・設定のデスクトップ部分        │                  │
 └──────────────┬───────────────────────────────────────────────┘                  │
                │ Tauri IPC（desktop/shim/ipc.js → src-tauri/src/commands.rs）     │
                ▼                                                                    ▼
 ┌──────────────────────── src-tauri（Rust） ─────────────────────────────────────────────────┐
 │ commands / session / lifecycle / tray / window / shortcut / session_watch / clipboard      │
 │ appfill_commands / picker / relay                                                          │
 └──────┬───────────────────────────────────────────────┬────────────────────────────────────┘
        ▼                                               ▼
 crates/akari-store                               crates/akari-appfill
 （%APPDATA%\Akari\ のファイル、keep.bin、移行）      （判定・照合・入力。win/ が UI Automation と Win32）
```

- **Akari の処理はそのまま動く**: 保管庫の暗号・データ形式・検証・画面は Akari のコード。Desktop は保存先（Rust のファイル）と
  OS との接点（トレイ、ショートカット、ほかのアプリへの入力）を受け持つ（Akari の ADR 0003）。
- **境界**: (1) ページ ↔ Rust（Tauri のコマンドだけ。プラグインの権限はページに与えない）、(2) Akari ↔ Desktop（`api/public-api.json`）、
  (3) Desktop ↔ ほかのアプリ（入力は判定を通ったものだけ、D-2〜D-4）。
- **ロック**: ページのロックを待ち、2 秒で応えなければ Rust が済ませる。WebView はロック中に隠れていれば破棄する。

詳しい動き（画面、保存、常駐、入力、クイック検索、ショートカット）は [DEVELOPMENT.md](../../DEVELOPMENT.md)「しくみ」に書いています（その文書が正本）。
