# 0001 Akari のコードを変えずに使う

- 状態: 採用（2026-12、既存の設計を記録）
- 関係: Akari の ADR 0003、0007

## 決定
- `vendor/akari`（submodule）の `extension/src/` を変えずに読み込み、`chrome.*` を shim で置き換える。
- Akari の版は固定したコミットで進め、進めるときは `npm run update-akari` で差分を確かめる。
- 使う名前は Akari の公開 API に限り、`akari-contract.test.mjs` で検査する。

## 結果
暗号・データ形式・画面の実装は 1 つ。Akari の内部変更で Desktop が壊れる経路は、契約テストと週 1 回の main 互換ジョブで先に分かる。
