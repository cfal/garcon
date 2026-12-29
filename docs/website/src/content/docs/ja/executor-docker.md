---
title: "Docker のワーカー"
description: "独立した永続状態を持つ Garcon 実行環境コンテナーを実行し、どちらかの接続方向を設定して、準備完了状態を確認します。"
---

コントローラーとすべてのワーカーには、同じイメージのリビジョンを使ってください。スタンドアロンの `docker-compose.executor.yml` は Docker Compose 2.30 以降を必要とし、ワーカーのボリュームをコントローラーの状態から分離して保ちます。

## 発信するワーカーを準備する {#prepare-a-dialing-worker}

この手順では、ワーカーから到達可能な [HTTPS のリバースプロキシ](/ja/deployment/#reverse-proxy)が必要です。両方の WebSocket 接続をコントローラーへ転送してください。コントローラーの `.env` に外部の HTTPS URL を設定し、例のホスト名を自分のものに置き換えてください。

```dotenv
GARCON_PUBLIC_URL=https://garcon.example.com
```

この設定がない場合、コンテナーのワイルドカード待ち受けは、コントローラーのポートで `ws://127.0.0.1` をアドバタイズします。ワーカーから見ると、そのアドレスはワーカー自身を指しています。

接続 URL を生成する前に、コントローラーを再作成してください。コントローラーのチェックアウトから次を実行します。

```sh
docker compose up --no-build -d garcon
docker compose exec garcon garcon-cli executor create \
  --label 'Build machine' --direction executor-connects
```

文中の `<executor-id>` をすべて、返された UUID に置き換えてください（山括弧は含めません）。接続情報を、画面に表示せずに新しい非公開の環境ファイルへ書き出します。

```sh
(
  set -euC
  umask 077
  printf 'GARCON_CONTROLLER_URL=' > executor.env
  docker compose exec -T garcon garcon-cli executor connection <executor-id> >> executor.env
)
```

そのファイルを、所有者のみが読み書きできる権限を付けて、安全な方法でワーカーのホストに転送してください。バージョン管理や通常のログには含めないでください。チェックアウトの外にある非公開のパスを使いたい場合は、`GARCON_EXECUTOR_ENV_FILE` を設定します。コンテナーの管理者は環境変数の秘密情報を調べられます。この方法で、管理者から認証情報を隔離することはできません。

ワーカーのホストでは、Compose ファイルを含むチェックアウトを用意し、`.env` を設定します。

```dotenv
GARCON_IMAGE=ghcr.io/cfal/garcon:main
GARCON_PROJECT_DIR=/home/you/repos
```

コンテナーを起動する前に、ワーカーがプロキシに到達でき、その TLS 証明書を信頼できることを確認してください。再現性のあるデプロイのために、一致する固定された `sha-<full commit SHA>` イメージを使ってください。プロジェクトディレクトリは UID/GID 1000 からアクセスできる必要があり、コンテナー内では `/projects` として見えます。

```sh
docker compose -p garcon-worker -f docker-compose.executor.yml pull executor
docker compose -p garcon-worker -f docker-compose.executor.yml up --no-build -d
```

このファイルを、コントローラーの Compose ファイルと組み合わせないでください。独立したワーカーごとに別のプロジェクト名を使ってください。スタンドアロンの手順ではポートを公開しません。このワーカーが外向きに接続するからです。

## 待ち受けるワーカーを実行する {#run-a-listening-worker}

Compose ファイルの隣に `executor-listen.yml` を作成します。両方向を設定するのではなく、発信時の認証情報の指定を取り除いてください。

```yaml
services:
  executor:
    env_file: !reset []
    environment:
      GARCON_CONTROLLER_URL: ""
    command:
      - garcon-executor
      - --project-base-dir
      - /projects
      - --listen
      - "19781"
      - --bind-address
      - 0.0.0.0
      - --tls-cert
      - /run/executor-tls/fullchain.pem
      - --tls-private-key
      - /run/executor-tls/key.pem
    ports:
      - "19781:19781"
    volumes:
      - /private/executor-tls:/run/executor-tls:ro
```

受信トラフィックはコントローラーに限定してください。TLS のファイルは非 root のコンテナーアカウントから読めるようにしつつ、秘密鍵は非公開に保ってください。このモードでは、すべてのコマンドに両方のファイルを指定してください。

```sh
docker compose -p garcon-worker -f docker-compose.executor.yml -f executor-listen.yml up --no-build -d
```

待ち受けの URL を、ターミナルの出力に残さず、新しい非公開ファイルに書き出します。

```sh
(
  set -euC
  umask 077
  mkdir -p "$HOME/.config/garcon-onboarding"
  docker compose -p garcon-worker -f docker-compose.executor.yml -f executor-listen.yml \
    exec -T executor garcon-executor connection-url \
    --advertise-url wss://worker.example.com:19781/executor \
    > "$HOME/.config/garcon-onboarding/listener-connection.txt"
)
```

そのファイルを安全にコントローラーの運用者へ転送し、コントローラーのホストから登録します。

```sh
docker compose exec -T garcon garcon-cli executor create \
  --label 'Listening worker' --direction controller-connects \
  --connection-url - < "$HOME/.config/garcon-onboarding/listener-connection.txt"
```

保護された TLS プロキシの背後では、2 つの TLS フラグを `--no-tls` に置き換え、バックエンドのホストへのバインドをプロキシに限定し、外部の `wss:` URL をアドバタイズしてください。証明書を更新したら、ワーカーを再起動してください。

## 確認と認可 {#verify-and-authorize}

コントローラーから次を実行します。

```sh
docker compose exec garcon garcon-cli executor wait <executor-id> --ready --timeout 60
```

必要な API プロファイルを割り当て、ワーカー上でネイティブのエージェントを認証します。`/projects` を参照できることをテストし、害のないタスクを実行してみます。コンテナー内のプロセスが CLI を通じて Garcon を操作する必要がない限り、ワーカーの [CLI のルール](/ja/executors/connect/#cli-grants)は**オフ**のままにしてください。**実行環境の管理を許可**は別のスイッチです。

## 永続化とアップグレード {#persist-and-upgrade}

ワーカーの状態は、プライベートなボリューム内の `/home/garcon/.garcon/executor` 配下に保存されます。ネイティブのエージェント状態、SSH、Git、スキルは、独立したワーカーのボリュームを使います。イメージを再作成してもそれらは保持され、ボリュームを削除すると失われます。ホストにインストールされたツールはコンテナー内では使えないため、プロジェクトの言語ランタイムは派生イメージに追加してください。

ワーカーはコントローラーと同じ選ばれたリビジョンでプルして再作成してください。作業を再開する前に、準備完了状態とバルク接続の健全性を確認してください。再起動しても、実行中のターンや配信されなかった変更操作の返信が回復するとは考えないでください。
