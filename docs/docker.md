# Docker

Garcon's official container image is `ghcr.io/cfal/garcon:main`. It runs the native Rust server: `garcon-controller`, `garcon-executor`, and `garcon-cli` are on PATH, the default command is `garcon-controller`, which runs `garcon-executor` as its Local executor, and the image contains neither Bun nor the TypeScript server. It also includes Claude Code, Codex, Cursor Agent, Google Antigravity (`agy`), OpenCode, Amp, Factory Droid, Pi, Vercel fx, Git, SSH, and the GitHub CLI. The same image runs a controller by default or an executor with an explicit command. CI publishes every commit on `main` to `ghcr.io/cfal/garcon` for `linux/amd64` and `linux/arm64`.

The web app is the same for both platforms and is built once, on amd64. The amd64 image's binaries are built natively. The arm64 image's binaries are cross-compiled on amd64 (`aarch64-unknown-linux-gnu`); the rest of the arm64 image is assembled under emulation, and the published image is smoke-tested on a native arm64 runner before its aliases move. The Rust test suites, the recorded-case replays, and the evidence runs are x86-64 only, so arm64 assurance is that smoke.

The controller discovers `/usr/local/bin/garcon-web.tar` beside its executable and serves it directly. No environment override is needed.

Images before the native default ran the TypeScript server. A deployment that needs it uses the previous release's image tag; the TypeScript server is not available as a build target or a runtime switch.

## Start From GHCR

Published images use UID and GID `1000`. Create `.env` next to `docker-compose.yml` with the image and a project directory owned by those IDs:

```dotenv
GARCON_IMAGE=ghcr.io/cfal/garcon:main
GARCON_PROJECT_DIR=/home/you/repos
```

Pull and start the image without building the checkout:

```bash
docker compose pull garcon
docker compose up --no-build -d
```

The `main` tag advances only after both amd64 and arm64 controller/executor smokes pass and the source remains the current `main` head. Every published commit has a `sha-<full commit SHA>` tag that CI reuses rather than overwrites. Digest/SHA images can exist before smokes finish; only aliases are gated by successful smokes.

Starting with v0.4.0, human publication of a [GitHub release](releases.md) starts a separate Docker run. It checks the live tag against the release manifest, reuses or builds that exact commit, and smoke-tests both architectures before assigning `v0.4.0` (or the corresponding exact version). An existing version alias at a different digest fails rather than being overwritten. Only GitHub's current latest non-prerelease release advances `latest`; release runs never advance `main`. There are no minor/major aliases. Converting a prerelease to stable or changing GitHub's latest selection later does not trigger promotion.

Docker promotion completes asynchronously after GitHub publication; wait for the Docker workflow before pulling a new version. Registry tags are protected by workflow policy, not registry-enforced immutability. Pin deployments to `ghcr.io/cfal/garcon@sha256:<digest>` for immutable content. Pin controllers and executors to the same image and upgrade them together; a matching package version alone does not guarantee executor protocol compatibility. Run the same pull and up commands to update a moving-tag installation. Floating base images and provider installers mean rebuilding a source commit is not necessarily byte-reproducible.

The GHCR package must be public for anonymous pulls. The first publication creates the package; verify its visibility in the repository package settings.

## Build From Source

Build locally when using a different UID or GID, testing checkout changes, or customizing the runtime. Create `.env` with the project directory and the non-root UID and GID that own those files. Use `id -u` and `id -g` to find the values:

```dotenv
GARCON_PROJECT_DIR=/home/you/repos
GARCON_UID=1000
GARCON_GID=1000
```

Leave `GARCON_IMAGE` unset so Compose tags the build as `garcon:local`. The UID and GID must not be `0`. `GARCON_PROJECT_DIR` must be an absolute path to an existing directory owned by those IDs. Keep the values stable because existing named volumes retain their numeric ownership.

The host directory selected by `GARCON_PROJECT_DIR` appears inside the container as `/projects`; choose project paths below `/projects` when creating chats.

```bash
docker compose up --build -d
```

