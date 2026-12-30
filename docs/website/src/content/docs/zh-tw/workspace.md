---
title: "工作區導覽"
description: "依可用空間排列最多 25 個桌面視窗、在分頁與專案檢視間導覽、整理聊天，並從手機使用工作區。"
---

工作區將聊天、檔案、Git 和終端機匯集到同一個瀏覽器中。桌面視窗用來組織檢視畫面；它們不會啟動獨立的控制器，也不會隔離儲存庫的變更。

## 視窗與分頁 {#windows-and-tabs}

使用視窗的新增選單來開啟聊天、檔案、Git、[Pull Request](/zh-tw/pull-requests/)、歷程記錄、比較、聊天地圖、畫布、聊天看板、工單、[瀏覽器分頁](/zh-tw/browser/)或終端機。從側邊欄的**更多操作**選單開啟[工作流程](/zh-tw/workflows/)。在現有檢視旁邊分割窗格，並依任務調整分割區大小。當工作內容改變時，可在視窗之間移動分頁。

桌面工作區最多支援 25 個視窗。每次分割都必須讓分割後的兩個新視窗至少各有 360 px 寬、240 px 高。如果無法分割某個視窗，請離開全螢幕模式並給該視窗更多空間。

每個視窗有自己的作用中分頁。全螢幕的視窗會暫時專注於單一檢視，而不捨棄版面配置中的其他部分。關閉檢視與刪除聊天或停止代理程式是不同的操作。在暫時離開前，請先在側邊欄檢查執行中的工作。

進行程式碼審查時，請在聊天旁邊開啟 Git 工作台。使用聊天地圖追蹤分叉與交接，或在側邊欄追蹤委派的工作。避免開啟超過螢幕能舒適顯示數量的視窗。

[![具備版本感知快取的聊天與 TypeScript 及回歸測試結果，旁邊是顯示已暫存、未暫存與未追蹤檔案的 Git 工作台](../../../../../../screenshots/readme-development-loop-dark.png)](/screenshots/readme-development-loop-dark.png)

## 側邊欄組織 {#sidebar-organization}

重新命名聊天以描述它們的成果。為相關工作加上標籤、釘選會經常回來看的對話，並將已完成的工作封存而不是刪除有用的上下文。篩選器和已儲存的搜尋讓龐大的清單變得容易管理；手動排序則讓你能把聊天放在其所屬區段的頂端或底端。

側邊欄將聊天與[工作流程執行](/zh-tw/workflows/#runs-in-the-sidebar)載入為同一份清單。一次執行使用與聊天相同的列、分組、排序、釘選與封存方式，而它建立的聊天會顯示在它底下。[搜尋](/zh-tw/search/)可以直接開啟聊天或執行，而 `workflow:` 會將清單縮小到只剩執行。

封存的「復原」會還原已確認封存的聊天，包括部分成功的批次中已確認成功的子集。「復原」改變的是封存狀態，不是你的選取範圍。刪除則是另一種具破壞性的操作。

## 專案與機器上下文 {#project-and-machine-context}

在開啟終端機、變更檔案或暫存 Git 變更之前，請先檢視執行器和目錄。「新增聊天」會將目錄瀏覽、釘選、工作樹和模型的範圍限定在所選的機器上。不同的檢視可能仍指向不同的儲存庫；不要因為目前選取了某個聊天，就假設每個開啟的窗格都已經改變目標。

## 行動版 {#mobile}

在窄螢幕上，請使用聊天、Git 和檔案導覽。聊天選單中的**開啟終端機**會回到該聊天所在機器上正在執行的終端機，或在那裡啟動一個。在終止所有終端機之前，**終端機**會一直留在底部列上；若要讓它永遠留在那裡，請在**設定 > 應用程式 > 外觀 > 行動版導覽列**中開啟它。其他檢視可以透過各自的選單開啟，而不必硬把桌面的分頁列塞進手機螢幕。聊天選單中的**開啟 PR** 會顯示所選專案的 [Pull Request](/zh-tw/pull-requests/)。返回導覽在支援時會保留發起操作時的上下文。

在小螢幕上閱讀結構化的畫面內容時，請使用畫布的「清單檢視」。版面配置和視覺偏好設定屬於你的瀏覽器；手機不需要模仿你桌面上的配置方式。

[![手機上的版本發布審查聊天](../../../../../../screenshots/readme-mobile-coordination-dark.png)](/screenshots/readme-mobile-coordination-dark.png)

## 鍵盤與外觀 {#keyboard-and-appearance}

開啟**設定 > 應用程式 > 快速鍵**即可檢視、變更或停用快速鍵綁定。指令面板預設為 Cmd/Ctrl+P。佈景主題與行動版導覽請使用**外觀**；檔案開啟位置與片段觸發字串請使用**行為**。

關於具體操作的詳細說明，請繼續閱讀[聊天控制項](/zh-tw/chats/)、[Git 檢視](/zh-tw/git/)或[工單](/zh-tw/tickets/)。

## 更多工作區操作 {#more-workspace-tasks}

<div>
<p id="model"><a href="/zh-tw/concepts/">核心概念</a>：執行、專案與組織方式。</p>
<p id="first-chat"><a href="/zh-tw/getting-started/#start-your-first-chat">開始第一個聊天</a>，明確指定專案與模型。</p>
<p id="control"><a href="/zh-tw/queues-and-steering/">控制執行中的輪次</a>：佇列、引導、暫停與停止。</p>
<p id="organize"><a href="/zh-tw/boards/">聊天看板</a>、<a href="/zh-tw/canvases/">畫布</a>和<a href="/zh-tw/chat-map/">聊天地圖</a>從不同角度組織工作。</p>
<p id="context"><a href="/zh-tw/preambles/">前置指令</a>、<a href="/zh-tw/snippets/">片段</a>與<a href="/zh-tw/executors/handoffs/">分叉和交接</a>用來管理上下文。</p>
<p id="search"><a href="/zh-tw/search/">尋找聊天</a>，結合篩選器與對話記錄搜尋。</p>
<p id="review"><a href="/zh-tw/git/">檢視 Git 變更</a>並<a href="/zh-tw/pull-requests/">瀏覽 Pull Request</a>。</p>
<p id="shortcuts"><a href="/zh-tw/keyboard-shortcuts/">鍵盤快速鍵</a>可依瀏覽器個別設定。</p>
<p id="persistence"><a href="/zh-tw/backups/">儲存與備份</a>說明控制器、執行器與瀏覽器狀態的區別。</p>
</div>
