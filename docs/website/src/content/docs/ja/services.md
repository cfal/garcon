---
title: "ログイン時に Garcon を起動する"
description: "Linux、macOS、Windows でコントローラーをログイン時に起動し、ログを確認し、アップデート後に再起動し、自動起動を解除する方法を説明します。"
---

[Garcon をインストール](/ja/installation/)し、通常のアカウントで一度実行してみてください。プロジェクトディレクトリが存在し、エージェントの CLI がサービスの `PATH` にあることを確認します。サービスを起動する前に、フォアグラウンドのコントローラーを停止してください。1 つの設定ディレクトリを同時に使えるコントローラーは 1 つだけです。

これらの手順では `~/.garcon` を使い、コントローラーがクラッシュした場合に再起動します。`http://127.0.0.1:8080` を開いて起動を確認するか、ログの **Started at** の行に書かれているアドレスを使ってください。アップデート後は、アクティブな作業が完了するのを待ってからサービスを再起動します。

Linux と macOS では `~/.local/bin` に入る[インストーラー](/ja/installation/#linux-and-macos)のコマンドを使います。例のプロジェクト用ディレクトリを、自分のディレクトリに置き換えてください。ソースビルドや展開したバンドルでは、コントローラーの絶対パスを使い、対応する実行環境をその隣に置いてください。

## Linux（systemd ユーザーサービス） {#linux-systemd-user-service}

以下のユニットを、`~/.config/systemd/user/`、または設定されている場合は `$XDG_CONFIG_HOME/systemd/user/` に `garcon.service` として保存します。先にディレクトリを作成してください。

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

サービスを有効にしてステータスを確認します。

```bash
systemctl --user daemon-reload
systemctl --user enable --now garcon
systemctl --user status garcon
```

ログインしなくても起動時に開始させるには、必要に応じて自分のユーザーで linger を有効にします。

```bash
loginctl enable-linger "$USER"
```

ログを追跡します。

```bash
journalctl --user -u garcon -f
```

サービスを再起動します。

```bash
systemctl --user restart garcon
```

自動起動を解除するには、サービスを無効にしてユニットを削除します。

```bash
systemctl --user disable --now garcon && rm "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/garcon.service"
```

## macOS（LaunchAgent） {#macos-launchagent}

`~/Library/LaunchAgents/` を作成し、以下のファイルを `~/Library/LaunchAgents/app.garcon.plist` として保存します。`/Users/you` はすべて自分のホームディレクトリに置き換えてください。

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

エージェントを読み込んで Garcon を起動します。

```bash
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/app.garcon.plist
```

ステータスを確認します。

```bash
launchctl print gui/$(id -u)/app.garcon
```

ログを追跡します。

```bash
tail -f ~/Library/Logs/garcon.log
```

コントローラーを再起動します。

```bash
launchctl kickstart -k gui/$(id -u)/app.garcon
```

自動起動を解除するには、エージェントをアンロードしてそのファイルを削除します。

```bash
launchctl bootout gui/$(id -u)/app.garcon && rm ~/Library/LaunchAgents/app.garcon.plist
```

## Windows（タスクスケジューラー） {#windows-task-scheduler}

[ソースビルド](/ja/installation/#source-installation)の Cargo の手順までを実行します。管理者権限ではない PowerShell ウィンドウで、`$repo` と `$projects` を自分のチェックアウトとプロジェクトのディレクトリに設定します。このタスクは現在の `PATH` を `host.json` に保存し、ログイン時に非表示の再起動ループを開始します。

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

タスクのステータスを確認します。

```powershell
Get-ScheduledTask -TaskName Garcon | Get-ScheduledTaskInfo
```

ログを追跡します。

```powershell
Get-Content "$env:LOCALAPPDATA\garcon-host\garcon.log" -Tail 50 -Wait
```

同じ Windows アカウントの 2 つ目のシェルを使って、コントローラーにプライベートパイプ経由で接続できるか確認します。

```powershell
$hostConfig = Get-Content "$env:LOCALAPPDATA\garcon-host\host.json" -Raw -Encoding UTF8 | ConvertFrom-Json
$cli = Join-Path (Split-Path -Parent $hostConfig.server) 'garcon-cli.exe'
& $cli --config-dir $hostConfig.config --runtime controller chats --limit 1 --json
```

コントローラーだけを停止すると、ループによって約 10 秒以内に再起動されます。まずタスクを停止してください。

```powershell
Stop-ScheduledTask -TaskName Garcon
```

子プロセスがまだ実行されている場合は、停止する前にタスクマネージャーで実行ファイルと設定ディレクトリを確認してください。Garcon を再起動するには、タスクをもう一度開始します。

```powershell
Start-ScheduledTask -TaskName Garcon
```

自動起動を解除するには、タスクを停止して登録解除します。

```powershell
Stop-ScheduledTask -TaskName Garcon -ErrorAction Stop
Unregister-ScheduledTask -TaskName Garcon -Confirm:$false
```

タスクマネージャーで、残っている子のコントローラーがないか確認してください。停止する前に、その実行ファイルのパスと `--config-dir` が、このタスクの `host.json` と一致するかを確認してください。
