---
title: "鍵盤快速鍵"
description: "查詢與自訂 Garcon 的工作區、聊天與編輯器快速鍵，包括各平台專用的修飾鍵與重疊的使用情境。"
---

開啟**設定 > 應用程式 > 快速鍵**即可變更或停用某個快速鍵綁定。快速鍵取決於目前作用中的工作區、聊天或檔案情境。指派一個重疊的快速鍵會解除衝突動作原本的綁定；重設則會恢復目前的預設值。

下表中的 `Primary` 代表 macOS 上的 Cmd 和其他平台上的 Ctrl。明確指定為 Ctrl 的快速鍵在 macOS 上仍是 Ctrl。瀏覽器和作業系統的快速鍵可能會在 Garcon 收到之前先攔截某些組合。

## 工作區與聊天 {#workspace-and-chat}

| 動作 | 預設快速鍵 |
| --- | --- |
| 指令面板 | Primary+P |
| 側邊欄搜尋 | 聊天情境中為 Primary+S |
| 新增聊天 | Ctrl+N |
| 展開式輸入框編輯器 | Ctrl+Shift+E |
| 重新命名聊天 | Ctrl+R |
| 刪除聊天 | Ctrl+Shift+D |
| 上一個／下一個分頁 | Ctrl+Shift+J / Ctrl+Shift+L |
| 上方／下方的聊天 | Ctrl+Shift+P / Ctrl+Shift+N |
| 循環切換視窗焦點 | Ctrl+Shift+O |
| 切換視窗全螢幕 | Ctrl+Shift+F |
| 設定 | Primary+, |
| 向上／向下捲動半頁 | Ctrl+U / Ctrl+D |
| 複製 / 貼上 | 未指派 |

## 檔案編輯器 {#file-editor}

| 動作 | 預設快速鍵 |
| --- | --- |
| 儲存 | Primary+S |
| 尋找 | Primary+F |
| 取代 | Primary+Alt+F |
| 跳至指定行 | Primary+Alt+G |
| 對應括號 | Primary+Shift+Backslash |
| 增加／減少縮排 | Primary+] / Primary+[ |
| 切換註解 | Primary+/ |
| 向上／向下複製行 | Alt+Shift+Up / Alt+Shift+Down |
| 向上／向下移動行 | Alt+Up / Alt+Down |
| 刪除行 | Primary+Shift+K |
| 上一個／下一個檔案 | Alt+Left / Alt+Right |

在 macOS 上，檔案返回／前進的預設快速鍵是 Ctrl+- 和 Ctrl+Shift+-。Alt 在 macOS 上標示為 Option。「儲存檔案」和「側邊欄搜尋」可以共用 Primary+S，因為它們的作用情境不同。

## 安全地自訂 {#customize-safely}

在「快速鍵」中選擇一項動作，並錄下你想要的按鍵組合。快速鍵綁定必須包含修飾鍵或功能鍵；這樣一般文字輸入才能在文字編輯器中正常使用。在接受變更之前，請先檢查被取代的其他快速鍵。如果某個動作原本的瀏覽器快速鍵比較常用，可以明確停用該動作的 Garcon 快速鍵。

偏好設定屬於這個瀏覽器。另一個瀏覽器或裝置可以使用不同的快速鍵。設定搜尋可以幫你找到介面和鍵盤控制項，而不會改變伺服器上的代理程式或執行設定。

**複製**與**貼上**預設未指派。無論如何指派，Cmd+C、Cmd+V、Ctrl+C 與 Ctrl+V 皆維持可用。複製會複製目前選取的內容，終端機中也是如此。貼上需要 iPad 應用程式或以 HTTPS 提供的頁面；兩者皆不可用時，設定會說明原因。檔案編輯器在 Vim 模式下會保留 Ctrl+C 與 Ctrl+V 自用。
