# Garcon CLI And Server

`garcon-cli` controls ordinary Garcon chats through an already-running server. Chats started or resumed from the CLI stay visible in the SPA with their tools, permission requests, transcript, queue, and Stop controls.

The examples use the native binaries by name: `garcon-controller`, `garcon-executor`, and `garcon-cli`. Release bundles ship them in `bin/`; `bun run rust:build` from a source checkout places them in `target/release/`. None of them needs Bun at runtime. `garcon-controller` runs the `garcon-executor` beside it as its Local executor; the same binary is the remote worker.

## Python evaluator

The controller evaluates [workflows](workflow-engine.md) even when Local is
disabled. The originating executor evaluates [chat scripts](garcon-script.md)
and signal producer scripts. The evaluator is built into both hosts, including
the [standalone Linux executor](executor/static-linux.md). You do not need
to install a separate evaluator or system Python.

For each pass the host starts a fresh, confined copy of its own executable
with the sole private argument `--script-worker`. Garcon supplies the request
over private standard input and reads the reply from standard output.
Leave this mode to Garcon. Run `garcon-controller --licenses` or
`garcon-executor --licenses` to display third-party notices.

If evaluation is unavailable, check the affected host's executable checksum
and permissions. Confirm the service can launch its own executable and apply
process isolation. Restart the affected host after repairs to repeat the
probe. For chat scripts and signals, also check executor readiness and Bulk
connectivity. Review any unknown effects before retrying.

## Server Configuration

```bash
garcon-controller --port 8080 --bind-address 127.0.0.1 \
  --project-base-dir /path/to/repos
```

Common options and environment variables:

