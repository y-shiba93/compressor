# AGENTS.md

日本語で簡潔かつ丁寧に回答してください。

- 画像処理の正本は `src/lib.rs` とする。Node.jsは不要だが、ブラウザ側のJavaScriptは維持する。
- CLI（`src/main.rs`）とHTTPサーバー（`src/server.rs`）は必ず同じRust公開APIを呼び出し、画像処理ロジックを重複させない。
- WordPress固有の認証情報や接続先をこのリポジトリへ保存しない。
- 変更後は `./container-tool test` を実行する。初回は `./container-tool build-dev` → `./container-tool test` → `./container-tool build` の順で実行する。
- Cargo操作は `./container-tool cargo <args>` を使う。既存の `Cargo.lock` は通常再生成しない。
- 旧Node APIは廃止済み。外部呼び出し側にはRust API・CLI・HTTP APIへの移行が必要。
- UIは初期状態で `127.0.0.1` のみに公開する。
