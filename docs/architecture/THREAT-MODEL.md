# 脅威モデル（Akari Desktop）

Akari の脅威モデル（Akari の `docs/architecture/THREAT-MODEL.md`）に、Desktop 固有の分を加えます。

| # | 攻撃者・状況 | 手口 | 対策 | 検査 |
|---|---|---|---|---|
| DT1 | 同じ PC の別のユーザー | `%APPDATA%` のファイルを読む | 暗号文だけ。`keep.bin` は DPAPI（今のユーザー） | `keep.rs` のテスト |
| DT2 | 悪意あるアプリ | 入力欄を装ってパスワードを入れさせる | 判定（ブラウザ・ウェブ・UWP・管理者・別ユーザーは入れない）、署名の表示、入力直前の照合 | `judge.rs`, `coordinator.rs`, `recheck.rs` |
| DT3 | 悪意あるアプリ | 候補が出た直後のクリック・Enter を横取りする | 0.5 秒の猶予（Akari の menuView）、前面を失ったら取り消し | `coordinator.rs`（`losing_the_foreground_before_choosing_cancels`） |
| DT4 | 席を離れた隙 | 解除中の画面を使う | Windows のロック・スリープ・切断でロック（D-5） | `session_watch.rs` |
| DT5 | 高い権限での実行 | 管理者として動かし、他のプロセスへ影響を広げる | 管理者なら起動しない | `startup.rs` |
| DT6 | クリップボードの監視 | コピーしたパスワードを履歴・同期から読む | 履歴に残さない形式、一定時間で消去 | `clipboard.rs` |
| DT7 | `keep.bin` の削除失敗 | ロックしたつもりで鍵が残る | 失効印と再試行（D-1）。保存先がすべての更新を拒む場合と印を読まない旧版に注意（D-DESK-1） | `keep.rs` |

範囲外: マルウェアに乗っ取られた同じユーザーのセッション（DPAPI もその人として開ける）、OS・WebView2 の脆弱性。
