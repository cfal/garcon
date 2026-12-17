<p align="center">
  <img src="docs/brand/garcon-jade.png" alt="" width="156" />
</p>
<h1 align="center">Garcon</h1>

<p align="center"><strong>Run the agents. See the work. Ship the change.</strong></p>

<p align="center">
  Garcon is a self-hosted visual workspace for coding agents. Run Claude Code, Codex, Cursor Agent, Google Antigravity, OpenCode, Amp, Factory Droid, and Pi side by side, coordinate their work, and move from prompt to reviewed commit without leaving the browser.
</p>

<p align="center">
  <a href="#install">Install</a> &middot;
  <a href="#keep-it-running">Keep It Running</a> &middot;
  <a href="#for-ai-agents">For AI Agents</a> &middot;
  <a href="#why-garcon">Why Garcon</a>
</p>

<p align="center">
  <a href="screenshots/readme-agent-coordination-dark.png">
    <img src="screenshots/readme-agent-coordination-dark.png" alt="Garcon's dark windowed workspace showing a delegated agent result, Chat Map lineage across 33 chats, and project files" width="100%" />
  </a>
</p>

<p align="center"><em>Keep delegated results, chat lineage, files, terminals, and Git visible in one resizable workspace.</em></p>

Garcon runs agents, terminals, files, Git, and pull request commands on the host under your account, using the agent logins and model endpoints you configure.

## Install

Requirements: Git (2.29 or newer for Workbench Push), a modern browser, and at least one coding agent CLI (signed in) or API provider. Install the CLIs you use on each executor and put them on its service `PATH`. Source setup and prebuilt Garcon executables do not provision them; the Docker image does. Pull request features also need an authenticated GitHub CLI (`gh`).

### Linux x86-64 and macOS on Apple Silicon

Install the latest stable bundle and start the controller. Replace `~/repos` with your projects folder.

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
garcon-controller --project-base-dir ~/repos
```

To try Canary, the latest main build that passed Linux and macOS distribution checks, run

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh -s -- canary
```

