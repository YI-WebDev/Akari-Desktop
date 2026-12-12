# リリース手順（Akari Desktop）

**リリースは人間が行います。**

1. `vendor/akari` が Akari の **main のコミット**（リリース済みの版）に固定されていることを確かめる。
2. CI の js・rust・audit が通っていることを確かめる。
3. Windows 実機で TESTING.md「手で確かめること」を行う。
4. `npm run build` でインストーラーを作る（DEVELOPMENT.md「配布」）。版は `src-tauri/tauri.conf.json` と `package.json`。
5. タグを付け、リリースノートに固定した Akari の版と、データ形式の変更の有無を書く。
