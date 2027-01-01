---
title: "CLI 工作流程"
description: "透過 Garcon CLI 探索執行器與模型、啟動可見的聊天、等待特定的輪次，並檢查結果不確定的操作。"
---

原生 Rust 版的 CLI 會隨控制器和執行器一起提供。發行版的二進位檔不需要 Bun 或 Rust 工具鏈即可執行。CLI 透過執行中的控制器操作一般的可見 Garcon 聊天。請在與控制器或執行器相同的作業系統帳號下執行 `garcon-cli`。請查出確切的代理程式、模型和供應商，不要猜測 ID。

## 執行環境與執行目標 {#runtime-and-execution-target}

`--config-dir` 選擇本機設定根目錄。`--runtime controller|executor|auto` 選擇已驗證的本機來源。`--executor local|<uuid>` 選擇新的工作透過該來源在哪裡執行。這些選項不能互相替代。

CLI 透過私人的本機 IPC 連線。當恰好只有一個角色擁有端點時，自動選擇才能運作。如果兩者都存在，請明確指定角色。在 Docker 中，請在容器內執行 CLI。請參閱[連線規則](/zh-tw/cli-reference/#connection-rules)。

透過遠端閘道使用時，需要工作程序的 [CLI 規則](/zh-tw/permissions/#cli-rules)允許該操作和目標。執行器管理則是另一個獨立的開關。繼續聊天和分叉會保留聊天已儲存的執行器，並拒絕另外指定的 `--executor` 選項。

## 探索與啟動 {#discover-and-start}

```sh
garcon-cli --runtime controller executor list --json
garcon-cli --runtime controller list agents --json
garcon-cli --runtime controller list models --executor <executor-id> --agent codex --json
garcon-cli --runtime controller start-async \
  --executor <executor-id> --cwd /srv/project \
  --agent codex --model <model-id> 'Review the changes without editing files.'
```

跨執行器的啟動需要明確指定絕對路徑的目標 `--cwd`。CLI 不會展開遠端的 `~`，也不會在自己的機器上檢查那個路徑。若要建立委派關係，請加上 `--parent <chat-id>`；它不會繼承設定或複製上下文。

`start` 會等待結果；`start-async` 則會立即回傳已接受的聊天 ID 和輪次 ID。兩者建立的都是可見的工作。`--json` 會輸出結構化結果；診斷訊息則輸出到 stderr。請保留這兩個 ID，以便用於等待特定輪次。

## 繼續與檢查 {#resume-and-inspect}

```sh
garcon-cli --runtime controller resume-async <chat-id> 'Check the regression test.'
garcon-cli --runtime controller status <chat-id> --messages 20
garcon-cli --runtime controller wait <chat-id> --turn <turn-id> --json
garcon-cli --runtime controller stop <chat-id>
```

當你不希望稍後的輪次誤觸發你的等待時，請將 `wait` 搭配確切回傳的輪次控制代碼使用。`resume-async --allow-steer` 允許在支援時引導執行中的輪次。權限決定需要目前的要求識別碼；請取得最新的狀態，而不要核准過時的提示。

### 透過執行器閘道繼續聊天 {#resuming-through-an-executor-gateway}

兩個繼續聊天的指令都需要範圍內的聊天、用於快照的**聊天中繼資料**與**讀取對話記錄**規則，以及用於執行（Run）動作的**啟動與繼續聊天**規則。

- `resume-async` 會繼承已儲存的權限，包括 `manualBypass` 和 `bypassPermissions`。加上 `--allow-steer` 時，只有忙碌的執行動作（409 `SESSION_BUSY`）才會改用引導（Steer）。這也需要**控制執行中的聊天**。被拒絕的動作會直接結束該次嘗試。
- 同代理程式的 `resume` 絕不使用引導。若要在以任一略過模式儲存的聊天上啟動輪次，請用 `--permissions` 選擇支援的模式。
- 讀取回條也需要**控制執行中的聊天**。如果在 `start`、`resume` 或帶提示詞的 `fork` 之後，輪詢在同一個控制器上失敗，執行仍可能會繼續。重新送出之前，請先檢查 stderr 上印出的聊天和輪次 ID。此時 JSON stdout 會保持空白。

## 指令分類 {#reference-families}

| 任務 | 指令 |
| --- | --- |
| 清單查詢 | `list agents`、`list models`、`list providers`、提示詞和腳本探索 |
| 執行 | `start`、`start-async`、`resume`、`resume-async`、`fork`、`fork-async`、`wait`、`status`、`stop` |
| 上下文 | `chats`、`search`、`read`、`export`、`handoff`、`lookup-native-session` |
| 組織管理 | CLI 說明中描述的重新命名、標籤、封存與中繼資料操作 |
| 核准 | `permission-decision`、`permission-answer` |
| 工作記錄 | `ticket list/read/create/update/claim/release/close` 與相關操作 |
| [瀏覽器分頁](/zh-tw/browser/) | `browser open`、`browser snapshot`、`browser release` |
| [排程](/zh-tw/schedules/) | `schedule list`、`schedule show`、`schedule history`、`schedule disable` |
| 機器 | `executor list/create/update/connection/wait/enable/disable/delete` 與供應商指派 |

完整範例請參閱 [CLI 參考](/zh-tw/cli-reference/)，或執行 `garcon-cli --help` 查看你安裝版本中的指令。

## 變更操作與重試 {#mutations-and-retries}

在遺失回應之後，不要自動重試建立執行器、啟動聊天或其他變更操作。請先檢查狀態。工單變更有專用的重試識別碼，可避免重複寫入：請保留印出的請求 ID、存放區 ID、酬載和已解析的執行環境。不同的角色或執行器代表不同的權限來源，不會與原本的寫入操作去重。
