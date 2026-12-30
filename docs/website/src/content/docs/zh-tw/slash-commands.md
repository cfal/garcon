---
title: "斜線指令參考"
description: "查詢 Garcon 內建的斜線指令，涵蓋上下文、分叉、排程、重新命名、排序、標籤、引導與片段插入。"
---

輸入框中的斜線指令由 Garcon 或選定的整合處理。它們不同於 [Garcon Script](/zh-tw/garcon-script/) 區塊，也不同於外部 CLI。

## 內建指令參考 {#built-in-reference}

| 指令 | 作用 |
| --- | --- |
| `/clear` | 僅限 Shell 與筆記：確認後移除畫面上顯示的帳本歷程記錄，但不會復原已執行的指令 |
| `/compact [instructions]` | 在支援的地方要求執行原生壓縮 |
| `/fork` | 使用整合可用的能力將對話分叉 |
| `/handoff <prompt>` | 帶著準備好並壓縮過的上下文，在新聊天中繼續 |
| `/in <duration> <prompt>` | 在目前這個已建立的聊天中排程提示詞 |
| `/rename <title>` | 重新命名此聊天 |
| `/move top` 或 `/move bottom` | 在「手動」排序下，將聊天調整到其所屬區段的頂端或底端 |
| `/tag add <tag>...` 或 `/tag rm <tag>...` | 新增或移除一或多個以空白分隔的聊天標籤 |
| `/steer <guidance>` | 在支援的地方引導目前的輪次 |
| `/st <guidance>` | `/steer` 的別名 |
| `/snippet <short-name> [arguments]` 或 `/s <short-name> [arguments]` | 將指定名稱的已儲存片段展開到輸入框中 |

選單會依能力和模式顯示內容。它也會列出探索到的代理程式指令和技能。名稱相符的內建指令優先於探索到的項目；選單中有出現某個項目，並不能證明每個執行環境都支援該操作。

## 壓縮與交接 {#compaction-and-handoff}

請檢查所選的整合是否支援原生壓縮。如果不支援，請改用交接，以較少的上下文繼續。

切換工作階段時，請使用交接來準備範圍受限的接續對話。壓縮和交接都不會複製專案檔案。從輸入框變更執行器時，會使用[交接](/zh-tw/executors/handoffs/)中說明的明確目的地流程。

## 時間語法與字面輸入 {#timing-and-literal-input}

`/in` 接受依序排列的 `d`、`h` 和 `m` 單位，範圍從 1 分鐘到 365 天，並且要求聊天已經建立。重複執行的工作以及暫停／恢復控制項則由排程編輯器處理。

在已儲存的 Shell 和筆記聊天中，輸入框會辨識 `/rename <title>`、`/move top|bottom`、`/tag add|rm <tags>`、`/in <duration> <text>`、單獨的 `/fork` 和經確認的 `/clear`。必須從第 0 欄開始並使用小寫字母。指令名稱與引數之間必須用 ASCII 空白分隔。`/fork` 和 `/clear` 後面只允許接尾隨的空白字元。

開頭的空白字元會略過輸入框動作。其他形式如 `/fork text`、`/compact` 和 `/steer` 會作為一般輸入傳遞。Shell 會把 `/md ` 和 `/markdown ` 當作 stdout 格式化的前綴。請參閱 [Shell 輸入](/zh-tw/shell/#literal-input)。

**`/in` 會儲存一筆可能在無人看管狀態下執行的單次輸入**。在每一種聊天模式下，只要聊天忙碌、有待處理的輸入或佇列已暫停，它就會略過該次執行。排定之前，請先閱讀[延遲的指令與筆記](/zh-tw/schedules/#delayed-shell-commands-and-notes)。

若要完整了解佇列、引導與停止之間的差異，請參閱[執行中輪次的控制](/zh-tw/queues-and-steering/)。
