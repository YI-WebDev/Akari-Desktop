# 作業の記録と引き継ぎ（Akari Desktop）

全体の記録は Akari の `docs/quality/PROGRESS.md` と `FINAL-ASSESSMENT.md` にあります（両製品の最終評価を 1 つにまとめた）。

## 2026-12-28 2FA 編集時の誤保存防止と添付ファイルの確認

- [Akari PR #43](https://github.com/YI-WebDev/Akari/pull/43) のマージ先 `e42798e` に更新。診断の「2FA を追加」で Enter を押し続けても保存しない。インポートで ZIP を直接選べるようになり、Proton Pass のデータだけで添付本体が不足する場合は、展開前の ZIP を案内する。
- 添付に対応する 5 形式で、対象外のファイル名と理由、特定できたアイテム名を確認できる。明細は保管庫に保存しない。Desktop の権限、保存形式、shim は変更なし。
- WebView2 の更新前に失敗した 2 件が更新後に通過。Enter 長押し後のフォーカスと保管庫の更新番号、ZIP の自動判定、明細の開閉と元の ZIP の案内を検証。別途ダミーの PGP 付き ZIP で添付 14 件のうち 2 件の除外理由と 12 件の保存を確認した。680×480、960×640、1280×800、1366×768 で明細の配置を確認した。
- Windows でフロントエンドのビルド、JS 98 件、Rust 354 件（Win32 29 件を含む）、書式、clippy、リリースビルドが成功。Rust の既存の除外は 11 件。WebView2 は 15 件成功し、前面操作を要する F5 と保存ダイアログの 2 件は非表示モードのため未実施。

## 2026-12-28 同じ添付が複数回参照された場合の取り込み

- [Akari PR #42](https://github.com/YI-WebDev/Akari/pull/42) のマージ先 `64ecbcc` に固定。Proton Pass と 1Password で、同一アイテムの完全に一致する参照をまとめて 1 件の添付として保存する。別のアイテムとの競合は引き続き除外する。
- WebView2 で、同じファイルを文書本体とファイル欄の両方で参照する 1PUX を検証。更新前は添付 0 件、更新後は添付 1 件で、読み戻したバイト列が元のファイルと一致した。
- Windows でフロントエンドのビルド、JS 98 件、Rust 354 件（Win32 29 件を含む）、書式、clippy、リリースビルドが成功。既存の Rust の除外は 11 件。WebView2 は 13 件成功、前面操作が必要な 2 件は非表示モードのため未実施。
- 事前検証では更新前後とも、バックアップ復元後に `storage_get_keys` の IPC 警告が出て失敗する回があった。添付取り込み前の事象で、復元処理と警告を検出するテストは変更していない。

## 2026-12-28 他のアプリの添付ファイルの取り込み

- `vendor/akari` を `28ca281` から [Akari PR #41](https://github.com/YI-WebDev/Akari/pull/41) のマージ先 `26411de` に更新。Proton Pass、1Password、Bitwarden、Enpass、KeePass の添付をアイテムと一緒に取り込める。Desktop の権限、保存形式、shim は変更なし。
- ダミーの Proton Pass ZIP を WebView2 から復元後の保管庫に取り込み、添付の件数、項目との対応、保存された暗号化データの形式と読み戻した内容を確認。同じデータの再取り込みで添付が増えないことを JS テストで確認。
- Windows でフロントエンドのビルドと JS 98 件、Rust 354 件（Win32 29 件を含む）が成功。既存の Rust の除外は 11 件。書式、clippy、リリースビルドも成功。WebView2 は 12 件成功。前面操作を要する F5 と保存ダイアログの 2 件は非表示モードのため未実施。
- [Desktop PR #8](https://github.com/YI-WebDev/Akari-Desktop/pull/8) で更新した `zbus` 5.19.1 は [RustSec の修正版リストに登録済み](https://github.com/RustSec/advisory-db/pull/3841)。監査の除外は追加せず、PR と push の Windows CI の全ジョブが成功。既存の監査警告は 7 件。

## 2026-12-28 セキュリティダッシュボードの取り込み

- `vendor/akari` を `d4f5abb` から [Akari PR #40](https://github.com/YI-WebDev/Akari/pull/40) のマージ先 `28ca281` に更新。診断はメニュー先頭のダッシュボードから開く。Desktop の権限、保存形式、shim は変更なし。
- WebView2 にメニューから診断を開いて戻る回帰テストを追加。Windows でフロントエンドのビルド、JS の 97 件、Rust の 354 件（うち Win32 の 29 件）が成功。Rust の既存の除外は 11 件。書式と clippy も通過。
- リリースビルドが成功。WebView2 は 11 件成功。前面操作を要する F5 と保存ダイアログの 2 件は非表示モードのため未実施。
- 初回の CI で RUSTSEC-2026-0724 を検出。Windows のビルド対象外の `zbus` と `zbus_macros` だけを [修正版 5.19.1](https://github.com/z-galaxy/zbus/blob/zbus-5.19.1/zbus/CHANGELOG.md) に更新。監査の除外は追加せず、[RustSec の修正版リスト](https://github.com/RustSec/advisory-db/pull/3841)への反映と監査の通過をマージ条件とする。

## 2026-12（ブランチ `claude/brave-galileo-gapzsj`）

| コミット | 内容 |
|---|---|
| 564fb5b | keep.bin の削除失敗を成功扱いしない（再試行と失効、テスト 5 件） |
| ff9337c | Akari の公開 API だけを使い、契約テストで検査。`details.newer` に対応 |
| 2e2e960 | rustfmt（整形だけ） |
| 3d75123 | Windows CI |
| 59beeee | RustSec 4 件（serde_json、cookie）を修正。取り下げられた版を更新 |
| bcdf832 | CI の改行設定 |
| f23f9c7 | AGENTS.md・CLAUDE.md・docs 一式、文書の整合テスト、`vendor/akari` を Akari の 187f759 に進める |
| 79d186a | 管理者権限で Win32 結合テストが失敗した条件を記録 |

## 2026-12-15 マージ前の再検証

- 鍵を削除できない場合の失効印と再試行、ロック時の警告、メニュー操作と保存 API の契約検査を追加。暗号と既存の保存形式は維持。旧版への移行時の注意を復旧手順に記載。
- Windows のダミー鍵で、削除失敗をまたぐ再起動、ロック画面の警告、常駐中の再試行と終了処理を確認。新しい解除の自動ロック予約を古い処理が消さないことも検査。
- `cargo test --workspace --locked` は 354 件通過（うち保存 46 件、アプリ 105 件）、既存の 11 件は対象外。そのうち .NET 連携 6 件は別途実行し全件通過。書式と clippy は警告・差分なし。
- コピーの実画面テストを別ファイルへ移し、画面だけの実行では実クリップボードを扱わない。元の空白・改行の保持と他の内容に変わった場合の復元抑止は模擬テストで確認。
- 固定版の `npm test` は 97 件通過。失敗・除外は 0 件。`npm audit --audit-level=moderate` は脆弱性 0 件。
- Windows の WebView2 でコピー以外の 4 ファイルを実行。45 件通過、前面操作が必要な F5 と保存ダイアログの 2 件は対象外。コピー 3 件は分離前に実行し、分離後は模擬テストのみ。
- GitHub ホストの Windows で Win32 結合テストを標準ユーザーとして動かす。手元の環境では起動を拒むことも検査する。
- [PR の検査](https://github.com/YI-WebDev/Akari-Desktop/actions/runs/49551426079/job/152566475641) は Win32 の 29 件成功後に異常終了。同じ変更の [push の検査](https://github.com/YI-WebDev/Akari-Desktop/actions/runs/49551369703/job/152566278037) はビルドまで成功。手元ではスレッドの解放前に終了処理が戻ることを再現した。異常終了との因果関係は未確定。通常の後片付けを最大 1 秒待つよう変更し、CI ではテスト本体の終了コードを記録する。
- [Akari の PR #39](https://github.com/YI-WebDev/Akari/pull/39) が main に入り、`vendor/akari` をマージコミット `d4f5abb` に固定。警告の更新順、通常の自動ロック予約から独立した再試行、ショートカットの解放と再利用を検査。以降の計画は ROADMAP.md を参照。
