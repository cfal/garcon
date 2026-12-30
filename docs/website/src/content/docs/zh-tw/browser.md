---
title: "瀏覽器分頁"
description: "在執行器上預覽應用程式、接管共用的瀏覽器分頁，並將它交還給代理程式。"
---

在[終端機](/zh-tw/terminals/)中執行你的開發伺服器。在同一個執行器上選擇**新增瀏覽器分頁**並輸入應用程式 URL，例如 `http://localhost:5173`。遠端分頁會直接連到那台機器的 localhost。

如果瀏覽器無法使用，請檢查執行器連線，並在該主機上安裝 Chromium 或 Chrome。你可以將 `GARCON_BROWSER_EXECUTABLE` 設為可執行檔路徑。Linux 和 macOS 執行器支援分頁功能。

## 從手機預覽遠端的變更 {#preview-a-remote-change-from-your-phone}

若要讓代理程式導覽網站，網站必須允許代理程式存取。在工作程序的 [CLI 規則](/zh-tw/executors/connect/#cli-grants)中，選擇**自訂**，允許**啟動與繼續聊天**並將範圍設為**僅此執行器**就已足夠。這同時也會讓工作程序帳號能啟動與繼續聊天。

1. [連接一個已安裝 Chromium 或 Chrome 的 Linux 或 macOS 工作程序](/zh-tw/executors/connect/#verify-the-connection)。在該工作程序的專案目錄中開啟終端機並啟動開發伺服器。讓它保持執行並記下連接埠。
2. 在該工作程序的一個聊天中，要求具有 shell 存取權的代理程式使用 `garcon-cli browser open http://localhost:5173`、導覽到變更過的畫面，並讓該分頁保持開啟、處於代理程式控制之下。請替換成你伺服器的連接埠。工作程序會連到它自己的回送位址，因此你可以讓伺服器繼續繫結在 localhost。
3. 在你的手機上開啟同一個 Garcon 工作區。在**設定 > 應用程式 > 外觀 > 行動版導覽列**中啟用**瀏覽器**。點選底部列上的**瀏覽器**，然後在**已開啟的瀏覽器分頁**下選擇代理程式的分頁。請確認執行器標籤。
4. 點選**接管控制**。試試變更過的互動操作，例如篩選清單再清除篩選。完成後，點選**讓代理程式繼續**。在窄螢幕上，請開啟**檢視操作**來找到它。

若要在 CLI 存取權關閉的情況下以手動方式預覽，請點選**瀏覽器 > 新增瀏覽器分頁**，在出現提示時選擇工作程序，並輸入 localhost URL。

## 共用控制權 {#share-control}

開啟代理程式的分頁即可觀看。選擇**接管控制**即可親自操作頁面，完成後再選擇**讓代理程式繼續**。代理程式無法從你手中奪走控制權。

每個執行器支援八個分頁。工作區中的每個人共用這些分頁和臨時的瀏覽器設定檔，包括已登入的工作階段。關閉一個分頁不會清除 Cookie。最後一個分頁關閉 60 秒後，瀏覽器會停止。請使用測試帳號，並在用完後登出。

## 從 CLI 操作分頁 {#drive-a-tab-from-the-cli}

將 `TAB_ID` 替換為 open 回傳的 ID，將 `e12` 替換為目前快照中的參照編號。

```sh
garcon-cli browser open http://localhost:5173 --json
garcon-cli browser snapshot TAB_ID
garcon-cli browser click TAB_ID e12
garcon-cli browser release TAB_ID
```

在頁面導覽之後，請先重新擷取快照再選擇其他元素。使用 `garcon-cli browser tabs` 檢查目前的持有者與開啟中的對話方塊。當目標是另一台機器時，請在每一條指令中重複加上 `--executor <uuid>`。

即使是使用者執行 CLI，仍然會套用「設定」中的**代理程式的瀏覽器存取權**規則。預設值允許存取網站和下載，拒絕上傳。在交接一個已登入的分頁之前，請先檢視網站例外規則。這些規則管轄的是 CLI 操作，而不是你直接與分頁的互動。
