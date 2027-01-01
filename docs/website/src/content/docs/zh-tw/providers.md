---
title: "供應商與模型"
description: "設定原生登入與 API 供應商設定檔、選擇端點通訊協定、啟用 Direct Chat，以及探索模型清單。"
---

代理程式和模型的選擇會因執行器而異。先選擇工作在哪裡執行，再選擇整合以及該機器上可用的模型。

## 原生代理程式 {#native-agents}

Garcon 整合了 Claude Code、Codex、Google Antigravity、Cursor Agent、OpenCode、Amp、Factory Droid、Vercel fx 和 Pi。請將它們的 CLI、認證資訊和原生設定保留在執行它們的執行器帳號下。Garcon 的即時清單是模型、推理強度設定、權限模式、圖片、分叉與引導的權威依據。

Claude Code、Codex 和 Google Antigravity 的登入流程位於**設定 > 伺服器 > 供應商**。**其他代理程式**則涵蓋其他整合。在 CLI 允許的地方，可以使用支援的 CLI 訂閱方案；Garcon 不會取代供應商的計費或身分驗證規則。

並非每個整合都支援自訂端點或每一種控制項。例如，Claude 使用相容於 Anthropic Messages 的端點；Codex 則需要支援 Responses API。不要為 Codex 選擇只支援 Chat Completions 的端點。

[Vercel fx](/zh-tw/agents/#vercel-fx) 使用執行器原生的 fx 設定檔。請在 fx 本身內設定連線。Garcon 會檢查登入狀態，並從執行器的目前工作目錄列出模型。專案專屬的 fx 設定可以在聊天啟動時選擇不同的連線。

## 自訂供應商 {#custom-providers}

在**供應商**下方，新增一個 Anthropic Messages 或相容於 OpenAI 的設定檔。設定檔描述的是一個具體的帳號、端點設定和模型清單，而不只是供應商品牌。預設範本包含 Ollama、OpenRouter、Gemini、Fireworks、Together、Alibaba Cloud 和 Z.AI。

輸入端點和認證資訊。在**可使用的執行器**下選擇允許的執行器。新設定檔預設會選取**本機**，因此若只供遠端使用，請先取消勾選。另外選擇**測試來源**來測試端點並擷取模型，然後儲存。在儲存之前，探索結果都只是草稿資料。不同的帳號或各機器專屬的模型清單，請使用不同的設定檔。

跨機器共用設定檔之前，請先閱讀[執行器指派](/zh-tw/executors/providers/)。端點中的 `localhost` 一律指發出請求的那個執行器。

## 供應商 Proxy {#provider-proxies}

對於原生登入，請在**供應商**的登入控制項下方開啟**設定 Proxy**，或在**其他代理程式**的卡片上開啟。這會變更所選執行器上的代理程式設定。對於自訂設定檔，請選擇**編輯 > 設定 Proxy**，然後按**套用**與**儲存**。設定檔的政策會套用到所有獲指派的執行器，即使原生 CLI 使用這個設定檔也一樣。

| 模式 | 行為 |
| --- | --- |
| 繼承 | 使用執行器的 Proxy 環境變數。這是預設值。 |
| 直接連線 | 清除代理程式的 Proxy 環境變數，直接 API 呼叫也略過 Proxy。 |
| 自訂 | 輸入 HTTP Proxy 來源，例如 `http://proxy.example:3128`，用於 HTTP 或 HTTPS 目的地。方案（scheme）留空則直接連線。 |

自訂 Proxy 對 HTTPS 目的地使用 CONNECT。請省略認證資訊和路徑。預設的略過清單為 `localhost,127.0.0.1`。執行中的代理程式程序會保留其啟動時的環境變數，它們啟動的工具可能會繼承這些變數。

當草稿中的 Proxy 與已儲存的設定不同時，**從「執行器名稱」測試**和**擷取模型**會保護已儲存的金鑰。在儲存之前請先確認路由，或為測試提供明確的金鑰。Proxy 可以讀取未加密的 HTTP 流量。

## Direct Chat {#direct-chat}

Direct Chat 預設為關閉。開啟**設定 > 應用程式 > 行為 > 允許直接聊天**後，即可透過 Anthropic Messages、OpenAI Responses 或 Chat Completions 進行純模型對話。Direct Chat 會保留專案綁定並可接收明確提供的上下文，但沒有程式設計代理程式的檔案系統工具。

檔案提及、提示詞、腳本和訊息仍可能將專案內容傳送給模型。當任務需要執行工具時，請使用代理程式整合。

## Claude 上下文視窗 {#claude-context-windows}

Claude Code 需要 2.1.238 或更新版本。以 `[Nk]` 結尾的模型 ID（N 為 100 到 1000 之間的整數）會設定每個聊天自動壓縮的視窗大小，單位為千個 tokens。這個上限應反映支援的輸入限制，而不是輸入加輸出的總和。自訂供應商的模型清單必須包含這個精確、帶註記的 ID。

現有的 `[1m]` ID 會保留 Claude 的原生壓縮政策。變更視窗大小後，請啟動新的工作階段來驗證。

## 模型不見了 {#a-model-is-missing}

檢查所選的執行器、它的就緒狀態、原生登入、供應商指派、端點通訊協定以及已儲存的模型清單。在那台機器上重新整理探索結果。列在本機上的模型並不會自動在遠端執行器上可用。Ollama 專屬的檢查請參閱[本機模型](/zh-tw/local-models/)。