The image's Rust stage uses every core by default and peaks at about 2.7 GiB per linking process. On a small builder, pass `--build-arg CARGO_BUILD_JOBS=1` (for Compose, `docker compose build --build-arg CARGO_BUILD_JOBS=1`); a serial cold build took about 31 minutes on one measured machine. The stage copies the Cargo files and crates from the repository root, not the reference or replay files, so changes to the web app or TypeScript sources reuse its cached layer.

Open `http://127.0.0.1:8080`. Set `GARCON_PORT` to change the port. The host listener defaults to `127.0.0.1`; set `GARCON_HOST_ADDRESS=0.0.0.0` only when other devices need access. Authentication remains enabled.

Garcon, every coding agent, terminal command, Git operation, and pull request command runs inside the container. Host project toolchains are not visible there. Add required language runtimes or system packages to a derived image or to the runtime stage in `Dockerfile`.

## CLI Access

`garcon-cli` is the native CLI. It works from any working directory and resolves relative paths there:

```bash
docker compose exec garcon garcon-cli --version
docker compose exec garcon garcon-cli --runtime controller executor list --json
docker compose exec --workdir /projects/my-repo garcon garcon-cli list agents --json
```

The CLI connects to the private endpoint inside its own container through
`GARCON_CONFIG_DIR` and `--runtime`. Use the same container and OS account as
the controller or worker; a shared config volume or published web port does
not by itself provide a CLI connection. `--runtime` selects a local role, not a
remote HTTP address; `--executor` selects an execution target through that authenticated origin.

## Executor Connects To Controller

Use the standalone `docker-compose.executor.yml` with Docker Compose 2.30 or newer. It starts only an executor, publishes no ports, and uses separate worker-prefixed state volumes. Do not combine it with the controller Compose file or share their state volumes. Use a distinct Compose project name for each independent worker.

On the controller, set `GARCON_PUBLIC_URL=https://controller.example.com` in `.env` when behind a TLS proxy, then recreate the controller container. The proxy must forward WebSocket upgrades for `/executor/<executor-id>`. The controller Compose file publishes only on host loopback by default: a remote worker needs a reachable proxy or an explicitly configured host binding, not `localhost` on the worker.

Register a worker from the controller container, retaining its returned UUID:

```bash
docker compose exec garcon garcon-cli executor create \
  --label 'Docker worker' --direction executor-connects
```

An explicit `--advertise-url 'wss://controller.example.com/executor/{executorId}'` can override the controller's public URL. Export the credential into a new private environment file without displaying it:

```bash
(
  set -euC
  umask 077
  printf 'GARCON_CONTROLLER_URL=' > executor.env
  docker compose exec -T garcon garcon-cli executor connection <executor-id> >> executor.env
)
```

Transfer `executor.env` securely to the worker host, owned by the operator and mode `0600`. Keep it outside version control; the default filename is excluded from Git and Docker build context. Set `GARCON_EXECUTOR_ENV_FILE` to use a different path, preferably outside the checkout. The raw environment-file format preserves URL fragments, dollar signs, and query strings. Do not put the credential in image layers, build arguments, command arguments, or logs. Docker administrators can inspect container environment; this is not isolation from administrators. Garcon consumes the value before launching providers and terminals, but those processes share the worker OS account and must be trusted.

On the worker host, set `.env` with a controller-compatible `GARCON_IMAGE` and that host's `GARCON_PROJECT_DIR`, then start:

```bash
docker compose -p garcon-worker -f docker-compose.executor.yml pull executor
docker compose -p garcon-worker -f docker-compose.executor.yml up --no-build -d
```

For a local build, leave `GARCON_IMAGE` unset and use `up --build -d` instead. The recipe explicitly passes `--project-base-dir /projects`: the worker does not read the controller's `GARCON_PROJECT_BASE_DIR` environment setting. Worker storage lives at `/home/garcon/.garcon/executor` in its own persistent volume. Provider credentials, skills, Git configuration, and native histories use the same container paths documented below, with independent `executor-` volume names. Supported provider API-key environment variables may be supplied in the private worker environment file.