- `GARCON_PORT` / `--port`: listen port. Use `0` for a random port.
- `GARCON_BIND_ADDRESS` / `--bind-address`: server bind address.
- `GARCON_BASE_PATH` / `--base-path`: URL mount for the webapp, API, and WebSockets. Defaults to the origin root; requires a restart, not a rebuild.
- `GARCON_PUBLIC_URL` / `--public-url`: external HTTP(S) base URL for executor onboarding and shared-page metadata. Its pathname must match the configured base path.
- `GARCON_LOCAL_EXECUTOR` / `--with-local-executor`, `--without-local-executor`: whether the controller runs Local as a managed `garcon-executor` child (default on). Without it, Local is listed as unavailable and chats run on remote executors.
- `GARCON_EXECUTOR_BINARY` / `--executor-binary`: the Local worker binary (default: `garcon-executor` beside the controller; `PATH` is not searched). A missing binary fails startup.
- `GARCON_MAX_SESSIONS` sets the controller-wide session limit across Local and remote executors. The default is 50. Set it to `0` for unlimited sessions. [Workflow steps](workflow-engine.md#session-capacity) wait only when they need to start a new agent session. Resuming an existing session bypasses this check.
- `GARCON_TRUST_PROXY` / `--trust-proxy`: use `X-Forwarded-For` and `X-Real-IP` for client addresses in rate limits. Set it only behind a proxy that overwrites those headers.
- `GARCON_CONFIG_DIR` / `--config-dir`: base config directory. Defaults to `~/.garcon` from `HOME`; Windows uses `%USERPROFILE%\.garcon` and ignores `HOME`.
- `GARCON_WORKSPACE` / `--workspace`: named workspace under the config directory.
- `GARCON_WORKSPACE_DIR` / `--workspace-dir`: explicit workspace directory.
- `GARCON_PROJECT_BASE_DIR` / `--project-base-dir`: filesystem access boundary.
- `GARCON_TERMINAL_SHELL`: shell used by terminal sessions.
- `CLAUDE_BINARY`, `AMP_BINARY`, `FACTORY_BINARY`: native CLI overrides.
- `GARCON_CODEX_CLI`: Codex executable on this executor, including device login. Defaults to `codex` on the service's `PATH` (`codex.exe` on Windows). App-server requires Codex 0.179.0 or newer.
- `GARCON_CURSOR_BINARY`: Cursor Agent CLI override.
- `GARCON_FX_BINARY`: Vercel fx coding-agent CLI override on the selected executor. Defaults to `fx` on PATH. See [Vercel fx](fx.md).
- `CURSOR_API_KEY`: Cursor Agent API key for native sessions.
- `GARCON_ANTIGRAVITY_BINARY`: Antigravity CLI (`agy`) override; defaults to `agy` on `PATH`.
- `GARCON_ANTIGRAVITY_AUTH_METHOD`: Antigravity sign-in method: `oauth-personal`, `gemini-api-key`, or `agent-platform`. Defaults to `gemini-api-key` when `GEMINI_API_KEY` is set, otherwise `oauth-personal`. `oauth-business` is no longer supported; use `oauth-personal` for enterprise accounts.
- `GEMINI_API_KEY`: Gemini API key for Antigravity sessions. See [Antigravity](antigravity.md).
- `GARCON_PI_BINARY` / `PI_BINARY`: Pi executable on this executor. Chat, single queries, and model discovery all use the same override or `pi` on the service's `PATH`. The reference CLI is Pi 1.10.0; Garcon does not install the Pi SDK.
- `PI_CODING_AGENT_DIR`: Pi's configuration and data directory on this executor (default: `~/.pi/agent`).
- `PI_CODING_AGENT_SESSION_DIR`: optional override for the session directory only.

For Codex and Pi, a bare executable name uses `PATH`. A relative path such as `./tools/codex` is relative to the executor service's working directory, not the chat project or login directory.

Pi wrappers must wait for `pi --list-models` to finish before exiting. Wrappers and extensions should stop their helpers before returning. On POSIX, Garcon stops Pi's process group, but not helpers that have left it. On Windows, Garcon cannot reliably stop a helper after its parent exits. On either platform, a surviving helper that keeps Pi's stdout or stderr open can make discovery time out after 20 seconds.

Run `garcon-controller --help` for the complete server option list.

Explicit flags take precedence over environment variables; nonempty environment values take precedence over defaults. The controller, executor, and CLI share `--config-dir` / `GARCON_CONFIG_DIR`, defaulting to `~/.garcon`. Relative roots are resolved from the process's working directory. Workspace options configure controller storage only, not CLI discovery or executor storage.

## Path-Prefix Deployments

One prebuilt application works at `/`, `/garcon/`, or a nested mount such as
`/tools/garcon/`. Configure the controller at startup:

```bash
garcon-controller --base-path /tools/garcon \
  --public-url https://garcon.example.com/tools/garcon/
```

The prefix must start with `/` and contain only unescaped letters, digits, dots,
hyphens, underscores, tildes, and `/` separators. Empty and dot segments are
rejected. A single trailing slash is normalized; `/` selects the root mount.
The bare mount redirects to its trailing-slash URL, preserving the query.
Requests outside the configured mount return 404.

Serve the production build through Garcon, not `vite preview` or a generic static
server: Garcon supplies the runtime mount in the HTML bootstrap. Hashed assets
are served unchanged.

Reverse proxies must preserve the prefix and forward WebSocket upgrades and
subprotocols for both `/ws` and `/ws/browser-preview`. Allow two simultaneous
connections per viewing client. If chat works but browser previews keep
reconnecting, check the second route and its upgrade headers. Keep headers
out of access logs because they carry authentication and single-use tickets.

For example, an nginx `location /tools/garcon/` with `proxy_pass http://127.0.0.1:8080`
(no trailing slash) forwards the original path. Do not strip the prefix or
rewrite response bodies. Forwarded headers never determine the mount. Configure
the external scheme and host with `--public-url` when TLS terminates upstream.

The mount applies to public HTTP and WebSockets, not the private CLI endpoint.
The executor's private CLI gateway and independent listener are unchanged. Deployments assume one
Garcon instance per server/origin; URL prefixes do not isolate browser storage.
When moving an existing installation to a different prefix, close its tabs and
clear its old service-worker registration/site data before reopening it. This
also clears browser-local preferences and drafts, but not server-side chats.

## Executor Connections

Set `--base-path /garcon` with `--public-url https://controller.example.com/garcon/` (or the corresponding environment variables)
on a proxied controller. The flag wins; the base path is retained when generating
`wss://controller.example.com/garcon/executor/<id>`. Without configuration, the
authenticated CLI management request's validated `Host` and actual HTTP(S) scheme
provide a best-effort suggestion. Forwarded headers are not used. This cannot
infer external TLS termination or proxy path rewriting: configure those explicitly.
An executor's manually saved full URL overrides the generated default. No example
URL is generated. The browser never receives a dialing worker's connection URL:
after adding the executor in the Executors dialog, export it on the controller host
with `garcon-cli --runtime controller executor connection <executor-id> --output <private-file>`,
which writes the URL to a new owner-only file. Choose a file outside every project directory: the CLI does not
create missing directories, and the command the dialog shows uses an example path that must be replaced. If the controller uses a custom
configuration directory, add `--config-dir <dir>` or set `GARCON_CONFIG_DIR`. Changing the public base does not rotate executor secrets.
TLS-policy edits preserve the inherited public URL. In connection PATCH requests,
omit `connectionUrl` to retain the current address and secret; an explicit URL
sets an override. Converting a dialing worker into a listener requires the
listener's connection URL. Converting a listener into a dialing worker may omit
the URL only when `expectedRevision` carries the `revision` of the connection
being replaced, as returned to browsers by `GET /api/v1/executors/:id/connection`;
a request whose `expectedRevision` is no longer current is refused with `EXECUTOR_CONNECTION_CHANGED`. The listener address is
discarded and the export derives the controller address from the configured
public URL, or from the browser request that made the change, exactly as for a
new dialing worker.

The exported address of a dialing worker is, in order: its own full URL
(`--advertise-url` or a saved override), the controller's configured public URL,
the controller address recorded when a browser created or last needed one for
that executor, and finally the host of the request that exports it. An executor
created before addresses were recorded, or through the CLI, has none. Without a
configured public URL, save it once in the Executors dialog opened at the address
its worker can reach, set `--public-url` / `GARCON_PUBLIC_URL`, or give it a full
URL; otherwise a local export can name the listener's loopback address.

Add executors from the Executors dialog or the CLI management commands below.
For an executor that connects to the
controller, supply the complete generated URL through `GARCON_CONTROLLER_URL`.
Use a private service environment file or secret manager, not a literal assignment
in shell history. For example, read a mode-0600 file into the environment:

```bash
GARCON_CONTROLLER_URL="$(cat /private/controller-connection-url)" \
garcon-executor \
  --config-dir "$HOME/.garcon" --project-base-dir /path/to/repos
```

The value is a `wss://...#secret=...` URL. `--connect` is no longer accepted.
The worker consumes the variable before runtime startup and excludes its value
from provider and PTY child environments. PTYs explicitly receive an empty
variable because their native launcher inherits variables omitted from its
environment overrides. The initial environment can still be inspected by
privileged processes or retained by diagnostics.

For a controller that connects to a worker, start a TLS listener:

```bash
garcon-executor --listen 19781 --bind-address 0.0.0.0 \
  --tls-cert /private/fullchain.pem --tls-private-key /private/key.pem \
  --config-dir "$HOME/.garcon" \
  --project-base-dir /path/to/repos
```

Alternatively, use `--no-tls` instead of both TLS flags behind an access-controlled
TLS proxy, or on a trusted private network. Never combine the modes. Incomplete,
unreadable, invalid, or mismatched certificate/key pairs fail startup. Certificates
are loaded at startup; restart the worker to load renewed files.

`--advertise-url wss://worker.example.com/executor` sets the complete public endpoint;
it overrides `GARCON_EXECUTOR_ADVERTISE_URL` and does not change listener TLS.
Proxy paths and queries are preserved. Routine startup output contains no secret.
Reveal the existing listener credential explicitly, then paste it into the editor:

```bash
garcon-executor connection-url --config-dir "$HOME/.garcon" \
  --advertise-url wss://worker.example.com/executor
```

This command neither starts a worker nor creates or rotates a credential. Its
stdout is sensitive. Replace wildcard bind addresses with a reachable hostname.
A `ws:` reveal URL requires `--no-tls`; a dialing worker likewise needs `--no-tls`
for a `ws:` controller URL, and rejects that flag with a `wss:` controller URL.

One controller and one executor may run simultaneously under the same config root. Each role holds its own lease; two controllers or two workers cannot share the same role's storage. Controller workspace data and worker data stay separate, so switching roles does not overwrite either. Worker credentials and provider data live under `<config-dir>/executor`; this directory is reserved for executor storage, not a controller workspace. Use separate roots for independent workers. Existing default worker storage is unchanged. Replace an old `--workspace-dir /root/executor` with `--config-dir /root`, not `--config-dir /root/executor`. For a custom data directory, move its contents under the new root's `executor` directory while the worker is stopped.

Configure CLI rules for the executor on the controller under **Settings >
Server > Executors**. Each remote row's **Permissions** link opens its Script
rules and CLI rules. The built-in default for a new worker is CLI rules Off, and
**Defaults** in the same settings sets what new executors receive. Read-only allows
chat metadata, transcripts, ticket reads and schedule reads. Privileged allows
every action except Workspace maintenance and turns executor administration
off. Admin allows every action. Custom sets each action to Allow or Deny.
Choose a scope independently for Script and CLI. **This executor only** limits
targets, lists and searches to the authenticated origin. **Direct access to other executors**
adds known chat or executor IDs on any executor, including Local. **All executors with shared
search** also covers lists and searches across executors and shared schedules.
Local uses the controller's private operator CLI and has no remote rules or
administration switch. Then an ordinary shell on that worker can use the
same root, without a runtime UUID:

```bash
GARCON_CONFIG_DIR="$HOME/.garcon" garcon-cli list agents
# Explicit flags override the environment:
garcon-cli --config-dir "$HOME/.garcon" --runtime executor list agents
```

**Allow executor administration** is a separate switch and defaults off. It
has no effect while CLI rules are Off. Administration trusts the worker OS
account with executor configuration, connection credentials, and assignment
of existing provider profiles to Local or other executors. It cannot change
CLI or Script grants. Disabling either grant cancels the old CLI authorization
lease without stopping the worker or its running agents. Provider credentials
already disclosed to a worker cannot be recalled by revoking an assignment.

Worker-launched terminals and provider subprocesses inherit the config root and
`GARCON_RUNTIME=executor`. Ordinary shells default to automatic selection,
described below. A grant applies to the worker OS account, not an individual
chat or script. An account with the appropriate grants and all-executor scope
can execute agents and answer provider permissions on other hosts. A provider
sandbox can independently deny access to the local CLI endpoint.

Every executor connection requires [Noise NNpsk0 encryption](./executor/transport.md) on both `ws:` and `wss:`. The Rust `noise_ws` module in `garcon-link` negotiates fresh keys on each reconnect. Garcon authenticates the new connection before exchanging application traffic. There is no plaintext fallback. Upgrade the controller and all workers together. Vector, interoperability, and integration tests do not replace a security audit.

Remote executors use two sockets to the identical configured URL: primary control
and subordinate bulk traffic. Proxies must allow both concurrent upgrades. Bulk
loss does not stop native turns or mark a healthy primary offline. The executor
list's `BULK` column and detail panel report bulk separately. Files content, most
Git operations, history import, and large CLI operations wait up to 20 seconds
for bulk within their existing deadline; they never fall back to Local or primary.
CLI context, turn receipts, Stop, and permission decisions stay on primary with
a 64 KiB encoded RPC cap. Oversized successful receipt output is shortened to
its tail with a notice and `completeness: best-effort`; the terminal outcome and
retained transcript stay intact. Other forwarded operations retain their 1 MiB request
and 8 MiB reply limits. An undeliverable mutation reply remains an unknown
outcome, not permission to retry. See [Executor Transport](./executor/transport.md).

WSS certificate verification is enabled by default. **Allow unverified TLS certificates** in an outbound executor's editor, or `--allow-unverified-tls` on a dialing worker, explicitly disables only outer certificate verification. Noise still requires the shared secret. Non-TLS connections require the separate **Allow connection without TLS** checkbox or `--no-tls` flag. HTTP metadata and traffic timing remain visible without outer TLS; Noise protects the execution payload, not the browser UI or other HTTP routes.

Upgrade controller and workers together. Executor configuration and management
payloads now use `noTls`, replacing `allowInsecureDevelopment`; stored executor
entries must use the new field before startup. The old startup flags are rejected,
not treated as aliases. General controller HTTP TLS configuration is unchanged.

Connection URLs are credentials. Their `#secret` fragment is removed before dialing the execution endpoint, never sent in the upgrade's HTTP headers, query, or WebSocket subprotocol. Browser management responses never contain a connection secret: creating a dialing worker in the browser returns its ID and non-secret connection settings, and the editor shows only the direction, the listener address without its `#secret` fragment, and TLS settings. Export the full URL privately on the controller host with `garcon-cli --runtime controller executor connection <executor-id> --output <private-file>`; the CLI create and connection operations, direct or forwarded with the management grant, still return full descriptors. Pasting a listener URL into the browser editor still sends it to the controller once, so protect browser-to-controller access with HTTPS or a trusted private network. Keep the URL private: clipboard contents, shell history, process arguments, and captured onboarding output can expose it locally. Stored listener credentials and controller executor configuration require private file permissions. Use an independent random 32-byte secret for every executor; human-chosen passwords are not supported. For compromise, contain network access and revoke workspace CLI access first. Disabling an executor or changing its connection requires idle work; stop native work when necessary, then disable it and replace its credential on both endpoints before reconnecting. See [credential revocation](./security.md#connection-credentials-and-revocation). Routine connection diagnostics and executor-list responses omit credentials.

## Executor Management

`garcon-cli executor` configures the running controller. It does not install or
start worker processes. Run `garcon-executor` with `GARCON_CONTROLLER_URL` or
`--listen <port>` to start a worker.
Every command works through direct controller HTTP and an authorized executor
gateway. Keep the same explicit `--config-dir` and `--runtime` selectors when
following up on a mutation.

```bash
garcon-cli executor list --json
garcon-cli executor create --label 'Build executor' --direction executor-connects \
  --advertise-url 'wss://controller.example.com/executor/{executorId}' --json
garcon-cli executor connection <executor-id> --output <private-file>
garcon-cli executor create --label 'Listening worker' --direction controller-connects \
  --connection-url - < ./listener-connection.txt
garcon-cli executor update <executor-id> --label 'Build worker'
garcon-cli executor wait <executor-id> --ready --timeout 60 --json
garcon-cli executor providers --json
garcon-cli executor assign-provider <executor-id> --provider existing-profile
garcon-cli executor unassign-provider <executor-id> --provider existing-profile
garcon-cli executor disable <executor-id>
garcon-cli executor enable <executor-id>
garcon-cli executor delete <executor-id>
```

Executor IDs are UUIDs; labels are not selectors. New labels and renames must be
unique, ignoring case and surrounding whitespace, including disabled executors;
`Local` is reserved. Existing duplicates remain readable and can be renamed.
`show`, `wait`, and provider
assignments also accept `local`. Provider assignment uses an exact existing
profile ID; it does not create profiles, accept API keys, or change native login.
The `providers` management listing shows all existing profiles and their assigned
executor IDs, unlike the executor-scoped execution catalog from `list providers`.

Inbound creation inherits the controller's public URL by default. An optional
`--advertise-url` supplies a reachable, secret-free per-executor override; the
literal `{executorId}` is expanded atomically before saving, preserving arbitrary
proxy paths and query strings. Generated URLs are not saved. Requests on the
web listener can fall back to their validated Host as a suggestion. The private
CLI listener's internal HTTP authority is not a public address.
Forwarded CLI requests have no public Host: without an explicit override they
require `GARCON_PUBLIC_URL` / `--public-url` on the controller, for both creation
and `connection` reveal. Otherwise they fail with a configuration error rather
than returning a synthetic address. Outbound creation takes the listening worker's
full credential URL. The CLI prints only the new ID; the create API response to
an authorized CLI request also contains the sensitive connection descriptor. A
browser create returns only the ID and non-secret connection settings, and
records the controller address the browser used when no public URL is configured
and no address is advertised; see [Executor Connections](#executor-connections)
for how `connection` chooses the exported address. Saving configuration does not claim the worker is ready; use the
bounded readiness wait separately. That wait retries transient read failures
within its original timeout, but stops on lost authority, a changed controller,
malformed replies, or a missing or disabled executor.

`update` accepts a label or connection change. Connection edits require a full
`--connection-url`, `--direction`, and explicit `--no-tls
true|false`. `--allow-unverified-tls true|false` applies only to outbound TLS.
Neither TLS opt-out disables Noise authentication. Changing an active executor's
connector or deleting it can fail with an in-use conflict; no command force-stops
work. Deletion leaves saved references unavailable and does not delete worker data.

Connection URLs are secrets. `connection` explicitly reveals one; `--output`
writes a new private file atomically and refuses overwrite. `--connection-url -`
accepts one bounded UTF-8 URL from stdin so it need not appear in process arguments.
Avoid recording reveal output in agent transcripts. Ordinary list/create/update
output omits credentials. Provider assignment may disclose a profile's credentials
to subsequent execution on the target; removing it does not recall disclosed keys.

Remote callers need ordinary workspace CLI access for redacted executor listing,
and the separate administration grant for administrative operations and the
global provider assignment list. Change CLI rules and administration from a
remote executor's **Permissions** link under **Settings > Server > Executors**.
The legacy grant flags only apply on the private controller listener before an
explicit policy is saved. A caller may rename its
own executor, but must use the controller or another authorized executor to change its connection,
disable it, or delete it. New workers cannot bootstrap their own grants.

Mutation requests are not retried automatically. A timeout, interrupted CLI,
invalid reply, or server error after dispatch can mean the save succeeded.
Definitive validation and pre-dispatch rejections retain their original errors.
Inspect executors/provider assignments
before retrying, especially creation, which generates a new UUID for each request.
`--json` emits one JSON result; diagnostics go to stderr. Ctrl-C exits 130 without
claiming rollback. An offline target remains configurable through a healthy origin.

## Execution Targets

`--executor local|<uuid>` selects where a new chat runs. It also scopes `list`
catalogs (except workspace-wide preambles) and `lookup-native-session`. Omission
preserves the authenticated origin's default: Local through the controller,
or the originating executor through its gateway. Selection requires ordinary
workspace CLI access, not the administrative management grant.

```bash
garcon-cli executor list --json
garcon-cli list models --executor <executor-id> --agent codex --json
garcon-cli start-async --executor <executor-id> --cwd /srv/project \
  --agent codex --model <model-id> 'Review the changes'
garcon-cli --runtime executor start --executor local --cwd /srv/controller-project \
  --agent codex --model <model-id> 'Review the controller project'
garcon-cli lookup-native-session <native-session-id> --executor <executor-id>
```

`--runtime` selects the authenticated origin; `--executor` never changes that
connection or its authority. Model/provider resolution and chat creation use the
same selected target. Unknown or unavailable targets fail without falling back
to another executor.

Cross-executor starts require an explicit absolute `--cwd` on the target executor.
The CLI sends it unchanged, including Windows drive/UNC paths; it does not expand
`~`, normalize remote paths, or check them against the CLI's own filesystem.
The target validates its own filesystem boundary. Same-origin starts retain local
directory validation and canonicalization, including when `--executor` is explicit.

`resume`, `resume-async`, `fork`, and all other existing-chat commands retain the
chat's saved executor and reject `--executor`. Target selection does not move chats.

## Scheduled Prompts

`schedule` manages the same controller-owned definitions as **Scheduled prompts**
in the browser. It works through direct controller HTTP and authorized executor
gateways, without the executor-management grant.

```sh
garcon-cli schedule list --json
garcon-cli schedule show <schedule-id> --json
garcon-cli schedule history [schedule-id] --limit 50 --json
garcon-cli schedule create --definition - --json < definition.json
garcon-cli schedule update <schedule-id> --definition - --expected-revision 7 --json < definition.json
garcon-cli schedule disable <schedule-id> --expected-revision 8 --json
garcon-cli schedule enable <schedule-id> --expected-revision 9 --json
garcon-cli schedule delete <schedule-id> --expected-revision 10 --json
```

IDs are exact schedule UUIDs, not names or chat IDs. Read the collection revision
from `list` or `show`; update, enable, disable, and delete require it explicitly.
Creation accepts an optional `--expected-revision` and otherwise reads one
baseline before submitting once. Revision zero is valid. Firings, missed-run
reconciliation, and unrelated edits also advance the collection revision, so a
conflict requires a fresh read and a deliberate new decision, not automatic
rebasing. Even a read can reconcile missed occurrences.

`--definition` accepts inline JSON or `-` for stdin on the CLI host. Prefer stdin
for private prompt text. Both inputs are limited to 256 KiB of valid UTF-8 JSON;
the encoded mutation request is limited to 512 KiB. Unknown fields are rejected.
Definition fields are `name` (optional), `schedule`, `target`, and `prompt`.
Stored-record fields such as `id`, `enabled`, `nextRunAt`, and `createdAt` cannot
be supplied. Definitions are not snapshots: update replaces one definition,
preserving its ID, creation time, and paused state, not the whole collection.

An existing-chat definition (replace the sample chat ID):

```json
{
  "name": "Daily status",
  "schedule": {
    "type": "recurring",
    "firstRunAtUtc": "2099-01-01T09:00:00.000Z",
    "intervalMinutes": 1440,
    "endAtUtc": null
  },
  "target": {
    "type": "existing-chat",
    "chatId": "1000000000000001",
    "busyBehavior": "skip"
  },
  "prompt": "Report the current status."
}
```

An existing-chat target uses that chat's executor and current confirmed cwd,
never the CLI origin. `busyBehavior` is required: `queue` admits ordinary
process-local queued input and `skip` drops a busy occurrence. If the tail of the
queue targets a different agent, executor, folder, or execution settings, a
scheduled occurrence fails without changing ownership. Literal/Shell targets
capture agent, ownership epoch, and model. Same-chat edits preserve that guard;
recreate intentionally after a mode change. Literal whitespace and slash-leading
text are preserved, and scheduled input never invokes composer app commands.

A one-off new Shell Notes chat (replace the project path):

```json
{
  "schedule": { "type": "once", "runAtUtc": "2099-01-01T09:00:00.000Z" },
  "target": {
    "type": "new-chat",
    "executorId": "local",
    "agentId": "shell",
    "projectPath": "/absolute/project/path",
    "model": "notes",
    "apiProviderId": null,
    "modelEndpointId": null,
    "modelProtocol": null,
    "permissionMode": "default",
    "thinkingMode": "none",
    "agentSettingsById": {
      "shell": { "ownerId": "shell", "schemaVersion": 1, "values": {} }
    },
    "tags": [],
    "preambleChoice": { "mode": "defaults" },
    "chatTitleTemplate": "Scheduled note {{current_date}}"
  },
  "prompt": "Synthetic scheduled note"
}
```

New-chat targets require an explicit `executorId`, either `local` or an executor
UUID, even through that executor's own gateway. No execution defaults are
inferred. Discover exact provider/agent/model/settings values before constructing
other targets. `projectPath` must be absolute on the target host, including when
targeting another executor. Paths are sent unchanged: no local `realpath`, `~`
expansion, or controller-side interpretation of a worker path. The target must
be ready when creating or updating a new-chat definition so the controller can
validate execution modes, project existence, and preamble scope. Reads, enable,
disable, and delete do not need a ready target; a disconnected gateway origin
still cannot access the controller and never falls back to Local.

Times must be canonical, minute-aligned UTC strings ending in `:00.000Z`, with
the first run at least the controller's next minute. Recurrence intervals are
whole minutes from 1 through 5,256,000 (3,650 days); `endAtUtc` is inclusive or
null. Updates require a complete future schedule, including for overdue paused
tasks. No relative dates, cron expressions, or timezone rules are accepted.
New definitions start enabled. Pausing/deleting affects future occurrences, not
already claimed, running, or queued work. Missed occurrences and failed
dispatches are not retried. Definitions persist; queued inputs do not.

JSON output is one object on stdout, with diagnostics on stderr. List returns
`{revision, prompts}`; show/create/update/enable/disable return
`{revision, scheduledPrompt}`; delete returns `{revision, id, deleted:true}`.
Human list output is a table; detailed records use JSON even without `--json`.
Returned new-chat records omit `executorId` for Local; a replacement definition
must still state `"executorId":"local"` explicitly.
History returns `{revision, retention:"controller-process", capacity:200, runLog}`,
newest first. `--limit` defaults to 50 and accepts 1 through 200. The log retains
only the latest 200 workspace-wide dispatch outcomes, cleared on controller
restart. It is not agent-completion history. Filtering by a deleted schedule ID
is valid; one-offs disappear after firing or being missed.

Mutations are submitted once. A lost/malformed/oversized reply or interruption
after submission can mean the mutation committed. Inspect schedules before
retrying; a fresh revision is not a deduplication key. Exit codes are 0 for
confirmed success, 2 for invalid CLI input, 3 for domain/transport/conflict or
unknown outcome, and 130 for interruption.

The existing API returns a full snapshot even for mutations. Large catalogs can
exceed the gateway's 8 MiB reply limit: reads fail, and mutation outcomes become
unknown. Client-side history limits do not reduce the wire payload. No run-now,
reorder, attachments, snippet expansion, or durable history is provided. In-band
`<garcon-schedule>` remains a separate current-chat creation interface over the
same scheduler; CLI management does not add an action wrapper to prompt text.
Published workflow schedules appear in list and history, but only the authenticated browser can preview, enroll, update or re-enable their execution consent. Authoring a schedule for a saved workflow from the Workflows dialog is deferred. CLI create and update cannot write a published workflow target. The browser-only `POST /api/v1/scheduled-prompts/workflows/update-preview` and `PUT /api/v1/scheduled-prompts/workflows` routes move a schedule to a newer save with fresh preview and approval. Successful workflow schedule history entries use `started-workflow` and `workflowRunId`.

## Tickets

Tickets belong to the selected Garcon workspace, independently of chats and Git. All commands use the authenticated server API; the CLI never opens the ticket database or starts an agent.

```bash
garcon-cli ticket create --title 'Preserve failed-save drafts' --cwd /path/to/worktree
garcon-cli ticket create --title 'Release checklist' --project 'September release' --priority 1
garcon-cli ticket list --ready --json
garcon-cli ticket read G-42
garcon-cli ticket update G-42 --expected-revision 1 --patch '{"status":"in-review","labels":["ui"]}'
garcon-cli ticket claim G-42 --expected-revision 2 --from-chat 1000000000000001
garcon-cli ticket comment G-42 --stdin
garcon-cli ticket history G-42 --limit 20
garcon-cli ticket close G-42 --expected-revision 3 --resolution done --comment 'Verified through the API.'
```

`project` is an arbitrary, editable string, not a directory capability. New creates resolve an omitted project from `--cwd` or the process directory. Normal Git worktrees share the primary repository path; non-Git contexts use their canonical folder. If Git fails or cannot identify the primary checkout, the default is the canonical `--cwd` or process directory. An explicit `--project` bypasses filesystem lookup. Lists default to all projects and nonclosed tickets, not the process directory. Use `--include-closed` or an explicit `--status closed` to include closed work.

Priorities are `0` Urgent, `1` High, `2` Normal (default), and `3` Low. Create accepts repeatable `--label`, `--assignee chat:<id>|user:<ownerKey>|unassigned`, and `--parent-id G-n`. User assignment is limited to the current authenticated account's immutable owner key, initially its original username. Renaming the login does not change selectors. Structured owners use `{ "kind": "user", "ownerKey": "original-name" }`; actor usernames are historical labels. Update accepts a JSON patch containing title, description, project, nonclosed status, priority, labels, assignee, or parentId; use JSON null to clear assignee/parent. Only `close` and `reopen` transition into/out of Closed.

Read the current revision before a field or workflow mutation. Comment append does not need a ticket revision and does not advance it. Claim atomically assigns the caller (or declared chat) and moves Open to In progress; release removes only that caller's assignment. Neither is an access-control lock. `--from-chat` records declared provenance alongside the actual HTTP principal; it cannot grant permission to edit a chat-authored comment.

Agent ticket commands produce one concise transcript notice per command, with clickable ticket IDs in the workspace. Relationship notices name both tickets and the link kind; list notices include supplied filters as literal values. Each notice keeps its own source address, including when an assistant message contains multiple commands. Native `garcon-ticket-*-result` envelopes carry JSON `{data, context?}` on success or `{errorCode, message, context?}` on failure. Optional context contains only list filters or relationship kind/target, so native history reload can reconstruct the same notices without copying ticket descriptions or comment bodies.

Malformed ticket commands remain visible and are not executed. When agent ticket commands are enabled, Garcon also sends one best-effort `<garcon-command-rejected>` reply per affected assistant message, containing the detected edge failures and correction guidance. For JSON bodies, serialize JSON first, then XML-escape `&`, `<`, and `>` once, leaving the outer tags unchanged. Retry only rejected candidates: other valid commands in the same message may already have executed.

Ticket results and rejection feedback queue as hidden server control input for a subsequent turn, respecting queue pauses. They never steer the active turn: a provider can acknowledge a late steer without sampling it. Neither creates a user message. Pending feedback is process-ephemeral and is lost on server restart; native reload reconstructs notices without replaying commands or feedback.

Additional mutations:

```bash
garcon-cli ticket release G-42 --expected-revision 4
garcon-cli ticket reopen G-42 --expected-revision 5
garcon-cli ticket comment-edit G-42 --comment-id 33333333-3333-4333-8333-333333333333 --expected-revision 1 --body 'Updated progress.'
garcon-cli ticket comment-delete G-42 --comment-id 33333333-3333-4333-8333-333333333333 --expected-revision 2
garcon-cli ticket link G-42 --expected-revision 6 --target-id G-43 --target-revision 1 --link-kind blocks
garcon-cli ticket unlink G-42 --expected-revision 7 --target-id G-43 --target-revision 2 --link-kind blocks
```

`related` is an undirected alternative to `blocks`. Parent grouping does not imply blocking. Canceled blockers remain unresolved until unlinked or later closed as Done. Comment edit/remove is author-only. Removal hides the current comment body but preserves all previous versions in activity history; it is not redaction.

Reads are bounded. Lists accept project, status, priority, one label, assignee, ready, and literal title/description query filters. List/history limits default to 50, maximum 100. Follow returned continuations with the same filters:

```bash
garcon-cli ticket list --before-number 100 --expected-collection-revision 12
garcon-cli ticket read G-42 --include-description false --comment-limit 10 --before-comment-sequence 21 --expected-collection-revision 12
garcon-cli ticket history G-42 --before-sequence 300 --limit 20
```

List/comment continuations require the returned collection revision; refresh from the first page if it changed. Immutable activity history needs no revision fence. `--include-description false --comment-limit 0` reads only metadata and links. Responses never silently truncate authored bodies.

Every mutation prints its generated request ID, expected store ID, and resolved retry command prefix to stderr **before** submission. Creates also print the resolved project. If confirmation is lost, use that connection prefix with the same ticket operation and body, replacing or adding the printed `--request-id`, `--expected-store-id`, and inferred create `--project`. The prefix includes the config root and selected runtime role, never `auto`. Replace old connection options rather than appending duplicates. Retrying through Local instead of the original executor is a different authority and does not deduplicate. The server returns the original committed result, even after later edits or restart. That result confirms the operation; use `read` for current state. A changed payload under the same identity conflicts. A replacement ticket database has a different store ID and rejects stale requests. The CLI never automatically resubmits mutations or stores stdin for recovery.

`--stdin` supplies create descriptions, comment bodies, or closing comments as strict UTF-8 up to 48 KiB; it is mutually exclusive with the corresponding inline flag. Encoded requests must fit 64 KiB, so escape-heavy text may require a smaller body. `--json` emits only the typed response on stdout; progress/retry hints stay on stderr. Human output renders terminal control sequences visibly; JSON remains lossless while escaping terminal controls. Exit 0 means confirmed success, 2 means invalid CLI input, and 3 means a domain/transport failure. An interrupted command exits 130 and may already have committed.

## Browser

`garcon-cli browser` drives the executor-owned browser tabs described in
[Browser Tabs On Executors](./executor/browser.md). It is how agents use a
browser: any provider with a shell tool can call it and read the result inside
its turn. Every command works through direct controller HTTP and an authorized
executor gateway with ordinary workspace CLI access.

```bash
garcon-cli browser open http://localhost:5173 --json
garcon-cli browser tabs
garcon-cli browser snapshot <tab-id>
garcon-cli browser click <tab-id> e12
garcon-cli browser type <tab-id> e7 'synthetic@example.com' --submit
garcon-cli browser wait <tab-id> --text 'Signed in' --timeout-ms 15000
garcon-cli browser screenshot <tab-id> --output page.png
garcon-cli browser release <tab-id>
```

| Command | Effect |
| --- | --- |
| `tabs` | Lists tab IDs, holders and any visible dialog IDs. |
| `open [<url>]` | Opens a tab held by the agent and prints its tab ID. Hosts without a scheme use `http` for loopback, IP addresses and explicit ports, `https` otherwise. |
| `close <tab-id>` | Closes a tab; closing a tab that is already gone succeeds. |
| `navigate <tab-id> <url>`, `back`, `forward`, `reload` | Navigates the tab. |
| `snapshot <tab-id>` | Prints the accessibility tree as indented lines such as `- button "Sign in" [ref=e12]`. |
| `click <tab-id> <ref> [--button left\|middle\|right] [--double]` | Clicks the centre of the element. |
| `hover <tab-id> <ref>` | Moves the pointer over the element. |
| `type <tab-id> <ref> <text\|-> [--submit]` | Replaces the field's value; `--submit` presses Enter afterwards. |
| `press <tab-id> <key>` | Presses a key such as `Enter`, `Tab` or `Control+A`. |
| `select <tab-id> <ref> <value>...` | Selects options by value or visible label. A single-choice select takes exactly one value. |
| `scroll <tab-id> [--ref <ref>] [--dx <px>] [--dy <px>]` | A reference alone brings the element into view. Deltas scroll at the element or the viewport centre and return once scrolling settles. |
| `upload <tab-id> <ref> <path>...` | Sets up to 32 files on a file input. |
| `evaluate <tab-id> <expression\|->` | Evaluates JavaScript in the page and prints the JSON result. `undefined` prints as `undefined` and has a null `valueJson` with `--json`; functions, symbols and `NaN` print as a JSON string of their description. |
| `wait <tab-id> [--text <text>] [--url <fragment>] [--timeout-ms <ms>]` | Waits for page text or a URL fragment, polling every 250 ms for 1 to 30,000 ms (default 10,000). |
| `screenshot <tab-id> --output <file.png> [--force]` | Writes a PNG of the viewport, whatever the file's extension. |
| `dialog <tab-id> accept\|dismiss --dialog-id <id> [--text <prompt-text>]` | Answers the tab's open JavaScript dialog. `accept` without `--text` submits a prompt's default text; `--text` applies only to `prompt()` dialogs. |
| `release <tab-id>` | Clears the agent's hold so a person or another agent can use the tab. |

Every command accepts `--executor local|<uuid>`. Without it, commands use the
CLI context's default executor: Local through the controller, or the
originating executor through its gateway, never Local by fallback. Tabs and
their IDs belong to that executor; a tab on another executor needs the same
explicit `--executor` on every command.

The CLI always acts as an agent, including when a person runs it in a
terminal. The controller attaches the agent site policy configured in Garcon
settings, and the executor enforces it against the page's current origin
before navigation and every action. Agents can open only `http`, `https` and
`about:blank` URLs, and the policy decides access, downloads and uploads per
site; by default it allows access and downloads and denies uploads. The policy
is not reachable through the CLI.

A tab is held by a person, an agent or nobody. Tabs an agent opens start held
by the agent. While a person holds a tab, agent actions fail with
`BROWSER_USER_IN_CONTROL`; open another tab or ask the person to let the agent
continue. `release` hands a tab back. Agent-held tabs nobody watches close
after 30 minutes without an agent request.

Refs come from the tab's latest snapshot. A newer snapshot or a main-frame
navigation clears them, and a cleared ref fails with `BROWSER_STALE_REF`: take
a new snapshot and use its refs. Snapshots are capped at 20,000 characters and
evaluation results at 64 KiB; truncation is reported on stderr. While a
JavaScript dialog is open, page actions fail until `dialog` answers it. No
command waits for a dialog to appear; poll `tabs --json` and read the tab's
`dialogId`. Pass that exact value to `dialog --dialog-id`; an ID from a
previous dialog cannot answer a replacement. A null ID means no dialog is
visible to the agent. The controller hides it when a person holds the tab
or the executor cannot confirm access to both the current document and the
dialog origin. A permitted `about:blank` page can still have a visible ID.

An executor holds at most eight browser tabs, and popups count against that limit.
A popup a page opens beyond it is closed at once, although the page's
`window.open` still returns a window object; close a tab and repeat the
action if a popup is missing.

The controller limits every CLI tab record, including `release`, to `tabId`,
`holder` and `dialogId`. It omits URLs, titles, dialog contents and downloads
regardless of site access. Plain output shows those IDs and the holder;
`snapshot` and `evaluate` append their result. `--json` prints the controller's
typed response instead. Screenshot JSON reports the written path, size and
byte count rather than the image. Write negative scroll deltas as
`--dy=-600`.

`type -` and `evaluate -` read at most 64 KiB of UTF-8 from stdin where the CLI
runs; one trailing line ending is removed from typed text. Upload paths name
files on the tab's executor. When the tab is on the CLI's own executor,
relative paths resolve against the current directory; for another executor
they must be absolute and are sent unchanged. `screenshot --output` writes a
private PNG file where the CLI runs, atomically, refuses an existing path
unless `--force` is supplied, and always refuses a directory. A failed write
reports the operating system's reason, such as a missing parent directory.

Actions are submitted once and never retried automatically. A timeout, lost
reply, interruption or server error after submission can mean the action ran;
the CLI says so and leaves the tab as it is. `BROWSER_ACTION_PARTIAL` (HTTP
422) also means the page may have changed, for example if typing succeeded
but submission failed. Inspect the tab with `snapshot` before retrying.
Confirmed rejections, such as a stale ref or a person in control, keep their original error. Exit codes follow the table in
[Asynchronous Delivery And Steering](#asynchronous-delivery-and-steering):
`2` for invalid input, `3` for browser, transport and unknown outcomes, and
`130` for interruption.

## Start And Resume

Human metadata, transcript displays, and diagnostics render terminal control
characters visibly. JSON and exported documents remain lossless. Final assistant
responses escape controls when stdout is a terminal; piped final responses retain
the original text.

Start a visible chat and wait for its accepted turn:

```bash
garcon-cli \
  --runtime controller \
  start \
  --cwd /path/to/project \
  --agent codex \
  --model gpt-5.4 \
  --permissions acceptEdits \
  --reasoning-effort high \
  --title "Implement validation" \
  --tag implement \
  "Implement the validation and run its focused tests."
```

In plain text, start and resume print the accepted handle before waiting.

```text
chat id: 1785337200123456
turn id: 7fc16cb7-53e0-4c10-a4a4-cd85900eb548
```

Resume the same agent session without repeating its saved selection:

```bash
garcon-cli --runtime controller resume 1785337200123456 \
  "Address the review findings."
```

Start a chat without waiting for its turn to settle:

```bash
garcon-cli --runtime controller start-async \
  --cwd /path/to/project \
  --agent codex \
  --model gpt-5.4 \
  "Investigate the failing release check."
```

`start-async` prints the accepted chat and turn IDs, then returns. `--json` emits
one versioned envelope containing the exact receipt, delegation parent, lineage,
server instance, workspace, and title-update outcome. Use the turn ID with `wait`
when exact completion identity matters.

Synchronous `start --json` and `resume --json` buffer one versioned document
until the turn settles. They reuse the matching async acceptance fields and add
`turnReceipt`; `resume` also reports its title-update outcome. Failed,
interrupted, and output-unavailable receipts are still printed before the CLI
returns the same nonzero exit status as plain output.

If polling fails after acceptance on the same controller, synchronous
`start`, `resume` and prompted `fork` report the accepted `chatId` and
`turnId` on stderr. JSON stdout stays empty. Interruptions and controller restarts have separate diagnostics.
Execution may continue. Inspect that exact turn in Garcon or use
`wait <chat-id> --turn <turn-id> --json` with receipt access before resubmitting.

For an immediate handle use `start-async --json` or `resume-async --json`
and then `wait --json`. Check the [resume permission rules](#asynchronous-delivery-and-steering)
first. Switching to asynchronous resume can enable inherited bypass.

New chats created through the CLI receive the `cli` tag. Add repeatable tags with `--tag review --tag delegated`. `--title` sets the chat title.

New chat-title writes are limited to 4 KiB of UTF-8 after trimming, including
renames and `--title`. Existing oversized stored titles are preserved until an
explicit bounded rename; they can still cause oversized gateway reads until
repaired. Fork-derived titles reserve room for their numeric suffix. Generated
titles retain their stricter 120-character bound.

Use `--parent <chat-id>` when the new chat is delegated from an existing chat,
for example when one agent starts another for review. Garcon records a
delegation parent in `parentChatId` and nests the child in the sidebar. The parent
must exist in the same workspace. Declaring it does not copy transcript content,
inherit execution settings, or make either chat wait for the other. `--parent` is
creation-only and cannot be used with `resume`. Use `set-parent` to edit delegation
later.

For `start` and `start-async`, omit both preamble flags to let the server
match defaults using the new chat's project, agent, and tags. A delegated
start does not inherit the parent's tags or preamble selection.

Use `--no-preamble` for an explicit empty selection. Alternatively, repeat
`--preamble <uuid>` for text or the default script group, or
`--preamble <uuid>:<group>` for a named script group. For example,
`--preamble 11111111-1111-4111-8111-111111111111:member` selects the
installed file's `member` group. Order matters. Each lowercase UUID v4 can
appear once. Group names match `[a-z][a-z0-9_]{0,63}`. Omit the suffix for
the default group because `:default` is invalid. Resume keeps the chat's
existing selection.

```bash
garcon-cli \
  --runtime controller \
  start \
  --cwd /path/to/project \
  --parent 1785337200123456 \
  --agent claude \
  --model claude-sonnet-4-5 \
  --tag review \
  "Review the parent chat's implementation."
```

The CLI supports write-capable delegation and does not force plan mode. Permission and reasoning values use the selected agent's live catalog. A single `-` prompt reads UTF-8 stdin. Use `--` before prompt text that begins with an option-like token. Prompts beginning with command words are unambiguous after `start`, `start-async`, or `resume`.

For long tasks, select **Persistent** in the Codex effort menu or use
`--agent codex --model gpt-6.3-astra --reasoning-effort persistent`.
This gives Codex more time for a turn and can use more tokens. It does not
schedule new turns or restart interrupted work. Choose **Default**
(`--reasoning-effort none`) or another effort before switching an existing
chat to a different model.

For `start`, `start-async`, and `resume` that hands off to another agent,
omitting `--reasoning-effort` keeps the saved effort if it is compatible with
the selected model. A saved Persistent effort falls back to `none` on models
other than GPT-6.3-Astra. An explicitly requested incompatible effort is
rejected, not replaced.

Interrupting the terminal detaches the CLI without stopping work in Garcon.

## Fork Chats

Create a whole-chat fork at the source chat's current transcript watermark:

```bash
garcon-cli --runtime controller fork 1785337200123456
```

Add a prompt to atomically create the fork and start its first turn. This is one
server operation, not a fork followed by a separately admitted resume:

```bash
garcon-cli --runtime controller fork 1785337200123456 \
  "Continue the investigation in a separate chat."

garcon-cli --runtime controller fork-async 1785337200123456 \
  --json "Run the independent review."
```

Bare `fork` returns after creation. Prompted `fork` waits for the new turn, while
`fork-async` returns its accepted fork and turn identities immediately. A single
`-` message reads stdin. Every form accepts `--json`; synchronous prompted JSON
adds `turnReceipt` to the same acceptance fields emitted by `fork-async`.

Forks fail closed when the provider cannot produce a settled native fork. Pass
`--allow-handoff-fork` only when a frozen Garcon-ledger fork is an acceptable
fallback. The fallback preserves the provider-neutral transcript but starts a
new native session. Fork-at-message is not exposed by this CLI command.

Prompted `fork` and `fork-async` inherit the source chat’s saved execution
settings, including its permission mode, on both controller and executor
runtimes. `--allow-handoff-fork` authorizes only the history fallback.

Prompted forks use the command ledger and safely retry an identical correlated
request after ambiguous transport failure. Bare forks are sent without a
request identity, so they are not automatically retried; an ambiguous failure
names the generated target chat ID to inspect first.

## Discover Exact Selections

For [Shell command chats](./shell.md), `list models --agent shell` lists shell
execution variants and `--model sh|bash|zsh|fish` selects one. No provider,
endpoint, permission, or reasoning selection is needed. Start/resume preserve
literal source and return inert stdout, including an empty silent-success result.

Agent catalog entries and `list agents --json` always include `executionPolicy`
(`conversation` or `literal`) and `selectionLabel`. `list models --json` includes
that label too; the plain listing uses it as the selection column heading.
Incomplete execution metadata is rejected rather than assumed conversational.

Query the running server rather than guessing provider, model, permission, or effort values:

```bash
garcon-cli list agents
garcon-cli list providers --agent codex
garcon-cli list endpoints --provider local-openai --agent codex
garcon-cli list models --agent codex --provider local-openai
garcon-cli list permissions --agent codex
garcon-cli list reasoning-efforts --agent codex
```

List commands print compact tables and accept `--json` for scripts and agents.

`--provider` accepts a configured provider ID or its exact, case-sensitive display name. Quote names containing spaces. IDs take precedence over names. If multiple providers have the same name, use an ID; agent, model, and endpoint filters do not disambiguate provider names. This applies to catalog lists, starts, and resume model overrides. Resolved routing and saved chat configuration always use canonical IDs. Renaming a provider changes which name future commands can select, without changing existing chats.

## Lookup By Native Session

Resolve an agent's current native session binding through the authenticated server:

```bash
garcon-cli lookup-native-session session-123
garcon-cli lookup-native-session session-123 --agent codex
```

Lookup searches current bindings on the selected executor. The optional
`--agent` filter uses an exact agent ID. If the controller knows that
executor's installed agents, an ID outside that inventory is refused as
unsupported. Without an inventory, the filter still applies to the stored
bindings. The executor does not have to be online. Exactly one match prints
only the 16-digit Garcon chat ID and a newline. No match or multiple matches
fails without writing to stdout. Historical, replaced, handed-off, cleared,
and deleted bindings are not searched.

## Message Presentation

Start, resume, and `resume-async` messages can add a visual header with `--message-title` and `--message-style info|notice|error|custom`. A title alone uses `notice`. Custom styling uses `--color <light[,dark]>`.

Presentation distinguishes the ordinary user message in Garcon and is not included in the prompt sent to the agent. `--collapsible` starts the message body collapsed.

```bash
garcon-cli --runtime controller resume 1785337200123456 \
  --message-title "Deployment constraint" \
  --color 0ea5e9,7dd3fc \
  --collapsible \
  "Do not deploy until the migration checksum matches."
```

Restart, replay, shares, and frozen forks preserve CLI presentation. Explicit native-history Reload and provider-native fork segments may drop it.

## Search And Chat History

List a bounded page of chat metadata, optionally using the sidebar's chat filter
operators. The controller filters and pages the catalog. After endpoint
discovery, each `chats`, `search`, or `read` command issues one typed request
on either CLI listener. The client does not prefetch the chat catalog or page
through the transcript.

Chat and search summaries include an explicit `executorId` (`local` for legacy
Local bindings). Human lists, search hits, and status show the executor separately
from the project path, since identical paths can refer to different hosts.

```bash
garcon-cli --runtime controller chats --json
garcon-cli --runtime controller chats \
  --filter 'project:/garcon tag:cli is:!archived' \
  --limit 50 --offset 0
```

Supported metadata operators are `title:`, `tag:`, `agent:`, `model:`,
`project:`, exact `id:`, direct delegation `parent:`, direct lineage `source:`, `created-before:`,
`created-after:`, `updated-before:`, `updated-after:`, `status:active|unread`,
and `is:pinned|normal|archived`. Negate an
order group with `is:!pinned`, `is:!normal`, or `is:!archived`. Pipe-separated
identity values are OR alternatives within one clause and repeated identity
clauses are ANDed. Repeated title and tag groups are also ANDed; agent,
model, and project values accumulate as alternatives. Bare terms are ANDed and
match chat title, project path, and tags; first and last previews count only
when the caller also has transcript access. Without that access, the metadata
projection also omits titles derived from the first message. `chats` sorts
by effective activity descending and uses the chat ID as a stable tie-breaker.
The sidebar's `workflow:` operator filters workflow runs in the browser, and
`chats --filter` reads it as a bare term.

`parent:<chat-id>` lists direct delegated children; `source:<chat-id>` lists
forks and handoff continuations created from that source. Neither follows
ancestors. A chat can match both with different IDs. JSON summaries expose
`parentChatId` and immutable `lineage` independently, not `parentRelation`.

Date-only filter values mean `00:00:00.000Z`. Datetimes must be RFC3339 with an
explicit `Z` or numeric offset and at most millisecond precision. Before and
after comparisons are strict. `created-*` uses chat creation time; `updated-*`
uses last transcript/list activity. Rename, tag, pin, and archive changes do not
advance that activity field.

Search normalized transcript content and join each hit to chat metadata:

```bash
garcon-cli --runtime controller transcript-search enable
garcon-cli --runtime controller transcript-search rebuild --json
garcon-cli --runtime controller transcript-search status --json
garcon-cli --runtime controller search '"version bump"' \
  --filter 'project:/garcon agent:codex' \
  --sort relevance --limit 20 --offset 0 --snippets 20 --role user --json
```

`--snippets` accepts 1–20 results per chat (default 3). `--role` selects
`user`, `assistant`, `tool` or `system` before sampling matching messages.
After the initial synchronization, the indexer adds a covering index from
the stored rows. Searches remain available during this
step, though author filtering can be slower and new writes wait. An interrupted
build restarts on the next open. When author filtering falls back to scanning
individual matches, it reports resultsTruncated after 12,000 candidates per term. Older versions that require the previous
schema automatically discard the derived search database and reindex the
transcripts on downgrade.

Transcript search is disabled by default and is enabled or disabled explicitly
with `transcript-search enable|disable`. While search is enabled,
`transcript-search rebuild` deletes and recreates the derived index, then starts
a complete resynchronization. `transcript-search status` reports the
index phase, chat coverage, queued and active indexing work, backlog and resync
progress, the last error code, and query admission/execution/total latency
statistics. JSON status is the validated server status document.

Search is lexical for ordinary words. Quoted word phrases require adjacent words
in one indexed entry. Terms containing punctuation, such as `#731`, `ABC-123`,
`file_name`, or `/workspace/src/index.ts`, instead match their literal spelling,
case-insensitively, with punctuation preserved and no word-prefix expansion.
Identifier word edges are exact: `#731` does not match `731` or `#7310`.
Quoting an identifier preserves the same literal behavior; quoted phrases with
punctuation preserve that punctuation too. Whitespace is normalized to spaces.
Prose punctuation is significant too: `TypeError:` requires the colon, and
straight and curly apostrophes are distinct. Literal spelling does not fold
accents or composed/decomposed Unicode forms.
Case-insensitive matching retains the index's existing Unicode tokenizer and
case-folding limits; some newer Unicode case pairs are not equivalent in the index.
Its tokenizer also treats some newer symbols and private-use glyphs as word
characters. An identifier directly followed by one of those characters may not
be found on its own, even when that character looks like punctuation or an emoji.
Literal queries retain exact FTS candidates rather than broad prefix candidates.
There is no wildcard syntax: `*` is literal punctuation. Prefix matches are
displayed as `prefix("word")`, not as query syntax. Use double quotes for phrases
containing apostrophes; single quotes delimit phrases and cannot enclose an
apostrophe.
Whitespace outside quotes separates terms, including Unicode whitespace.
An opening quote directly after `:` stays in the same term, as in `key:"value"`.
Other double quotes start a separate phrase, and a closing quote ends its term:
`class="banner"` and `"type":"tool_use"` therefore compile to separate terms.
Enclose a whole fragment in single quotes, such as `'class="banner"'` or
`'"type":"tool_use"'`, to require its literal spelling within one entry.
Terms are ANDed at chat scope and can occur in different messages; ordinary
unquoted words of at least three code points use prefix matching. The plain result shows
the interpreted query, labels chat activity separately from snippet timestamps,
and prints an exact follow-up `read` command carrying the resolved workspace,
config directory, optional server assertion, and any category includes needed to
retain the matched anchor. Snippet timestamps answer when the matching message was
written; activity sorting does not order mentions by time.

Metadata filtering happens before ranking and restricts the server candidate
set. An empty filter searches all permitted candidates. A filter selecting more than
10,000 chats is rejected rather than split into independently ranked searches.

Search results are paged. Follow only `page.hasMore` and `page.nextOffset`; a
short result array is not proof that paging is complete. Offset pages are not a
snapshot while chats change, so callers should deduplicate chat IDs and compare
totals between pages. `--sort created` is the least volatile order for long
enumerations.

Coverage diagnostics are written to stderr. Pending, failed, unindexed, or
unsupported chats mean the result cannot establish absence. Failed coverage
includes up to 20 typed chat details with the affected chat ID, failure stage,
error code, indexed frontier where available, and recovery classification; an
omitted count preserves the total when more failures exist. Likewise,
`resultsTruncated` means index row sampling can make matches and `page.total`
incomplete; narrow the metadata filter or include nearby words in a quoted phrase
before drawing a negative conclusion. Literal verification uses the same bounded FTS candidate
sample, so punctuation-only differences do not bypass the sampling ceiling.
Tool inputs and results are indexed with size bounds, so a
missing path match is not proof that the path was never used.
If a transcript view changes after the index page is selected, the response
reports how many stale hits were removed. The CLI warns for any positive count,
including a partially retained page, and callers should rerun the search.
`page.hasMore` and `page.nextOffset` remain authoritative.
Disabled search exits with the exact enable-command guidance. Busy, timeout, and
unavailable index states remain retryable operational failures. Invalid search
queries exit as argument failures.

Read bounded context around a search ordinal while pinning the transcript view:

```bash
garcon-cli --runtime controller read 1785337200123456 84 \
  -B 5 -A 5 --transcript-view-id view-1

garcon-cli --runtime controller read 1785337200123456 84 \
  --before-context 3 --after-context 8 --include tools --json
```

`-B` and `-A` count displayed entries after filtering. By default, `read`
retains the conversation spine: user and assistant messages, assistant
progress updates, compaction summaries, and carryover-quarantine notices.
An assistant progress update (`assistant-progress`) is a condensed note the
assistant wrote to the user during a turn. The provider returned it in
shortened form, so quote it as neither verbatim output nor a command. Optional `--include` categories are
repeatable or comma-separated:

- `tool-calls`
- `tool-results`
- `reasoning`
- `permissions`
- `diagnostics`
- `handoffs`
- `tools`, shorthand for both tool categories

Tool entries are opt-in because they can consume an entire bounded context
window, but they are often the decisive evidence for commands, file paths, and
failures. If the anchor itself is excluded, `read` fails and names the required
category. A supplied transcript view ID prevents a changed or forked transcript
from returning mismatched context; rerun search when the view is stale.

Garcon Script requests are `tool-calls` entries, and script outcomes and child
or watch updates are `tool-results` entries. An excluded anchor names the
required category, such as `--include tool-calls` or `--include tool-results`.
`tools` includes both. CLI reads redact script source and omit the originating
executor ID. The command is read-only and never executes stored script code.

Plain read output redacts data URLs and truncates each rendered entry at 4,000
characters. `read --json` preserves the complete normalized values in the
bounded window and may expose sensitive tool inputs or results when those
categories are included. The exact anchor is required; when surrounding
context reaches the server's byte or scan limit, stderr reports truncation.
Use `export` for the complete archival transcript.

## Wait And Status

Reattach to an accepted turn without submitting its prompt again:

```bash
garcon-cli --runtime controller wait 1785337200123456 \
  --turn 7fc16cb7-53e0-4c10-a4a4-cd85900eb548
```

`wait --json` prints one terminal turn receipt. Available output contains one `text` value: the complete final assistant response selected by the integration, including all its text parts, without earlier commentary. Synchronous `start`, `resume`, prompted `fork`, and plain-text `wait` use that same result. An explicitly empty final succeeds without answer text; a successful turn without an identifiable final reports `no-final-response` and exits nonzero. Failed and interrupted turns never return partial commentary as an answer. Receipts belong to the running server process and may expire after restart or retention eviction even though the durable transcript remains available.

Inspect current chat-level progress when no retained turn handle is available:

```bash
garcon-cli --runtime controller status 1785337200123456
garcon-cli --runtime controller status 1785337200123456 \
  --messages 20 --json
```

`status` reports processing, execution controls, pending inputs, pending
permission requests, and 10 recent normalized transcript messages by default.
Plain permission rows include the exact occurrence, run, and server-instance
fences plus shell-safe allow and deny commands where the request supports a
boolean decision. Structured rows include typed answer templates for option
selections or free text, as supported by their questions, instead of an allow
command. They remain visible with `--messages 0` or an unavailable transcript.
`--messages` accepts 0 through 200; zero skips transcript loading.
JSON is the stable machine-readable interface; plain text redacts image bodies
and truncates long messages.

When the provider supplies an explanation, status includes `permission reason:`;
the browser permission card and transcript also retain it. For Claude Code,
Garcon automatically approves individual tool requests in both
`bypassPermissions` and `manualBypass`. `AskUserQuestion` remains interactive
in both modes.

Status is a one-shot, non-transactional observation. Use `wait` with the exact accepted chat and turn IDs when completion identity matters.

Submit an exact pending permission decision using every fence shown by status:

```bash
garcon-cli --runtime controller permission-decision 1785337200123456 \
  permission-occurrence-id allow \
  --run run-id --server-instance server-instance-id --json
```

Answer a structured question with the exact IDs shown by `status`:

```bash
garcon-cli --runtime controller permission-answer 1785337200123456 \
  permission-occurrence-id \
  --answers '[{"questionId":"question-id","selectedOptionIds":["option-id"]}]' \
  --run run-id --server-instance server-instance-id --json
```

`--answers` is a JSON array with one row per answered question. Each row has a
unique `questionId` and a `selectedOptionIds` array containing unique option
IDs. Use `permission-decision ... deny` to skip or decline the request.
For a question without options or free text, use `selectedOptionIds: []`.
Plain `permission-decision ... allow` is not an answer to a question: it returns
a validation error (exit 2) and leaves the question pending for `permission-answer`.

Questions with `allowFreeText: true` also accept an answer such as
`{"questionId":"QUESTION_ID","selectedOptionIds":[],"text":"Custom answer"}`.
Text replaces option selections unless the question also has `allowNotes: true`.
Independently, questions with `allowNotes: true` accept selected options with a
note, for example
`{"questionId":"QUESTION_ID","selectedOptionIds":["OPTION_ID"],"text":"Only for tests"}`.
Text and notes must be nonblank and at most 16 KiB UTF-8 per answer. Omit `text`
for an option answer without notes. Every pending question must have one answer.
The same payload works through the controller and executor CLI gateway, subject
to the gateway's total request-size limit. Secret-input masking is presentation
only: submitted answers remain part of conversation history.

The command never fetches or substitutes the newest request. Its deterministic
idempotency identity binds the server instance, chat, run, and occurrence while
the complete payload also binds the decision. Repeating the same decision
replays its retained outcome; attempting the opposite decision conflicts rather
than answering a newer request. Old controls fail closed after restart. Replay
and conflict protection apply while the bounded command record remains retained.
After an ambiguous provider failure and later record eviction, retry protection
is no longer guaranteed; inspect live permission status before another decision.
Provider acknowledgement failure is reported as an unknown outcome and is not
automatically redelivered while that record is retained. A decision the
executor never received, for example while it reconnects, is reported as not
delivered and leaves the request pending; repeating the same command once the
executor is ready delivers it.

## Chat Metadata

Chat-list and chat-snapshot API summaries include nullable `activityStatus`:
`working`, `complete`, `error`, or `pending-user-action`. The controller and
executor CLI gateway return the same status; this does not change CLI syntax.

Chat snapshots may include the agent and executor owning each queued turn.
These future-turn owners do not change the current durable owner used by CLI
commands.

Set lifecycle and metadata to explicit desired values:

```bash
garcon-cli archive 1785337200123456
garcon-cli unarchive 1785337200123456
garcon-cli pin 1785337200123456
garcon-cli unpin 1785337200123456
garcon-cli rename 1785337200123456 "Review complete"
garcon-cli set-tags 1785337200123456 --tag review --tag complete
garcon-cli set-tags 1785337200123456 --clear
garcon-cli set-parent 1785337200123456 1785337200123457
garcon-cli set-parent 1785337200123456 --clear
```

These commands are desired-state setters, not wrappers around toggle routes.
Repeating one converges without reordering or emitting another change. Pin and
archive are mutually exclusive order groups. `set-tags` replaces the complete
normalized set, including the `cli` tag; `--clear` is the explicit empty set.
Each command supports `--json` and reports whether authoritative state changed.
Concurrent metadata writers use last-writer-wins semantics.
Lost or malformed mutation confirmations and ambiguous server errors report an
unknown outcome, not proof that the request never arrived. Inspect the current
value before retrying; metadata and search-maintenance mutations are not retried
automatically. Structured validation and pre-dispatch rejections remain definitive.
The CLI reconciles any earlier uncertain tag save with `GET chats/tags`, then
uses the atomic desired-set `PUT chats/tags`. Browser `PATCH chats/tags` retains
its compare-and-set baseline. Upgrade controller and workers together for this
forwarded API change (executor protocol revision 12).

`set-parent` sets, replaces, or clears a delegation parent by exact chat ID.
Forks and handoff continuations can be assigned without changing their ancestry.
Both chats may be running, archived, or on
different executors; target executor readiness is irrelevant. Self-parenting
and delegation cycles are rejected; lineage does not participate in that check.
The parent's agent gains eligibility for future
delegated resume, stop, and remove commands; the old parent loses that eligibility.
Already-admitted work and its result recipient remain unchanged. Setting a
parent does not execute work, copy context, or subscribe to completion notices.
Open webapps refresh nesting and parent filters automatically. Chat Map shows
only immutable fork/handoff lineage, so assignment does not change its topology.

Ordinary forks and `/handoff` continuations start without a delegation parent.
Agent-command `fork="true"` starts explicitly record both their delegation parent
and the copied source watermark. Lineage alone grants no delegated controls.

Browser and CLI parent edits are last-writer-wins. An uncertain save may already
have changed the live relation and delegated authority. Inspect the roster before
explicitly retrying; the next `PUT chats/parent` reconciles any unconfirmed save
before applying its desired value. There is no automatic retry or separate
recovery endpoint. Parent deletion remains non-cascading. Executor protocol
revision 45 separates delegation and lineage in forwarded chat payloads; upgrade
controller, workers, browser, and CLI together. CLI automation envelopes use
schema 2. Workspace migration 10 converts registry schema 5 to 6 without rewriting
transcripts. Legacy delegation records retain their parent but cannot recover
unrecorded snapshot lineage. The upgrade is incompatible with older binaries.

## Export

Export the complete transcript at one pinned ledger watermark as Markdown or XML:

```bash
garcon-cli --runtime controller export 1785337200123456
garcon-cli --runtime controller export 1785337200123456 \
  --format xml --exclude tools --exclude reasoning \
  --output transcript.xml
```

Without `--output`, stdout contains only the document. File output is private and atomic; an existing path is refused unless `--force` is supplied.

Markdown is intended for human and agent reading. XML uses explicit typed elements and is the authoritative structured format. Both retain durable ordinals so filtered gaps remain visible.

`--exclude` is repeatable or comma-separated. Categories are:

- `tool-calls`
- `tool-results`
- `reasoning`
- `permissions`
- `diagnostics`
- `handoffs`
- `tools`, shorthand for both tool categories

User and assistant messages, compaction summaries, and carryover-quarantine disclosures cannot be excluded. Exclusions apply to top-level entries; excluding tool calls does not remove a requested tool embedded in a retained permission entry.

Assistant progress updates are part of that spine. Markdown lists them under `Assistant progress` and XML uses an `<assistant-progress>` element, so they stay distinguishable from verbatim assistant text. The provider returned them condensed; do not quote them as the assistant's exact words. The same label, `Assistant Progress`, is used in a share's plain-text transcript.

Garcon Script requests are `tool-calls` entries, and script outcomes and child or watch updates are `tool-results` entries. Exports use the redacted projection. A script request keeps its tool identity and kind with source replaced by `{unavailable: 'redacted'}`, and a script outcome omits the originating executor ID. Malformed, mixed or oversized requests appear as rejected placeholders with their frame error code.

Export reads Garcon's authoritative ledger through the running authenticated server. Session-native references and provider-private metadata do not enter the normalized fold. Sharing remains separate: Share publishes a persisted public snapshot, while export reads the current private ledger without changing a share.

Exports, shares, and handoff artifacts share a limit of four in-flight transcript
snapshots per controller. Admission happens before reading the snapshot and is
held through rendering. Excess requests fail with retryable HTTP 503
`TRANSCRIPT_WORK_BUSY`; they are not queued or retried automatically. Each
transcript Worker also admits at most eight waiting jobs behind its active job.

## Handoff Artifacts

Create a bounded XML projection for whole-chat summarization:

```bash
garcon-cli --runtime controller handoff 1785337200123456 \
  --context-window-size 131072 --output handoff.xml
```

`handoff` is read-only: it creates no chat, changes no agent or owner, starts no run, and appends no transcript row.

The context window is the consuming model's token capacity. Garcon limits the artifact to 75% of that capacity using a generic estimate, leaving headroom for instructions and the response. Token usage varies by model.

Every retained source element carries its durable ordinal. Gap markers and the file receipt disclose omitted or abridged entries, transcript view and watermark, estimated usage, byte count, and SHA-256.

Assistant progress updates are retained as `<assistant-progress>` elements. Under a tight budget they rank directly below assistant text and share their priority with read, grep, glob and list calls.

Use a handoff artifact for comprehensive high-level synthesis. Use complete XML export for exact enumeration and quotation.

## Asynchronous Delivery And Steering

`resume-async` submits to an existing chat and returns as soon as Garcon accepts it. The turn stays visible and stoppable in the SPA and inherits the target chat's saved execution settings.

```bash
garcon-cli --runtime controller resume-async 1785337200123456 \
  "Implement the reviewed changes and run the focused tests."
```

If the target is busy, the command exits `3` without queueing or steering. Pass `--allow-steer` to deliver into the active turn instead. `--allow-steer` never queues:

```bash
garcon-cli --runtime controller resume-async 1785337200123456 \
  --allow-steer \
  --message-title "New blocker" \
  --message-style error \
  "Also update the migration test."
```

Successful output identifies `delivery: new-turn|steer` and the accepted turn
ID. `--json` emits one versioned envelope with the exact receipt, delivery,
delegation parent, lineage, server instance, and workspace. For steers,
`steerAcknowledgement` reports `submitted` when Garcon wrote the guidance
without a provider receipt, or `confirmed` when the provider acknowledged
it. Plain output flags unconfirmed submissions. Neither acknowledgment
guarantees the model followed the guidance. Garcon bounds run/steer race
retries. Check the response before resending unconfirmed guidance.

Through an executor gateway, both resume commands first read a one-message
snapshot. The chat must be in scope and the caller needs **Chat metadata**
and **Transcripts**. Both then try Run, which requires **Execution** (Start
and resume), even when the chat is busy.

- `resume-async` inherits the saved permission mode, including `manualBypass`
  and `bypassPermissions`. An idle chat can start without **Control** (Control
  running chats) or authority to answer provider permissions.
- `--allow-steer` changes only busy delivery. Only a definite Run rejection
  with HTTP 409 `SESSION_BUSY` permits a Steer attempt, which also requires
  Control. Control alone cannot steer through this command. A denial ends
  delivery. If the turn ends before Steer, the CLI can retry the original Run.
- Synchronous same-agent `resume` never steers. On an idle chat saved with
  either bypass mode, select a supported mode explicitly with `--permissions`
  or Run returns HTTP 422 `EXPLICIT_BYPASS_REQUIRED`. A fresh forwarded Run
  on a busy chat returns HTTP 409 `SESSION_BUSY` first. An explicit mode uses
  the owning executor's catalog and the chat's current ownership epoch.
- Reading a receipt requires Control, independently of admission. This also
  applies to synchronous `start` and prompted `fork`. A receipt denial does
  not cancel an accepted turn.

See the [forwarded operations and grant checks](./executor/cli.md#forwarding-allowlist)
for individual requests and additional grants such as Maintenance for tags.

Codex's asynchronous questions are conversational messages, not pending
permissions. In the browser, each inline question can be answered independently
while the agent continues working. Answers use the same steer-or-start policy
as `resume-async --allow-steer`, never a queue or `permission-answer`. The CLI
can send a contextual textual answer through `resume-async --allow-steer`;
there is no separate question-selection command.

Submitted answers remain ordinary transcript messages. A recorded answer or
successful steer does not prove the model read it. Questions remain replyable
after a turn ends, but controls from a previous agent ownership are read-only.
Unsent form drafts and local dismissal survive chat switches within the tab,
not browser reloads. Native Reload preserves structured questions when native
history provides them; ambiguous legacy records stay text rather than guessed
interactive forms.

CLI exit codes:

| Code | Meaning |
| --- | --- |
| `0` | Command completed successfully |
| `1` | The accepted agent turn failed |
| `2` | Invalid arguments, selection, or request |
| `3` | Operational, transport, busy, or unavailable result |
| `4` | The accepted turn was stopped or its chat was deleted |
| `130` | The terminal command was interrupted |

## Presentation Rows And Stop

`add-row` appends a durable presentation-only row without submitting agent work. It is excluded from model context and transcript search.

```bash
garcon-cli --runtime controller add-row 1785337200123456 \
  --color 7c3aed,c4b5fd \
  --markdown \
  --collapsible \
  --title "Consultation status" \
  "**The architecture review is complete.**"
```

`add-row --json` emits one versioned envelope containing the complete correlated
server response, including the durable ordinal, transcript view, presentation,
format, disclosure, timestamp, and whether the row was appended or replayed as
a duplicate.

`stop` interrupts the active turn through the same command as the SPA Stop button:

```bash
garcon-cli --runtime controller stop 1785337200123456
```

`stop --json` emits one versioned envelope with the chat-scoped stop receipt,
authoritative outcome and execution-control state. It does not invent an
affected turn ID when the stop contract does not provide one.

If queued messages exist, stopping pauses the queue. Resume it in Garcon before sending a new direct turn. Ctrl-C only detaches the terminal and does not send Stop.

## Connection Rules

The CLI connects to a controller or executor running under the same OS account:

- `--config-dir <directory>` / `GARCON_CONFIG_DIR` selects the config root (default `~/.garcon`, or `%USERPROFILE%\.garcon` on Windows).
- `--runtime auto|controller|executor` / `GARCON_RUNTIME` selects the role (default `auto`).

Flags override environment variables; empty environment values are unset.
Workspace flags configure controller storage only. The CLI learns the active
workspace from the controller. It does not use the controller's web URL, even
when the web listener uses `--port 0` or a path prefix. Upgrade the CLI,
controller and worker together. `--server` and `--runtime-origin` are no
longer accepted; remove them from commands and launch scripts. Leftover
`runtime.json` files from earlier versions are unused and may be deleted;
no current Garcon process reads them.

On Linux and macOS, the controller listens at `<config-dir>/.ipc/cli.sock` and
the executor at `<config-dir>/executor/.ipc/cli.sock`. The directories and
sockets are owner-private. Each full socket path must fit in **103 bytes**,
including the directory and filename; if it does not, choose a shorter config
root. Use a filesystem that supports local Unix sockets. Native Windows uses
a private local named pipe for each config root, account and role. There is no
port discovery file, bearer token, proxy, redirect or TCP fallback for the local
CLI connection. In a container or WSL, run the CLI in the same environment as
its endpoint; sharing a config folder alone does not share a live connection.

`auto` selects only when exactly one endpoint is present. If both are present,
choose `--runtime controller` or `--runtime executor`, even if one endpoint
is stale or busy. If neither is present, start the intended role or correct the
config root. An explicit role inspects only its own endpoint. After selection,
a stale endpoint, wrong owner, denied gateway or disconnected controller fails
the command rather than selecting the other role. A stale socket after a crash
is reclaimed by the next legitimate process for that role, not by the CLI.
Diagnostics go to stderr, not JSON stdout.

Every connection verifies the OS peer. The CLI captures the local endpoint
generation and controller instance before running a command. It will not send
a pending operation through a replacement endpoint or retry it against a new
controller. Start a new invocation to connect to the current instance; recover
ambiguous writes using the operation's own rules.

On Unix, `SIGTERM`, `SIGINT`, `SIGHUP`, and `SIGQUIT` ask the native server, controller, or executor to shut down in order. Repeating these signals does not force an exit. On Windows, Ctrl-C requests shutdown; Ctrl-Break and closing the console do not run Garcon's shutdown handler.

Controllers and executors pass the resolved `GARCON_CONFIG_DIR` and their
explicit `GARCON_RUNTIME` to provider subprocesses and terminals. Generated
follow-up commands and ticket retry prefixes carry that root and explicit role.
The executor still needs the separate workspace CLI grant. Do not weaken
provider sandbox rules to reach a local endpoint.

Run `garcon-cli --help` for the complete command and option reference.
