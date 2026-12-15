# 貢献の手引き（CONTRIBUTING）

手順は [AGENTS.md](AGENTS.md) の 12 ステップです。Akari と共通の条件は Akari の CONTRIBUTING.md にあります。

## プルリクエストの条件

1. CI の js・rust・audit が通る（`akari-main` は参考）。
2. 不具合の修正には、修正前に失敗する回帰テストがある。
3. `vendor/akari` を進めた場合は、取り込んだ Akari の変更と、Desktop で確かめたことを書く。
4. Windows 実機で手で確かめたこと、確かめていないことを書く（TESTING.md「手で確かめること」）。
5. 振る舞いが変わったら DEVELOPMENT.md・TESTING.md・docs を直す。新しい負債は [docs/quality/TECHNICAL-DEBT.md](docs/quality/TECHNICAL-DEBT.md) に書く。

脆弱性は公開の Issue に書かず、Akari の SECURITY.md の方法で報告してください。
