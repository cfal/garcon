<p align="center">
  <img src="docs/brand/garcon-jade.png" alt="" width="156" />
</p>
<h1 align="center">Garcon</h1>

<p align="center"><strong>Run the agents. See the work. Ship the change.</strong></p>

<p align="center">
  Garcon is a self-hosted workspace for coding agents. Run agents side by side, preview changes and review diffs from a desktop or mobile browser.
</p>

<p align="center">
  <a href="https://garconcode.com/">Website</a> &middot;
  <a href="https://docs.garconcode.com/">Documentation</a> &middot;
  <a href="#install">Install</a> &middot;
  <a href="#keep-it-running">Keep It Running</a> &middot;
  <a href="#trusted-local-use">Security</a> &middot;
  <a href="#build-and-develop">Development</a> &middot;
  <a href="#for-ai-agents">For AI Agents</a> &middot;
  <a href="#why-garcon">Why Garcon</a>
</p>

<p align="center">
  <a href="screenshots/readme-agent-coordination-dark.png">
    <img src="screenshots/readme-agent-coordination-dark.png" alt="Release review and agent reports between nested sidebar chats and Chat Map" width="100%" />
  </a>
</p>

<p align="center"><em>Review agent reports and follow forks in Chat Map.</em></p>

## Install

<a id="linux-x86-64"></a>

<a id="linux-and-macos"></a>

### Linux x86-64 and macOS

