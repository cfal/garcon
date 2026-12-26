---
title: "Agent integrations"
description: "Choose among native coding agents, Direct Chat and Shell, with executor-local installation and capability-aware controls."
---

Select an executor before an agent. The machine must have the agent's executable, native login and project toolchain. Garcon's live catalog determines available models, permission modes, effort controls, attachments and session operations.

## Integration choices

| Integration | Setup location | Execution |
| --- | --- | --- |
| Claude Code | Settings > Server > Providers | Native Claude session, with login or supported Anthropic Messages endpoint |
| Codex | Settings > Server > Providers | Native Codex session, with login or supported Responses endpoint |
| Google Antigravity | Settings > Server > Providers | Antigravity CLI and Google sign-in or Gemini API key |
| Cursor Agent | Settings > Server > Other Agents | Executor-local Cursor CLI and authentication |
| OpenCode | Settings > Server > Other Agents | Executor-local OpenCode configuration and providers |
| Amp | Settings > Server > Other Agents | Executor-local Amp CLI and login |
| Factory Droid | Settings > Server > Other Agents | Executor-local Factory CLI and login |
| Vercel fx | Settings > Server > Other Agents | Executor-local fx CLI, sign-in and model configuration |
| Pi | Settings > Server > Other Agents | Executor-local Pi CLI and configuration |
| Direct Chat | Settings > App > Behavior > Allow direct chats (off by default), then Server > Providers | Direct model conversation without a native coding-agent tool session |
| Shell | Select Shell when creating a chat | Executor shell commands or Notes; no model credential required for commands |

The official container includes the native CLIs. For prebuilt bundles and source builds, install the CLIs you need on each executor and check the service account’s `PATH`. **Other Agents** shows each integration's status and login command, not an enable switch. For agents without a managed login action, sign in from a terminal on the executor as the same OS account that runs Garcon.

## Claude Code

Use Claude Code 2.1.238 or newer. `CLAUDE_BINARY` overrides executable discovery. Providers shows native authentication status and login controls. Custom endpoints must use a compatible Anthropic Messages protocol; a Chat Completions endpoint is not interchangeable.

Context-window suffixes such as `[200k]` depend on the configured Claude version and model. Use the live catalog rather than inventing a suffix. See [Providers and models](/providers/#claude-context-windows).

On current Claude models, a progress update arrives as a thinking block. Garcon treats one as a progress update only when all five conditions hold on the same response: the thinking display is `updates`, the request ID starts with `req_`, the model name starts with `claude-`, and the block has a nonblank signature and nonblank text. Reasoning from other providers stays reasoning unless a gateway imitates all five conditions. Amazon Bedrock and gateways that drop the request ID are unchanged: their thinking blocks stay reasoning. A gateway that rewrites requests to ask for thinking summaries can make those summaries appear as progress updates.

## Codex

Use Codex 0.179.0 or newer. Connect Codex in Providers on the intended executor. `GARCON_CODEX_CLI` overrides the native executable. Custom providers require a Responses-compatible endpoint. Discover reasoning and permission values from the catalog; not every model accepts every effort level.

Stop a Codex turn running with full access before choosing a stricter permission mode.

Codex exposes native compaction through Garcon. A native-session reload reads that agent's stored session; it does not retrieve another machine's login or files.

## Google Antigravity

Install the Antigravity CLI (`agy`) on the executor. Sign in through Providers or set `GEMINI_API_KEY` on that machine. Use `GARCON_ANTIGRAVITY_BINARY` if the executable is outside the service account's search path. `GARCON_ANTIGRAVITY_AUTH_METHOD` defaults to `gemini-api-key` when the key is present and `oauth-personal` otherwise. See [configuration](/configuration/#native-executables-and-environment) for other sign-in methods.

## Cursor Agent

Install Cursor Agent and sign in to its CLI on the executor. `GARCON_CURSOR_BINARY` overrides discovery; `CURSOR_API_KEY` can supply the native API key. A browser login on the controller does not configure the remote CLI environment.

## OpenCode

Install OpenCode CLI 2.6.4 from the `@opencode/cli` package on the execution machine and configure its providers there. Garcon requires exactly this version. Garcon connects to the OpenCode background service, which the OpenCode CLI and OpenCode Desktop share, so it has to be enabled. `opencode service get disabled` prints `false` when it is. If it prints `true`, run `opencode service set disabled false`. Its native configuration and session database remain executor-local. OpenCode exposes native compaction. It supports only the Inherit proxy mode, see [provider proxies](/providers/#provider-proxies). In Docker, preserve its XDG data and state volumes rather than assuming a host configuration directory is mounted.

Accept Edits approves edits inside the project and asks before edits outside it. Only Bypass offers OpenCode tools for cross-session operations, worktree creation, automations, artifact deletion and port forwarding removal, and session moves are disabled in every mode. Choosing **Allow always** saves approval permanently for the whole project, including when you use OpenCode outside Garcon. Stop a turn running in Bypass or Accept Edits before choosing a stricter permission mode.

## Amp

Install Amp and authenticate its CLI on the executor. `AMP_BINARY` selects a different executable. The current integration advertises bypass permissions; do not infer that Garcon adds the same planning, approval or endpoint controls offered by other integrations.

## Factory Droid

Install Factory Droid and authenticate its native CLI on the executor. `FACTORY_BINARY` overrides its executable. Keep its native credentials and history with the execution account, including the independent worker volumes in Docker.

## Vercel fx

Install [Vercel fx v0.0.20](https://github.com/vercel-labs/fx/releases/tag/v0.0.20) and run `fx login` or configure a model connection on the selected executor. Set `GARCON_FX_BINARY` if another program uses the same name. The official container includes fx.

Chats accept text and run in fx’s `ask` mode. You can approve tools, steer a running turn, stop it and resume the session. **Reload from native history** requires v0.0.20 and exclusive access to the session. Forks use the Garcon transcript and leave the native session in place. Choose a different agent for one-shot tasks in Automation.

## Pi

Install Pi and configure credentials in its native CLI on the executor. `GARCON_PI_BINARY` or `PI_BINARY` selects its executable. `PI_CODING_AGENT_DIR` changes the default `~/.pi/agent` data directory. `PI_CODING_AGENT_SESSION_DIR` overrides just the session directory. Preserve that location if native history is needed after replacement or migration.

Pi has no approval step, so its tools run with the rights of the account that runs the executor in every permission mode.

## Direct Chat and Shell

Direct Chat uses configured OpenAI Responses, OpenAI Chat Completions or Anthropic Messages endpoints for conversation. It is not the native agent running project tools. [Local models](/local-models/) use compatible endpoints through the selected executor.

[Shell and Notes](/shell/) provide recorded command turns and notes without a coding-agent session. Shell discovery is available on Linux and macOS, not Windows executors. Automatic AI title generation is a separate setting and can still call a model.

## Verify an integration

Select the machine and agent, confirm a model appears, then submit a read-only task in a known project. If it fails, check the executable, login, endpoint assignment and project tools from that machine's terminal. A successful CLI login on Local does not prove the same integration works remotely.
