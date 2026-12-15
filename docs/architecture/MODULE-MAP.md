# モジュール一覧（Akari Desktop）

## src-tauri/src（アプリ本体）

| ファイル | 役割 |
|---|---|
| `main.rs` | 起動、プラグイン、状態の組み立て |
| `startup.rs` | 管理者権限と WebView2 Runtime の確認（D-6） |
| `commands.rs` | ページから呼ばれる Tauri コマンド（保存、keep.bin、ロック） |
| `session.rs`, `session_watch.rs` | 解除中の鍵とロック、Windows のロック・切断・スリープの検知（D-5） |
| `lifecycle.rs`, `window.rs`, `tray.rs` | ウィンドウと WebView の生成・破棄、トレイ |
| `alarms.rs` | `chrome.alarms` の代わり |
| `clipboard.rs` | クリップボード（履歴に残さない形式） |
| `shortcut.rs`, `autostart.rs`, `lang.rs` | ショートカット、サインイン時の起動、言語 |
| `appfill.rs`, `appfill_commands.rs`, `picker.rs`, `relay.rs` | ほかのアプリへの入力とクイック検索の橋渡し |
| `testenv.rs` | テスト用の切り替え（TESTING.md） |

## crates/akari-store

| ファイル | 役割 |
|---|---|
| `file.rs` | `%APPDATA%\Akari\` のファイルの読み書き（一時ファイルから置き換え） |
| `keep.rs` | DPAPI の `keep.bin`、削除の再試行と失効（D-1） |
| `desktop.rs` | デスクトップだけの設定（`desktop.json`） |
| `migrate.rs` | ブラウザ拡張機能からの初回の移行 |

## crates/akari-appfill

| ファイル | 役割 |
|---|---|
| `judge.rs` | 入力してよい相手かの判定（D-2, D-4） |
| `coordinator.rs` | 候補の表示から入力までの流れと ticket（D-3） |
| `recheck.rs`, `snapshot.rs`, `ticket.rs` | 入力直前の照合 |
| `matching.rs`, `field.rs`, `browser.rs`, `web.rs` | 欄と保存済みログインの対応、ブラウザ・ウェブの判定 |
| `engine.rs`, `ports.rs`, `fakes.rs`, `clock.rs` | 依存の差し替え口とテスト用の偽物 |
| `reason.rs`, `secret.rs`, `signer.rs` | 断る理由、秘密の扱い、署名の確認 |
| `win/` | UI Automation・前面ウィンドウ・プロセス・署名の Win32 実装 |

## desktop/（ページ側）

| 場所 | 役割 |
|---|---|
| `shim/chrome.js` | `chrome.*` の置き換え。`runtime.sendMessage` は同じページの router に渡す |
| `shim/ipc.js` | Tauri IPC |
| `shim/services.js` | Akari の service worker のモジュールを読み込む |
| `shim/appfill-service.js`, `clipboard-service.js`, `picker.js` | Akari の公開 API（`isLocked`, `readData`, `mutateData` …）を使う Desktop のサービス |
| `picker/` | 候補・検索のウィンドウ（Akari の `__akariMenuView`） |
| `views/` | 復元（`restore-core.js`）、設定のデスクトップのページ、ショートカットの規則 |

## scripts/ と tests/

- `scripts/build-frontend.mjs`: `dist/` を組み立てる。submodule の固定と、`vendor/akari` が書き換えられていないことを確かめる。
- `scripts/update-akari.mjs`: Akari の版を進める。`scripts/dev.mjs`, `e2e.mjs`: 開発起動、E2E（Windows）。
- `tests/unit/`: shim、契約（`akari-contract.test.mjs`, `contracts.test.mjs`）、picker、ビルドスクリプト、CSS、文書の整合。
