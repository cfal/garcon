---
title: "Garcon Script"
description: "讓助理從聊天中呼叫 Garcon 函式、試做一次聊天識別碼請求，並診斷被阻擋的操作。"
---

Garcon Script 讓執行中的助理從聊天內呼叫 Garcon 函式。來源執行器內建了 Python 評估器，不需要在系統上安裝 Python。每個執行器的 [Script 規則](/zh-tw/permissions/#script-rules)決定哪些請求會執行、先詢問或被拒絕。

## 試做唯讀請求 {#try-a-read-only-request}

1. 開啟**設定 > 伺服器 > 執行器**，選擇執行該聊天的執行器旁邊的**權限**。本機預設使用**特權**規則。除了「關閉」以外的任何預設組合都允許 `chat_id()`。
2. 在該執行器上開啟一個已儲存的聊天。若想要針對此聊天的專屬指引，請透過**更多操作 > 自動片段**選擇 `All calls`。它會列出目前規則允許的函式。其他內建腳本則為 Captain、代理程式、任務、訊息、排程、工單、Amp、Manager 和工作流程提供各自的專門指引。
3. 確認執行器已就緒。
4. 請助理使用 Garcon Script 回傳它自己的聊天 ID。它的回覆應包含像這樣的單一區塊：

```xml
<garcon-script>
return chat_id()
</garcon-script>
```

助理必須把開始標籤和結束標籤放在不同的行上、位於 Markdown 圍欄之外。這個區塊必須是助理回覆中的最後一項內容，後面不能接任何工具呼叫。有些供應商會精簡寫在工具呼叫之前的文字，而在那段文字中的區塊永遠不會送達 Garcon。你自己把這個範例貼進輸入框並不會執行它。請勿在同一則回覆中混入舊式指令。精簡後的進度更新絕不會執行指令。

## 收集兩份獨立的審查 {#collect-two-independent-reviews}

在 Git 專案中開啟一個已儲存的聊天，並確認有要審查的提交。讓簽出目錄保持在同一個提交，供兩位審查者使用。將 `run_child_chats` 設為**允許**，或在**標準**模式下核准啟動請求。只有列出子聊天不需要權限；`chat_status` 和 `read_chat` 需要 `read_chats` 權限。

兩個子聊天都會在上層聊天的專案中全新啟動，沿用上層聊天的代理程式和供應商權限模式。它們透過 `reply_parent` 回報結果，這需要該規則。若需要強制性的唯讀存取，請使用唯讀的執行環境；只靠提示詞本身無法防止寫入。

請要求助理執行下列區塊一次，收集兩份報告，然後回傳一份去除重複項目的問題清單，附上檔案位置以及任何未涵蓋到的範圍缺口。

```xml
<garcon-script>
scope = "Inspect HEAD with git show HEAD. Read only. Do not edit files or run tests. "
c1 = start_child_chat(
    scope + "Find correctness regressions. Cite files and lines.",
    title="Correctness review",
    preambles=["task:report"],
    script_permissions={"reply_parent": "allow"},
)
c2 = start_child_chat(
    scope + "Find missing test cases. Cite files and expected behavior.",
    title="Coverage review",
    preambles=["task:report"],
    script_permissions={"reply_parent": "allow"},
)
return [c1, c2]
</garcon-script>
```

每次啟動在 Garcon 接受工作後，只回傳 `chat_id`。每個子聊天透過 `reply_parent` 回報自己的摘要，接著使用裸 `return`，而不是回傳回執。其他執行器上的子聊天無法在預設的「僅此執行器」範圍內使用 `reply_parent`。沒有群組監看。沉默可能表示仍在執行、當機或忘記回報。使用 `chat_status` 和 `read_chat(chat_id, limit=3, text_limit=200)` 檢查子聊天：running 表示仍在工作；`last_turn` 表示失敗或中斷；沒有該欄位的 idle 表示已完成或正在等待。如果智慧體記錄了錯誤列，其中會說明原因。若要完整回答，請以更大的文字限制使用 `read_chat`。如果缺少報告，在重新啟動任何工作之前，先以 `list_child_chats()` 查看審查標題。

若要模擬並重複執行帶有明確人工決策的審查流程，請使用[工作流程](/zh-tw/workflows/)。

## 與範圍內的任何聊天互動 {#work-with-any-chat-in-scope}

`start_chat(prompt, **options)` 會建立一個獨立的聊天。啟動、繼續和停止任何聊天都需要 `run_chats` 權限，即使是直接子聊天也一樣。獨立聊天沒有上層聊天、啟動記錄或 `ref`。省略 `preambles` 會為其專案、代理程式和標籤套用預設值；傳入 `[]` 則表示不使用片段。子聊天預設不會取得任何片段。

`resume_chat(chat_id, prompt, **options)` 在現有聊天中開始另一個輪次。它會拒絕對呼叫者自身聊天操作。切換代理程式時，省略的權限模式和推理強度設定在支援的情況下會沿用；對於每個不支援的設定，則會套用新代理程式的預設值。解析後的權限模式不能超過呼叫者的權限模式，即使是繼承而來或預設選擇的也一樣。這兩個繼續呼叫都會回傳 `{chat_id, delivery}`，其中 Delivery 為 `started` 或 `steered`。兩個呼叫都接受 `agent_id`、`provider_id`、`endpoint_id`、`model`、`reasoning_effort` 和 `permission_mode`。省略的設定會保持原本的作用。搭配 `allow_steer=True` 且不帶設定時，可以用來引導執行中的輪次。接收方會看到寄件者的聊天 ID。

兩個啟動呼叫都接受 `project_path`、`tags` 和 `endpoint_id`。可以使用 `message_title`、`type`、`color` 和 `collapsible` 來調整啟動或繼續提示詞的呈現樣式。呈現樣式只影響對話記錄。在呼叫者專案之外的專案啟動聊天或變更設定，每次呼叫都需要一次核准。另一個執行器也算作另一個專案。切換代理程式，或提高一個與呼叫者代理程式無法比較的聊天的權限模式，也需要一次核准。處於「預設」模式的 Direct API 代理程式之間，可以在一般規則下互相切換。只有當呼叫者在同一個執行器上以略過模式執行工具時，才能略過這項額外核准。比呼叫者更寬鬆的模式會被拒絕。

使用 `chat_status` 和 `read_chat` 檢查聊天的階段和最新回答或錯誤。讀取聊天需要 `read_chats` 權限，即使是你自己的子聊天也一樣。其他執行器上的子聊天無法在預設的「僅此執行器」範圍內使用 `reply_parent`。

`stop_chat(chat_id)` 只會停止呼叫開始時正在執行的輪次。它會拒絕停止呼叫者自身的聊天及其所有祖先聊天。等待中的訊息會被暫停。

## 啟動工作流程 {#start-a-workflow}

請助理呼叫 `list_saved_workflows()`，然後用 `start_child_workflow(workflow=workflow_id, inputs=...)` 啟動選定的 ID。它也可以透過 `source=` 提供完整的工作流程原始碼。請檢閱每一項核准要求中的指令、位置和權限模式。聊天可以獨立於自己的輪次啟動一次執行。使用 `list_child_workflows()` 和 `get_child_workflow(run_id)` 追蹤執行進度，或使用 `stop_child_workflow(run_id)` 停止它。

工作流程結束時會向其啟動聊天傳送一份報告。當失敗的步驟、不明確的結果或啟動次數上限使進度停止時，它也會傳送一則通知。問題則會靜默等待。助理可以用 `get_child_workflow` 讀取未解決的問題與失敗的步驟、用 `answer_child_workflow` 回答，並用 `retry_child_workflow` 對符合條件的聊天或指令步驟重試最多兩次。執行檢視畫面會顯示是誰回答了問題。請在該畫面中檢查結果不明的作業、提高啟動次數上限，並核准略過權限檢查或使用新目的地的要求。

## 撰寫區塊 {#write-a-block}

每個區塊最多可呼叫 64 次，所有呼叫的回傳結果合計不得超過 1 MiB。

請使用具有有限次數迴圈和直接函式呼叫的同步 Python。開頭的 `chat_id` 可以用位置引數傳入；其他選用引數請用關鍵字傳入。不支援匯入模組、`await` 或任意的系統存取。當 Script 開啟時，助理可以在要求另一個子聊天之前，先用 `return list_child_chats()` 檢查現有的工作。

若要建立可重複使用的函式和特定角色的指令，請[匯入 Python 腳本](/zh-tw/snippets/)。函式簽章與限制請參閱[函式參考文件](https://github.com/cfal/garcon/blob/main/docs/garcon-script-reference.md)。

## 回應另一個聊天 {#respond-to-another-chat}

使用 `chat_status(chat_id=target)["pending_requests"]` 檢視待處理的代理程式要求。在使用 `answer_permission(target, request_id, "allow")` 核准或用 `"deny"` 拒絕之前，請先檢查工具輸入。對於問題，請使用 `answer_question(target, request_id, answers)`，每個問題對應一筆包含 `question_id` 和 `option_ids` 的項目。如果 `free_text` 為 true，你可以傳送 `text` 並將選項清單留空。如果 `notes` 為 true，你可以在選取的選項中加上 `notes`。若要求已變更，請重新整理狀態。

## 如果請求卡住 {#if-a-request-stalls}

檢查執行器的 [Script 規則](/zh-tw/permissions/#script-rules)、待處理的核准，以及執行器的大量傳輸連線。設為**詢問**的規則會在聊天中等待決定。指名另一台機器上聊天的請求需要更寬的 Script 範圍。被拒絕的區塊會附上一個通往該執行器權限設定的連結並結束。結果不確定可能代表變更已經發生。在重複寫入或改用舊式指令之前，請先檢查目標聊天、工單或排程。已驗證的區塊會在聊天中顯示為**執行 1 個 garcon-script** 列，並配上範圍受限的結果摘要。分享的連結、匯出檔和 CLI 讀取結果都會遮罩掉指令稿的原始碼。
