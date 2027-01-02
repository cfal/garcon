---
title: "エージェントが発行するコマンド"
description: "識別情報、メッセージ、委任作業、スケジュール、永続的なチケットに関する、Garcon のバンド内エージェントリクエストを理解します。"
---

新しいアシスタントのリクエストには [Garcon Script](/ja/garcon-script/) を使います。**その他の操作 > 自動スニペット**で、目的に合う組み込みスクリプトを選ぶか、チャットの現在のルールに合わせた案内を受けるには `All calls` を選びます。既存の連携では、従来の XML コマンドが出力されることがあります。入力欄のスラッシュコマンドと外部の CLI は、それぞれ別の入口を持っています。

## 配置と制御 {#placement-and-controls}

アシスタントに対して、Markdown のコードフェンスの外側の独立した行に、完全な `<garcon-script>` ブロックを 1 つ出力するよう依頼してください。そのブロックはアシスタントの応答の最後の要素である必要があり、後続にツール呼び出しがあってはいけません。プロバイダーによっては、ツール呼び出しの前に書かれたテキストが短くまとめられることがあり、そのテキスト内のブロックは Garcon に届きません。従来のリクエストも別のメッセージに入れ、同様にアシスタントの応答の最後、後続にツール呼び出しのない位置に置いてください。短くまとめた進捗更新ではコマンドは実行されません。従来のコマンドと Script の操作は、実行環境の [Script のルール](/ja/permissions/#script-rules)を共有します。`chat_id()` と `garcon-get-chat-id` はどちらも Script がオンのときに使えます。古いスニペットのトラブルシューティングを行う前に、これらのルールを確認してください。

## 識別情報とメッセージ {#identity-and-messages}

現在の識別情報を取得するには `chat_id()` を使います。送信先が既存の相手の場合は `send_message(recipients, body)` を使います。プロジェクトのコンテキストを開示する前に、送信先を確認してください。子チャットは `reply_parent(body)` を使って親チャットに届けることができます。

受信側のエージェントには、メッセージ、返信、再開時のプロンプトがそれぞれ別の `<garcon-message>` ブロックで届きます。送信元のチャット ID と保存済みのタイトルがあれば、ブロックに含まれます。返信時に `hide_chat_id=True` で ID を、`hide_name=True` でタイトルを個別に省略できます。ユーザーには引き続き返信元が表示されます。

## 委任した作業 {#delegated-work}

範囲と期待する結果を明示した、範囲の限定されたレビューを依頼します。権限があれば、アシスタントは次のように新しい子チャットを要求できます。

```xml
<garcon-script>
child = start_child_chat(
    "Review the parser diff without editing files.",
    preambles=["task:report"],
    script_permissions={"reply_parent": "allow"},
)
return child["chat_id"]
</garcon-script>
```

別の子を開始する前に、`list_child_chats()` で直接の子チャットを確認してください。追加の指示を送るには `resume_child_chat(chat_id, prompt)` を、チャットを残したまま作業を止めるには `stop_child_chat(chat_id)` を使います。履歴をコピーするには別の権限が必要で、プロジェクトのファイルはそのまま残ります。

親を持たないチャットには `start_chat(prompt)` を使います。既存のチャットを続けるには `resume_chat(chat_id, prompt)` を使い、`delivery` フィールドを確認してください。再開時に指定した `permission_mode` は 1 ターンに適用されます。再開時にエージェントを切り替えた場合、Garcon はそのモードを保存します。別の実行環境の子チャットは、デフォルトの「この実行環境のみ」スコープでは `reply_parent` を使えません。

開始と再開は完了ではなく、受理レシートとして `chat_id` を返します。子チャットには `reply_parent` で短い結果を送るよう依頼してください。`chat_status` と `read_chat(chat_id, limit=3, text_limit=200)` で進捗を確認します。running は作業中、`last_turn` は失敗または中断を示し、それがない idle は完了または待機中です。エラー行があれば、そこに理由があります。完全な回答には `read_chat` を使います。クラッシュや使用量制限では、誰にも通知されません。

独立した 2 つのレビューと統合レポート 1 件を得るには、[2 つの独立したレビューを集めてください](/ja/garcon-script/#collect-two-independent-reviews)。

## スケジュールとチケット {#schedules-and-tickets}

Python を通じて[スケジュール済みプロンプト](/ja/schedules/)を作成するには、すべての書き込みで `schedules` ルールを使います。[チケット](/ja/tickets/)では、自分に割り当てるなどのリビジョンに依存する変更を行う前に、レコードを読んでください。

## 結果と不明な結果 {#results-and-unknown-outcomes}

受け付けられたことは、完了したことを意味しません。結果を、要求した子チャットに対応づけてください。子の結果には `reply_parent` を使い、最新の回答やエラーは `read_chat` で確認します。`async="true"` のない従来の `<garcon-start-agent>` や `<garcon-resume-agent>` では、Garcon は子のターンを最長 1 時間待ち、その後 `result-unavailable`（`receipt-unavailable`）を報告します。利用できる出力はベストエフォートであり得ます。親の削除や再読み込み、コントローラーの再起動によって保留中のコールバックが中断される可能性がありますが、子の作業は取り消されません。

結果が不明な場合は、新たに開始する前に既存の作業を確認してください。新しいリクエストは 2 つ目の子を作ってしまうことがあります。自動化で特定のターンの完了を追跡する必要がある場合は、[CLI](/ja/cli/) が特定のターンのハンドルを提供します。
