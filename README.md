# compressor

画像の圧縮・形式変換・カラー変更を、Rust共通API・CLI・ブラウザUIから利用するツールです。Node.js・pnpmは不要です。ブラウザ側のJavaScriptは引き続き使用します。

## 画像処理仕様

- 圧縮目標は350KiB（必達ではありません）。幅は最大1600px、縮小候補の下限は800pxで、小さい画像は拡大しません。
- JPEGはMozJPEGのプログレッシブ形式、PNG / WebPはWebP（method 6）で圧縮します。候補が元画像より小さくならなければ元画像を返します。
- GIF / SVGは圧縮時に内容を変更せず通過します。
- PNG・WebP・JPEG間の形式変換に対応し、リサイズは行いません。再エンコード時はEXIF Orientationを反映します。
- カラー変更はPNG・WebP・JPEGに対応。変更前後の色を`#RRGGBB`、RGB色距離の許容範囲を`0〜100`で指定します。UIではプレビューをクリックして元の色を取得できます。
- PNG / WebPの透明度は維持し、形式変換・カラー変更でJPEGを出力する場合は背景色（既定は白）へ合成します。

### Rust移行に伴う差異・制限

- 旧Node版と出力バイト列・容量・画質が同一になる保証はありません。JPEGはMozJPEG progressive、WebPはmethod 6を使用します。
- 共通APIの入力上限は64MiB、HTTPアップロードは50MiBです。デコードには各辺32768px、4000万画素、割り当て256MiBの上限があり、巨大画像は拒否されます。これは処理全体のメモリ使用量の保証ではありません。
- Rust APIの`background`は`#RRGGBB`形式（`#`省略可）です。CSS色名・短縮HEX・旧Node版の背景色オブジェクトは使用できません。HTTP APIでは背景色を指定できず、白を使用します。

## セットアップ・検証

macOSのApple Containerを使用します。コンテナシステムが停止している場合は`container system start`を実行してください。

初回は開発イメージの作成、テスト、実行用イメージの作成の順に進めます。

```sh
./container-tool build-dev
./container-tool test
./container-tool build
```

`Cargo.lock`は既存のものを使い、通常は再生成不要です。必要な場合だけ、`build-dev`後に次を実行します。

```sh
./container-tool cargo generate-lockfile
```

任意のCargo操作は`./container-tool cargo <args>`で実行できます。`test`は`cargo test --locked`、`build`は実行用イメージ内で`cargo build --release --locked`を実行します。ソースやブラウザ資材を変更したら、テスト後に`build`で実行用イメージを更新してください。

## ブラウザUI

初回だけ、次の行が未登録なら`/etc/hosts`へ追加します（重複追加しないでください）。

```text
127.0.0.1 local.compressor.tools.kuro-shiba.com
```

```sh
./container-tool setup-https
./container-tool ui
```

<https://local.compressor.tools.kuro-shiba.com:8443/> を開き、「圧縮」「変換」「カラー変更」タブから画像を操作します。

`setup-https`は`.certs/`へローカルCA・サーバー証明書を生成し、CAをmacOSのログインキーチェーンへ信頼登録します。証明書・秘密鍵はGit管理しません。

Caddyがコンテナ内の443番で受け、Rust HTTPサーバー（`127.0.0.1:4173`）へ転送します。ホストへの公開は`127.0.0.1:8443`のみです。ポートなしURLやHTTPからの自動転送はありません。

## CLI

```sh
./container-tool compress input.jpg --output output.jpg
./container-tool compress input.png --output output.webp --target-kib 350 --max-width 1600
```

`compress`以降の引数はそのままRustバイナリへ渡されます。入力前の`--`は不要です。ファイルはコンテナへマウントされるリポジトリ内に配置してください。出力省略時は入力と同じ場所に`<stem>.compressed.<拡張子>`を保存し、結果のメタデータをJSONで標準出力へ返します。

## Rust API・外部連携

正本は`src/lib.rs`、クレート名は`image_compressor`（パッケージ名`image-compressor`）です。CLI（`src/main.rs`）とHTTPサーバー（`src/server.rs`）が同じ同期APIを使用します。

- `optimize_image`: `OptimizeOptions`で圧縮
- `convert_image`: 出力形式と`ConvertOptions`で形式変換
- `replace_image_color`: `ReplaceColorOptions`でカラー変更
- `prepare_wordpress_upload`: アップロード用ファイル名の調整と圧縮

入力は画像バイト列とファイル名、戻り値は`Result<ImageResult>`です。`ImageResult`は`buffer`・`filename`・`mime_type`と容量・処理結果などを保持します。非同期サーバーからはブロッキング処理用スレッドで呼び出してください。

HTTPでは画像バイト列を本文として、`POST /api/compress?filename=...`、`POST /api/convert?filename=...&format=webp`、`POST /api/replace-color?filename=...&sourceColor=...&targetColor=...&tolerance=20&format=png`へ送信します。クエリ値はURLエンコードしてください。応答本文は画像で、ファイル名・容量などはヘッダーに返します。ヘルスチェックは`GET /api/health`です。

**旧Node API（`require("@kuro-shiba/image-compressor")`）は廃止しました。** pnpm workspace経由の利用や旧Node CLIを呼び出す外部コードは、Rust依存・Rust CLI・HTTP APIのいずれかへ移行が必要です。Git submoduleとして配置してもNodeパッケージとしては利用できません。

WordPressのURL・認証・ALT・メディアID管理は呼び出し元の責務です。このリポジトリへ接続先や認証情報を保存しないでください。
