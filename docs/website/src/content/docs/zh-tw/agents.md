---
title: "代理程式整合"
description: "在原生程式設計代理程式、Direct Chat 和 Shell 之間選擇，並了解如何在各執行器上安裝代理程式，以及哪些控制項會隨支援的功能而變化。"
---

在選擇代理程式之前先選擇執行器。該機器必須具備代理程式的可執行檔、原生登入狀態和專案工具鏈。Garcon 的即時清單會決定可用的模型、權限模式、推理強度控制項、附件和工作階段操作。

## 整合選項 {#integration-choices}

| 整合 | 設定位置 | 執行方式 |
| --- | --- | --- |
| Claude Code | 設定 > 伺服器 > 供應商 | 原生 Claude 工作階段，使用登入或支援的 Anthropic Messages 端點 |
| Codex | 設定 > 伺服器 > 供應商 | 原生 Codex 工作階段，使用登入或支援的 Responses 端點 |
| Google Antigravity | 設定 > 伺服器 > 供應商 | Antigravity CLI，搭配 Google 登入或 Gemini API 金鑰 |
| Cursor Agent | 設定 > 伺服器 > 其他代理程式 | 執行器本機的 Cursor CLI 與身分驗證 |
| OpenCode | 設定 > 伺服器 > 其他代理程式 | 執行器本機的 OpenCode 設定與供應商 |
| Amp | 設定 > 伺服器 > 其他代理程式 | 執行器本機的 Amp CLI 與登入 |
| Factory Droid | 設定 > 伺服器 > 其他代理程式 | 執行器本機的 Factory CLI 與登入 |
| Vercel fx | 設定 > 伺服器 > 其他代理程式 | 執行器本機的 fx CLI、登入與模型設定 |
| Pi | 設定 > 伺服器 > 其他代理程式 | 執行器本機的 Pi CLI 與設定 |
| Direct Chat | 設定 > 應用程式 > 行為 > 允許直接聊天（預設關閉），然後到伺服器 > 供應商 | 直接與模型對話，沒有原生程式設計代理程式工具工作階段 |
| Shell | 建立聊天時選擇 Shell | 執行器的 shell 指令或筆記；執行指令不需要模型認證資訊 |

官方容器包含這些原生 CLI。對於預建套件和原始碼建置，請在每個執行器上安裝你需要的 CLI，並檢查服務帳號的 `PATH`。**其他代理程式**顯示的是各整合的狀態和登入指令，而不是啟用開關。對於沒有受管理登入動作的代理程式，請在執行器上用執行 Garcon 的同一個作業系統帳號，從終端機登入。

## Claude Code {#claude-code}

請使用 Claude Code 2.1.238 或更新版本。`CLAUDE_BINARY` 會覆寫可執行檔的探索結果。「供應商」會顯示原生身分驗證狀態和登入控制項。自訂端點必須使用相容的 Anthropic Messages 通訊協定；Chat Completions 端點不能互相替代。

