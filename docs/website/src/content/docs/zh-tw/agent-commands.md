---
title: "代理程式撰寫的指令"
description: "了解 Garcon 用來處理識別碼、訊息、委派工作、排程與持久工單的頻內代理程式請求。"
---

新的助理請求請使用 [Garcon Script](/zh-tw/garcon-script/)。透過**更多操作 > 自動片段**選擇對應的內建腳本；若要針對該聊天目前的規則給予專屬指引，則選擇 `All calls`。現有的整合仍可能發出舊式 XML 指令。輸入框的斜線指令和外部 CLI 各有獨立的進入點。

## 放置位置與控制項 {#placement-and-controls}

請要求助理發出一個完整的 `<garcon-script>` 區塊，單獨放在自己的行上、位於 Markdown 圍欄之外。這個區塊必須是助理回覆中的最後一項內容，後面不能接任何工具呼叫。有些供應商會精簡寫在工具呼叫之前的文字，而在那段文字中的區塊永遠不會送達 Garcon。舊式請求也請放在獨立的訊息中，同樣位於助理回覆的最末端，後面不接任何工具呼叫。精簡後的進度更新絕不會執行指令。舊式指令與 Script 操作共用執行器的 [Script 規則](/zh-tw/permissions/#script-rules)。只要 Script 開啟，`chat_id()` 和 `garcon-get-chat-id` 都能運作。在排查舊版片段的問題之前，請先檢查那些規則。

## 識別碼與訊息 {#identity-and-messages}

使用 `chat_id()` 取得目前的聊天識別碼。若要傳給現有的收件者，請使用 `send_message(recipients, body)`。在揭露專案上下文之前，請先確認目的地。子聊天可以使用 `reply_parent(body)` 聯絡其上層聊天。

接收端的代理程式會在獨立的 `<garcon-message>` 區塊中讀取每則訊息、回覆或繼續聊天時的提示。區塊會包含傳送端的聊天 ID 和已儲存的聊天標題（如有）。回覆時，可分別使用 `hide_chat_id=True` 和 `hide_name=True` 從代理程式收到的內容中省略 ID 和標題。使用者仍能看到誰傳送了回覆。

## 委派工作 {#delegated-work}

請求一項範圍明確、預期結果清楚的審查。在獲得權限後，助理可以像這樣要求建立一個全新的子聊天：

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

在啟動另一個子聊天之前，請先用 `list_child_chats()` 檢查直接子聊天。後續追蹤請使用 `resume_child_chat(chat_id, prompt)`；若要停止工作但保留聊天，請使用 `stop_child_chat(chat_id)`。複製歷程記錄需要另外的權限，並且不會變更專案檔案。

若要建立不帶上層聊天的獨立聊天，請使用 `start_chat(prompt)`。繼續現有聊天請使用 `resume_chat(chat_id, prompt)` 並檢查其 `delivery` 欄位。隨繼續請求提供的 `permission_mode` 只套用於一個輪次。如果在繼續時切換代理程式，Garcon 則會改為儲存該模式。其他執行器上的子聊天無法在預設的「僅此執行器」範圍內使用 `reply_parent`。

開始和繼續會回傳受理回執 `chat_id`，而非完成。請子聊天以 `reply_parent` 回報簡短結果。使用 `chat_status` 和 `read_chat(chat_id, limit=3, text_limit=200)` 查看進度：running 表示仍在工作；`last_turn` 表示失敗或中斷；沒有該欄位的 idle 表示已完成或正在等待。如果智慧體記錄了錯誤列，其中會說明原因。使用 `read_chat` 讀取完整回答。沉默無法證明任何事：當機或使用量限制不會通知任何人。

若要進行兩次獨立審查並產出一份綜合報告，請[收集兩份獨立的審查](/zh-tw/garcon-script/#collect-two-independent-reviews)。

## 排程與工單 {#schedules-and-tickets}

若要透過 Python 建立[排程提示](/zh-tw/schedules/)，所有寫入操作都受 `schedules` 規則管轄。對於[工單](/zh-tw/tickets/)，在進行依賴修訂版本的變更（例如承接）之前，請先讀取該記錄。

## 結果與不確定的結果 {#results-and-unknown-outcomes}

獲准執行不等於完成。請將結果與所請求的子聊天對應起來。使用 `reply_parent` 取得子聊天結果，並使用 `read_chat` 檢查最新回答或錯誤。對於沒有加上 `async="true"` 的舊式 `<garcon-start-agent>` 或 `<garcon-resume-agent>`，Garcon 會為子聊天輪次等待最多一小時，然後回報 `result-unavailable`（`receipt-unavailable`）。可用的輸出可能是盡力而為的部分結果；上層聊天被刪除或重新載入，或控制器重新啟動，都可能干擾待處理的回呼，但不會復原子聊天已完成的工作。

當結果不明時，請在發出新的啟動請求之前先檢查現有的工作。新的請求可能會建立第二個子聊天。當自動化需要精確追蹤完成狀態時，[CLI](/zh-tw/cli/) 提供明確的輪次控制代碼。
