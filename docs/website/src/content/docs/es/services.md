---
title: "Ejecutar Garcon al iniciar sesión"
description: "Inicia el controlador al iniciar sesión, inspecciona los registros, reinicia después de las actualizaciones y quita el inicio automático en Linux, macOS o Windows."
---

[Instala Garcon](/es/installation/) y ejecútalo una vez con tu cuenta habitual. Comprueba que el directorio del proyecto existe y que las CLI de agentes están en el `PATH` del servicio. Detén el controlador en primer plano antes de iniciar el servicio. Solo un controlador puede usar un directorio de configuración a la vez.

Estas recetas usan `~/.garcon` y reinician el controlador después de un fallo. Abre `http://127.0.0.1:8080` para verificar el inicio, o usa la dirección de la línea **Started at** del registro. Después de una actualización, deja que el trabajo activo termine y reinicia el servicio.

Linux y macOS usan los comandos del [instalador](/es/installation/#linux-and-macos) en `~/.local/bin`. Sustituye el directorio de proyectos de ejemplo por el tuyo. Para una compilación desde el código fuente o un paquete extraído, usa la ruta absoluta al controlador y mantén el ejecutor correspondiente junto a él.

## Linux (servicio de usuario de systemd) {#linux-systemd-user-service}

Guarda la siguiente unidad como `garcon.service` en `~/.config/systemd/user/` o, si está configurado, `$XDG_CONFIG_HOME/systemd/user/`. Crea primero el directorio.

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

Activa el servicio y comprueba su estado.

```bash
systemctl --user daemon-reload
systemctl --user enable --now garcon
systemctl --user status garcon
```

Para iniciar al arrancar sin iniciar sesión, activa opcionalmente lingering para tu usuario.

```bash
loginctl enable-linger "$USER"
```

Sigue el registro.

```bash
journalctl --user -u garcon -f
```

Reinicia el servicio.

```bash
systemctl --user restart garcon
```

Para quitar el inicio automático, desactiva el servicio y elimina la unidad.

```bash
systemctl --user disable --now garcon && rm "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/garcon.service"
```

## macOS (LaunchAgent) {#macos-launchagent}

Crea `~/Library/LaunchAgents/` y guarda el siguiente archivo como `~/Library/LaunchAgents/app.garcon.plist`. Sustituye cada `/Users/you` por tu directorio personal.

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

Carga el agente e inicia Garcon.

```bash
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/app.garcon.plist
```

Comprueba su estado.

```bash
launchctl print gui/$(id -u)/app.garcon
```

Sigue el registro.

```bash
tail -f ~/Library/Logs/garcon.log
```

Reinicia el controlador.

```bash
launchctl kickstart -k gui/$(id -u)/app.garcon
```

Para quitar el inicio automático, quita el agente de launchd y elimina su archivo.

```bash
launchctl bootout gui/$(id -u)/app.garcon && rm ~/Library/LaunchAgents/app.garcon.plist
```

## Windows (Programador de tareas) {#windows-task-scheduler}

Sigue la [compilación desde el código fuente](/es/installation/#source-installation) hasta el paso de Cargo. En una ventana de PowerShell sin privilegios de administrador, establece `$repo` y `$projects` en tus directorios de checkout y de proyectos. La tarea guarda el `PATH` actual en `host.json` e inicia un bucle de reinicio oculto al iniciar sesión.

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

Comprueba el estado de la tarea.

```powershell
Get-ScheduledTask -TaskName Garcon | Get-ScheduledTaskInfo
```

Sigue el registro.

```powershell
Get-Content "$env:LOCALAPPDATA\garcon-host\garcon.log" -Tail 50 -Wait
```

Usa un segundo shell con la misma cuenta de Windows para comprobar el controlador a través de su tubería privada.

```powershell
$hostConfig = Get-Content "$env:LOCALAPPDATA\garcon-host\host.json" -Raw -Encoding UTF8 | ConvertFrom-Json
$cli = Join-Path (Split-Path -Parent $hostConfig.server) 'garcon-cli.exe'
& $cli --config-dir $hostConfig.config --runtime controller chats --limit 1 --json
```

Detener solo el controlador hace que el bucle lo reinicie en unos diez segundos. Detén primero la tarea.

```powershell
Stop-ScheduledTask -TaskName Garcon
```

Si el proceso hijo sigue en ejecución, confirma el ejecutable y el directorio de configuración en el Administrador de tareas antes de detenerlo. Para reiniciar Garcon, inicia la tarea de nuevo.

```powershell
Start-ScheduledTask -TaskName Garcon
```

Para quitar el inicio automático, detén la tarea y elimina su registro.

```powershell
Stop-ScheduledTask -TaskName Garcon -ErrorAction Stop
Unregister-ScheduledTask -TaskName Garcon -Confirm:$false
```

Comprueba en el Administrador de tareas si queda algún controlador hijo. Antes de detenerlo, verifica que su ruta de ejecutable y su `--config-dir` coinciden con el `host.json` de esta tarea.
