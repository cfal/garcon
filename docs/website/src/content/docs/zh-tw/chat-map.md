---
title: "聊天地圖"
description: "在聊天地圖中追蹤分叉與交接，並用側邊欄篩選器尋找委派的子聊天。"
---

聊天地圖顯示對話彼此之間的關係。它回答「這份工作從哪裡來？」的問題，而不需要你重新拼湊分頁順序或時間戳記。

[![版本發布審查畫面，包含代理程式報告、聊天地圖與側邊欄中的巢狀聊天](../../../../../../screenshots/readme-agent-coordination-dark.png)](/screenshots/readme-agent-coordination-dark.png)

## 開啟與導覽 {#open-and-navigate}

從工作區視窗的新增選單開啟**聊天地圖**。搜尋一個聊天、展開它的所有下層聊天，並選取其中一筆來開啟對話。在較大的工作區中，可以使用展開與收合控制項專注於單一工作項目。

每條連線都沿著一次分叉或交接，指回它所記錄的來源聊天。若只想找出一個聊天直接產生的分叉與交接，請在[側邊欄搜尋](/zh-tw/search/)中使用 `source:<chat-id>`。

## 建立有意義的衍生關係 {#create-meaningful-lineage}

將聊天分叉以探索另一種做法，或使用交接來帶著準備好的上下文繼續。這兩種動作都會在聊天地圖中建立連線，且兩者預設都不會指定委派的上層聊天。

對於委派的工作，請使用側邊欄的巢狀結構或 `parent:<chat-id>` 篩選器。使用 `--parent` 從 CLI 啟動，或用 [Garcon Script](/zh-tw/agent-commands/#delegated-work) 的 `start_child_chat` 啟動不複製歷程記錄的子聊天，會指定上層聊天，但不會建立地圖連線。用 `set-parent` 變更上層聊天也不會改變地圖。

使用 `start_child_chat(..., copy_history=True)` 由指令稿啟動時，會同時記錄兩種關係。側邊欄會顯示委派的上層聊天，而聊天地圖會顯示一條從被複製歷程記錄的那個聊天分出的分叉。

## 遺失或已封存的上下文 {#missing-or-archived-context}

草稿不包含在內。如果記錄中的來源無法使用，地圖可以在原位置顯示來源缺失。可以試著用[搜尋](/zh-tw/search/)尋找已封存的對話。已刪除的來源無法重新開啟。

若想畫出自己的連線而不影響分叉或交接歷程記錄，請使用[畫布](/zh-tw/canvases/)。
