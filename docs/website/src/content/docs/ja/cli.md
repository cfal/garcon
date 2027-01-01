---
title: "CLI でのワークフロー"
description: "Garcon の CLI を通じて、実行環境やモデルを調べ、表示されるチャットを開始し、特定のターンを待ち、不確かな結果を確認します。"
---

ネイティブの Rust 製 CLI は、コントローラーと実行環境と一緒に提供されます。リリース用のバイナリは Bun や Rust ツールチェーンなしで動作します。CLI は、実行中のコントローラーを通じて、通常の表示可能な Garcon チャットを操作します。`garcon-cli` はコントローラーまたは実行環境と同じ OS アカウントで実行してください。ID を推測せず、正確なエージェント、モデル、プロバイダーを調べてください。

## ランタイムと実行対象 {#runtime-and-execution-target}

`--config-dir` はローカルの設定ルートを選びます。`--runtime controller|executor|auto` は認証されたローカルのリクエスト元を選びます。`--executor local|<uuid>` は、そのリクエスト元を通じて新しい作業をどこで実行するかを選びます。これらのオプションは互いに置き換えられません。

CLI はプライベートなローカル IPC 経由で接続します。ロールのどちらか一方だけにエンドポイントがある場合は、自動選択が機能します。両方存在する場合は、ロールを明示してください。Docker ではコンテナー内で CLI を実行してください。[接続のルール](/ja/cli-reference/#connection-rules)を参照してください。

リモートのゲートウェイ経由で使う場合は、ワーカーの [CLI のルール](/ja/permissions/#cli-rules)がその操作と対象を許可している必要があります。実行環境の管理は別のスイッチです。再開とフォークではチャットに保存された実行環境が維持され、差し替えの `--executor` オプションは拒否されます。

## 調べて開始する {#discover-and-start}

```sh
garcon-cli --runtime controller executor list --json
garcon-cli --runtime controller list agents --json
garcon-cli --runtime controller list models --executor <executor-id> --agent codex --json
garcon-cli --runtime controller start-async \
  --executor <executor-id> --cwd /srv/project \
  --agent codex --model <model-id> 'Review the changes without editing files.'
```

実行環境をまたぐ開始では、絶対パスの対象 `--cwd` を明示する必要があります。CLI はリモートの `~` を展開したり、そのパスを自分のマシンで調べたりしません。委任の関係を付けるには `--parent <chat-id>` を追加してください。設定を継承したり、コンテキストをコピーしたりするものではありません。

`start` は待機し、`start-async` は受け付けられたチャット ID とターン ID を返します。どちらも画面に表示される作業を作成します。`--json` を付けると構造化された結果が得られ、診断情報は stderr に送られます。特定のターンを待機するために、両方の ID を控えておいてください。

## 再開と確認 {#resume-and-inspect}

```sh
garcon-cli --runtime controller resume-async <chat-id> 'Check the regression test.'
garcon-cli --runtime controller status <chat-id> --messages 20
garcon-cli --runtime controller wait <chat-id> --turn <turn-id> --json
garcon-cli --runtime controller stop <chat-id>
```

後のターンで待機が終わらないようにするには、返された特定のターンのハンドルを `wait` に渡してください。`resume-async --allow-steer` は、対応している実行中のターンへの方向修正を許可します。権限の判断には現在のリクエストの識別情報が必要です。古いプロンプトを承認せず、最新のステータスを取得してください。

### 実行環境のゲートウェイ経由で再開する {#resuming-through-an-executor-gateway}

両方の resume コマンドには、スナップショットのために、範囲内のチャット、**チャットのメタデータ**、**会話履歴の読み取り**が必要で、さらに実行（Run）には**チャットの開始と再開**が必要です。

- `resume-async` は保存された権限を継承します（`manualBypass` と `bypassPermissions` を含みます）。`--allow-steer` を付けると、ビジー状態の Run（409 `SESSION_BUSY`）だけが方向修正（Steer）につながります。これにも**実行中のチャットの制御**が必要です。拒否された操作では、その試行は終了します。
- 同じエージェントの `resume` では、方向修正は行われません。どちらかのバイパスモードで保存されたチャットでターンを開始するには、`--permissions` で対応しているモードを選んでください。
- ターンの実行結果を読むにも**実行中のチャットの制御**が必要です。`start`、`resume`、プロンプト付きの `fork` の後に同じコントローラーでのポーリングが失敗した場合、実行は続行されている可能性があります。再送信する前に、stderr に出力されたチャット ID とターン ID を確認してください。stdout の JSON 出力は空のままです。

## リファレンスの系統 {#reference-families}

| タスク | コマンド |
| --- | --- |
| カタログ | `list agents`、`list models`、`list providers`、プロンプトとスクリプトの検索 |
| 実行 | `start`、`start-async`、`resume`、`resume-async`、`fork`、`fork-async`、`wait`、`status`、`stop` |
| コンテキスト | `chats`、`search`、`read`、`export`、`handoff`、`lookup-native-session` |
| 整理 | CLI ヘルプに記載されている名前変更、タグ付け、アーカイブ、メタデータの操作 |
| 承認 | `permission-decision`、`permission-answer` |
| 作業記録 | `ticket list/read/create/update/claim/release/close` と関連操作 |
| [ブラウザータブ](/ja/browser/) | `browser open`、`browser snapshot`、`browser release` |
| [スケジュール](/ja/schedules/) | `schedule list`、`schedule show`、`schedule history`、`schedule disable` |
| マシン | `executor list/create/update/connection/wait/enable/disable/delete` とプロバイダーの割り当て |

完全な例については [CLI リファレンス](/ja/cli-reference/)を参照するか、インストールされているビルドのコマンドを確認するには `garcon-cli --help` を実行してください。

## 変更操作と再試行 {#mutations-and-retries}

実行環境の作成、チャットの開始、その他の変更操作でレスポンスが失われても、自動的に再試行しないでください。まず状態を確認します。チケットの変更操作には、重複を排除して再試行するための固有の識別情報があります。出力されたリクエスト ID、ストア ID、ペイロード、解決済みのランタイムを保持してください。別のロールや実行環境は別の権限主体であり、元の書き込みとの重複排除にはなりません。
