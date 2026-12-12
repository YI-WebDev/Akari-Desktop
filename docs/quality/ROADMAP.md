# 改善の計画（Akari Desktop）

| 順 | 内容 | 負債 | 承認 |
|---|---|---|---|
| 1 | Akari の作業が main に入ったら、`vendor/akari` を main のコミットに固定し直す | D-DESK-3 | 不要 |
| 1b | rust ジョブの結合テストの扱いを決める（管理者でない実行環境か、範囲の変更） | D-DESK-7 | 所有者の判断 |
| 2 | ブランチ保護（js・rust・audit を必須に） | — | 所有者の操作 |
| 3 | 手元の設計文書をリポジトリに入れるか、コメントの参照を直す | D-DESK-5 | 所有者の判断 |
| 4 | `unsafe` の説明を書き、clippy で強制する | D-DESK-4 | 不要 |
| 5 | E2E を CI に入れる | D-DESK-6 | 不要 |
| 6 | keep.bin の失効を再起動後も保つ | D-DESK-1 | 必要 |
| 7 | Actions の SHA 固定 | D-CI-1 | 不要 |
