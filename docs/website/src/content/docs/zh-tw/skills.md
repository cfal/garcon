---
title: "Garcon Skills"
description: "安裝配套的技能包，並選擇用於協調、傳訊、委派、排程、工單與專門審查的工作流程。"
---

Garcon Skills 是選用的配套套件，用來教導相容的代理程式如何使用 Garcon 可見的控制介面。它獨立於 Garcon 應用程式本身，也不會建立新的工作程序權限。

## 安裝 {#install}

在代理程式載入技能的帳號／機器上執行：

```sh
git clone https://github.com/cfal/garcon-skills.git
cd garcon-skills
./link.sh
```

安裝程式會把這些技能連結到 `~/.claude/skills`、`~/.codex/skills`、`~/.agents/skills` 和 `~/.pi/agent/skills`。它會取代已存在的同名項目，包括非符號連結的項目。請先備份本機的自訂內容。請讓這份簽出目錄保持可用，因為安裝後的項目都是連結。

若要移除，請在簽出目錄中執行 `./unlink.sh`，它只會移除指回該目錄的符號連結。在控制器上安裝並不會把技能安裝到遠端執行器上；請在代理程式實際執行的機器上重複設定。

Garcon 隨附了用於 Captain、Amp 專門角色、獨立代理程式、委派任務、訊息、排程、工單、受管理團隊和工作流程的腳本。對於在 Garcon 聊天內進行的工作，建議優先選擇對應的[提示詞和腳本](/zh-tw/prompts-and-scripts/)；它不需要另外安裝配套技能。這個套件則適用於以 CLI 為基礎的工作流程，以及 Garcon 尚未提供為提示詞和腳本的技能。

## 選擇工作流程 {#choose-a-workflow}

| 技能 | 用途 |
| --- | --- |
| `garcon-captain` | 搜尋、檢視、整理與協調可見的聊天 |
| `garcon-agent` | 透過 CLI 啟動或繼續所選的 Pi、Claude、Codex 或 OpenCode 代理程式 |
| `garcon-task` | 使用聊天內指令管理直接委派的子聊天 |
| `garcon-message` | 傳送訊息到現有的聊天；除非明確匿名，否則會顯示來源出處 |
| `garcon-schedule` | 在目前聊天中排程未來或重複執行的提示詞 |
| `garcon-ticket` | 讀取、建立、承接、更新與關閉持久保存的工單 |
| `garcon-amp` | 讓上層代理程式能使用全新的 Oracle、Finder、Librarian 與 Reporter 專門角色 |

請要求範圍明確的工作流程：與其含糊地叫代理程式「派幾個助手來」，「用 Garcon 請人獨立審查這份差異」這樣的指示會有用得多。請指明目錄、預期結果、編輯限制和驗證標準。

## 需求與權限 {#requirements-and-authority}

請針對技能所使用的操作檢查 [Script 規則和執行器 CLI 權限](/zh-tw/permissions/)。遠端的 CLI 啟動器需要有授權的工作程序帳號，以及可探索到的執行環境。

技能使用精確的即時清單值，並回傳可見的聊天、訊息或結果。它們不會授予略過權限、不會同步檔案，也不保證工作成功。請檢視每一個結果和實際的差異。

## 技能與提示詞和腳本的差別 {#skills-versus-prompts-and-scripts}

[提示詞和腳本](/zh-tw/prompts-and-scripts/)可以為聊天提供指令或 Python 函式。而技能可能還需要在執行器上有本機檔案或啟動器。

在使用舊版的 XML 範例之前，請先將已安裝的技能對照目前的[代理程式指令控制](/zh-tw/agent-commands/)。
