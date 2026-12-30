---
title: "尋找聊天"
description: "從搜尋開啟聊天或工作流程執行、用中繼資料篩選條件縮小側邊欄範圍，並在對話記錄中搜尋實際說過的內容。"
---

使用搜尋來開啟聊天或工作流程執行，使用聊天篩選器來縮小側邊欄範圍，使用對話記錄搜尋來找出實際討論過的內容。篩選器與對話記錄搜尋是兩種獨立的操作，所需的輸入和儲存空間也不同。

## 從搜尋開啟聊天或執行 {#open-a-chat-or-run-from-search}

選擇側邊欄頂端的搜尋按鈕，或在聊天作用中時按 Primary+S。當你輸入時，結果清單會一起列出符合條件的聊天和[工作流程執行](/zh-tw/workflows/#runs-in-the-sidebar)。選取一筆結果，或在反白的列上按 Enter，即可在主窗格中開啟該聊天或執行。接著查詢字串會持續縮小側邊欄的範圍，直到你清除它為止。上下方向鍵可以移動反白位置。Escape 會關閉搜尋並捨棄輸入的查詢字串，側邊欄則保留目前的篩選條件。

排序選單可依**最符合**、**最近活動**或**建立時間**排列結果。啟用[對話記錄搜尋](#enable-transcript-search)後，對話記錄符合條件的聊天也會一併出現，並附上一小段符合內容的摘要，點選後會直接開啟到該則訊息的位置。標記了**在搜尋對話方塊顯示**的已儲存搜尋會以膠囊按鈕的形式顯示在結果上方。

## 篩選聊天清單 {#filter-the-chat-list}

查詢會將側邊欄縮小為符合條件的聊天與執行。已儲存的搜尋可以從側邊欄的膠囊按鈕或側邊欄的**更多操作**選單套用其查詢；選取聊天列上的標籤則會把它加入目前的查詢。清單上方的橫幅會顯示作用中的查詢，其關閉按鈕可以清除該查詢。

搜尋標題和中繼資料。含有空格的值請加上引號；在單一運算子內要用「或」列舉多個選項請使用直線 `|`（範例見下）：

```text
tag:review agent:claude|codex is:!archived
title:"release candidate"
parent:1785337200123456
project:api status:unread
```

支援的中繼資料運算子包括 `title:`、`tag:`、`agent:`、`model:`、`project:`、`id:`、`parent:`、`source:`、`status:active`、`status:unread` 和 `is:` 群組。`is:!archived` 會排除已封存的聊天。重複的標籤群組會疊加限制條件；群組內的直線符號則提供替代選項。

把常用的篩選條件儲存起來供重複工作使用，而不必每次重新組合。運算子的值無效時應該修正，不要假設系統會忽略它。`is:` 接受 `pinned`、`normal` 或 `archived`，並可在前面加上 `!` 來排除該群組。

時間邊界請使用 `created-before:`、`created-after:`、`updated-before:` 和 `updated-after:`。這些值接受日曆日期（UTC 午夜）或帶有秒數和明確時區的完整時間戳記：

```text
tag:review created-after:2026-10-01 updated-before:2026-10-20T12:00:00Z
```

詞組、單字、字面與前綴查詢模式、排序順序、分頁和限定範圍的結果讀取的說明，請參閱 [CLI 搜尋參考](/zh-tw/cli-reference/#search-and-chat-history)。

## 尋找工作流程執行 {#find-workflow-runs}

[工作流程執行](/zh-tw/workflows/#runs-in-the-sidebar)與聊天共用清單，並接受相同的查詢語法。`workflow:` 符合每一次執行；`workflow:release` 符合名稱包含該文字的執行；`workflow:"Release notes"` 符合顯示名稱與該字串完全相同的執行；`workflow:id:<id>` 則透過穩定的識別碼比對單一已儲存的工作流程，不受重新命名與修訂版本影響。加上 `is:archived` 可將已封存的執行納入結果。

`title:`、`project:`、`status:`、`is:`、`id:` 和時間篩選器也適用於執行；純文字會依執行的名稱和專案路徑來比對執行。`parent:` 比對某聊天底下的聊天和執行。`tag:`、`agent:`、`model:` 和 `source:` 只比對聊天。對話記錄的符合項目屬於聊天，因此只有當執行本身的摘要符合時，執行才會出現在結果中。在「工作流程」中選擇**檢視執行項目**會將側邊欄篩選器設為單一已儲存工作流程的執行。清除搜尋即可恢復合併顯示的清單。

## 啟用對話記錄搜尋 {#enable-transcript-search}

開啟**設定 > 伺服器 > 一般**並啟用對話記錄搜尋。它預設為關閉。為保留的內容建立索引可能需要一些時間；在斷言某個詞組不存在之前，請先檢查索引進度以及失敗或不支援的項目。

搜尋支援詞組、單字比對和字面查詢，並可依相關性或時間排序。結果會指向持久保存的對話記錄位置，而不只是把聊天開啟到最新的訊息。

對話記錄搜尋會在空格和標點符號處切分文字，因此在中文和日文裡，每一段連續不斷的字元都算作一個詞。三個或更多字元的搜尋可以找到以它開頭的那些詞；較短或加了引號的搜尋，則只會找到與它完全相符的詞。

停用對話記錄搜尋會移除它的索引。這不會刪除聊天或供應商的原生歷程記錄。清除或刪除對話記錄內容，也同樣會改變未來搜尋能找到的範圍。

## 從 CLI 搜尋 {#search-from-the-cli}

針對預期的控制器設定執行：

```sh
garcon-cli --runtime controller transcript-search enable
garcon-cli --runtime controller transcript-search status --json
garcon-cli --runtime controller search '"version bump"' --json
garcon-cli --runtime controller read <chat-id> <ordinal> -B 5 -A 5 --transcript-view-id <view-id>
```

使用回傳的聊天 ID、序數和對話記錄檢視 ID 來讀取有範圍限制的上下文。保留的搜尋結果可能會回報不完整或被截斷的涵蓋範圍。在不完整的索引中找不到某項結果，不能證明該操作從未發生過。

使用 `parent:<id>` 尋找直接的委派子聊天，使用 `source:<id>` 尋找[聊天地圖](/zh-tw/chat-map/)中顯示的直接分叉與交接。持久保存的工作記錄請使用獨立的[工單篩選器](/zh-tw/tickets/)。
