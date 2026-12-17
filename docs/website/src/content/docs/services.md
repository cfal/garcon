---
title: "Run Garcon at login"
description: "Start the controller at login, inspect logs, restart after updates and remove automatic startup on Linux, macOS or Windows."
---

[Install Garcon](/installation/) and run it once under your normal account. Check that the project directory exists and the agent CLIs are on the service's `PATH`. Stop the foreground controller before starting the service. Only one controller can use a configuration directory at a time.

These recipes use `~/.garcon` and restart the controller after a crash. Open `http://127.0.0.1:8080` to verify startup, or use the address on the **Started at** line in the log. After an update, let active work finish and restart the service.

Linux and macOS use the [installer](/installation/#linux-and-macos) commands in `~/.local/bin`. Replace the example projects directory with yours. For a source build or extracted bundle, use the absolute path to the controller and keep the matching executor beside it.

## Linux (systemd user service)

Save the following unit as `garcon.service` in `~/.config/systemd/user/` or, if configured, `$XDG_CONFIG_HOME/systemd/user/`. Create the directory first.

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

Enable the service and check its status.

```bash
systemctl --user daemon-reload
systemctl --user enable --now garcon
systemctl --user status garcon
```

To start at boot without logging in, optionally enable lingering for your user.

```bash
loginctl enable-linger "$USER"
```

Follow the log.

```bash
journalctl --user -u garcon -f
```

Restart the service.

```bash
systemctl --user restart garcon
```

To remove automatic startup, disable the service and delete the unit.

```bash
systemctl --user disable --now garcon && rm "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/garcon.service"
```

## macOS (LaunchAgent)

Create `~/Library/LaunchAgents/` and save the following file as `~/Library/LaunchAgents/app.garcon.plist`. Replace every `/Users/you` with your home directory.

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

Load the agent and start Garcon.

```bash
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/app.garcon.plist
```

Check its status.

```bash
launchctl print gui/$(id -u)/app.garcon
```

Follow the log.

```bash
tail -f ~/Library/Logs/garcon.log
```

Restart the controller.

```bash
launchctl kickstart -k gui/$(id -u)/app.garcon
```

To remove automatic startup, unload the agent and delete its file.

```bash
launchctl bootout gui/$(id -u)/app.garcon && rm ~/Library/LaunchAgents/app.garcon.plist
```

## Windows (Task Scheduler)

Follow the [source build](/installation/#source-installation) through the Cargo step. In a non-administrator PowerShell window, set `$repo` and `$projects` to your checkout and project directories. The task saves the current `PATH` in `host.json` and starts a hidden restart loop at login.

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

Check the task status.

```powershell
Get-ScheduledTask -TaskName Garcon | Get-ScheduledTaskInfo
```

Follow the log.

```powershell
Get-Content "$env:LOCALAPPDATA\garcon-host\garcon.log" -Tail 50 -Wait
```

Use a second shell under the same Windows account to check the controller through its private pipe.

```powershell
$hostConfig = Get-Content "$env:LOCALAPPDATA\garcon-host\host.json" -Raw -Encoding UTF8 | ConvertFrom-Json
$cli = Join-Path (Split-Path -Parent $hostConfig.server) 'garcon-cli.exe'
& $cli --config-dir $hostConfig.config --runtime controller chats --limit 1 --json
```

Stopping the controller alone makes the loop restart it within about ten seconds. Stop the task first.

```powershell
Stop-ScheduledTask -TaskName Garcon
```

If the child process is still running, confirm the executable and config directory in Task Manager before stopping it. To restart Garcon, start the task again.

```powershell
Start-ScheduledTask -TaskName Garcon
```

To remove automatic startup, stop the task and unregister it.

```powershell
Stop-ScheduledTask -TaskName Garcon -ErrorAction Stop
Unregister-ScheduledTask -TaskName Garcon -Confirm:$false
```

Check Task Manager for a remaining child controller. Before stopping it, verify that its executable path and `--config-dir` match this task’s `host.json`.
