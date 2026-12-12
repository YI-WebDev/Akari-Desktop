# 0004 Rust は rustfmt で整形する

- 状態: 採用（2026-12、2e2e960）

## 決定
`rustfmt.toml`（`max_width = 120`、`use_small_heuristics = "Max"`）で全体を一度整形し（整形だけのコミット）、`.git-blame-ignore-revs` に載せた。
CI は `cargo fmt --all --check` で差があれば落ちる。JS は Akari と同じく整形ツールを入れない（Akari の ADR 0006）。