Verify readiness from the controller. A remote worker's built-in default is CLI rules Off, and it can run agents without them:

```bash
docker compose exec garcon garcon-cli executor wait <executor-id> --ready --timeout 60
```

Grant CLI access only when worker-side agents or shells need `garcon-cli`. The rules are set in the browser. Open **Settings > Server > Executors**, choose **Permissions** beside the worker, then open **CLI rules**. Pick a preset or set each action to **Allow** or **Deny**, choose an option under **Where can the CLI work**, and select **Save**. The rules apply on the worker's next operation. **Allow executor administration** is a separate switch on the same page. Leave it off unless the worker must manage executors.

Once the actions it needs are allowed, test from the worker host:

```bash
docker compose -p garcon-worker -f docker-compose.executor.yml exec executor \
  garcon-cli --runtime executor list agents --json
```

Existing custom provider profiles can be assigned using `garcon-cli executor assign-provider <executor-id> --provider <profile-id>` on the controller. Do not copy controller configuration stores. Native provider logins remain worker-local, and provider endpoints must be reachable from that worker. See [executor permissions and targeting](cli.md#executor-management).

## Controller Connects To Executor

For an inbound TLS listener, create an override file such as `executor-listen.yml` alongside the Compose files. This removes the dialing credential file rather than leaving both connection modes configured:

```yaml
services:
  executor:
    env_file: !reset []
    environment:
      GARCON_CONTROLLER_URL: ""
    command:
      - garcon-executor
      - --project-base-dir
      - /projects
      - --listen
      - "19781"
      - --bind-address
      - 0.0.0.0
      - --tls-cert
      - /run/executor-tls/fullchain.pem
      - --tls-private-key
      - /run/executor-tls/key.pem
    ports:
      - "19781:19781"
    volumes:
      - /private/executor-tls:/run/executor-tls:ro
```

The certificate and key must be readable by the image's non-root UID; keep the key private. Allow controller traffic to the published port. Use both `-f docker-compose.executor.yml -f executor-listen.yml` for every Compose command in this mode:

```bash
docker compose -p garcon-worker -f docker-compose.executor.yml -f executor-listen.yml up --no-build -d
(
  set -euC
  umask 077
  mkdir -p "$HOME/.config/garcon-onboarding"
  docker compose -p garcon-worker -f docker-compose.executor.yml -f executor-listen.yml \
    exec -T executor garcon-executor connection-url \
    --advertise-url wss://worker.example.com:19781/executor \
    > "$HOME/.config/garcon-onboarding/listener-connection.txt"
)
```

Keep this credential outside the checkout. Securely deliver it to
`$HOME/.config/garcon-onboarding/listener-connection.txt` on the controller host,
owned by the operator and mode `0600`, then register it without placing the URL in argv:

```bash
docker compose exec -T garcon garcon-cli executor create \
  --label 'Listening Docker worker' --direction controller-connects \
  --connection-url - < "$HOME/.config/garcon-onboarding/listener-connection.txt"
```

Readiness and CLI rules work as above. The listener credential survives container recreation through the worker data volume. Restart the worker after renewing TLS files. Behind a protected TLS proxy, replace both TLS flags with `--no-tls`, restrict the host-port binding to the proxy, and advertise the public `wss:` address. On a trusted private network, explicit `--no-tls` / `--no-tls true` permits `ws:` on both endpoints; Noise authentication remains mandatory. Never disable TLS implicitly. See [connection policy](cli.md#executor-connections).

## Persistent State

Compose uses named volumes for credentials, configuration, and native history. This avoids host/container UID conflicts, platform-specific binaries overwriting Linux binaries, and SQLite databases on desktop bind mounts.

| Volume | Container path | Persistent state |
| --- | --- | --- |
| `garcon-data` | `/home/garcon/.garcon` | Garcon workspaces, settings, ledgers, and indexes |
| `agent-config` | `/home/garcon/.config` | Amp, Git, GitHub CLI, and OpenCode configuration |
| `agents-home` | `/home/garcon/.agents` | Shared agent skills |
| `claude-home` | `/home/garcon/.claude` | Claude credentials and native history |
| `codex-home` | `/home/garcon/.codex` | Codex credentials and native history |
| `cursor-home` | `/home/garcon/.cursor` | Cursor credentials and native history |
| `factory-home` | `/home/garcon/.factory` | Factory credentials and native history |
| `fx-home` | `/home/garcon/.fx` | Vercel fx profile and native sessions |
| `gemini-home` | `/home/garcon/.gemini` | Antigravity settings and native history |
| `pi-home` | `/home/garcon/.pi` | Pi credentials, settings, and native history |
| `opencode-data` | `/home/garcon/.local/share/opencode` | OpenCode credentials and session database |
| `opencode-state` | `/home/garcon/.local/state/opencode` | OpenCode runtime state |
| `amp-data` | `/home/garcon/.local/share/amp` | Amp device state |
| `ssh-home` | `/home/garcon/.ssh` | SSH keys and known hosts |

OpenCode cache remains ephemeral. Its data and state volumes mount the actual XDG paths directly; Docker does not need the single-disk symlink indirection used by VM setups.

Normal builds may reuse cached agent-installer layers. Run `docker compose build --no-cache` before `docker compose up -d` when refreshing those CLIs. In-app [Claude Code and Codex updates](agent-cli-updates.md) last only until the container is recreated. Agent binaries remain outside the state volumes, so rebuilding does not delete credentials or history. `docker compose down` preserves volumes; `docker compose down -v` permanently deletes them.

## Agent And Git Setup

Claude, Codex, and Antigravity login can be started from Settings. A container may not provide an OS keyring; do not assume the Antigravity history volume also persists sign-in. See [Antigravity authentication](antigravity.md#authentication) for headless sign-in, Gemini API keys, and Agent Platform credentials. Configure other CLIs in a container shell, or provide their supported API-key environment variables to Compose:

```bash
docker compose exec garcon bash -l
```

For Vercel fx, run `fx login` in the executor container or supply `AI_GATEWAY_API_KEY` or `VERCEL_OIDC_TOKEN`. The controller Compose service passes these variables to its Local executor. Set them separately in the private worker environment file for a standalone executor.

For commit, push, and pull request workflows, configure the container-owned Git and GitHub state once:

```bash
docker compose exec garcon git config --global user.name "Your Name"
docker compose exec garcon git config --global user.email "you@example.com"
docker compose exec garcon gh auth login
docker compose exec garcon sh -c 'ssh-keyscan github.com >> "$HOME/.ssh/known_hosts"'
```

The SSH step is needed only for SSH remotes. HTTPS remotes can use GitHub CLI authentication instead.

The image does not include Chromium, so [browser tabs](executor/browser.md) report it as missing until you add one, for example in a derived image:

```dockerfile
FROM ghcr.io/cfal/garcon:main
USER root
RUN apt-get update && apt-get install -y --no-install-recommends chromium-headless-shell \
    && rm -rf /var/lib/apt/lists/*
USER garcon
ENV GARCON_BROWSER_NO_SANDBOX=1
```

Containers usually cannot provide Chromium's sandbox, hence `GARCON_BROWSER_NO_SANDBOX`; the container remains the isolation boundary.

## Image Validation

After building an image, run `bun run docker:smoke garcon:local`. The smoke test uses an isolated Docker network, fresh named volumes, and no provider credentials or model calls. It checks the packaged CLI version against this checkout (or `EXPECTED_VERSION`), that the image has no Bun, `node_modules`, or TypeScript server and the controller starts without them, controller web assets and authentication, both executor connection directions, explicit project roots, CLI grants, catalogs, restart persistence, and graceful shutdown. Only its own containers, volumes, and network are removed. CI runs this smoke on native amd64 and arm64 runners against the published digest, checking the pulled architecture before promoting aliases. PRs build and smoke a local amd64 candidate without registry credentials or publication.
