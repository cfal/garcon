---
title: "Pull Request"
description: "瀏覽專案開啟中的 Pull Request、讀取檢查結果、差異與現有留言，並用工作流程自動化審查。"
---

Pull Request 檢視是唯讀的。它列出單一專案開啟中的 Pull Request，並顯示每一個的檢查結果、差異、審查狀態和現有留言。Garcon 沒有儲存庫連線、自動審查或 Pull Request 觸發器，這個檢視本身也絕不會張貼或發表留言。

## 開啟專案 {#open-a-project}

選擇一個聊天，或在 [Git](/zh-tw/git/) 中選擇一個專案，然後在目前聊天的選單中選擇**開啟 PR**。你也可以從視窗的新增選單開啟 **Pull Request**。檢視會跟隨該專案所在的執行器，並使用該執行器的 `gh` 登入狀態讀取儲存庫，因此不需要另外連接或設定任何東西。

該執行器需要已安裝 `gh` 並在執行 Garcon 的帳號下完成登入，且簽出目錄必須存在於該機器上。位於遠端執行器上的專案會留在那個執行器上。若要查看另一個專案，請使用檢視頂端的執行器和資料夾控制項。當尚未選擇專案時，請先選擇一個。

## 閱讀 Pull Request {#read-a-pull-request}

瀏覽**需要我審查**、**需要我團隊審查**、**我建立的**和**其他開啟中的 PR** 這些群組，或搜尋並貼上 Pull Request 連結。選擇一個 Pull Request 即可閱讀它的**總覽**、**變更**和**檢查**。現有的審查留言會依照在 GitHub 上的樣子顯示在差異中。**在 GitHub 上開啟**會在該 GitHub 主機上開啟此 Pull Request。選擇**重新整理**可更新清單。切換到另一個專案或執行器會關閉目前開啟的 Pull Request。

## 檢查 GitHub CLI 狀態 {#check-github-cli-status}

開啟**設定 > 伺服器 > GitHub**。每個執行器會顯示其 GitHub CLI 是否已安裝及驗證身分，例如**已使用「login@host」連線**或**未驗證身分**。選擇**重新整理**可再次檢查。當執行器尚未驗證身分時，卡片會顯示要在該執行器上執行的 `gh auth login` 指令。這個頁面只回報狀態，不提供設定功能，也不連結任何東西。

## 用工作流程自動化審查 {#automate-reviews-with-a-workflow}

Garcon 本身不會自行啟動任何審查。若要審查每一個新的 Pull Request，請編寫一個[工作流程](/zh-tw/workflows/#watching-for-pull-requests)，使用能透過 `gh` 或 API 連到 GitHub 的一般代理程式。在提示詞中指示它等待、重複檢查直到找到新的 Pull Request，然後發出工作流程訊號。為每個訊號加上一個審查代理程式，並在你希望人工把關的地方加上決策步驟。Shell 步驟是執行檢查的選用方式之一。
