---
title: "工作区导航"
description: "在空间允许的情况下最多排布 25 个桌面窗口，浏览标签页和项目视图，整理聊天，并在手机上使用工作区。"
---

工作区把聊天、文件、Git 和终端汇聚到同一个浏览器中。桌面窗口用来组织视图；它们不会启动单独的控制器，也不会隔离仓库中的改动。

## 窗口与标签页 {#windows-and-tabs}

使用窗口的添加菜单可以打开聊天、文件、Git、[拉取请求](/zh-cn/pull-requests/)、历史记录、比较、聊天地图、画布、聊天看板、工单、一个[浏览器标签页](/zh-cn/browser/)或终端。从侧边栏的**更多操作**菜单可以打开[工作流](/zh-cn/workflows/)。可以在现有视图旁边拆分窗口，并按任务需要拖动调整分栏大小。工作重心变化时，可以在窗口之间移动标签页。

桌面工作区最多支持 25 个窗口。每次拆分后，两个新窗口都必须至少有 360 像素宽、240 像素高。如果无法拆分窗口，请退出全屏并给窗口腾出更多空间。

每个窗口有各自当前激活的标签页。全屏窗口会临时集中显示一个视图，但不会丢弃其余布局。关闭一个视图和删除一个聊天或停止一个智能体不是一回事。把工作留在后台无人看管之前，请先在侧边栏检查正在运行的任务。

做代码审查时，可以在聊天旁边打开 Git 工作台。用聊天地图追踪分叉和交接关系，或者在侧边栏里跟进委派的子聊天。不要打开过多窗口，以免屏幕放不下。

[![关于修订感知缓存的聊天中显示 TypeScript 和回归测试结果，旁边的 Git 工作台显示已暂存、未暂存和未跟踪的文件](../../../../../../screenshots/readme-development-loop-dark.png)](/screenshots/readme-development-loop-dark.png)

## 侧边栏整理 {#sidebar-organization}

给聊天重命名，让名字说明它的成果。给相关工作加上标签，把常回来的对话置顶，把已完成的工作归档而不是删掉有用的上下文。筛选器和已保存的搜索能让大量聊天便于管理；手动排序则允许你把一个聊天放到所在分区的顶部或底部。

侧边栏把聊天和[工作流运行](/zh-cn/workflows/#runs-in-the-sidebar)作为同一个列表加载。运行使用与聊天相同的行样式、分组、排序、置顶和归档规则，它创建的聊天嵌套在它下面。[搜索](/zh-cn/search/)可以直接打开某个聊天或运行，而 `workflow:` 可以把列表收窄到只显示运行。

归档后的撤销操作会恢复已确认归档的聊天，包括一批部分成功的归档操作中已确认成功的那一部分。撤销只改变归档状态，不改变你当前的选中项。删除则是另一种独立的破坏性操作。

## 项目与机器上下文 {#project-and-machine-context}

在打开终端、修改文件或暂存 Git 更改之前，请先确认执行器和目录。新建聊天会把目录浏览、置顶路径、工作树和模型列表都限定在所选机器上。各个视图可以分别指向不同的仓库；不要仅因为切换了选中的聊天，就假定所有打开的窗格都已经跟着换了目标。

## 移动端 {#mobile}

在窄屏幕上，请使用聊天、Git 和文件的底部导航。聊天菜单中的**打开终端**会回到该聊天所在机器上正在运行的终端，没有时则在那里启动一个。**终端**入口会一直留在导航栏里，直到你终止所有终端进程；如果想让它一直常驻导航栏，请在**设置 > 应用 > 外观 > 移动端导航栏**中开启它。其他视图通过各自的菜单进入，而不是把桌面的一整条标签栏硬挤到手机上。聊天菜单中的**打开 PR** 会显示所选项目的[拉取请求](/zh-cn/pull-requests/)。返回导航在条件允许时会保留发起进入时的上下文。

在小屏幕上阅读结构化内容时，推荐使用画布的列表视图。布局和视觉偏好设置属于你的浏览器；手机不需要照搬你桌面上的窗口排布。

[![手机上的发布审查聊天](../../../../../../screenshots/readme-mobile-coordination-dark.png)](/screenshots/readme-mobile-coordination-dark.png)

## 键盘与外观 {#keyboard-and-appearance}

打开**设置 > 应用 > 快捷键**可以查看、修改或禁用快捷键绑定。命令面板默认快捷键是 Cmd/Ctrl+P。主题和移动端导航栏请用**外观**设置，文件打开位置和片段触发符请用**行为**设置。

需要了解具体任务操作时，请继续阅读[聊天控件](/zh-cn/chats/)、[Git 审查](/zh-cn/git/)或[工单](/zh-cn/tickets/)。

## 更多工作区用法 {#more-workspace-tasks}

<div>
<p id="model"><a href="/zh-cn/concepts/">核心概念</a>：执行、项目与组织方式。</p>
<p id="first-chat"><a href="/zh-cn/getting-started/#start-your-first-chat">开始第一个聊天</a>，指定明确的项目和模型。</p>
<p id="control"><a href="/zh-cn/queues-and-steering/">控制活跃的轮次</a>：排队、引导、暂停与停止。</p>
<p id="organize"><a href="/zh-cn/boards/">聊天看板</a>、<a href="/zh-cn/canvases/">画布</a>和<a href="/zh-cn/chat-map/">聊天地图</a>分别从不同角度组织工作。</p>
<p id="context"><a href="/zh-cn/preambles/">前置指令</a>、<a href="/zh-cn/snippets/">片段</a>和<a href="/zh-cn/executors/handoffs/">分叉与交接</a>用于管理上下文。</p>
<p id="search"><a href="/zh-cn/search/">查找聊天</a>：使用筛选器和对话记录搜索。</p>
<p id="review"><a href="/zh-cn/git/">审查 Git 更改</a>并<a href="/zh-cn/pull-requests/">浏览拉取请求</a>。</p>
<p id="shortcuts"><a href="/zh-cn/keyboard-shortcuts/">键盘快捷键</a>可以按浏览器分别配置。</p>
<p id="persistence"><a href="/zh-cn/backups/">存储与备份</a>：区分控制器、执行器和浏览器各自保存的状态。</p>
</div>
