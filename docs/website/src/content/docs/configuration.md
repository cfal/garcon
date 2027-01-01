---
title: "Server configuration"
description: "Reference Garcon server and executor options, environment variables, storage selectors, TLS flags and configuration precedence."
---

Explicit flags override nonempty environment variables, which override defaults. Relative config roots are resolved from the process working directory. These examples assume the binaries are on your `PATH`.

## Controller options

```sh
garcon-controller --port 8080 --bind-address 127.0.0.1 \
  --project-base-dir /srv/repos
```

| Flag | Environment | Purpose |
| --- | --- | --- |
| `--port` | `GARCON_PORT` | Listen port; `0` selects an available port |
| `--bind-address` | `GARCON_BIND_ADDRESS` | Listener interface; default loopback |
| `--base-path` | `GARCON_BASE_PATH` | Runtime mount for UI, API and WebSockets |
| `--public-url` | `GARCON_PUBLIC_URL` | External HTTP(S) base for onboarding and share metadata |
| `--with-local-executor`, `--without-local-executor` | `GARCON_LOCAL_EXECUTOR` | Start the managed Local worker by default, or disable it for remote-only execution |
| `--executor-binary` | `GARCON_EXECUTOR_BINARY` | Local worker path, defaults to the executable beside the controller |
| Environment only | `GARCON_MAX_SESSIONS` | Shared session limit for Local and remote executors. Defaults to 50. Use `0` for unlimited sessions. Workflow steps wait for capacity. |
| `--disable-auth` | `GARCON_DISABLE_AUTH` | Turn off sign-in and account setup. Anyone who can reach the server gets full access |
| `--trust-proxy` | `GARCON_TRUST_PROXY` | Use forwarded client addresses for rate limits behind a [trusted proxy](/deployment/#reverse-proxy) |
| `--config-dir` | `GARCON_CONFIG_DIR` | Config root, default `~/.garcon` |
| `--workspace` | `GARCON_WORKSPACE` | Named controller workspace below config root |
| `--workspace-dir` | `GARCON_WORKSPACE_DIR` | Explicit controller workspace directory |
| `--project-base-dir` | `GARCON_PROJECT_BASE_DIR` | Filesystem access boundary |

Use `garcon-controller --help` for the full installed build's option list. A base path needs a restart, not an asset rebuild. Its public URL must use the same path. Workspace selectors configure controller storage only, not CLI discovery or worker state.

## Executor options

Start with `garcon-executor`. Use the same config-root convention and an explicit `--project-base-dir`. Choose one direction: a `GARCON_CONTROLLER_URL` environment credential for outward connection, or `--listen <port>` for a worker listener.

| Option | Use |
| --- | --- |
| `GARCON_CONTROLLER_URL` | Full private controller connection URL; not an argv option |
| `--listen` | Worker listener port |
| `--bind-address` | Interface for a listening worker |
| `--tls-cert`, `--tls-private-key` | Both required for direct listener TLS |
| `--no-tls` | Explicit plaintext outer transport, for protected proxy/private-network deployments |
| `--allow-unverified-tls` | Disable outer certificate verification for a dialing worker; prefer a correct trusted certificate |
| `--advertise-url` / `GARCON_EXECUTOR_ADVERTISE_URL` | Complete public worker endpoint; does not enable listener TLS |

Do not combine TLS files with `--no-tls`. A dialing worker rejects `--no-tls` with a `wss:` controller URL. Every connection still requires Noise authentication. See [connection procedures](/executors/connect/) before composing a service definition.

## Native executables and environment

| Environment | Integration |
| --- | --- |
| `CLAUDE_BINARY` | Claude Code executable |
| `GARCON_CODEX_CLI` | Codex executable |
| `GARCON_ANTIGRAVITY_BINARY` | Google Antigravity CLI. Set the absolute path to `agy` on the executor if a wrapper intercepts ACP commands. |
| `GARCON_ANTIGRAVITY_AUTH_METHOD` | `oauth-personal`, `gemini-api-key` or `agent-platform` (`oauth-personal` covers enterprise accounts) |
| `GEMINI_API_KEY` | Antigravity API key |
| `GARCON_CURSOR_BINARY` | Cursor Agent executable |
| `CURSOR_API_KEY` | Cursor native API key |
| `AMP_BINARY` | Amp executable |
| `FACTORY_BINARY` | Factory Droid executable |
| `GARCON_FX_BINARY` | Vercel fx executable on the selected executor |
| `GARCON_PI_BINARY`, `PI_BINARY` | Pi executable |
| `PI_CODING_AGENT_DIR` | Pi configuration and data, default `~/.pi/agent` |
| `PI_CODING_AGENT_SESSION_DIR` | Pi native session directory |
| `GARCON_TERMINAL_SHELL` | Terminal shell |

Set these on the execution machine or container. They do not configure another executor through the controller. Provider profiles and native agent login have separate ownership; see [credentials across machines](/executors/providers/).

## CLI discovery

`--config-dir` selects the local root. `--runtime controller|executor|auto` selects the authenticated local role. `--executor local|<uuid>` selects an execution target through that origin. An executor ID is not a runtime selector or a remote HTTP URL.

When both roles have a local endpoint, specify one explicitly. See [CLI connection rules](/cli-reference/#connection-rules) for endpoint paths and automatic selection.

## Browser preferences

Interface and shortcut preferences are browser-local. Providers, automation, executor assignments and other server settings are shared by the controller workspace or config store as appropriate. See the [Settings reference](/settings/) rather than trying to encode UI preferences as server flags.
