---
title: "サーバーの設定"
description: "Garcon のサーバーと実行環境のオプション、環境変数、ストレージの選択子、TLS フラグ、設定の優先順位をまとめたリファレンスです。"
---

明示されたフラグは、空でない環境変数を上書きします。空でない環境変数は、デフォルト値を上書きします。相対的な設定ルートは、プロセスの作業ディレクトリを基準に解決されます。これらの例では、バイナリが `PATH` に含まれていることを前提にしています。

## コントローラーのオプション {#controller-options}

```sh
garcon-controller --port 8080 --bind-address 127.0.0.1 \
  --project-base-dir /srv/repos
```

| フラグ | 環境変数 | 用途 |
| --- | --- | --- |
| `--port` | `GARCON_PORT` | 待ち受けるポート。`0` を指定すると空いているポートを自動で選ぶ |
| `--bind-address` | `GARCON_BIND_ADDRESS` | 待ち受けるインターフェース。デフォルトはループバック |
| `--base-path` | `GARCON_BASE_PATH` | UI、API、WebSocket のランタイム上のマウントパス |
| `--public-url` | `GARCON_PUBLIC_URL` | オンボーディングと共有のメタデータに使う外部の HTTP(S) ベース URL |
| `--with-local-executor`、`--without-local-executor` | `GARCON_LOCAL_EXECUTOR` | 管理対象のローカルワーカーをデフォルトで起動するか、リモートのみの実行のために無効にするかを指定 |
| `--executor-binary` | `GARCON_EXECUTOR_BINARY` | ローカルワーカーのパス。デフォルトはコントローラーの隣にある実行ファイル |
| 環境変数のみ | `GARCON_MAX_SESSIONS` | ローカルとリモートの実行環境で共有するセッション数の上限。デフォルトは 50。`0` を指定するとセッション数は無制限になる。ワークフローのステップはセッションに空きができるまで待つ |
| `--disable-auth` | `GARCON_DISABLE_AUTH` | サインインとアカウントのセットアップを無効にする。サーバーに接続できる人は誰でもフルアクセスできる |
| `--trust-proxy` | `GARCON_TRUST_PROXY` | [信頼するプロキシ](/ja/deployment/#reverse-proxy)の背後で、レート制限に転送されたクライアントアドレスを使う |
| `--config-dir` | `GARCON_CONFIG_DIR` | 設定ルート。デフォルトは `~/.garcon` |
| `--workspace` | `GARCON_WORKSPACE` | 設定ルート配下の名前付きコントローラーワークスペース |
| `--workspace-dir` | `GARCON_WORKSPACE_DIR` | 明示的に指定するコントローラーワークスペースのディレクトリ |
| `--project-base-dir` | `GARCON_PROJECT_BASE_DIR` | ファイルシステムへのアクセス境界 |

インストールされているビルドの完全なオプション一覧については、`garcon-controller --help` を使用してください。ベースパスの変更にはアセットの再ビルドではなく、再起動が必要です。その公開 URL も同じパスを使う必要があります。ワークスペースの選択子はコントローラーのストレージだけを設定するもので、CLI の検出やワーカーの状態は設定しません。

## 実行環境のオプション {#executor-options}

`garcon-executor` で起動します。同じ設定ルートの決まりと、明示的な `--project-base-dir` を使います。方向を 1 つ選んでください。外向きに接続する場合は環境変数の認証情報 `GARCON_CONTROLLER_URL` を、ワーカーを待ち受け側にする場合は `--listen <port>` を使います。

| オプション | 用途 |
| --- | --- |
| `GARCON_CONTROLLER_URL` | 完全な非公開のコントローラー接続 URL。argv のオプションではない |
| `--listen` | ワーカーの待ち受けポート |
| `--bind-address` | 待ち受けるワーカーのインターフェース |
| `--tls-cert`、`--tls-private-key` | 待ち受け側で直接 TLS を使う場合は両方とも必須 |
| `--no-tls` | 外側のトランスポートを明示的に平文にする。保護されたプロキシやプライベートネットワークでのデプロイ向け |
| `--allow-unverified-tls` | 発信するワーカーで外側の証明書の検証を無効にする。正しい信頼された証明書を優先すること |
| `--advertise-url` / `GARCON_EXECUTOR_ADVERTISE_URL` | 完全な公開ワーカーエンドポイントを指定する。待ち受け側の TLS は有効にならない |

TLS のファイルと `--no-tls` を組み合わせないでください。発信するワーカーは、`wss:` のコントローラー URL に対して `--no-tls` が指定されると拒否します。どの接続でも Noise 認証は必須です。サービス定義を組み立てる前に、[接続手順](/ja/executors/connect/)を参照してください。

## ネイティブの実行ファイルと環境変数 {#native-executables-and-environment}

| 環境変数 | 連携 |
| --- | --- |
| `CLAUDE_BINARY` | Claude Code の実行ファイル |
| `GARCON_CODEX_CLI` | Codex の実行ファイル |
| `GARCON_ANTIGRAVITY_BINARY` | Google Antigravity CLI。ラッパーが ACP コマンドを処理してしまう場合は、実行環境上の `agy` 本体の絶対パスを指定してください。 |
| `GARCON_ANTIGRAVITY_AUTH_METHOD` | `oauth-personal`、`gemini-api-key`、`agent-platform` のいずれか（`oauth-personal` はエンタープライズアカウントも対象にする） |
| `GEMINI_API_KEY` | Antigravity の API キー |
| `GARCON_CURSOR_BINARY` | Cursor Agent の実行ファイル |
| `CURSOR_API_KEY` | Cursor のネイティブ API キー |
| `AMP_BINARY` | Amp の実行ファイル |
| `FACTORY_BINARY` | Factory Droid の実行ファイル |
| `GARCON_FX_BINARY` | 選択した実行環境上の Vercel fx の実行ファイル |
| `GARCON_PI_BINARY`、`PI_BINARY` | Pi の実行ファイル |
| `PI_CODING_AGENT_DIR` | Pi の設定とデータ。デフォルトは `~/.pi/agent` |
| `PI_CODING_AGENT_SESSION_DIR` | Pi のネイティブセッションディレクトリ |
| `GARCON_TERMINAL_SHELL` | ターミナルのシェル |

これらは実行マシンまたはコンテナーで設定してください。コントローラーを通じて別の実行環境の設定が変わるわけではありません。プロバイダープロファイルとネイティブのエージェントのログインは、それぞれ別の主体が管理します。[マシン間の認証情報](/ja/executors/providers/)を参照してください。

## CLI の検出 {#cli-discovery}

`--config-dir` はローカルのルートを選びます。`--runtime controller|executor|auto` は認証されたローカルのロールを選びます。`--executor local|<uuid>` はそのリクエスト元を通じて実行対象を選びます。実行環境の ID はランタイムの選択子でも、リモートの HTTP URL でもありません。

両方のロールにローカルエンドポイントがある場合は、どちらかを明示してください。エンドポイントのパスと自動選択については [CLI の接続ルール](/ja/cli-reference/#connection-rules)を参照してください。

## ブラウザーの環境設定 {#browser-preferences}

インターフェースとショートカットの環境設定は、ブラウザーにのみ保存されます。プロバイダー、自動化、実行環境への割り当てなどのその他のサーバー設定は、コントローラーのワークスペースや設定ストアによって、適切な形で共有されます。UI の環境設定をサーバーフラグにエンコードしようとせず、[設定のリファレンス](/ja/settings/)を参照してください。
