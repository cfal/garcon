# CLI Access Through Executors

Current worker startup and credential handling are documented in
[Executor Connections](../cli.md#executor-connections): `GARCON_CONTROLLER_URL`
replaces `--connect`; TLS listeners require a certificate/private-key pair or
explicit `--no-tls`. The worker consumes the controller URL before creating
provider/PTY children. This link credential is separate from local CLI access
and the workspace CLI grant below. Listener startup
output is secret-free; `executor connection-url` explicitly reveals its existing
credential without opening a second worker or gateway.

The original gateway was implemented in 2026-09 (design baseline
`e9a9cfcf5`, implementation through `3279b49e0`, regression coverage in
`ce725e1d5`). The shipped Rust gateway uses private local IPC; the TypeScript
reference retains its historical transport. The [transport contract](./transport.md)
governs the encrypted executor link.

This extends [Executor Interfaces](./interface.md) and [Executors In The App](./app-integration.md), which deliberately excluded a spawned-CLI bridge. It reuses the paired Noise lanes with [Files](./files.md), [Terminals](./terminal.md), and [Git](./git.md). Existing CLI behavior is documented in [Garcon CLI And Server](../cli.md).

## Decision

Reuse the existing controller-to-worker Noise WebSocket for CLI requests in the reverse direction. The worker's private gateway accepts HTTP/1.1 over an owner-private Unix socket or local Windows named pipe. It exposes only allowlisted CLI-facing methods and paths, then translates requests into bounded reverse RPC calls. The controller's own private CLI listener serves its installed CLI route inventory; it is separate from the web listener and does not serve assets, browser login or WebSocket upgrades.

The CLI continues to use HTTP. It does not open a WebSocket, implement Noise, understand transport ordinals, or participate in executor reconnects. It must learn the endpoint's execution context during discovery and use controller-instance fencing, but ordinary command code should not branch on whether the HTTP endpoint is a controller or a worker gateway.

This is transparent application transport, not an unchanged-binary compatibility claim. A worker endpoint and its controller have different process lifetimes and identities. The CLI, controller and worker ship together.

Authority policy: explicit controller-side, per-executor opt-in to workspace-level CLI access, default off. This is broader than controller-interpreted agent-command authority and includes authorizing execution on other hosts, including Local. Do not silently grant it merely because a worker connects.

## Scope

- Make the current CLI operation set usable from provider subprocesses and terminals on an authorized worker, subject to explicit transport bounds.
- Preserve application command syntax, output formatting, error contracts, existing command identities, and operation-specific retry rules. The connection selectors are specified in [Connection Rules](../cli.md#connection-rules).
- Work in both connection directions without requiring the worker to reach the controller's HTTP listener.
- Keep the controller as the only owner of chats, transcript ledgers, queues, permissions, application settings, and tickets.
- Keep argument parsing, stdin, cwd resolution, receipt polling, and output-file writes where the CLI runs.
- Keep retained remote terminals usable after controller restart without changing their process-lifetime guarantee.

No CLI-specific controller-worker channel, traffic scheduler, generic HTTP proxy, controller-side CLI subprocess, durable forwarding queue, new mutation ledger, result cache, or automatic agent recovery. Per-chat CLI capabilities are separate work. Existing executor-aware ticket project inference is reused. Controller-interpreted provider-output commands keep their existing path and use the executor's Script rules.

<a id="existing-behavior"></a>

## Original Baseline

The following links record the original investigation baseline, not the
current local discovery or executor targeting rules.

| Boundary | Behavior at the baseline |
| --- | --- |
| [CLI discovery](https://github.com/cfal/garcon/blob/9f0020dc9d25f3f7d354df8d8e34baae8c477e26/cli/discovery.ts) | Read a named workspace's private `server-runtime.json`, restricted the URL to loopback, and verified an HMAC challenge before trusting the endpoint. The descriptor's instance was also the controller generation. |
| [CLI HTTP client](https://github.com/cfal/garcon/blob/9f0020dc9d25f3f7d354df8d8e34baae8c477e26/cli/garcon-client.ts) | Centralizes authenticated JSON HTTP requests and response parsing. Selected idempotent submissions reuse their command IDs after verifying the same controller instance. There is no CLI WebSocket client. |
| [CLI orchestration](https://github.com/cfal/garcon/blob/9f0020dc9d25f3f7d354df8d8e34baae8c477e26/cli/consultation.ts) | New starts send the CLI's cwd but no executor ID. Catalog calls also omit executor identity, including calls during resume and handoff. A proxy alone would route some remote work to Local. |
| [Receipt polling](https://github.com/cfal/garcon/blob/9f0020dc9d25f3f7d354df8d8e34baae8c477e26/cli/receipt-poller.ts) | Synchronous start/resume/wait uses separate bounded HTTP requests for receipts, with bounded transport recovery. It does not stream the entire agent turn through one request. |
| [Worker composition](https://github.com/cfal/garcon/blob/9f0020dc9d25f3f7d354df8d8e34baae8c477e26/server/execution-nodes/worker.ts) | Disabled spawned-CLI discovery. The executor, providers, and PTYs survived reconnect; only serving/RPC bindings were replaced. |
| [Reverse RPC](https://github.com/cfal/garcon/blob/9f0020dc9d25f3f7d354df8d8e34baae8c477e26/server/execution-nodes/manager.ts) | The controller accepted only `credentials.resolve`. CLI access extends that explicit reverse-service boundary without exposing every controller route. |
| [RPC implementation](https://github.com/cfal/garcon/blob/9f0020dc9d25f3f7d354df8d8e34baae8c477e26/server/execution-nodes/rpc.ts) | Supported concurrent bidirectional calls, UUID correlation, and cancellation. Disconnected sessions retired without replay. A handler could call back into the worker without another connection. |
| [HTTP route contracts](https://github.com/cfal/garcon/blob/9f0020dc9d25f3f7d354df8d8e34baae8c477e26/server/lib/http-route-types.ts) | Raw route handlers are callable with a request and explicit principal context. Reuse these handlers or their owning services instead of performing an authenticated HTTP request back into the controller. |

## Ownership

```text
CLI on the controller                  CLI on an executor
        |                                        |
        | existing local HTTP                    | same HTTP API
        v                                        v
Controller HTTP boundary                 Worker CLI gateway
        |                                        |
        |                        executor Noise lanes
        |                                        |
        |                                        v
        +------------------------ Controller CLI dispatcher
        |                                        |
        +--------------------+-------------------+
                             |
                Existing application handlers/services
                             |
           Selected executor when an operation needs one
```

The worker gateway owns its private listener, endpoint generation, admission limits, and adaptation to one captured RPC session per request. It is not a second controller and does not load controller application stores.

The controller dispatcher owns the allowlist, delegated authority, controller-generation check, request validation, application dispatch, and bounded inline replies. It receives the originating executor from the authenticated link, not an HTTP header or a caller-supplied principal.

The gateway shares the executor's primary/bulk authority, not a separate executor connection. Its local socket or pipe is not an additional network connection between controller and worker. There is no public worker CLI API. The executor's network listener still speaks the executor link, not CLI HTTP.

### Lane Admission

`controllerCli.describe` and the exact turn-receipt, Stop, and permission-decision
routes use primary. Every other forwarded operation uses bulk, regardless of
its actual payload size. Both sides validate the route. Primary exchanges are
capped at 64 KiB including RPC envelopes. Successful receipts shorten optional
output to a tail with an explicit notice and `completeness: best-effort` when
needed to fit the serialized envelope, without changing the retained result.
Bulk retains 1 MiB requests and 8 MiB
replies. Oversized mutation replies report `CLI_OUTCOME_UNKNOWN`, not a retryable
size rejection.

The gateway captures primary before reading an upload or waiting for bulk. It
never follows a replacement generation. Bulk acquisition consumes the call's
deadline and waits at most 20 seconds even for no-deadline execution. Ordinary
bulk traffic waits for reconciliation and activation on both peers; fresh primary
context and controls remain usable meanwhile. Dispatch and reply publication
check the captured primary, actual reply lane, grants, and controller instance.

Of six short slots per executor, bulk may use four; of 32 globally, bulk may
use 24. Long pools remain two per executor/eight globally. The gateway also
reserves four of its 16 HTTP response slots for primary, classifying and reserving
before body upload. Body-dependent handoff policy still chooses the long pool.
Rejected bulk uploads receive a bounded busy response and close without waiting
for the body. The 32-connection ceiling remains finite: headerless traffic can
still exhaust it. Neither lane reservations nor a second socket isolate host CPU
or network bandwidth.

## HTTP Transparency

Chat list entries and snapshot chat summaries include nullable `activityStatus`
(`working`, `complete`, `error`, or `pending-user-action`). Direct controller
HTTP and the executor gateway return the same field through the existing
allowlisted bulk reads. No new forwarding route or authority is introduced.

Both endpoints serve the same application request. For example:

```text
POST /api/v1/chats/start
X-Garcon-Server-Instance: <captured controller serverInstanceId>
Content-Type: application/json

{ ...existing start fields, executorId: <selected executor> }
```

At the controller's private listener, the verified stream establishes a Local principal and the start handler receives it. At the gateway, the verified local stream only admits requests to the gateway; `controllerCli.request` carries an allowlisted request to the controller, which derives the delegated-executor principal from the link. The gateway returns the controller's application response to the CLI.

Forwarded requests carry no URL and no public controller Host.
Executor onboarding and connection reveal therefore use an explicit saved
advertised URL or the controller's `GARCON_PUBLIC_URL` / `--public-url`; without
either they return a configuration error. Host-derived suggestions remain
available only to direct HTTP callers and are never persisted. Executor creation
without an advertised override fails before saving when the gateway cannot
resolve a public base.

Neither endpoint sends a bearer or trusts a header as proof of local authority. The generation preface is local to each verified stream, not a credential or RPC field. The executor secret remains private to the connector.

Application status codes, JSON bodies, and applicable `Retry-After` information survive the relay. Do not wrap successful application responses in a gateway-specific JSON object or translate typed domain errors to generic success/failure strings. Gateway and relay failures use explicit shared error codes in the ordinary HTTP error shape.

Transcript search uses the same controller query semantics in both paths:
punctuation-bearing identifiers match literally and case-insensitively, while
ordinary unquoted words retain lexical prefix matching. The gateway forwards
`--role` and `--snippets` (1–20, default 3) to the controller. The controller's
search workers apply the role filter before sampling matches.

Only a small header set is supported. Reconstruct JSON content headers, set `Cache-Control: no-store`, and propagate validated retry metadata where needed. Do not forward cookies, caller-supplied authorization, origin, host, proxy headers, redirects, compression negotiation, or arbitrary response headers. The CLI does not currently need conditional HTTP caching or an upgrade through this endpoint.

All private CLI application requests require the captured controller-instance header. Browser authentication remains independent; the header is a fence, not authentication. Neither gateway nor dispatcher may replace an old expected instance with the current one.

## Discovery And Endpoint Context

Verify the local endpoint and pin its generation separately from the controller generation behind it.

<a id="local-descriptor"></a>

### Local Endpoint

The controller, worker, and CLI share `--config-dir` / `GARCON_CONFIG_DIR`, defaulting to `~/.garcon`, with explicit flags overriding environment defaults. Workspace selectors configure only controller storage. The CLI learns the active workspace from authenticated context, including a null name for `--workspace-dir` controllers.

Unix paths are `<config-dir>/.ipc/cli.sock` and `<config-dir>/executor/.ipc/cli.sock`.
Keep the endpoint directory at 0700 and socket at 0600; check owner, type and
symlinks under the same trusted-parent assumption as the leases. Both sides
verify the effective peer UID on each stream. Paths over 103 bytes fail with an
explicit shorter-root diagnostic. On Windows the local named pipe is derived
from the user's SID, canonical config root and role. The server enforces an
owner-only DACL on every instance and rejects remote clients. The client
verifies ownership on the opened pipe handle.

Bind under the role's storage lease after initialization. On Unix a held
endpoint lock serializes pathname ownership; only the next legitimate holder
may reclaim a verified stale socket. Stop admission on shutdown, settle
admitted work through its usual owners, and remove only the node this process
bound. A failed controller endpoint fails startup; a failed worker gateway
leaves the worker running with its CLI role unavailable.

One controller and one executor can coexist at the same root. `auto` selects
only when exactly one endpoint is present; a stale or busy endpoint is not
absent. An explicit selector inspects only its own role. Failure never
redirects an invocation to the sibling. See [Connection Rules](../cli.md#connection-rules).
Children inherit the resolved root and explicit role, and generated hints and
ticket retry prefixes retain both. Neither a selector nor an endpoint generation
identifies a permanent workspace or replaces ticket-store or permission fences.

<a id="two-discovery-requests"></a>

### Context And Generation

After OS peer verification, the listener writes a fixed-size, versioned
preface containing its opaque local generation. On the first stream, the CLI
pins that generation and gets the current role and context with one HTTP
exchange on the private endpoint. The worker obtains the controller context
through the existing authorized `controllerCli.describe` RPC. Its forwarded
context fields remain:

```ts
interface CliContext {
  readonly serverInstanceId: string;
  readonly defaultExecutorId: string;
  readonly workspaceName: string | null;
}
```

For direct controller HTTP, `defaultExecutorId` is `local`. For a worker gateway, it is the authenticated originating executor. This is an execution default, not a visibility or authorization filter. It does not constrain list/search to that executor.

Controllers started with `--workspace-dir` have no workspace name. Report null in context and automation metadata, never their private path or an invented `default`. Preserve existing named-workspace output.

The gateway can prove its own identity while disconnected, but context
discovery must return unavailable rather than present stale cached controller
context. Reject discovery while the dispatcher is initializing, the executor is
not ready, CLI access is disabled, or the controller is quiescing.

Pin the selected endpoint, both generations, the default executor and workspace
for the invocation. Each new stream verifies the local generation on that
stream before writing HTTP bytes; that check does not call `controllerCli.describe`.
The controller-instance header still goes on every application request. A
recovery check may query live context again when needed, but never replaces the
captured identity. A new invocation or reconnection can establish a new handle;
it does not carry pending writes or their fences over.

## CLI Changes

The CLI needs context awareness, not WebSocket awareness:

| Concern | Required change |
| --- | --- |
| Discovery | Resolve the local role endpoint and fetch live CLI context on a verified stream. |
| HTTP client | Add the expected-controller header to application calls; preserve existing response parsing and distinguish bridge delivery errors. |
| Runtime verification | Compare controller generation, not only the stable local HTTP endpoint identity. |
| New execution and catalogs | Pass explicit executor identity derived from the operation's context. |
| Existing chat operations | Resolve catalogs and handoff defaults using the chat's owner/target executor, even through direct controller HTTP. |
| Automation output | Report the actual controller workspace and controller instance, not worker storage or gateway identity. |
| CLI command logic | Retain parsing, formatting, receipt polling, command IDs, stdin handling, and local output files. |

An entirely unmodified CLI is not a safe target: it would interpret the gateway lifetime as controller lifetime and can send a remote cwd to Local. Do not hide these issues behind a body-rewriting proxy. The small shared context contract removes the need for two implementations of each CLI command.

## Delegated Authority

Controller-owned CLI rules are Off, Read-only, Privileged, Admin or Custom.
Edit them from a remote executor's **Permissions** link under **Settings >
Server > Executors**. Off is the built-in default for a new executor and
disables executor administration. **Defaults** in the same settings sets what
new executors receive. Read-only allows chat metadata, transcripts, ticket
reads and schedule reads. Privileged allows every action except Workspace
maintenance and turns executor administration off. Admin allows every action.
Custom sets each action to Allow or Deny. Each choice is combined with a scope
of **This executor only**, **Direct access to other executors** or **All
executors with shared search**, and Custom defaults to this executor only. On
the wire the scope is `this-executor` or `all-executors`, and the
`workspace_read` rule is allowed only for **All executors with shared search**.
Administration remains a separate switch and defaults off. Legacy settings
without explicit rules read a missing or false `allowControllerCli` as Off and
true as every action allowed on all executors, and an explicit saved policy
takes precedence over that flag. Grant changes
neither require idleness nor replace the connector. Only the controller operator
may change grants, and no CLI route can change another executor's grants or its
own. Local uses the controller's verified private operator CLI and has no
remote policy or administration switch.

Chat catalogs and filtered search restrict candidates before computing totals
or coverage. Cross-executor pages require the scope **All executors with
shared search**. Legacy unscoped transcript and schedule collections have the
same requirement, and the call is denied otherwise. Existing-chat operations
check the current executor binding against the authenticated origin, including
fork sources, parents, and handoff destinations. A nested operation needs its
own grant even when its enclosing HTTP operation is allowlisted. An
unavailable or unconfirmed policy denies and never falls back to Local or the
previous grant.

Renaming, pinning, archiving, tag updates/recovery, and changing delegation
parents require both chat metadata and maintenance. The current parent and any
new parent must also be in scope when changing a relationship.

Every reverse call checks the current executor entry, link/session ownership, readiness, CLI grant, and controller lifecycle before dispatch. Use `integrationId: ''` for this executor-level reverse service; do not treat it as an individual provider facet. Install the dispatcher only after its application dependencies exist, without making remote connection readiness block startup.

Introduce an explicit delegated-executor principal with stable executor-based authority. Never authenticate a forwarded request using `LOCAL_SERVER_PRINCIPAL`, a fabricated human username, or caller-supplied identity. Executor labels are mutable presentation, not authority keys. Shared principal/actor validation and consumers such as ticket attribution must represent this origin honestly and retain their existing author/edit rules. Supplied `--parent` and `--from-chat` values remain declared relations or attribution, not observed provider provenance.

Tickets gain explicit UUID-based executor actor and executor owner variants. A claim without `--from-chat` belongs to the executor; declared chat ownership remains supported. Update validation, owner keys/filters, CLI formatting, and UI presentation. Labels do not enter fingerprints or comment-edit authority. Durable retries deduplicate only from the same origin; retry hints must preserve the runtime selector and warn against switching to Local or another executor. Older builds cannot read executor-attributed tickets; no dual format is required.

User ticket owners use `{kind:'user', ownerKey:string}` and CLI selectors
`user:<ownerKey>`. This key is immutable, initially the original account username;
login renames never change it. Historical actor usernames remain attribution,
not assignment or retry authority. Protocol revision 26 carries this DTO in both
forwarding directions. Account username/password endpoints are controller-browser
only and remain excluded from the CLI allowlist.

Changing or revoking CLI access does not replace the connector or terminate PTYs/agents. It invalidates an executor/session authorization lease and cancels bridge waits best effort. Revoke/re-enable cannot authorize late completion under the old lease. Already accepted work is not rolled back. Check current entry configuration, verified readiness, exact RPC backing, and quiescence on each call, not captured connector configuration. Capture these checks with the original lease and cancellation signal in a per-call RPC reply guard, including context discovery. Run that guard synchronously immediately before enqueue; validation at handler completion alone leaves a promise-continuation race.

This is an OS-account trust boundary, not isolation between processes using
that account. The private endpoint and peer checks do not identify which agent
issued a shell command. The web listener cannot acquire Local CLI authority.

Per-chat restrictions would require authenticated run/session context and new delegation policy, especially for shared provider processes and surviving terminals. They are not implemented by trusting a `chatId` argument or inferring it from cwd. Keep that larger model out of this bridge.

## Reverse RPC Contract

Add an explicit typed reverse-service family to the existing protocol:

```text
controllerCli.describe() -> live CliContext
controllerCli.request({ expectedServerInstanceId, http })
  -> { status, body, retryAfter? }
```

`http` carries an enumerated method/path operation, ordered query pairs, and a JSON body, not an arbitrary URL or executable operation. The CLI and raw application handlers retain the existing typed DTOs and runtime parsers; the relay independently validates its narrower authority envelope, including explicit executor targets and the restricted settings patch. Do not duplicate all application parsers inside the gateway. Preserve repeated query values and their order rather than collapsing them into a single-value object.

The normal `ExecutorRpc` envelope supplies the RPC UUID, request/result/error/cancel frames, and transport correlation. Existing `clientRequestId`, `clientMessageId`, turn IDs, and ticket operation identities stay inside the application body unchanged. They are not replaced by the RPC UUID or message ordinal.

The gateway authenticates and bounds the local request, validates its allowed method/path and envelope, then captures one RPC backing. The controller independently validates the envelope and operation, checks the expected controller generation, creates the principal, and invokes the operation's shared route handler with a forwarded `RouteRequest` and an `HttpRouteContext`. The forwarded request holds the filled operation path, the ordered query pairs, the decoded JSON body and the cancellation signal; handlers read them through the same accessors as a direct HTTP request. No URL is built and no request-selected host is fetched. An operation whose route has no shared handler counts as unregistered: the dispatcher answers 503 `CLI_CONTROLLER_UNAVAILABLE` and the private listener answers an empty 404.

Reuse the existing route/domain implementation and shared error translation. Extract only the narrow invocation/error-handling helper needed to avoid duplicating middleware behavior. Do not call the controller's listener with a privileged bearer token. HTTP compression and socket idle-timeout handling belong to the real outer HTTP boundary; a forwarded request has neither.

Return finite JSON application responses, including confirmed domain failures. Normalize malformed JSON and uncaught errors consistently with direct HTTP. Unknown paths/methods, unsupported content types, unexpected envelopes, and oversized inputs fail before application dispatch. Do not forward upgrades, arbitrary streams, static assets, or raw filesystem responses.

Dispatch is concurrent and asynchronous. A start or catalog request can require a controller-to-worker RPC while its worker-to-controller request is pending. Do not hold a connection-wide mutex across either call, block the event loop waiting for a response, or serialize all CLI traffic behind a long-running command.

## Forwarding Allowlist

`CLI_OPERATIONS` in `crates/garcon-link/src/cli_protocol.rs` is the authoritative
method/path registry. `crates/garcon-composition-tests/tests/remote_client/cli_allowlist.rs`
checks it against the HTTP operations emitted by the client. Every entry declares
its lane, mutation semantics, deadline, target check, and required grants. Additions
require explicit contract and authorization tests; a route prefix never grants
access to all routes beneath it.

`POST /api/v1/chats/catalog`, `POST /api/v1/chats/search-page`, and
`POST /api/v1/chats/read-window` carry one typed request for a bounded catalog page,
filtered search page, or view-fenced transcript window. For executor-scoped
catalog and search pages, the controller checks the ownership of each returned
chat, including failed searches, through delivery. Changes to other chats do
not invalidate the reply. Each uses the Bulk lane
and short pool, with a 30-second deadline and a 64 KiB application body limit
inside the normal transport bounds. These calls do not evaluate scripts. The
private controller listener and gateway use the same route. The browser's full
chat list (`GET /api/v1/chats`) and transcript page (`GET /api/v1/chats/messages`)
are not CLI operations: the private controller listener answers 404 and the
gateway refuses them with `CLI_ACCESS_DENIED` without forwarding. Browser search
and history contracts remain unchanged. The browser chat list keeps its chat
fields and adds the required `workflowRuns` summaries, `sidebarOrder` and the
`workflowRunsAvailable` flag. All three are browser-only data that no CLI
operation returns.

Ordinary workspace CLI access covers chat commands, catalogs, search, metadata,
tickets, scheduled prompts, and redacted executor listing. Executor administration, connection
credential reveal, and provider assignment operations additionally require the
separate default-off `allowExecutorManagement` grant. Provider credential
administration, authentication/account routes, and Files/Git/Terminal APIs remain
excluded. `PUT app/settings` accepts only the exact transcript-search-enabled
boolean patch. Broad endpoint allowlisting never replaces nested payload validation.

The delegated settings read returns execution defaults only. A transcript-search
toggle returns only the resulting search setting and settings version. The full
preamble catalog requires the scope **All executors with shared search**. Turn
receipts retain their status and correlation IDs without Transcripts, but not
agent output.

For `start` and `start-async`, the executor gateway forwards the same
`POST /api/v1/chats/start` body as the controller's private listener accepts.
Repeated `--preamble` values travel in `orderedPreambleIds` in argument order.
Each UUID may occur once, bare for text or the default script group, or
qualified as `uuid:group` for a named script group. The controller resolves
the selection against the installed catalog and target scope. Omission
uses server defaults and `--no-preamble` sends an empty array.

For [whole-command resume requirements](../cli.md#asynchronous-delivery-and-steering),
combine the snapshot grants (Chat metadata and Transcripts) with Run
(Execution) and, for Steer or receipt polling, Control. A successful Run
does not guarantee access to its receipt.

Forwarded starts must identify as CLI starts. A forwarded direct Run requires
`Execution` and inherits the chat's saved permission mode unless the request
sets `permissionFallbackPolicy: "require-explicit-bypass"` (as synchronous
`resume` does). When that policy denies inherited bypass while execution is
already owned, a fresh direct Run reports `SESSION_BUSY` so the caller sees
busy state before bypass denial. Forwarded Steer requires Control and cannot
request `whenTurnUnavailable: "queue"`, even with Execution or Full access.
The controller denies that option before dispatch, independently of the chat's
current turn state. Structured question replies are not forwarded. Adding tags
to an existing chat during a run requires Chat Metadata and Maintenance in
addition to the run's grants.

CLI tag replacement uses `GET chats/tags` for durability recovery and
`PUT chats/tags` for an atomic desired-state write. Browser optimistic PATCH is
not forwarded. Title writes are bounded to 4 KiB UTF-8 at the common parser and
persistence boundary; legacy oversized values remain readable but can still
exceed reply bounds until renamed. Protocol revision 12 requires matched
controller and worker builds for these forwarded-contract changes.

Delegation parent editing forwards exactly `PUT /api/v1/chats/parent`, using bulk,
the short pool, a 30-second deadline, and ordinary workspace CLI authority
(`mutation:true`, `management:false`). The controller owns the relation; the
origin executor does not restrict either chat's executor. The desired-state
setter reconciles earlier uncertain persistence inline and is never automatically
retried. It edits only `parentChatId`, including on fork/handoff chats; immutable
`lineage` remains separate and grants no delegation authority. Revision 45 changes
chat-list and command projections to those two fields, and the setter reply to a
scalar `parentChatId`. Fork acknowledgement correlation uses lineage, not the
mutable parent. CLI automation schema 2 makes the same split. Matched controller,
worker, CLI, and browser builds are required.

Ticket project inference is implemented on the selected executor at current HEAD. Send the context default executor with the CLI directory and reuse that resolver. Do not expand commands merely because their browser APIs exist.

Schedule management forwards exactly `GET`, `POST`, `PUT`, and `DELETE`
`/api/v1/scheduled-prompts`, plus `PUT /api/v1/scheduled-prompts/enabled`.
All five use bulk, the short pool, a 30-second deadline, and ordinary workspace
CLI authority (`management:false`). GET is classified as a read despite its
idempotent missed-occurrence housekeeping. `/in` and `/reorder` remain excluded.
POST/PUT new-chat definitions must carry an explicit valid nested
`scheduledPrompt.target.executorId`, including `local`; neither gateway nor
dispatcher substitutes a default. Protocol revision 35 requires matching builds.
POST returns `{success:true, scheduledPrompt, snapshot}` with the created record
and snapshot captured under the same scheduler lock. Other mutations retain
`{success:true, snapshot}`. No storage migration is needed.

Schedule mutations use collection-wide revision checks and no automatic retries
or gateway replay. Full snapshots retain the 8 MiB reply bound; an oversized
mutation acknowledgement is an unknown outcome, not proof of rejection. History
is only the latest 200 process-local dispatch outcomes. See
[Scheduled Prompts](../cli.md#scheduled-prompts) for inputs and recovery rules.
The [Python evaluator](../cli.md#python-evaluator) runs in a private child of the controller or executor. The host handles `--licenses` locally. CLI forwarding grants no script permissions and exposes no evaluator endpoint.

The published workflow schedule preview, update preview, enrollment and update routes are browser-only and are not forwarded. The existing enable route requires active browser authority to re-enable a workflow grant. CLI reads can still report those schedules and their workflow run IDs. CLI forwarding and protocol revision are unchanged.

Browser automation forwards exactly `GET`, `POST`, and `DELETE`
`/api/v1/browser/tabs` plus `POST /api/v1/browser/tabs/navigate`, `/control`,
`/dialog`, and `/automate`, with ordinary workspace CLI authority
(`management:false`) on bulk. All seven operations require the `Execution`
grant and use the `Targeted` check. Under the scope **This executor only**, the
dispatcher rejects any target other than the authenticated originating
executor.
The list is a short-pool read. Close, control,
and dialog are short-pool mutations with a 30-second deadline. Open, navigate,
and automate are long-pool mutations with a 120-second deadline, because they
can launch Chromium, wait for a page or a 30-second agent wait, and return
screenshots of several MiB as base64 JSON within the 8 MiB reply bound. Both
gateway and dispatcher require an explicit valid `executorId`, as the only
query pair of the list and in every other body, so an omitted target can never
mean Local. Every forwarded or direct CLI request acts as an agent: the
controller attaches its site policy and the executor enforces it.
`/api/v1/browser/policy` and the viewer's watch and input traffic remain
excluded, so an agent cannot change the policy that governs it. Actions are
never retried; an oversized or lost reply is an unknown outcome.

The controller projects tab records for both CLI paths to `tabId`, `holder`
and nullable `dialogId` before serialization, including on release. User-held
tabs never expose a dialog ID. The executor checks the document and dialog
origins on agent lists. A mutation reply keeps its ID only when a fresh list
confirms the same runtime, tab and opening. Unconfirmed IDs are omitted as
null without failing the mutation. Browser errors preserve their status,
code and retryability without forwarding page-specific diagnostics.
Authorized automation results remain separate.
`browser dialog <tab-id> accept|dismiss --dialog-id <id> [--text <text>]`
forwards the exact nonblank `dialogId` from `browser tabs --json`. Stale
IDs fail before dispatch. Preserve `BROWSER_ACTION_PARTIAL` (422,
`retryable:false`): a page mutation may have occurred, so the CLI warns the
caller to inspect the tab before retrying. Browser commands require controller and
executor builds with the same package version and the same value of
`EXECUTOR_PROTOCOL_REVISION`.

## Execution Targeting

Origin and target are different identities. Origin is derived from the authenticated worker link and determines CLI authority. Target is a validated executor or existing chat selected by the operation.

| Operation | Target rule |
| --- | --- |
| New `start` / `start-async` | Use explicit `--executor` or `context.defaultExecutorId`. Cross-executor starts require an absolute target-local cwd; otherwise resolve cwd where the CLI runs. Validate through the target executor's project service. |
| Standalone agent/model catalog | Use explicit `--executor` or the context default executor. Provider endpoint definitions remain controller-owned; discovery executes on the selected executor. |
| Native-session lookup | Include explicit `--executor` or the context default executor to avoid same-native-ID ambiguity across hosts. |
| Existing-chat resume/settings selection | Use the already-fetched snapshot's durable executor/agent/epoch and that executor's catalog. Do not fetch the full chat list or use the HTTP endpoint's default. |
| Agent handoff without an executor override | Preserve the existing chat executor and use its destination-agent catalog. Do not move execution just because the CLI ran on another worker. |
| Fork/fork-run | Keep the source-chat executor and existing fork/handoff semantics. |
| Read/search/status/wait/stop | Keep the explicit chat identity and existing ownership/control fences; no caller-executor filter or retargeting. |
| Export/handoff output file | Write where the CLI runs, never on the controller by interpreting the requested output path remotely. |
| Ticket project inference | Send the context default executor and CLI directory to the existing resolver. |
| New-chat schedule create/update | Require an explicit executor and absolute target-local project path in the JSON definition. Preserve path bytes; the selected executor validates readiness, modes, and project scope. No origin-derived defaults. |
| Existing-chat schedules | Use the saved chat's executor and current confirmed cwd; retain literal selection guards on same-chat edits. |
| Schedule list/show/history/enable/disable/delete | Controller-side operations, available without target readiness. The gateway origin still needs a healthy authorized connection. |
| Browser tabs | Use explicit `--executor` or the context default executor. Resolve relative upload paths against the CLI's cwd only when the target is that default; another executor's paths must be absolute and are sent unchanged. Write screenshots where the CLI runs. |

Require explicit executor fields for bridged executor-sensitive requests where omission would otherwise mean Local. Do not repair them by blindly rewriting every executor or path at the gateway. The context default is not an authorization ceiling: an existing chat may legitimately belong to another executor. New cross-executor selection flags are not required to make this bridge useful.

For starts and agent handoffs, the CLI checks inherited reasoning effort
against the target catalog's resolved model before submission, just as on
the direct controller path. It sends `none` for incompatible inherited
Persistent effort. Explicit effort is not replaced; the gateway relays the
controller's response unchanged.

Preserve existing ownership epochs, transcript-view checks, permission occurrence/control IDs, and stale-result handling. After an awaited chat lookup, a changed owner may require fresh selection or typed rejection; a matching agent name or filesystem path does not identify the same executor. Use portable executor paths at the shared boundary without applying controller-native path resolution to worker paths.

Revision 117 adds optional queue-entry owners to forwarded chat snapshots. These
describe future turns and do not change how the CLI selects the current chat
owner. Queue writes remain outside the executor CLI allowlist.

Catalog-dependent ordinary runs need an optional expected ownership epoch. Include it in the command fingerprint and check it under the existing chat mutation lock, after exact-command replay lookup. This prevents same-agent cross-executor handoffs from applying settings selected from the previous executor. Minimal resumes still use atomic server-side selection; handoffs retain their existing epoch fence.

## Process And Connection Lifetimes

Construct the gateway beside `TerminalRuntime` in the worker's process scope. Prepare it before launching provider and PTY children. Replace only the active session binding inside `link.onSession`; replacing the link does not stop the private listener or rotate its local generation.

Inherit the config root and explicit role, not a captured endpoint or controller generation. A long-lived shell then discovers its role's current process each time it starts a new CLI. Clear inherited workspace variables before installing worker context. Verify inheritance through each provider's environment construction and the PTY spawn path; do not introduce provider imports into core.

Bind the gateway to the authenticated stable executor relationship. A changed executor identity is not an ordinary controller restart: refuse to silently repoint retained shells at that different relationship. Explicit re-enrollment is separate from reconnect. Independent workers on a host use separate config roots and gateways.

| Event | Behavior |
| --- | --- |
| Worker starts before its controller | Gateway exists, context/application calls report unavailable, and process startup remains non-blocking. |
| Private gateway startup fails | Warn and continue serving the executor. Inherited `GARCON_RUNTIME=executor` keeps CLI calls on that role, which reports unavailable rather than selecting the controller. |
| Any physical disconnect | Retire the RPC session and reject sent calls without confirmed replies as uncertain. Unsent calls fail definitively. No replay or resumption. |
| Fresh connection | New requests can use its authorized backing; old calls never migrate. Keep process-owned providers, local gateway, and PTYs. |
| Controller restarts | Existing invocations retain the old `serverInstanceId` and fail their fence. Fresh invocations discover the new instance. No execution state is recovered by this gateway. |
| CLI process exits or aborts its HTTP request | Close the wait and request best-effort cancellation. Keep unsettled handler work accounted for; do not infer Stop or rollback. |
| CLI permission revoked | Invalidate its authorization lease and close admissions without stopping other services. |
| Worker process exits | Stop the local gateway and retire its endpoint generation. Ordinary worker shutdown still owns PTY cleanup. |

Distinguish endpoint process identity, controller `serverInstanceId`, configured executor UUID, logical RPC session, and application command identity. Neither worker `runtimeId` nor provider-serving `instanceId` can substitute for the controller command-ledger generation.

## Delivery And Restart Fencing

The worker and controller can restart independently. Every forwarded request,
including reads and polling, must carry the invocation's expected controller
`serverInstanceId`, checked at controller dispatch. A previous context check
is not sufficient. A worker replacement instead changes the local generation;
the old client refuses before writing HTTP to that stream.

Use explicit bridge outcomes in the standard error envelope, with names such as `CLI_CONTROLLER_UNAVAILABLE`, `CLI_CONTROLLER_CHANGED`, `CLI_ACCESS_DENIED`, `CLI_SERVICE_BUSY`, `CLI_REQUEST_TOO_LARGE`, `CLI_RESULT_TOO_LARGE`, and `CLI_OUTCOME_UNKNOWN`. Final names belong in the shared error-code contract. The CLI must recognize definite admission/restart rejections instead of treating every 5xx bridge error as an ambiguous mutation.

Status/classification: CHANGED is 409, ACCESS_DENIED 403, size failures 413, UNAVAILABLE/BUSY 503 retryable without mutation dispatch, and OUTCOME_UNKNOWN 503 with possible dispatch. Classify unknown outcomes like transport loss before operation-specific rules, including steer. A later definitive rejection must not erase uncertainty from an earlier attempt. Controller changes and access loss stop recovery; ticket retries remain explicit. Redial backoff, up to 30 seconds between attempts, may outlast existing CLI retries, which must fail honestly rather than silently expand.

| Observation | Required handling |
| --- | --- |
| Rejected before forwarding or controller dispatch | Definitive no-dispatch error; no hidden queue or automatic relocation. |
| Complete validated application response | Preserve its status/body, including application-specific partial success or error semantics. |
| Link/cancellation/deadline loss after possible dispatch | Report uncertainty unless a definitive application result exists. Do not describe this as an operation that never ran. |
| Reconnect | Old requests remain uncertain; there is no gateway resend. Only existing application-ID recovery can submit a new RPC after generation verification. |
| CLI contract permits exact submission recovery | Keep the same application IDs/body and verify the same controller generation; perform the dispatch-time fence on every attempt. |
| Controller generation changes | Stop recovery for that invocation. Do not replay process-ephemeral commands into the new controller. |

The gateway has no application retry loop. Preserve current differences: correlated start/run/steer/control submissions have specific same-controller recovery, plain fork has an uncertain-outcome path, and ticket mutations have their own explicit durable retry contract without automatic CLI resubmission. Do not add a blanket ban or blanket retry that overrides these contracts.

Receipt polling remains in the CLI. Waiting for a turn does not reserve one reverse RPC for the turn's lifetime. Aborting a wait does not stop the agent; explicit Stop remains a separate command. Existing controller queues and command ledgers remain process-ephemeral, with the current durable ticket-operation exception unchanged.

## Bounds, Results, And Deadlines

Use one bounded inline reply, matching the current transport. Do not restore deleted Files/Git transfers or introduce CLI result handles. Starting limits, subject to resource-bounded tests:

- One MiB encoded bulk request including envelope; primary uses 64 KiB. Retain smaller domain limits.
- Eight MiB encoded bulk reply including envelope, below the 16 MiB application-frame ceiling; primary uses 64 KiB.
- Refuse bulk CLI replies when queued bytes plus reply exceed eight MiB, leaving capacity for other traffic. Replies at or below 64 KiB use the ordinary shared queue budget so small mutation acknowledgments are not needlessly replaced with uncertainty. Return a small busy error for rejected bulk reads or unknown outcome for potentially committed mutations. Generic RPC reply admission also falls back to a small uncertain error instead of blindly overflowing the queue.
- Separate per-executor admission pools with primary reservations as specified above. Long forks must not occupy every polling slot. This is fail-fast admission, not priority scheduling.
- Bound gateway HTTP concurrency and response-drain lifetimes, including slow readers.

Keep reverse credential resolution and controller-to-worker callbacks independent of CLI admission. A canceled wait does not release the reservation for an unsettled handler/producer, including across session replacement. After confirmed acceptance, agent execution belongs to existing controller admission, not a bridge slot held for the whole turn.

Full chat lists and exports can exceed the cap. Fail explicitly, never truncate JSON or change export contents, watermark semantics, or privacy rules. Existing handlers may materialize complete results before encoding; limit concurrent producers. This stage does not claim a hard bound on every transient allocation or introduce a second bounded export pipeline. The [transcript-ledger design](../transcript-ledger-v5-design.md) remains authoritative.

If a mutation may have committed but its reply cannot be delivered or validated, report uncertainty, not a safely retryable size/admission rejection. Return known receipts where their contracts permit.

The trusted operation registry supplies deadlines: ordinary calls 30 seconds; export/handoff artifacts 120 seconds; a run with agent handoff ten minutes; existing fork/fork-run/search-maintenance calls no deadline. Add explicit `timeoutMs: null` RPC support with no timer, not Infinity or an overflowing timer. Propagate HTTP abort best effort. No-deadline calls still obey authorization, admission, and session lifetime.

The gateway owns real HTTP idle-timeout policy; synthetic controller requests have no socket to extend. Cancellation never implies rollback or agent Stop. Release unsettled-work reservations on settlement.

Use explicit HTTP response-drain accounting, not Bun's `pendingRequests` counter: that counter can fall before a slow client has consumed a buffered response. The gateway uses Executor-compatible HTTP response close events, bounded writes with backpressure, a 16-response budget, a 32-connection ceiling, and a 30-second idle drain timeout. Bulk reply admission runs synchronously at RPC publication so simultaneous completions cannot each consume the same available queue capacity.

Large CLI replies cannot occupy primary's socket queue. A bulk disconnect leaves
primary controls usable but ends sent session-class CLI calls without replay;
mutations may have unknown outcomes. Same-lane cancellation cannot overtake a
large frame already being sent. Primary loss fences both lanes.

## Implementation Boundaries

1. Extend shared runtime discovery/context and expected-controller fencing for direct HTTP first. Make `GarconClient` context-aware while preserving existing CLI behavior and tests.
2. Make CLI executor selection explicit for starts, catalogs, native lookup, and existing-chat operations. Keep transport selection out of command semantics.
3. Define the typed CLI HTTP allowlist, controller dispatcher, delegated-executor principal, and explicit executor permission. Reuse existing handlers and error contracts; deny unregistered routes by default.
4. Keep the gateway process-owned, with inline bounds, cancellation and session fencing; bind the private endpoint under the role's lease.
5. Wire provider/PTY discovery, executor-editor permission, public worker startup, and deterministic cross-boundary acceptance. Remove the deliberate CLI-unavailable setup only when the new fail-closed context is installed.

The implementation must not copy all routes into the worker, introduce a general process service, or add per-command remote implementations. Frontend work covers the executor permission and honest ticket actor/owner presentation. Existing ticket project inference is reused.

## Verification Criteria

Documentation is not implementation verification. Required coverage includes:

- Contract parity: the same CLI commands against direct controller HTTP and the gateway preserve paths, body DTOs, status, errors, relevant retry metadata, and output. A registry test accounts for every HTTP operation emitted by `GarconClient`.
- Discovery: owner and peer checks, malicious paths/pipe names, stale nodes, conflicting selectors, unavailable gateway, correct controller workspace output, multiple workers on one host, and no fallback. Exercise peer rejection on both ends on real Linux, macOS and native Windows, including two Windows account SIDs.
- Authorization: opt-in disabled/enabled/revoked, stale executor/session, forged origin/principal, unregistered route, arbitrary settings patch, and invalid JSON/content type. The public web listener cannot grant CLI Local authority. Declared chat attribution never becomes observed authority.
- Generation fencing: replace the controller and worker independently in both dial directions, between context and dispatch and during recovery. A replacement local endpoint receives no old HTTP bytes; a surviving gateway does not authorize an old request against a new controller. New commands from a retained PTY can discover it afterward.
- Targeting: Local plus workers with identical cwd/native-session fixtures; worker-local start, same-executor child creation, existing-chat operations on another executor, executor-correct resume/handoff catalogs, and controller-local CLI use with remote existing chats.
- Duplex behavior: a gateway request requiring a callback into the same worker, with credential resolution and producer traffic active; no connection-wide deadlock or starvation caused by CLI serialization.
- Delivery: disconnect before dispatch and after acceptance, fresh sessions, exact-ID recovery, cancellation, and uncertain fork/mutation outcomes. A later definite rejection cannot erase earlier uncertainty. Test ticket explicit retries with the same versus different executor authority; no gateway replay.
- Bounds: escaped JSON, oversized export/list, queue pressure, slow HTTP readers, separate long/short admission, and finite/no-deadline cancellation. Repeated cancellation/session replacement cannot admit unbounded unsettled work.
- Public worker integration in both connection directions, with CLI processes actually spawned from a remote PTY and provider tool execution. Retain the shell across controller restart and long disconnects without retaining an old CLI request's authority.
- Provider sandbox reachability: probe the private endpoint with inherited root and role under supported provider policies. Document verified losses without widening those policies.
- Paired-lane load: hold bulk exports, Files, Git, and history while primary controls, PTYs, and turns progress. Verify grants and publication across lane replacement, with explicit mutation uncertainty.

Use synthetic fixtures, isolated roots, scripted providers, and held-promise/transport interleavings. No paid/live-provider calls. Run repository checks/tests, relevant real-process/browser gates, and a timed fresh server startup. Design documents must not be committed.

## Decision Boundaries

The same-path HTTP gateway uses paired executor Noise lanes, explicit workspace-level executor permission, and a context-aware CLI. The socket or pipe replaces only the local hop. It adds no route, capability, lane or framing change to the encrypted link.

Workspace-wide permission is explicit opt-in. Inline caps and no CLI replay follow the current transport contract. Exact admission tuning can change with tests. Full unbounded exports and mutually untrusted per-chat workloads require separate scope discussion. Verify the support matrix before claiming sandboxed-provider parity.

## Provider Reachability

Environment inheritance is necessary but does not grant sandbox access. The
caller must be the endpoint's OS account and be able to reach it under the
provider's current policy. A working loopback connection is not evidence of
socket reachability.

| Caller policy | Gateway support |
| --- | --- |
| Worker PTY under the worker OS account | Uses the private endpoint selected by inherited root and role. |
| Claude Bash with a user-approved command | Test with the pinned CLI and scripted model; approval alone does not override OS or sandbox checks. |
| Codex `workspace-write`, `networkAccess: false` on Linux | Verify with a sandboxed child using the actual endpoint path; do not infer socket support from the historical loopback result. |
| Codex with an independently selected network-capable policy | Verify reachability separately. The gateway does not select or broaden that policy. |
| Other provider sandboxes or managed network proxies | Environment inheritance alone; no reachability guarantee. |

Upstream evidence is pinned to Codex `rust-v0.156.0`, commit `fe74a774532af67b5a4a3dec03ce9469e17f89af`: the [workspace sandbox contract](https://github.com/openai/codex/blob/fe74a774532af67b5a4a3dec03ce9469e17f89af/codex-rs/protocol/src/protocol.rs#L1095-L1111) has a broad network boolean, not a host/port exception; [Linux isolation](https://github.com/openai/codex/blob/fe74a774532af67b5a4a3dec03ce9469e17f89af/codex-rs/linux-sandbox/README.md#L81-L89) and [seccomp restrictions](https://github.com/openai/codex/blob/fe74a774532af67b5a4a3dec03ce9469e17f89af/codex-rs/linux-sandbox/src/landlock.rs#L201-L231) prevent direct loopback access. The [managed proxy](https://github.com/openai/codex/blob/fe74a774532af67b5a4a3dec03ce9469e17f89af/codex-rs/network-proxy/README.md#L20-L65) is a separate configured route, not a narrow exception to that boolean. Supporting it or Unix-domain IPC requires separate policy and filesystem-access verification.

## Verification Record

These are historical results for the original TCP gateway. They do not
establish IPC peer verification, Windows account isolation or restart fencing.

- `bun run check` passed, including zero Svelte errors or warnings. Server and integration type checks passed again after the final test-only follow-up.
- The full root `bun run test` passed, including all server/provider tests, 594 CLI tests, and 6,713 web tests across 588 files. The final test-only follow-up also passed its focused 23-test worker/gateway/dispatcher run.
- `bun run build` passed. The built-SPA Lightpanda grant/revoke test passed without replacing the worker instance.
- Public-worker acceptance passed in both connection directions, including retained PTYs across controller restart, executor-scoped ticket retries, owning-executor model selection, permission-approved scripted Claude execution, and gateway failure without Local fallback. The direct-controller CLI/ticket subset passed all 25 tests using the repository's 30-second integration timeout.
- A fresh isolated `bun run start --port 0` listened on `0.0.0.0` and shut down under the test timeout. Existing servers were left untouched.
- Both reviewers confirmed the publication, small-reply admission, and optional-gateway startup fixes. Their final coverage request is included in `ce725e1d5`.
- No paid/live-provider tests or simultaneous Files/Git/PTY/CLI latency benchmark were run. Deterministic shared-channel pressure and real duplex workflows are covered; they do not establish traffic isolation.

Implementation commits exclude this document and all other design documents.
