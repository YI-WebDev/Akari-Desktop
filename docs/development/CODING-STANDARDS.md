# コーディング規約（Akari Desktop）

- Rust: `rustfmt` と `clippy -D warnings`。`unwrap()` は失敗がありえない箇所とテストだけ。失敗は型（`Result`、`Refusal`）で返し、握りつぶさない。
  `let _ =` で結果を捨てるときは理由をコメントに書くか、`eprintln!("[akari] ...")` で残す（秘密は出さない）。
- `unsafe` には `// SAFETY:` で前提を書く（監査の P3-10 で説明の無い箇所が残っている。TECHNICAL-DEBT.md D-DESK-4）。
- OS に触れる処理は `ports.rs` の差し替え口の向こうに置き、判定のロジックは偽物でテストする。
- JS は Akari の CODING-STANDARDS.md に従う（`innerHTML` 禁止、`AkariError`、型）。