`[200k]` 之類的上下文視窗後綴取決於設定的 Claude 版本和模型。請使用即時清單，不要自行編造後綴。請參閱[供應商與模型](/zh-tw/providers/#claude-context-windows)。

在目前的 Claude 模型上，進度更新會以思考區塊的形式送達。只有當同一個回覆同時符合全部五個條件時，Garcon 才會把一個思考區塊視為進度更新：思考顯示方式為 `updates`、請求 ID 以 `req_` 開頭、模型名稱以 `claude-` 開頭、區塊具有非空白的簽章，以及區塊具有非空白的文字。來自其他供應商的推理內容仍保持為推理，除非某個閘道同時模仿了全部五個條件。Amazon Bedrock 以及會移除請求 ID 的閘道則維持原樣：它們的思考區塊仍保持為推理。如果某個閘道會改寫請求以索取思考摘要，可能會讓那些摘要顯示為進度更新。

## Codex {#codex}

請使用 Codex 0.180.0 或更新版本。在目標執行器的「供應商」中連接 Codex。`GARCON_CODEX_CLI` 會覆寫原生可執行檔路徑。自訂供應商需要相容於 Responses 的端點。請從模型清單查詢推理強度和權限模式的值；並非每個模型都接受每個推理強度等級。

在選擇更嚴格的權限模式之前，請先停止以完整權限執行中的 Codex 輪次。

Codex 透過 Garcon 提供原生壓縮功能。原生工作階段重新載入會讀取該代理程式儲存的工作階段；它不會取得另一台機器的登入狀態或檔案。

## Google Antigravity {#google-antigravity}

在執行器上安裝 Antigravity CLI（`agy`）。透過「供應商」登入，或在該機器上設定 `GEMINI_API_KEY`。如果可執行檔不在服務帳號的搜尋路徑中，請使用 `GARCON_ANTIGRAVITY_BINARY`。`GARCON_ANTIGRAVITY_AUTH_METHOD` 在金鑰存在時預設為 `gemini-api-key`，否則為 `oauth-personal`。其他登入方式請參閱[設定說明](/zh-tw/configuration/#native-executables-and-environment)。

## Cursor Agent {#cursor-agent}

在執行器上安裝 Cursor Agent 並登入其 CLI。`GARCON_CURSOR_BINARY` 會覆寫探索結果；`CURSOR_API_KEY` 可提供原生 API 金鑰。控制器上的瀏覽器登入並不會設定遠端 CLI 的環境。

## OpenCode {#opencode}

在執行機器上安裝 OpenCode 並設定其供應商。它的原生設定和工作階段資料庫會保留在執行器本機。OpenCode 提供原生壓縮功能。在選擇更嚴格的權限模式之前，請先停止在「略過權限」或「接受編輯」模式下執行中的輪次。在 Docker 中，請保留它的 XDG 資料與狀態資料卷，不要以為主機的設定目錄已經掛載進來。

## Amp {#amp}

在執行器上安裝 Amp 並驗證其 CLI 身分。`AMP_BINARY` 可指定另一個可執行檔。目前的整合宣告支援略過權限；不要因此推斷 Garcon 也會提供其他整合所提供的相同計畫、核准或端點控制項。

## Factory Droid {#factory-droid}

在執行器上安裝 Factory Droid 並驗證其原生 CLI 身分。`FACTORY_BINARY` 會覆寫其可執行檔路徑。讓它的原生認證資訊與歷程記錄留在執行帳號下，包括在 Docker 中獨立的工作程序資料卷內。

## Vercel fx {#vercel-fx}

安裝 [Vercel fx v0.0.20](https://github.com/vercel-labs/fx/releases/tag/v0.0.20)，並在所選執行器上執行 `fx login` 或設定模型連線。如果有另一個程式使用相同名稱，請設定 `GARCON_FX_BINARY`。官方容器包含 fx。

聊天接受文字，並以 fx 的 `ask` 模式執行。你可以核准工具、引導執行中的輪次、停止它，以及繼續工作階段。**從原生歷程記錄重新載入**需要 v0.0.20，並且需要對工作階段的獨佔存取權。分叉會使用 Garcon 對話記錄，並讓原生工作階段保持原狀。在自動化中的單次任務請選擇其他代理程式。

## Pi {#pi}

在執行器上安裝 Pi 並在其原生 CLI 中設定認證資訊。`GARCON_PI_BINARY` 或 `PI_BINARY` 可指定其可執行檔。`PI_CODING_AGENT_DIR` 會變更預設的 `~/.pi/agent` 資料目錄。`PI_CODING_AGENT_SESSION_DIR` 只覆寫工作階段目錄。如果替換或遷移後仍需要原生歷程記錄，請保留該位置。

Pi 沒有核准步驟，因此在每一種權限模式下，它的工具都以執行器所屬帳號的權限執行。

## Direct Chat 與 Shell {#direct-chat-and-shell}

Direct Chat 使用已設定的 OpenAI Responses、OpenAI Chat Completions 或 Anthropic Messages 端點進行對話。它不是正在執行專案工具的原生代理程式。[本機模型](/zh-tw/local-models/)會透過選定的執行器使用相容的端點。

[Shell 與筆記](/zh-tw/shell/)提供有記錄的指令輪次和筆記，而不需要程式設計代理程式工作階段。Shell 探索在 Linux 和 macOS 上提供，Windows 執行器不提供。自動 AI 標題產生是獨立的設定，仍可能會呼叫模型。

## 驗證整合是否正常 {#verify-an-integration}

選擇機器和代理程式，確認出現模型，然後在已知專案中提交一個唯讀任務。如果失敗，請從該機器的終端機檢查可執行檔、登入狀態、端點指派和專案工具。在本機上成功登入 CLI 並不能證明同一個整合在遠端也能運作。
