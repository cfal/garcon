<p align="center">
  <img src="docs/brand/garcon-jade.png" alt="" width="156" />
</p>
<h1 align="center">Garcon</h1>

<p align="center"><strong>Switch coding agents without starting over.</strong></p>

<p align="center">
  Garcon is a self-hosted workspace for coding agents. Ask Claude Code to trace a bug, <a href="https://docs.garconcode.com/switching-agents/">switch to Codex in the same chat</a> to fix it, then review the diff from your phone. Run agents on your laptop or a remote machine you control.
</p>

<p align="center">
  <a href="https://garconcode.com/">Website</a> &middot;
  <a href="https://docs.garconcode.com/">Documentation</a> &middot;
  <a href="#install">Install</a> &middot;
  <a href="https://docs.garconcode.com/executors/connect/">Connect another machine</a> &middot;
  <a href="https://docs.garconcode.com/security/">Security</a> &middot;
  <a href="#why-garcon">Why Garcon</a>
</p>

> [!WARNING]
> **Garcon is under heavy development.** Updates can change or break features, settings and saved data. Back up `~/.garcon` before you update, and update the controller and all connected machines together.

<p align="center">
  <a href="screenshots/readme-workspace.png">
    <img src="screenshots/readme-devices.png" alt="Tablet showing two active chats alongside Git Compare and Usage, with a release review on the phone" width="100%" />
  </a>
</p>

<p align="center"><em>Track two active chats alongside Git Compare and Usage on your tablet. Review the release on your phone.</em></p>

## Install

<a id="linux-x86-64"></a>

<a id="linux-and-macos"></a>

<a id="linux-x86-64-and-macos"></a>

### Linux x86-64 and macOS on Apple Silicon

