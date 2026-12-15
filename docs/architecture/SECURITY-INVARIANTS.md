# セキュリティ不変条件（Akari Desktop）

Akari の S-1〜S-9（Akari の `docs/architecture/SECURITY-INVARIANTS.md`）は Desktop でもそのまま守ります
（同じ service worker のコードが動くため）。ここには Desktop 固有の条件を書きます。弱める変更は承認が必要です。

| ID | 条件 | 守らせている仕組み |
|---|---|---|
| D-1 | 自動ロック「しない」の鍵は DPAPI（今のユーザー）で包んだ `keep.bin` だけ。ロックで消し、消せなければ失効させて二度と開かない | `crates/akari-store/src/keep.rs` のテスト（`a_keep_file_that_cannot_be_deleted_is_revoked_and_never_opens` ほか）、`src-tauri/src/commands.rs` のテスト |
| D-2 | ほかのアプリへの入力は UI Automation で値を入れる方法だけ。キー入力の偽装はしない。確かめられない相手には入れない | `crates/akari-appfill/src/judge.rs`（15 件）、`coordinator.rs`（34 件） |
| D-3 | 選んでから入力するまでに入力先が変わったら、何も入れない。ロック・スリープ・取り消しで入力の許可（ticket）を失効させる | `coordinator.rs`（`a_target_that_changed_is_reported_and_nothing_is_entered`、`lock_and_sleep_revoke_the_ticket`、`locking_while_the_vault_answers_enters_nothing` ほか）、`recheck.rs` |
| D-4 | ブラウザ・アプリ内のウェブページ・UWP・管理者権限・別のユーザーのアプリ・Akari 自身には入れない | `judge.rs`、`coordinator.rs`（`web_content_gets_a_notice_only_with_no_rows_and_no_ticket`） |
| D-5 | Windows のロック・切断・スリープではページを待たずにロックする（「しない」を除く）。ページが 2 秒で応えなければ Rust がロックを済ませる | `src-tauri/src/session_watch.rs`（6 件）、`lifecycle.rs` |
| D-6 | ページ（JS）には Tauri のプラグインの権限を与えない。保存先のパスはダイアログで利用者が選び、JS は渡せない。管理者として実行されたら起動しない | `src-tauri/capabilities/`、`startup.rs`（`is_elevated`）、DEVELOPMENT.md「Tauri のプラグイン」 |

## 残るリスク

- **D-DESK-1**: `keep.bin` を消せない場合はメモリと `keep.revoked` で失効を記録する。印が読めない場合も鍵を返さない。印を書けない場合は鍵ファイルを空のファイルに置き換えて無効化を試みる。保存先への変更がすべて拒まれた場合の再起動と旧版での起動には注意する（復旧手順参照）。
- 候補ウィンドウのクリックと Enter の 0.5 秒の猶予は、Akari の menuView の守り（S-8）に依存する（`desktop/picker/picker-view.js`）。
- Windows 実機での UI 操作の検証は CI に無い（TESTING.md「手で確かめること」）。