On Linux arm64, use [Docker](#docker) or [build from source](#run-once).

Install the latest stable release as your normal user. Replace `~/repos` with an existing folder containing your projects.

```sh
curl -q -fsSL https://garconcode.com/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
garcon-controller --project-base-dir ~/repos
```

Open [http://127.0.0.1:8080](http://127.0.0.1:8080) and [create your account](#first-run). Leave the terminal open while you work. Press Ctrl+C to stop or [install a service](#keep-it-running) to start at login.

The controller serves the web app and starts a Local executor. The controller, executor and CLI are native Rust binaries. Garcon only needs Rust and Bun when building from source.

### Updates and Canary

Rerun the stable installer to update. For the rolling Canary prerelease, use this command instead.

```sh
curl -q -fsSL https://garconcode.com/install.sh | sh -s -- --canary
```

Canary assets are replaced in place. Rerun the Canary command to get the latest build. Finish active work and restart Garcon after updating or switching channels.

See [other installation options](#other-installation-options) for Docker, manual downloads and source builds, including [Windows](#windows-notes).

## First Run

1. Create your account at [local setup](http://127.0.0.1:8080/setup). Keep authentication enabled. Agents and terminals run with your account's access to the host. Review [security](#trusted-local-use) before sharing access.
2. Install and sign in to a [supported agent CLI](#works-with) on the executor or add an [API provider](https://docs.garconcode.com/providers/) in **Settings**. Install Git for version control and authenticate the GitHub CLI (`gh`) for pull requests.
3. Start a chat, choose a project folder and an agent, and ask how to run the project's tests. Open a [terminal](https://docs.garconcode.com/terminals/) alongside the chat to try the command.

See [Getting started](https://docs.garconcode.com/getting-started/) for a walkthrough and [Workspace](https://docs.garconcode.com/workspace/) for arranging tabs.

### Steering a running chat

Queue a follow-up for the next turn or use `/steer` or Ctrl+Enter to guide active work where supported. **Waiting to steer** means the guidance is queued. You can edit or remove it while it waits. Restarting the controller clears the queue. See [Queues and steering](https://docs.garconcode.com/queues-and-steering/).

## Why Garcon

- **Organize parallel work.** Group chats on [canvases](https://docs.garconcode.com/canvases/), track progress on [boards](https://docs.garconcode.com/boards/) and trace forks and handoffs in [Chat Map](https://docs.garconcode.com/chat-map/).
- **Review changes.** Edit files, run tests, stage individual hunks in [Git](https://docs.garconcode.com/git/) and [review pull requests](https://docs.garconcode.com/pull-request-reviews/).
- **Preview a dev server.** Install Chromium on a Linux or macOS executor and open a [browser tab](https://docs.garconcode.com/browser/) there. Its localhost reaches that machine. You can take control of the same tab an agent drives with `garcon-cli browser`.
- **Reuse context.** [Search transcripts](https://docs.garconcode.com/search/), share snapshots and [schedule follow-ups](https://docs.garconcode.com/schedules/).
- **Automate a review.** Combine chats, Shell commands and human decisions in a [Python workflow](https://docs.garconcode.com/workflows/). Simulate it before starting a run.

## See It In Action

<p align="center">
  <a href="screenshots/readme-chat-canvas-dark.png">
    <img src="screenshots/readme-chat-canvas-dark.png" alt="Chat Canvas with Discovery, Implementation and Validation groups" width="100%" />
  </a>
</p>

<p align="center"><strong>Group chats by phase on the canvas.</strong></p>

<p align="center">
  <a href="screenshots/readme-chat-board-light.png">
    <img src="screenshots/readme-chat-board-light.png" alt="Chat Board with 20 chats across Planned, Building, Review and Verified" width="100%" />
  </a>
</p>

<p align="center"><strong>Track 20 chats from Planned to Verified.</strong></p>

<p align="center">
  <a href="screenshots/readme-development-loop-dark.png">
    <img src="screenshots/readme-development-loop-dark.png" alt="Revision-aware caching chat with TypeScript and regression results beside Git Workbench showing staged, unstaged and untracked files" width="100%" />
  </a>
</p>

<p align="center"><strong>Compare the caching fix and regression results with changes in Git Workbench.</strong></p>

<table>
  <tr>
    <td width="50%" align="center">
      <a href="screenshots/readme-mobile-coordination-dark.png">
        <img src="screenshots/readme-mobile-coordination-dark.png" alt="Mobile release review with agent reports and performance checks" width="100%" />
      </a>
    </td>
    <td width="50%" align="center">
      <a href="screenshots/readme-mobile-canvas-light.png">
        <img src="screenshots/readme-mobile-canvas-light.png" alt="Mobile Chat Canvas in List view showing Discovery chats" width="100%" />
      </a>
    </td>
  </tr>
  <tr>
    <td align="center"><strong>Read the release review on mobile.</strong></td>
    <td align="center"><strong>Browse the canvas in List view.</strong></td>
  </tr>
</table>

## Works With

[Coding agents](https://docs.garconcode.com/agents/) include Claude Code (2.1.238+), Codex (0.177.1+), Cursor Agent, Google Antigravity, OpenCode, Amp, Factory Droid and Pi. See [agent CLI updates](docs/agent-cli-updates.md) for Claude Code and Codex.

Connect [local models](https://docs.garconcode.com/local-models/) or hosted endpoints compatible with Anthropic Messages, OpenAI Responses or OpenAI Chat Completions. Use [Shell](https://docs.garconcode.com/shell/) to run commands without a model.

## Automate And Delegate

With the controller running, list recent chats from a terminal on its host.

```sh
garcon-cli --runtime controller chats --limit 5 --json
```

When starting a delegated chat, pass `--parent <id>` to nest it under its parent in the sidebar. Filter by `parent:<id>` to find that parent’s delegated chats.

The [CLI](https://docs.garconcode.com/cli/) can start chats, search transcripts and steer work. Chats stay visible in the browser. See the [command reference](https://docs.garconcode.com/cli-reference/) and [companion skills](https://github.com/cfal/garcon-skills).

When enabled for both the workspace and chat, [Garcon Script](https://docs.garconcode.com/garcon-script/) lets a live assistant request operations from a message. Review [script permissions](docs/script-permissions.md) and try the [examples](docs/garcon-script-preambles.md).

## Tickets

Track workspace work without starting a chat: list and board views, comments, relationships, attributed history, and **New chat from ticket**. See the [tickets guide](https://docs.garconcode.com/tickets/) and [ticket CLI](docs/cli.md#tickets).

## Other installation options

[Download a release](#release-downloads), [run in Docker](#docker) or [build from source](#run-once). See the [installation manual](https://docs.garconcode.com/installation/) for details.

### Run once

Building from source needs a Rust toolchain ([rustup](https://rustup.rs/) installs the version pinned in `rust-toolchain.toml`), a C toolchain, GNU tar or bsdtar, and [Bun](https://bun.sh/) to install dependencies and build the web app.

```bash
git clone https://github.com/cfal/garcon.git
cd garcon
bun run setup   # install dependencies (build time only)
bun run build   # build the web app the server serves (build time only)
cargo build --locked --release -p garcon-controller -p garcon-executor -p garcon-cli
target/release/garcon-controller --project-base-dir ~/repos
```

On later runs, start the controller directly from the checkout. Keep the executor beside it and the built `garcon-web.tar` at the checkout root.

### Docker

```bash
docker pull ghcr.io/cfal/garcon:main
```

The image bundles Claude Code, Codex, Cursor Agent, Google Antigravity, OpenCode, Amp, Factory Droid, Pi, Git, SSH, and the GitHub CLI. Agents, terminals, and Git run inside the container, so your host's agent logins and language toolchains are not visible there. See the [Docker guide](docs/docker.md) for compose setup, volumes, agent login, and toolchains.

### Release downloads

Choose the full bundle for your platform from [GitHub releases](https://github.com/cfal/garcon/releases). Keep the contents of its `bin` directory together, including `garcon-web.tar`. Run `bin/garcon-controller --project-base-dir ~/repos` from the extracted folder. See [release verification](docs/releases.md).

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

See the [configuration guide](https://docs.garconcode.com/configuration/) for setup and the [server configuration reference](docs/cli.md#server-configuration) for agent CLI overrides such as `CLAUDE_BINARY` and `GARCON_CODEX_CLI`.

## Keep It Running

Each recipe starts Garcon at login, restarts it after a crash, writes a log, pins the config folder, and runs as your normal user. While the service runs, do not also start Garcon by hand on the same config folder.

The Linux and macOS examples use the installer's commands in `~/.local/bin`. Adjust the project folder and include your agent CLIs in the service `PATH`. For a source build or extracted bundle, substitute the absolute path to the controller.

### Linux (systemd user service)

Create `~/.config/systemd/user/` first, or `$XDG_CONFIG_HOME/systemd/user/` if customized. Save this as `garcon.service` in that directory:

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

Create `~/Library/LaunchAgents/` first. Save this as `~/Library/LaunchAgents/app.garcon.plist`, with `you` replaced by your user name:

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

```bash
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/app.garcon.plist  # install and start
launchctl print gui/$(id -u)/app.garcon       # status
tail -f ~/Library/Logs/garcon.log             # log
launchctl kickstart -k gui/$(id -u)/app.garcon  # restart
launchctl bootout gui/$(id -u)/app.garcon && rm ~/Library/LaunchAgents/app.garcon.plist  # remove
```

### Windows (Task Scheduler)

[Build from source](#run-once) first. In a non-administrator PowerShell window, set the repository and projects paths below.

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

See the [troubleshooting guide](https://docs.garconcode.com/troubleshooting/) for more help.

| Symptom                                           | Cause and fix                                                                                     |
| ------------------------------------------------- | ------------------------------------------------------------------------------------------------- |
| `Workspace is already in use or could not be locked` | Another copy may be using the config folder or workspace. Check the service status and log before starting or stopping a process. |
| Port 8080 is in use                               | Another Garcon or app owns it. Stop it or pass `--port`.                                          |
| Chats or settings disappeared                     | Garcon started with a different config folder. Find every `.garcon` folder and pin the right one with `GARCON_CONFIG_DIR`. |
| Projects open in the wrong folder                 | Pass `--project-base-dir`; the default is your home folder.                                       |
| An agent shows Not connected or is missing        | Its CLI is not on the service's `PATH` or not signed in. Add its folder to `PATH` or set its binary override. |
| Permission or access denied on the config folder  | It was created by another user or an administrator copy. Return ownership to your user.           |

## For AI Agents

For live assistant messages, see [Garcon Script](https://docs.garconcode.com/garcon-script/), the [interactive API reference](docs/garcon-script-reference.md) and [operator permissions](docs/script-permissions.md).

### Setting up Garcon for a user

Check the user's [config and projects folders](#where-things-live), existing services and logs before starting anything. Run as the user's normal account. Use the [service recipes](#keep-it-running) and verify the browser opens the intended workspace. For a custom domain, complete local setup before following the [Cloudflare Tunnel guide](docs/cloudflare-tunnel.md).

### Using Garcon from an agent

The [garcon-skills](https://github.com/cfal/garcon-skills) package and the [CLI](#automate-and-delegate) let agents start, monitor, message, and delegate to other Garcon chats, schedule prompts, and manage tickets.

Use the config root and role inherited by the agent's shell, or pass both
explicitly when the user selects another endpoint. Do not pass a web URL or
switch to a different role to recover from a CLI connection failure.

### Developing Garcon

Read [AGENTS.md](AGENTS.md) for the repository's engineering rules, then [docs/file-structure.md](docs/file-structure.md). Validate changes with `bun run check`, `bun run test`, and a timed `target/release/garcon-controller --port 0` after `cargo build --release -p garcon-controller -p garcon-executor`; never stop a server you did not start.

## Path-Prefix Deployments

The webapp, API, and WebSockets can share a runtime URL prefix without rebuilding
the frontend: set `--base-path /garcon` or `GARCON_BASE_PATH=/garcon`. Reverse
proxies must preserve that prefix. See [path-prefix deployments](https://docs.garconcode.com/deployment/).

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

See [executor deployment and onboarding](https://docs.garconcode.com/executors/) and
[executor trust, credentials, and revocation](docs/security.md#executor-trust-boundary)
before enabling remote access.

## Trusted Local Use

To disable authentication for a trusted single-user environment:

```bash
garcon-controller --disable-auth
# or
GARCON_DISABLE_AUTH=true garcon-controller
```

Do not expose an unauthenticated instance to an untrusted network. Garcon does not sandbox agents or their commands. Review the [security notes](https://docs.garconcode.com/security/) before exposing it beyond a trusted network.

## Build And Develop

Start with the [source build](#run-once). Run `bun run setup:integration` to install the additional check and integration tools.

```bash
bun run build
bun run check
bun run test
bun run rust:test
```

`bun run test` covers contracts, scripts, parity, native JavaScript and web tests. Use `bun run rust:test` for the Rust suite.

- `docs/website/` contains the Starlight source for the [user manual](https://docs.garconcode.com/).
- `web/`: SvelteKit and Svelte 5 frontend.
- `crates/`: the native server, executor, and CLI, with the Cargo workspace manifest at the root. See [docs/rust/README.md](docs/rust/README.md).
- `parity/`: native replay of recorded HTTP, WebSocket, and disk scenarios.
- `contract/`: shared chat, transport, agent, provider, and API contracts.
- `integration-tests/`: black-box server, provider, and browser workflows.

Contributions are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) for the development workflow. Garcon is licensed under [GPL-3.0](LICENSE).