On Intel Macs, [build from source](#run-once). On Linux arm64, use [Docker](#docker) or [build from source](#run-once).

Install the latest stable release as your normal user. Replace `~/repos` with an existing folder containing your projects.

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
garcon-controller --project-base-dir ~/repos
```

Open [http://127.0.0.1:8080](http://127.0.0.1:8080) and [create your account](#first-run). Leave the terminal open while you work. Press Ctrl+C to stop or [install a service](#keep-it-running) to start at login.

The controller serves the web app and starts a Local executor. The controller, executor and CLI are native Rust binaries. Garcon only needs Rust and Bun when building from source.

### Updates and Canary

Rerun the stable installer to update. For the rolling Canary prerelease, use this command instead.

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh -s -- --canary
```

Canary tracks the latest main build that passed Linux and macOS distribution checks. Canary assets are replaced in place. Rerun the Canary command to get the latest build. Finish active work and restart Garcon after updating or switching channels.

See [other installation options](#other-installation-options) for Docker, manual downloads and source builds, including [Windows](#windows-notes).

## Why Garcon

Garcon brings chats, terminals, browser tabs and Git together in one agent development environment (ADE).

- **Keep the conversation when you [switch agents](https://docs.garconcode.com/switching-agents/).** Pick another agent in the same chat. Garcon carries the conversation into a fresh session. For long chats, enable agent switch compaction to summarize older turns.
- **Work where the code lives.** Run a dev server on a [remote executor](#remote-executors), open its localhost in a [browser tab](https://docs.garconcode.com/browser/) and take control of the same tab your agent is using.
- **Get a second opinion.** Use [Garcon Script](https://docs.garconcode.com/garcon-script/) to ask one agent to check the implementation and another to look for missed tests. Collect both reports in the original chat.
- **Turn a review into a [repeatable workflow](https://docs.garconcode.com/workflows/).** Combine agent work, shell commands and a human decision in Python. Simulate approval and revision before you run it live.
- **Review the result.** Follow forks in [Chat Map](https://docs.garconcode.com/chat-map/), inspect changes, stage individual hunks in [Git Workbench](https://docs.garconcode.com/git/) and [browse pull requests](https://docs.garconcode.com/pull-requests/) from the browser.

## First Run

1. Create your account at [local setup](http://127.0.0.1:8080/setup). Keep authentication enabled. Garcon is single-user. Agents and terminals inherit the executor account’s access. [Review the security guide](https://docs.garconcode.com/security/) before connecting other machines.
2. Install and sign in to a [supported agent CLI](#works-with) on the executor or add an [API provider](https://docs.garconcode.com/providers/) in **Settings**. Install Git for version control and authenticate the GitHub CLI (`gh`) for pull requests.
3. Start a chat, choose a project folder and an agent, and ask how to run the project's tests. Open a [terminal](https://docs.garconcode.com/terminals/) alongside the chat to try the command.

For parallel edits, create a separate Git worktree for each task and select its folder in the corresponding chat. Garcon does not isolate checkouts automatically.

See [Getting started](https://docs.garconcode.com/getting-started/) for a walkthrough and [Workspace](https://docs.garconcode.com/workspace/) for arranging tabs.

### Steering a running chat

Queue a follow-up for the next turn or use `/steer` or Ctrl+Enter / Cmd+Enter to guide active work where supported. **Waiting to steer** means the guidance is queued. You can edit or remove it while it waits. Restarting the controller clears the queue. See [Queues and steering](https://docs.garconcode.com/queues-and-steering/).

## Remote Executors

[Connect another machine](https://docs.garconcode.com/executors/connect/) in **Executors**, then select it and choose a project folder on that host. Make sure the checkout, agent CLIs and credentials you need are available there. Files, Git and terminals use that machine too.

For previews, install Chromium on the Linux or macOS executor running the dev server. Open **New browser tab** on that executor and enter the local URL. You and the agent share the tab’s signed-in sessions.

Workspace-wide CLI access is a separate grant, off by default. See [executor setup](https://docs.garconcode.com/executors/) and [trust, credentials and revocation](docs/security.md#executor-trust-boundary).

## See It In Action

<p align="center">
  <a href="screenshots/readme-development-loop-dark.png">
    <img src="screenshots/readme-development-loop-dark.png" alt="Revision-aware caching chat with TypeScript and regression results beside Git Workbench showing staged, unstaged and untracked files" width="100%" />
  </a>
</p>

<p align="center"><strong>Compare the caching fix and regression results with changes in Git Workbench.</strong></p>

<p align="center">
  <a href="screenshots/readme-chat-canvas-dark.png">
    <img src="screenshots/readme-chat-canvas-dark.png" alt="Chat Canvas with Discovery, Implementation and Validation groups" width="100%" />
  </a>
</p>

<p align="center"><strong>Group chats by phase on the <a href="https://docs.garconcode.com/canvases/">canvas</a>.</strong></p>

<p align="center">
  <a href="screenshots/readme-chat-board-light.png">
    <img src="screenshots/readme-chat-board-light.png" alt="Chat Board with 20 chats across Planned, Building, Review and Verified" width="100%" />
  </a>
</p>

<p align="center"><strong>Track 20 chats from Planned to Verified on a <a href="https://docs.garconcode.com/boards/">board</a>.</strong></p>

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

[Search transcripts](https://docs.garconcode.com/search/), share snapshots and [schedule follow-ups](https://docs.garconcode.com/schedules/).

## Works With

[Coding agents](https://docs.garconcode.com/agents/) include Claude Code (2.1.238+), Codex (0.179.0+), Cursor Agent, Google Antigravity, OpenCode, Amp, Factory Droid, Pi and [Vercel fx](docs/fx.md). See [agent CLI updates](docs/agent-cli-updates.md) for Claude Code and Codex.

Connect [local models](https://docs.garconcode.com/local-models/) or hosted endpoints compatible with Anthropic Messages, OpenAI Responses or OpenAI Chat Completions. Use [Shell](https://docs.garconcode.com/shell/) to run commands without a model.

## Automate And Delegate

With the controller running, list recent chats from a terminal on its host.

```sh
garcon-cli --runtime controller chats --limit 5 --json
```

When starting a delegated chat, pass `--parent <id>` to nest it under its parent in the sidebar. Filter by `parent:<id>` to find that parent’s delegated chats.

The [CLI](https://docs.garconcode.com/cli/) can start chats, search transcripts and steer work. Chats stay visible in the browser. See the [command reference](https://docs.garconcode.com/cli-reference/) and [companion skills](https://github.com/cfal/garcon-skills).

When the executor's Script rules allow it, [Garcon Script](https://docs.garconcode.com/garcon-script/) lets a live assistant request operations from a message. Select a shipped `Script:` preamble in **New Chat**, or in an existing chat through **More actions > Configure preambles**. Use `Script: all calls` for the complete currently allowed API, or a focused Captain, agent, task, message, schedule or ticket preamble. Built-in entries follow the installed Garcon version until you edit their title or source; **Restore built-in preambles** restores deleted entries or replaces edited title and source. Review [executor Script and CLI rules](docs/script-permissions.md) and try the [examples](docs/garcon-script-preambles.md).

## Tickets

Track workspace work without starting a chat: list and board views, comments, relationships, attributed history, and **New chat from ticket**. See the [tickets guide](https://docs.garconcode.com/tickets/) and [ticket CLI](docs/cli.md#tickets).

## Other installation options

See also [Keep it running](#keep-it-running), [For AI agents](#for-ai-agents) and [Build and develop](#build-and-develop).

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

The image bundles Claude Code, Codex, Cursor Agent, Google Antigravity, OpenCode, Amp, Factory Droid, Pi, Vercel fx, Git, SSH, and the GitHub CLI. Agents, terminals, and Git run inside the container, so your host's agent logins and language toolchains are not visible there. See the [Docker guide](docs/docker.md) for compose setup, volumes, agent login, and toolchains.

### Release downloads

[GitHub releases](https://github.com/cfal/garcon/releases) include full bundles for Linux x86-64 and Apple Silicon. Choose `darwin-arm64` on Apple Silicon or the bundle for your Linux libc (glibc by default, musl on Alpine). On macOS, use the [installer](#install). The binaries have ad hoc signatures and no Apple notarization, so Gatekeeper may block browser downloads.

Keep the contents of the bundle’s `bin` directory together, including `garcon-web.tar`. Run `bin/garcon-controller --project-base-dir ~/repos` from the extracted folder. See [release verification](docs/releases.md).

## Where Things Live

| What                | Default                          | Override                                            |
| ------------------- | -------------------------------- | --------------------------------------------------- |
| Config and state    | `~/.garcon`                      | `--config-dir` or `GARCON_CONFIG_DIR`               |
| Workspace data      | `<config>/workspace-default/`    | `--workspace <name>` or `--workspace-dir <path>`    |
| Local CLI endpoint  | `<config>/.ipc/cli.sock` on Unix  | Config root and role select the [private endpoint](docs/cli.md#connection-rules). Windows uses a named pipe |
| Projects root       | your home folder                 | `--project-base-dir` or `GARCON_PROJECT_BASE_DIR`   |
| Address             | `127.0.0.1:8080`                 | `--port`, `--bind-address`                          |

The workspace holds chats, transcripts, settings, accounts, and tickets. On Linux and macOS, `~` resolves from `HOME`, so launches with a different `HOME` (another user, `sudo`, or an agent sandbox) use a different config folder and appear to lose state. Windows always uses `%USERPROFILE%\.garcon`. Set `GARCON_CONFIG_DIR` explicitly for anything long-running.

The projects root is also a file-access boundary: Garcon's file browser and project pickers stay inside it.

Only one server can use a workspace at a time. A second copy fails with `Workspace is already in use or could not be locked`.

See the [configuration guide](https://docs.garconcode.com/configuration/) for setup and the [server configuration reference](docs/cli.md#server-configuration) for agent CLI overrides such as `CLAUDE_BINARY` and `GARCON_CODEX_CLI`.

## Keep It Running

<a id="linux-systemd-user-service"></a>
<a id="macos-launchagent"></a>
<a id="windows-task-scheduler"></a>

[Run Garcon as a service](https://docs.garconcode.com/services/) to start at login and restart after a crash. Choose [Linux (systemd)](https://docs.garconcode.com/services/#linux-systemd-user-service), [macOS (LaunchAgent)](https://docs.garconcode.com/services/#macos-launchagent) or [Windows (Task Scheduler)](https://docs.garconcode.com/services/#windows-task-scheduler).

## Windows Notes

- The default config folder is `%USERPROFILE%\.garcon`. Garcon ignores `HOME` on Windows, so Git Bash, PowerShell, and scheduled tasks share one folder. Set `GARCON_CONFIG_DIR` only to use a different location.
- Install Codex CLI 0.179.0 or newer on each executor that uses it. Docker and the scripted integration suite pin that exact version. Put the native `codex.exe` on the service's `PATH` or set `GARCON_CODEX_CLI` to its absolute path, particularly if your shell normally launches an npm shim.
- Always run Garcon as the same non-administrator user. A copy started as administrator can leave files in the config folder that a normal-user copy cannot open.

## Troubleshooting

See the [troubleshooting guide](https://docs.garconcode.com/troubleshooting/) for more help.

| Symptom                                           | Cause and fix                                                                                     |
| ------------------------------------------------- | ------------------------------------------------------------------------------------------------- |
| `Workspace is already in use or could not be locked` | Another copy may be using the config folder or workspace. Check the service status and log before starting or stopping a process. |
| Port 8080 is in use                               | Another Garcon or app owns it. Stop it or pass `--port`.                                          |
| Chats or settings disappeared                     | Garcon started with a different config folder. Find every `.garcon` folder and pin the right one with `GARCON_CONFIG_DIR`. |
| Projects open in the wrong folder                 | Pass `--project-base-dir`. The default is your home folder.                                       |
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

Read [AGENTS.md](AGENTS.md) for the repository's engineering rules, then [docs/file-structure.md](docs/file-structure.md). Validate changes with `bun run check`, `bun run test`, and a timed `target/release/garcon-controller --port 0` after `cargo build --release -p garcon-controller -p garcon-executor`. Never stop a server you did not start.

## Path-Prefix Deployments

The webapp, API, and WebSockets can share a runtime URL prefix without rebuilding
the frontend: set `--base-path /garcon` or `GARCON_BASE_PATH=/garcon`. Reverse
proxies must preserve that prefix. See [path-prefix deployments](https://docs.garconcode.com/deployment/).

## Trusted Local Use

Keep authentication enabled. Garcon does not sandbox agent commands. Separate worktrees keep edits apart but share the executor account’s permissions. See [Security and authentication](https://docs.garconcode.com/security/).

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
- `native/` contains the [iOS and iPadOS host](native/IOS_RELEASE_PLAN.md), including keyboard, pointer and appearance integration.
- `web/`: SvelteKit and Svelte 5 frontend.
- `crates/`: the native server, executor, and CLI, with the Cargo workspace manifest at the root. See [docs/rust/README.md](docs/rust/README.md).
- `parity/`: native replay of recorded HTTP, WebSocket, and disk scenarios.
- `contract/`: shared chat, transport, agent, provider, and API contracts.
- `integration-tests/`: black-box server, provider, and browser workflows.

Contributions are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) for the development workflow. Garcon is licensed under [GPL-3.0](LICENSE).
