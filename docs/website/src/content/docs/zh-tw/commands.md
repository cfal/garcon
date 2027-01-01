---
title: "指令介面"
description: "選擇正確的 Garcon 指令介面：輸入框斜線指令、代理程式撰寫的指令、可重複使用的技能，或外部 CLI。"
---

請依「誰發起操作」以及「操作在哪裡執行」來選擇。

<h2 id="slash">輸入框斜線指令</h2>

在對話輸入框中輸入 `/` 即可看到內建指令和探索到的代理程式指令。Garcon 內建指令包括清除畫面上顯示的歷程記錄、分叉、交接、佇列引導、標籤和延遲提示詞。可用的項目取決於聊天模式和整合能力。請參閱[斜線指令參考](/zh-tw/slash-commands/)。

<h2 id="composer">輸入框輸入</h2>

一般的聊天文字會變成提示詞，在代理程式忙碌時則會加入佇列。附件和檔案提及會加入上下文。提示詞會插入可編輯的文字。

在已儲存的 [Shell 或筆記聊天](/zh-tw/shell/#literal-input)中，輸入框會處理 `/rename`、`/move`、`/tag`、`/in`、單獨的 `/fork`，以及經確認的 `/clear`。開頭的空白字元會略過這些動作。Shell 仍然可以執行該輸入。**`/in` 可以排程無人看管的指令**。待處理的工作請查看[排程提示](/zh-tw/schedules/#delayed-shell-commands-and-notes)。

<h2 id="skills">技能與可重複使用的指令</h2>

[Garcon Skills](/zh-tw/skills/) 教導代理程式如何使用可見的協調介面。[提示詞和腳本](/zh-tw/prompts-and-scripts/)則將可重複使用的指令加入聊天上下文。安裝技能本身並不會啟用伺服器指令、授予工作區存取權，或自動啟動專門的代理程式。

<h2 id="agent-commands">代理程式撰寫的指令</h2>

執行中的助理可以要求執行 [Garcon Script](/zh-tw/garcon-script/) 操作，例如傳訊、啟動子聊天和更新工單。執行器的 [Script 規則](/zh-tw/permissions/#script-rules)同時適用於 Script 區塊和舊式指令。範例請參閱[代理程式撰寫的指令](/zh-tw/agent-commands/)。

對於涉及多個聊天、Shell 步驟或決策的可重複流程，請在啟動實際執行之前先[模擬工作流程](/zh-tw/workflows/)。

<h2 id="results">結果與不確定性</h2>

建立請求被接受不等於任務完成。請保留回傳的聊天、輪次或請求識別碼，檢視可見的子聊天，並使用正確的通訊協定等待。遺失結果並不能證明操作失敗。不要在逾時後盲目啟動第二個子聊天。

<h2 id="cli">外部 CLI</h2>

若要針對執行中的控制器編寫指令稿，請使用 [CLI 工作流程](/zh-tw/cli/)說明。`--runtime` 選擇已驗證的來源；`--executor` 選擇新工作的執行位置。透過 CLI 啟動的聊天仍然是普通的可見聊天。[完整參考](/zh-tw/cli-reference/)涵蓋精確的選項、讀取、寫入和等待行為。
