---
title: "Chạy Garcon khi đăng nhập"
description: "Khởi động bộ điều khiển khi đăng nhập, xem nhật ký, khởi động lại sau khi cập nhật và gỡ tự khởi động trên Linux, macOS hoặc Windows."
---

[Cài đặt Garcon](/vi/installation/) và chạy nó một lần dưới tài khoản thông thường của bạn. Kiểm tra thư mục dự án tồn tại và các CLI của tác nhân nằm trên `PATH` của dịch vụ. Dừng bộ điều khiển đang chạy trực tiếp ở tiền cảnh (foreground) trước khi khởi động dịch vụ. Chỉ một bộ điều khiển có thể dùng một thư mục cấu hình tại một thời điểm.

Các công thức này dùng `~/.garcon` và khởi động lại bộ điều khiển sau khi gặp sự cố. Mở `http://127.0.0.1:8080` để xác minh khởi động, hoặc dùng địa chỉ trên dòng **Started at** trong nhật ký. Sau khi cập nhật, hãy để công việc đang hoạt động hoàn tất và khởi động lại dịch vụ.

Linux và macOS dùng các lệnh của [trình cài đặt](/vi/installation/#linux-and-macos) trong `~/.local/bin`. Thay thư mục dự án ví dụ bằng thư mục của bạn. Với bản build từ mã nguồn hoặc gói đã giải nén, hãy dùng đường dẫn tuyệt đối tới bộ điều khiển và giữ trình thực thi khớp nằm cạnh nó.

## Linux (dịch vụ người dùng systemd) {#linux-systemd-user-service}

Lưu unit sau thành `garcon.service` trong `~/.config/systemd/user/` hoặc, nếu được cấu hình, `$XDG_CONFIG_HOME/systemd/user/`. Hãy tạo thư mục trước.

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

Bật dịch vụ và kiểm tra trạng thái của nó.

```bash
systemctl --user daemon-reload
systemctl --user enable --now garcon
systemctl --user status garcon
```

Để khởi động khi máy khởi động mà không cần đăng nhập, bạn có thể bật lingering cho người dùng của mình.

```bash
loginctl enable-linger "$USER"
```

Theo dõi nhật ký.

```bash
journalctl --user -u garcon -f
```

Khởi động lại dịch vụ.

```bash
systemctl --user restart garcon
```

Để gỡ tự khởi động, hãy tắt dịch vụ và xóa unit.

```bash
systemctl --user disable --now garcon && rm "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/garcon.service"
```

## macOS (LaunchAgent) {#macos-launchagent}

Tạo `~/Library/LaunchAgents/` và lưu tệp sau thành `~/Library/LaunchAgents/app.garcon.plist`. Thay mọi `/Users/you` bằng thư mục chính của bạn.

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

Nạp agent và khởi động Garcon.

```bash
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/app.garcon.plist
```

Kiểm tra trạng thái của nó.

```bash
launchctl print gui/$(id -u)/app.garcon
```

Theo dõi nhật ký.

```bash
tail -f ~/Library/Logs/garcon.log
```

Khởi động lại bộ điều khiển.

```bash
launchctl kickstart -k gui/$(id -u)/app.garcon
```

Để gỡ tự khởi động, hãy hủy nạp agent và xóa tệp của nó.

```bash
launchctl bootout gui/$(id -u)/app.garcon && rm ~/Library/LaunchAgents/app.garcon.plist
```

## Windows (Task Scheduler) {#windows-task-scheduler}

Làm theo [bản build từ mã nguồn](/vi/installation/#source-installation) đến bước Cargo. Trong cửa sổ PowerShell không phải quản trị viên, đặt `$repo` và `$projects` thành thư mục bản checkout và thư mục dự án của bạn. Tác vụ lưu `PATH` hiện tại vào `host.json` và khởi động vòng lặp khởi động lại ẩn khi đăng nhập.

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

Kiểm tra trạng thái tác vụ.

```powershell
Get-ScheduledTask -TaskName Garcon | Get-ScheduledTaskInfo
```

Theo dõi nhật ký.

```powershell
Get-Content "$env:LOCALAPPDATA\garcon-host\garcon.log" -Tail 50 -Wait
```

Dùng một shell thứ hai dưới cùng tài khoản Windows để kiểm tra bộ điều khiển qua pipe riêng của nó.

```powershell
$hostConfig = Get-Content "$env:LOCALAPPDATA\garcon-host\host.json" -Raw -Encoding UTF8 | ConvertFrom-Json
$cli = Join-Path (Split-Path -Parent $hostConfig.server) 'garcon-cli.exe'
& $cli --config-dir $hostConfig.config --runtime controller chats --limit 1 --json
```

Chỉ dừng bộ điều khiển sẽ khiến vòng lặp khởi động lại nó trong khoảng mười giây. Hãy dừng tác vụ trước.

```powershell
Stop-ScheduledTask -TaskName Garcon
```

Nếu tiến trình con vẫn đang chạy, hãy xác nhận tệp thực thi và thư mục cấu hình trong Task Manager trước khi dừng nó. Để khởi động lại Garcon, hãy chạy lại tác vụ.

```powershell
Start-ScheduledTask -TaskName Garcon
```

Để gỡ tự khởi động, hãy dừng tác vụ và gỡ đăng ký nó.

```powershell
Stop-ScheduledTask -TaskName Garcon -ErrorAction Stop
Unregister-ScheduledTask -TaskName Garcon -Confirm:$false
```

Kiểm tra Task Manager để tìm bộ điều khiển con còn sót lại. Trước khi dừng nó, hãy xác minh đường dẫn tệp thực thi và `--config-dir` của nó khớp với `host.json` của tác vụ này.
