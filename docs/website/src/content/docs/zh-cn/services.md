---
title: "让 Garcon 在登录时启动"
description: "在登录时启动控制器，查看日志，在更新后重启，以及在 Linux、macOS 或 Windows 上移除自动启动。"
---

先[安装 Garcon](/zh-cn/installation/) 并在你的日常账号下手动运行一次。确认项目目录存在，并且智能体 CLI 位于服务环境能找到的 `PATH` 中。启动系统服务之前，请先停止前台运行的控制器。同一时间只能有一个控制器使用同一个配置目录。

下面这些方法都使用 `~/.garcon` 配置目录，并会在控制器崩溃后自动重启它。打开 `http://127.0.0.1:8080` 验证是否启动成功，或者查看日志里 **Started at** 一行显示的地址。更新版本之后，请让进行中的工作先完成，再重启服务。

Linux 和 macOS 的方法使用[安装器](/zh-cn/installation/#linux-and-macos)装进 `~/.local/bin` 的命令。请把示例中的项目目录换成你自己的。如果是源码构建或解压套件，请使用控制器的绝对路径，并把配套的 `garcon-executor` 放在它旁边。

## Linux（systemd 用户服务） {#linux-systemd-user-service}

把下面这份 unit 文件保存为 `~/.config/systemd/user/` 下的 `garcon.service`（如果配置了 `$XDG_CONFIG_HOME`，则放到 `$XDG_CONFIG_HOME/systemd/user/` 下）。请先创建好目录。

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

启用服务并检查它的状态。

```bash
systemctl --user daemon-reload
systemctl --user enable --now garcon
systemctl --user status garcon
```

如果希望无需登录即可在开机时启动，可以为你的用户开启 lingering（驻留）功能。

```bash
loginctl enable-linger "$USER"
```

跟踪查看日志。

```bash
journalctl --user -u garcon -f
```

重启服务。

```bash
systemctl --user restart garcon
```

要移除自动启动，请禁用服务并删除 unit 文件。

```bash
systemctl --user disable --now garcon && rm "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/garcon.service"
```

## macOS（LaunchAgent） {#macos-launchagent}

创建 `~/Library/LaunchAgents/` 目录，并把下面这份文件保存为 `~/Library/LaunchAgents/app.garcon.plist`。请把每一处 `/Users/you` 都替换成你的实际主目录。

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

加载这个 LaunchAgent 并启动 Garcon。

```bash
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/app.garcon.plist
```

检查运行状态。

```bash
launchctl print gui/$(id -u)/app.garcon
```

跟踪查看日志。

```bash
tail -f ~/Library/Logs/garcon.log
```

重启控制器。

```bash
launchctl kickstart -k gui/$(id -u)/app.garcon
```

要移除自动启动，请卸载 LaunchAgent 并删除它的配置文件。

```bash
launchctl bootout gui/$(id -u)/app.garcon && rm ~/Library/LaunchAgents/app.garcon.plist
```

## Windows（任务计划程序） {#windows-task-scheduler}

先按照[从源码安装](/zh-cn/installation/#source-installation)的步骤执行到 Cargo 构建这一步。打开一个非管理员权限的 PowerShell 窗口，把 `$repo` 和 `$projects` 分别设为代码仓库检出目录和项目目录。这个计划任务会把当前的 `PATH` 保存到 `host.json` 中，并在登录时启动一个隐藏窗口的重启循环脚本。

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

检查计划任务的状态。

```powershell
Get-ScheduledTask -TaskName Garcon | Get-ScheduledTaskInfo
```

跟踪查看日志。

```powershell
Get-Content "$env:LOCALAPPDATA\garcon-host\garcon.log" -Tail 50 -Wait
```

在同一个 Windows 账号下再打开一个终端，通过控制器的私有命名管道检查它是否响应。

```powershell
$hostConfig = Get-Content "$env:LOCALAPPDATA\garcon-host\host.json" -Raw -Encoding UTF8 | ConvertFrom-Json
$cli = Join-Path (Split-Path -Parent $hostConfig.server) 'garcon-cli.exe'
& $cli --config-dir $hostConfig.config --runtime controller chats --limit 1 --json
```

只结束控制器进程会让循环脚本在约十秒内把它重新启动。请先停止这个计划任务。

```powershell
Stop-ScheduledTask -TaskName Garcon
```

如果子进程仍在运行，请在任务管理器中核对它的可执行文件路径和配置目录后再结束它。要重启 Garcon，重新启动这个计划任务即可。

```powershell
Start-ScheduledTask -TaskName Garcon
```

要移除自动启动，请停止这个任务并注销它。

```powershell
Stop-ScheduledTask -TaskName Garcon -ErrorAction Stop
Unregister-ScheduledTask -TaskName Garcon -Confirm:$false
```

请在任务管理器中检查是否还有残留的控制器子进程。结束它之前，先确认它的可执行文件路径和 `--config-dir` 与该任务的 `host.json` 中记录的一致。
