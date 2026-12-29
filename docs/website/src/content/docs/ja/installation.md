---
title: "インストール"
description: "Linux x86-64 または Apple Silicon の macOS に、あるいはソースや Docker から Garcon をインストールし、プロジェクトのマウントとエージェントの認証情報を準備して、コントローラーとワーカーのビルドを揃えます。"
---

まずコントローラーをインストールします。別のマシンのリポジトリ、認証情報、計算能力が必要な場合にのみ実行環境を追加してください。コントローラーとワーカーは同じ Garcon のコミットで実行してください。

初回実行の後は、systemd、macOS の LaunchAgent、Windows タスクスケジューラーを使って[ログイン時に Garcon を起動](/ja/services/)できます。

## Linux と macOS {#linux-and-macos}

<span id="linux-x86-64"></span>

Linux x86-64 または Apple Silicon の macOS ではインストーラーを使用してください。Intel Mac では[ソースからビルド](#source-installation)します。Linux arm64 では [Docker](#docker) または[ソースからのビルド](#source-installation)を使用してください。

コントローラー、実行環境、CLI はネイティブの Rust 製プログラムです。ソースから Garcon をビルドする場合にのみ、Rust と Bun が必要です。

Git と使用するエージェントの CLI は個別にインストールしてください。ワークベンチのプッシュには Git 2.29 以降が必要です。プルリクエストを使うには、GitHub CLI（`gh`）をインストールして認証してください。Garcon を実行するアカウントでサインインします。`~/repos` は、プロジェクトを含む既存のディレクトリに置き換えてください。

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
garcon-controller --project-base-dir ~/repos
```

インストーラーは最新の安定版バンドルを選び、`garcon-controller`、`garcon-executor`、`garcon-cli` を `~/.local/bin` にリンクします。今後のセッションで使うため、このディレクトリをシェルのプロファイルに追加してください。

インストーラーは `curl` と `tar` を使用します。Linux では `ldd` で musl を検出し、デフォルトで glibc を使い、ダウンロードを `sha256sum` で検証します。Apple Silicon では `darwin-arm64` を選び、システムの `shasum` でダウンロードを検証します。macOS ではインストーラーを使うことをおすすめします。Apple の公証を受けていないバイナリをブラウザーでダウンロードすると、Gatekeeper がブロックする場合があるためです。

手動でインストールするには、[リリースバンドル](https://github.com/cfal/garcon/releases)をダウンロードし、中身を一緒に保ったまま、展開したディレクトリから `bin/garcon-controller` を起動します。

コントローラーは `http://127.0.0.1:8080` でワークスペースを配信し、設定をデフォルトでは `~/.garcon` に保存します。ローカルの作業用に、隣接して配置された実行環境を起動します。続いて[アカウントのセットアップ](/ja/getting-started/#install-and-start)に進んでください。

## ソースからのインストール {#source-installation}

Git、Bun、C ツールチェーン、tar、[rustup](https://rustup.rs/) をインストールします。チェックアウトで Rust ツールチェーンのバージョンが固定されています。Web アプリケーションとネイティブバイナリを同じリビジョンからビルドしてください。

```sh
git clone https://github.com/cfal/garcon.git
cd garcon
bun run setup
bun run build
cargo build --locked --release -p garcon-controller -p garcon-executor -p garcon-cli
export PATH="$PWD/target/release:$PATH"
garcon-controller --project-base-dir ~/repos
```

エージェントの CLI とプロジェクトのツールチェーンは、実行されるすべてのマシンにインストールしてください。それらの実行ファイルをサービスアカウントの `PATH` に置いてください。`garcon-web.tar` はチェックアウトのルートに、実行環境はコントローラーの隣に配置してください。

## Docker {#docker}

Garcon は Linux amd64 と arm64 向けに `ghcr.io/cfal/garcon:main` を公開しています。このイメージには、対応するエージェントの CLI、`garcon-cli`、Git、SSH、GitHub CLI が含まれています。Garcon のチェックアウトから、`docker-compose.yml` の隣に `.env` を作成します。

```dotenv
GARCON_IMAGE=ghcr.io/cfal/garcon:main
GARCON_PROJECT_DIR=/home/you/repos
```

```sh
docker compose pull garcon
docker compose up --no-build -d
```

公開イメージは UID/GID 1000 を使います。プロジェクトディレクトリはすでに存在し、そのアカウントからアクセスできる必要があります。コンテナー内では `/projects` として見えます。ホスト側のパスではなく、このコンテナー内のパスを新規チャットで使ってください。

デフォルトのホストバインドはループバックです。別のデバイスからのアクセスを意図している場合にのみ `GARCON_HOST_ADDRESS=0.0.0.0` を設定し、認証と HTTPS で接続を保護してください。

## ツールチェーンと永続化 {#toolchains-and-persistence}

コンテナー内のエージェントは、ホストにのみインストールされたランタイムを使えません。言語のツールは派生イメージに追加してください。別の非 root の UID/GID を使う場合は、`GARCON_IMAGE` を未設定のままにして、`GARCON_UID` と `GARCON_GID` を指定してローカルでビルドします。

Compose は、コントローラーのデータ、エージェントのネイティブ設定と履歴、Git の設定、スキル、SSH の状態に名前付きボリュームを使います。`docker compose down` はそれらを保持し、`down -v` はそれらを削除します。実行環境のボリュームはコントローラーのボリュームと分け、ワーカーごとに別の Compose プロジェクトを使ってください。

コンテナー内で Git のユーザー情報と GitHub アクセスを設定します。

```sh
docker compose exec garcon git config --global user.name "Your Name"
docker compose exec garcon git config --global user.email "you@example.com"
docker compose exec garcon gh auth login
```

## アップデート {#updates}

[Linux x86-64 と Apple Silicon の macOS 向けインストーラー](#linux-and-macos)は、最新の安定版リリースをインストールします。ローリング方式の [Canary プレリリース](https://github.com/cfal/garcon/releases/tag/canary)を試すには、次を実行します。

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh -s -- --canary
```

Canary のアセットはその場で置き換えられます。先にバックアップし、各マシンで選んだチャンネルのインストーラーを再実行して、Garcon を再起動してください。安定版に戻すには、安定版のコマンドをもう一度実行します。

再現性のある Docker デプロイのためには、コントローラーと実行環境を同じ `sha-<full commit SHA>` イメージタグに固定してください。まとめてアップグレードして再起動します。パッケージのバージョン番号が一致するだけでは、プロトコルの互換性は保証されません。[バックアップとアップグレード](/ja/backups/)と[リモート実行環境のオンボーディング](/ja/executors/connect/)を参照してください。
