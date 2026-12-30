---
title: "在登入時執行 Garcon"
description: "在 Linux、macOS 或 Windows 上設定登入時自動啟動控制器、檢視記錄、在更新後重新啟動，以及移除自動啟動。"
---

[安裝 Garcon](/zh-tw/installation/) 並在你的一般帳號下先執行一次。檢查專案目錄是否存在，以及代理程式的 CLI 是否在服務的 `PATH` 中。在啟動服務之前，請先停止前景執行的控制器。同一個設定目錄一次只能供一個控制器使用。

以下範例使用 `~/.garcon`，並會在當機後重新啟動控制器。開啟 `http://127.0.0.1:8080` 驗證是否已啟動，或使用記錄中 **Started at** 那一行顯示的位址。更新之後，請讓執行中的工作完成再重新啟動服務。

Linux 和 macOS 請使用位於 `~/.local/bin` 的[安裝程式](/zh-tw/installation/#linux-and-macos)指令。將範例中的專案目錄換成你自己的路徑。若使用原始碼建置或解壓縮的套件，請使用控制器的絕對路徑，並讓相符的執行器放在它旁邊。

## Linux（systemd 使用者服務） {#linux-systemd-user-service}

將下列單元檔儲存為 `garcon.service`，放在 `~/.config/systemd/user/` 下；如果有設定 `$XDG_CONFIG_HOME`，則放在 `$XDG_CONFIG_HOME/systemd/user/` 下。請先建立該目錄。

```ini
[Unit]
Description=Garcon
After=network-online.target

[Service]
Environment=GARCON_CONFIG_DIR=%h/.garcon
Environment=PATH=%h/.local/bin:/usr/local/bin:/usr/bin:/bin
ExecStart=%h/.local/bin/garcon-controller --project-base-dir %h/repos
Restart=always
RestartSec=10

[Install]
WantedBy=default.target
```

啟用服務並檢查其狀態：

```bash
systemctl --user daemon-reload
systemctl --user enable --now garcon
systemctl --user status garcon
```

若要在不登入的情況下開機就啟動，可選擇為你的使用者啟用 lingering（常駐）。

```bash
loginctl enable-linger "$USER"
```

追蹤記錄：

```bash
journalctl --user -u garcon -f
```

重新啟動服務：

```bash
systemctl --user restart garcon
```

若要移除自動啟動，請停用服務並刪除單元檔：

```bash
systemctl --user disable --now garcon && rm "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/garcon.service"
```

## macOS（LaunchAgent） {#macos-launchagent}

建立 `~/Library/LaunchAgents/`，並將下列檔案儲存為 `~/Library/LaunchAgents/app.garcon.plist`。將每一個 `/Users/you` 替換成你的家目錄。

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>app.garcon</string>
  <key>ProgramArguments</key>
  <array>
    <string>/Users/you/.local/bin/garcon-controller</string>
    <string>--project-base-dir</string>
    <string>/Users/you/repos</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>GARCON_CONFIG_DIR</key><string>/Users/you/.garcon</string>
    <key>PATH</key><string>/Users/you/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>10</integer>
  <key>StandardOutPath</key><string>/Users/you/Library/Logs/garcon.log</string>
  <key>StandardErrorPath</key><string>/Users/you/Library/Logs/garcon.log</string>
</dict>
</plist>
```

載入 LaunchAgent 並啟動 Garcon：

```bash
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/app.garcon.plist
```

檢查其狀態：

```bash
launchctl print gui/$(id -u)/app.garcon
```

追蹤記錄：

```bash
tail -f ~/Library/Logs/garcon.log
```

重新啟動控制器：

```bash
launchctl kickstart -k gui/$(id -u)/app.garcon
```

若要移除自動啟動，請卸除 LaunchAgent 並刪除其檔案：

```bash
launchctl bootout gui/$(id -u)/app.garcon && rm ~/Library/LaunchAgents/app.garcon.plist
```

## Windows（工作排程器） {#windows-task-scheduler}

依照[原始碼建置](/zh-tw/installation/#source-installation)執行到 Cargo 建置步驟。在非系統管理員權限的 PowerShell 視窗中，將 `$repo` 和 `$projects` 設為你的簽出目錄和專案目錄。此工作會將目前的 `PATH` 保存在 `host.json` 中，並在登入時啟動一個隱藏的重新啟動迴圈。

```powershell
$repo = 'D:\repos\garcon'
$projects = 'D:\repos'
$config = "$env:USERPROFILE\.garcon"
$server = Join-Path $repo 'target\release\garcon-controller.exe'
$powershell = (Get-Command powershell.exe -CommandType Application -ErrorAction Stop).Source
$hostDir = "$env:LOCALAPPDATA\garcon-host"
foreach ($folder in @($repo, $projects)) {
  if (!(Test-Path -LiteralPath $folder -PathType Container)) { throw "Folder does not exist: $folder" }
}
if (!(Test-Path -LiteralPath $server -PathType Leaf)) { throw "Build the server first: $server" }
New-Item -ItemType Directory -Force $hostDir | Out-Null

@{ repo = $repo; projects = $projects; config = $config; server = $server; path = $env:PATH } |
  ConvertTo-Json | Set-Content "$hostDir\host.json" -Encoding UTF8
@'
$ErrorActionPreference = 'Continue'
$hostConfig = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'host.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$env:GARCON_CONFIG_DIR = $hostConfig.config
$env:PATH = $hostConfig.path
Set-Location -LiteralPath $hostConfig.repo
while ($true) {
  & $hostConfig.server --config-dir $hostConfig.config --project-base-dir $hostConfig.projects *>> (Join-Path $PSScriptRoot 'garcon.log')
  Start-Sleep -Seconds 10
}
'@ | Set-Content "$hostDir\run.ps1" -Encoding UTF8

$action = New-ScheduledTaskAction -Execute $powershell `
  -Argument "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$hostDir\run.ps1`""
$taskUser = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $taskUser
$principal = New-ScheduledTaskPrincipal -UserId $taskUser `
  -LogonType Interactive -RunLevel Limited
$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) `
  -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -MultipleInstances IgnoreNew
Register-ScheduledTask -TaskName Garcon -Action $action -Trigger $trigger -Principal $principal -Settings $settings
Start-ScheduledTask -TaskName Garcon
```

檢查工作狀態：

```powershell
Get-ScheduledTask -TaskName Garcon | Get-ScheduledTaskInfo
```

追蹤記錄：

```powershell
Get-Content "$env:LOCALAPPDATA\garcon-host\garcon.log" -Tail 50 -Wait
```

使用同一個 Windows 帳號下的第二個 shell，透過私人管道檢查控制器：

```powershell
$hostConfig = Get-Content "$env:LOCALAPPDATA\garcon-host\host.json" -Raw -Encoding UTF8 | ConvertFrom-Json
$cli = Join-Path (Split-Path -Parent $hostConfig.server) 'garcon-cli.exe'
& $cli --config-dir $hostConfig.config --runtime controller chats --limit 1 --json
```

只停止控制器會讓重新啟動迴圈在約十秒內將它重新啟動。請先停止排程工作。

```powershell
Stop-ScheduledTask -TaskName Garcon
```

如果子程序仍在執行，請在工作管理員中確認可執行檔路徑和設定目錄後再將它停止。若要重新啟動 Garcon，請再次啟動該工作。

```powershell
Start-ScheduledTask -TaskName Garcon
```

若要移除自動啟動，請停止該工作並將它取消註冊：

```powershell
Stop-ScheduledTask -TaskName Garcon -ErrorAction Stop
Unregister-ScheduledTask -TaskName Garcon -Confirm:$false
```

請檢查工作管理員是否還有剩餘的子控制器程序。在將它停止之前，請先確認其可執行檔路徑和 `--config-dir` 與此工作的 `host.json` 相符。