The [installer](install.sh) uses `curl` and `tar`. On Apple Silicon it selects `darwin-arm64` and verifies downloads with the system `shasum`. Use the installer on macOS. The server binaries have ad hoc signatures and no Apple notarization, so Gatekeeper may block browser downloads. Intel Macs can [build from source](#run-once).

On Linux it uses `sha256sum`, defaults to glibc and detects musl via `ldd`. To override detection, pass the libc after the channel, for example `sh -s -- stable musl`.

Rerun to update or switch channels, then restart Garcon. The installer leaves running processes, shell profiles and `~/.garcon` untouched. See [installation details](docs/releases.md#server-installer).

### Other installation options

| You want to                                 | Do this                                       |
| ------------------------------------------- | --------------------------------------------- |
| Build from source                           | [Run once](#run-once)                         |
| Keep it running, start at login, auto-restart | [Keep it running](#keep-it-running)         |
| Run everything inside a container           | [Docker](#docker)                             |
| Download a prebuilt Linux or macOS server   | [Release downloads](#release-downloads)       |

### Run once

Building from source needs a Rust toolchain ([rustup](https://rustup.rs/) installs the version pinned in `rust-toolchain.toml`), a C toolchain, GNU tar or bsdtar, and [Bun](https://bun.sh/) to install dependencies and build the web app.

```bash
git clone https://github.com/cfal/garcon.git
cd garcon
bun run setup   # install dependencies (build time only)
bun run build   # build the web app the server serves (build time only)
cargo build --release -p garcon-controller -p garcon-executor
target/release/garcon-controller --project-base-dir ~/repos
```

Replace `~/repos` with the folder that holds your projects. Open `http://127.0.0.1:8080`. The first `cargo build` compiles the server, which takes several minutes, and can take half an hour on a small machine. Later runs can start `target/release/garcon-controller` directly; it discovers `garcon-web.tar` at the checkout root and runs the `garcon-executor` built beside it as its Local executor. The server stops when the terminal closes or you press Ctrl+C. Contributors running integration tests or the full `bun run check` also need `bun run setup:integration`; normal setup skips those test tools.

Want to use your own domain, such as `https://garcon.example.com`? Interactive setup offers **Connect a custom domain with Cloudflare Tunnel** (optional, default No). The [Cloudflare Tunnel guide](docs/cloudflare-tunnel.md) covers prerequisites, background startup, Docker, and removal. You can also connect later, after starting Garcon and creating your account:

```bash
bun run setup:tunnel
```

### Docker

```bash
docker pull ghcr.io/cfal/garcon:main
```

The image bundles Claude Code, Codex, Cursor Agent, OpenCode, Amp, Factory Droid, Pi, Git, SSH, and the GitHub CLI. Agents, terminals, and Git run inside the container, so your host's agent logins and language toolchains are not visible there. See the [Docker guide](docs/docker.md) for compose setup, volumes, agent login, and toolchains.

### Release downloads

[GitHub releases](https://github.com/cfal/garcon/releases) include full Linux x64 and Apple Silicon bundles (`garcon-controller`, `garcon-executor`, `garcon-cli`, and the web app, with `SHA256SUMS`), standalone executors, source, checksums, provenance, and explicitly labeled native previews. Choose `darwin-arm64` on Apple Silicon or the `garcon-` bundle for your Linux libc (glibc by default, musl on Alpine). Extract the bundle. Leave `bin/garcon-web.tar` intact beside `bin/garcon-controller`. From the bundle root, run `bin/garcon-controller --project-base-dir ~/repos`. The controller runs the bundled `garcon-executor` as its Local executor, and no Bun or Node is needed. Windows server downloads return with the native Windows build. Native previews are not signed production distributions; Android connections remain disabled and iOS is simulator-only. Human publication starts Docker promotion to the exact version tag and, for the current stable release, `latest`. See [release verification and operations](docs/releases.md).

## First Run

1. Open `http://127.0.0.1:8080`. On first launch, `/setup` asks you to create an account. Authentication is on by default.
2. Open **Settings**. Coding agents use their existing CLI login; sign in from the agent's settings page if it shows **Not connected**. Add API endpoints under **Providers**.
3. Start a chat and pick a project folder under your `--project-base-dir`.

### Steering a running chat

Send guidance with `/steer` or the Ctrl+Enter steering shortcut. In the tab that sent it, the bubble shows **Sending** while submission is unresolved. **Waiting to steer** means the server queued the guidance, not that the agent received it. Edit or remove it in the queue tray while it waits. The committed message appears without a waiting indicator. After guidance leaves the queue or is accepted directly, the local bubble disappears without fetching history or changing cache freshness. If its committed message was missed, it may stay absent until ordinary history or reconnect recovery. Disappearance does not prove cancellation or delivery. Reloading the tab drops the local bubble; restarting the server clears the queue. Local and remote executors behave the same way.

## Where Things Live

| What                | Default                          | Override                                            |
| ------------------- | -------------------------------- | --------------------------------------------------- |
| Config and state    | `~/.garcon`                      | `--config-dir` or `GARCON_CONFIG_DIR`               |
| Workspace data      | `<config>/workspace-default/`    | `--workspace <name>` or `--workspace-dir <path>`    |
| Local CLI endpoint  | `<config>/.ipc/cli.sock` on Unix  | Config root and role select the [private endpoint](docs/cli.md#connection-rules); Windows uses a named pipe |
| Projects root       | your home folder                 | `--project-base-dir` or `GARCON_PROJECT_BASE_DIR`   |
| Address             | `127.0.0.1:8080`                 | `--port`, `--bind-address`                          |

The workspace holds chats, transcripts, settings, accounts, and tickets. On Linux and macOS, `~` resolves from `HOME`, so launches with a different `HOME` (another user, `sudo`, or an agent sandbox) use a different config folder and appear to lose state. Windows always uses `%USERPROFILE%\.garcon`. Set `GARCON_CONFIG_DIR` explicitly for anything long-running.

The projects root is also a file-access boundary: Garcon's file browser and project pickers stay inside it.

Only one server can use a workspace at a time. A second copy fails with `Workspace is already in use or could not be locked`.

Run `garcon-controller --help` for every option, and see the [server configuration reference](docs/cli.md#server-configuration) for agent CLI overrides such as `CLAUDE_BINARY` and `GARCON_CODEX_CLI`.

## Keep It Running

Each recipe starts Garcon at login, restarts it after a crash, writes a log, pins the config folder, and runs as your normal user. While the service runs, do not also start Garcon by hand on the same config folder.

Use absolute paths. The recipes run a source build's `target/release/garcon-controller`; for a release bundle, use its `bin/garcon-controller` instead. Keep `garcon-executor` beside the controller for Local execution. Both binaries include the [Python evaluator](docs/cli.md#python-evaluator). Services do not load your shell profile, so set `PATH` to include the folders that hold your agent CLIs. Copy the value from `echo $PATH` in a working terminal.

### Linux (systemd user service)

Create `~/.config/systemd/user/` first, or `$XDG_CONFIG_HOME/systemd/user/` if customized. Save this as `garcon.service` in that directory:

```ini
[Unit]
Description=Garcon
After=network-online.target

[Service]
WorkingDirectory=%h/garcon
Environment=GARCON_CONFIG_DIR=%h/.garcon
Environment=PATH=%h/.local/bin:/usr/local/bin:/usr/bin:/bin
ExecStart=%h/garcon/target/release/garcon-controller --project-base-dir %h/repos
Restart=always
RestartSec=10

[Install]
WantedBy=default.target
```

```bash
systemctl --user daemon-reload
systemctl --user enable --now garcon
loginctl enable-linger "$USER"     # optional: start at boot without logging in
systemctl --user status garcon     # status
journalctl --user -u garcon -f     # log
systemctl --user restart garcon    # restart
systemctl --user disable --now garcon && rm "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/garcon.service"  # remove
```

### macOS (LaunchAgent)

For an Apple Silicon install with `install.sh`, create `~/Library/LaunchAgents/` first. Save this as `~/Library/LaunchAgents/app.garcon.plist`, with `you` replaced by your user name:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>app.garcon</string>
  <key>WorkingDirectory</key><string>/Users/you</string>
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

```bash
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/app.garcon.plist  # install and start
launchctl print gui/$(id -u)/app.garcon       # status
tail -f ~/Library/Logs/garcon.log             # log
launchctl kickstart -k gui/$(id -u)/app.garcon  # restart
launchctl bootout gui/$(id -u)/app.garcon && rm ~/Library/LaunchAgents/app.garcon.plist  # remove
```

### Windows (Task Scheduler)

Windows runs a source build of the native server; CI builds and tests the controller and executor on Windows, and Windows downloads return with the native Windows build. Run in a normal, non-administrator PowerShell window. Set the first two paths:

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

```powershell
Get-ScheduledTask -TaskName Garcon | Get-ScheduledTaskInfo                 # status
Get-Content "$env:LOCALAPPDATA\garcon-host\garcon.log" -Tail 50 -Wait     # log
$hostConfig = Get-Content "$env:LOCALAPPDATA\garcon-host\host.json" -Raw -Encoding UTF8 | ConvertFrom-Json
$cli = Join-Path (Split-Path -Parent $hostConfig.server) 'garcon-cli.exe'
& $cli --config-dir $hostConfig.config --runtime controller chats --limit 1 --json
Stop-ScheduledTask -TaskName Garcon                                        # stop the restart loop
Start-ScheduledTask -TaskName Garcon                                       # start
Unregister-ScheduledTask -TaskName Garcon -Confirm:$false                  # remove
```

Run the CLI check in a second shell if you are tailing the log. Use the same
Windows account as the task so the CLI can open the controller's private pipe.
For the browser URL, use the `Started at` line in the log. Stopping only the
server process makes the loop restart it within about 10 seconds. Stop the
task first; if its server child is still running, use Task Manager to confirm
the executable and its config-root argument before stopping that process.

## Windows Notes

- The default config folder is `%USERPROFILE%\.garcon`. Garcon ignores `HOME` on Windows, so Git Bash, PowerShell, and scheduled tasks share one folder. Set `GARCON_CONFIG_DIR` only to use a different location.
- Install Codex CLI 0.177.1 or newer on each executor that uses it. Docker and the scripted integration suite pin that exact version. Put the native `codex.exe` on the service's `PATH` or set `GARCON_CODEX_CLI` to its absolute path, particularly if your shell normally launches an npm shim.
- Always run Garcon as the same non-administrator user. A copy started as administrator can leave files in the config folder that a normal-user copy cannot open.

## Troubleshooting

| Symptom                                           | Cause and fix                                                                                     |
| ------------------------------------------------- | ------------------------------------------------------------------------------------------------- |
| `Workspace is already in use or could not be locked` | Another copy may be using the config folder or workspace. Check the service status and log before starting or stopping a process. |
| Port 8080 is in use                               | Another Garcon or app owns it. Stop it or pass `--port`.                                          |
| Chats or settings disappeared                     | Garcon started with a different config folder. Find every `.garcon` folder and pin the right one with `GARCON_CONFIG_DIR`. |
| Projects open in the wrong folder                 | Pass `--project-base-dir`; the default is your home folder.                                       |
| An agent shows Not connected or is missing        | Its CLI is not on the service's `PATH` or not signed in. Add its folder to `PATH` or set its binary override. |
| Permission or access denied on the config folder  | It was created by another user or an administrator copy. Return ownership to your user.           |

## For AI Agents

For live assistant messages, see [Garcon Script](docs/garcon-script.md), the [interactive API reference](docs/garcon-script-reference.md) and [operator permissions](docs/script-permissions.md).

### Setting up Garcon for a user

Follow these rules when asked to install or host Garcon:

- Use the [Keep it running](#keep-it-running) recipe for the user's OS. Do not write a custom service manager or edit files in the Garcon repository.
- Confirm these with the user before writing anything: the repository path, the projects folder (`--project-base-dir`), and the config folder (`GARCON_CONFIG_DIR`). Resolve the `garcon-controller` binary, the `garcon-executor` beside it, and every path to an absolute path and check that each exists.
- Before starting, check the service status and log, then probe the intended root with `garcon-cli --config-dir <directory> --runtime controller chats --limit 1 --json`. A failed probe is not proof the service is stopped. Check whether the configured web port is in use separately. Never start a second controller on the same config folder.
- If more than one `.garcon` folder exists, show the user what each contains and ask which to keep. Do not merge or delete workspaces without explicit approval.
- Run as the user's normal account, never as root or administrator.
- For a requested custom domain, follow the [Cloudflare Tunnel guide](docs/cloudflare-tunnel.md) and use `bun run setup:tunnel`. Finish local account setup first, retain authentication, and confirm the hostname before publishing DNS. The tunnel and Garcon have separate startup controls.
- Verify the result: `curl -fsS http://127.0.0.1:8080/api/v1/auth/status` returns JSON, the log shows no startup error, and after killing the server process the service brings it back with the same chats.
- Give the user the status, log, stop, start, and remove commands from the recipe.

### Using Garcon from an agent

The [garcon-skills](https://github.com/cfal/garcon-skills) package and the [CLI](#automate-and-delegate) let agents start, monitor, message, and delegate to other Garcon chats, schedule prompts, and manage tickets.

Use the config root and role inherited by the agent's shell, or pass both
explicitly when the user selects another endpoint. Do not pass a web URL or
switch to a different role to recover from a CLI connection failure.

### Developing Garcon

Read [AGENTS.md](AGENTS.md) for the repository's engineering rules, then [docs/file-structure.md](docs/file-structure.md). Validate changes with `bun run check`, `bun run test`, and a timed `target/release/garcon-controller --port 0` after `cargo build --release -p garcon-controller -p garcon-executor`; never stop a server you did not start.

## Why Garcon

One agent chat is easy. The hard part begins when several agents are running, one needs approval, another has finished, and their changes still need to be understood and shipped.

Garcon keeps that development loop coherent:

- **Orchestrate visually.** Tile up to four resizable windows, move local tabs between them, organize live chats on durable canvases, track work on tag-driven boards, and inspect fork, handoff, and delegation lineage in Chat Map.
- **Stay in control of every turn.** Queue and reorder instructions, steer active work, approve tools, answer agent questions, pause the queue, interrupt, or stop without losing the transcript.
- **Coordinate agents visibly.** Exchange provenance-labeled messages between chats, launch delegated children, receive their final results, and keep parentage auditable instead of hiding it in a side channel.
- **Track durable work.** Create workspace tickets in a list or status board, assign and claim work, discuss progress, and retain attributed change history across chat deletion and server restarts.
- **Review the real change.** Browse and edit files, run terminals, inspect reasoning and tool calls, review diffs, then stage individual lines, hunks, files, or folders before committing and pushing.
- **Preview what agents build.** Open [browser tabs](docs/executor/browser.md) on any executor to see its dev servers, let agents drive the same tabs with `garcon-cli browser`, take control when you need to, and limit agents per site with a browser policy.
- **Find and reuse context.** Search chat metadata and indexed transcripts, save filters, tag, pin, archive, export Markdown or XML, build bounded handoffs, share snapshots, and [schedule prompts](docs/scheduled-prompts.md) with per-prompt pause and resume.
- **Know what agents cost.** See [token usage and estimated API cost](docs/usage.md) per day, agent, and model from the Claude and Codex transcripts on each executor, with cache hit rates and cost by token type.
- **Work from any screen.** Use the responsive workspace on desktop or phone and choose Classic, Phosphor, or colorblind-aware themes in light or dark mode.

## See It In Action

<p align="center">
  <a href="screenshots/readme-chat-canvas-dark.png">
    <img src="screenshots/readme-chat-canvas-dark.png" alt="Garcon Chat Canvas in dark mode with 24 content-rich chat cards arranged into connected Research, Implementation, Review, and Validation and Release boxes" width="100%" />
  </a>
</p>

<p align="center"><strong>Shape parallel work on a canvas.</strong> Group live chats into named boxes, connect related work, save multiple canvases, and switch to a structured list when that view fits better.</p>

<p align="center">
  <a href="screenshots/readme-chat-board-light.png">
    <img src="screenshots/readme-chat-board-light.png" alt="Garcon Chat Board in light mode with 32 detailed chats distributed across Backlog, In progress, Review, and Done columns" width="100%" />
  </a>
</p>

<p align="center"><strong>Turn live metadata into a delivery board.</strong> Define columns from chat filters and move work by applying the configured tag transitions.</p>

<p align="center">
  <a href="screenshots/readme-development-loop-dark.png">
    <img src="screenshots/readme-development-loop-dark.png" alt="Garcon's dark workspace showing a detailed agent chat, a passing test run in a terminal, and staged, unstaged, and untracked Git changes" width="100%" />
  </a>
</p>

<p align="center"><strong>Keep the development loop together.</strong> Follow the agent, run focused checks, inspect changed files, stage precisely, and commit from the same workspace.</p>

<table>
  <tr>
    <td width="50%" align="center">
      <a href="screenshots/readme-mobile-coordination-dark.png">
        <img src="screenshots/readme-mobile-coordination-dark.png" alt="Garcon on mobile showing a completed delegated agent review with detailed checks and bottom workspace navigation" width="100%" />
      </a>
    </td>
    <td width="50%" align="center">
      <a href="screenshots/readme-mobile-canvas-light.png">
        <img src="screenshots/readme-mobile-canvas-light.png" alt="Garcon Chat Canvas list view on mobile showing detailed chats in the Research workstream" width="100%" />
      </a>
    </td>
  </tr>
  <tr>
    <td align="center"><strong>Steer and unblock from anywhere.</strong></td>
    <td align="center"><strong>Carry the same visual plan to mobile.</strong></td>
  </tr>
</table>

## Works With

**Coding agents:** Claude Code, Codex, Cursor Agent, Google Antigravity, OpenCode, Amp, Factory Droid, and Pi.

**Direct model access:** Anthropic Messages, OpenAI Responses, and OpenAI Chat Completions compatible endpoints.

**Provider presets and discovery:** Ollama, OpenRouter, Gemini, Fireworks, Together, Alibaba Cloud, Z.AI, and custom OpenAI or Anthropic compatible services.

Use an existing agent login or subscription where its CLI supports one, or configure API providers in Settings. Each chat keeps its own agent, model, effort, permission, provider, endpoint, and preamble settings where supported.

In a Codex composer, use **Selected speed** (the gauge) to choose **Standard**, **Fast**, or **Ultrafast**. Fast and Ultrafast request faster routing for the same model and reasoning effort and use more credits or incur higher API charges. A change applies to subsequent turns, including queued prompts. Existing chats without a selection use Standard, regardless of the executor's `service_tier` setting. Background generation such as chat titles also uses Standard.

Availability depends on your model, account, and workspace policy. Speed is saved as a preference, then checked when starting a turn, fork, or compaction. Fast and Ultrafast freshly resume the native session each time, adding startup latency but verifying the effective tier before inference. Unavailable tiers fail without falling back to Standard. Choose Standard or select a supported model rather than changing the executor's config. See [Codex speed settings](https://developers.openai.com/codex/speed).

Changing speed does not affect an active operation. After Codex exhausts its own capacity retries, Fast and Ultrafast fail without an additional Garcon retry; submit again to recheck availability. Standard retains bounded automatic retries at its admitted speed, unless the native model or tier changed. Stop and submit again to use a new speed.

Claude Code 2.1.238 or newer is required. Settings > Providers shows the installed Claude Code and Codex CLI versions on each executor and can update them in place; see [agent CLI updates](docs/agent-cli-updates.md). Model names ending in `[Nk]` set a per-chat auto-compaction window; see [Claude context windows](docs/claude-context-windows.md).

## Automate And Delegate

The CLI drives ordinary visible Garcon chats through an already-running server. It covers live catalog discovery, synchronous or detached starts and resumes, steering, exact-turn waiting, status and fenced permission decisions, chat metadata, transcript search and bounded reads, export, handoff, and stop controls.

```bash
# Start detached work with explicit lineage.
garcon-cli --runtime controller start-async --cwd /path/to/project \
  --parent 1785337200123456 --agent codex --model gpt-5.4 \
  --permissions acceptEdits "Implement the validation and run focused tests."

# Find prior work, then read exact context around a durable transcript row.
garcon-cli --runtime controller search '"version bump"' --json
garcon-cli --runtime controller read 1785337200123456 84 -B 5 -A 5

# Inspect or steer work without creating a hidden session.
garcon-cli --runtime controller status 1785337200123456 --messages 20
garcon-cli --runtime controller resume-async 1785337200123456 \
  --allow-steer "Address the review finding and rerun the tests."
```

See the [CLI and server guide](docs/cli.md) for the full command and connection reference. `garcon-cli` ships in the server bundle and builds with `cargo build --release -p garcon-cli`.

The companion [cfal/garcon-skills](https://github.com/cfal/garcon-skills) package exposes the same control plane to Claude, Codex, Pi, and other skill-aware agents:

- `garcon-captain` searches, reads, organizes, monitors, and coordinates chats; `garcon-agent` starts or resumes a selected agent through the CLI.
- `garcon-task` starts, resumes, stops, or removes delegated child chats and returns their final output; `garcon-message` exchanges in-band messages with up to 16 existing chats.
- `garcon-schedule` creates future or recurring prompts for the current chat; `garcon-amp` equips a parent with fresh Oracle, Finder, Librarian, and Reporter specialists.
- `garcon-ticket` manages durable workspace tickets from a chat.

Garcon also installs six editable preambles: a Captain control room for CLI-based chat discovery and coordination, plus the in-chat protocols for chat identity, inter-chat messages, delegated agents, scheduled prompts, and tickets. They are excluded from automatic defaults but can be selected per chat. Fresh workspaces receive all six; existing workspaces receive only missing entries on startup, without overwriting edits or restoring deleted entries. The companion skills provide deeper workflows and Garcon-Amp orchestration.

```bash
git clone https://github.com/cfal/garcon-skills.git
cd garcon-skills
./link.sh
```

The installer links the skills for Claude, Codex, Pi, and other compatible agents. Messages, delegated work, results, and lineage remain visible in Garcon.

## Tickets

Track workspace work without starting a chat: list and board views, comments, relationships, attributed history, and **New chat from ticket**. See the [tickets guide](docs/tickets.md) and [ticket CLI](docs/cli.md#tickets).

## Path-Prefix Deployments

The webapp, API, and WebSockets can share a runtime URL prefix without rebuilding
the frontend: set `--base-path /garcon` or `GARCON_BASE_PATH=/garcon`. Reverse
proxies must preserve that prefix. See [path-prefix deployments](docs/cli.md#path-prefix-deployments).

## Remote Executors

Garcon can run agents, files, Git, and terminals on Local and on trusted remote
workers. Either side may initiate the connection; both directions use an
authenticated Noise-encrypted WebSocket. Worker listeners support native TLS
or explicit `--no-tls` behind a protected TLS proxy.

Add a target in the Executors dialog. Dialing workers receive their full
connection credential through `GARCON_CONTROLLER_URL`, never `--connect`.
Configure the controller's external address with `--public-url` or
`GARCON_PUBLIC_URL`; its path must match `--base-path`. Proxy deployments should not rely on Host fallback.
Workspace-wide CLI access is a separate default-off grant.

See [executor deployment and onboarding](docs/cli.md#executor-connections) and
[executor trust, credentials, and revocation](docs/security.md#executor-trust-boundary)
before enabling remote access.

## Trusted Local Use

To disable authentication for a trusted single-user environment:

```bash
garcon-controller --disable-auth
# or
GARCON_DISABLE_AUTH=true garcon-controller
```

Do not expose an unauthenticated instance to an untrusted network. Garcon does not sandbox agents or their commands. Review the [security notes](docs/security.md) before exposing it beyond a trusted network.

## Build And Develop

```bash
bun run build      # Build the SvelteKit frontend
bun run build-exe  # Build the Linux x64 server bundle in dist/rust and smoke-test it without Bun
bun run check      # Lint and type-check
bun run test       # Run server, CLI, and web tests
```

- `web/`: SvelteKit and Svelte 5 frontend.
- `crates/`: the native server, executor, and CLI, with the Cargo workspace manifest at the root. See [docs/rust/README.md](docs/rust/README.md).
- `parity/`: native replay of recorded HTTP, WebSocket, and disk scenarios.
- `contract/`: shared chat, transport, agent, provider, and API contracts.
- `integration-tests/`: black-box server, provider, and browser workflows.

Contributions are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) for the development workflow. Garcon is licensed under [GPL-3.0](LICENSE).
