# Credential Store Design

**Status:** Slices 1-5 (permanent credentials) implemented; slices 6-11 (one-time secret requests) proposed  
**Target:** `credential-store`  
**Garcon baseline:** `02a1e6713208ccc1655c133b5e076bc08f876520`

## 1. Decision

Garcon will have two credential lifetimes, with separate storage and authorization mechanisms.

| | Permanent credentials | One-time credentials |
|---|---|---|
| Owner | Controller, `garcon-stores` | Controller, `garcon-execution` |
| Storage | Private, immutable credential files | Bounded process memory |
| Identity | Server-generated credential generation bound to a settings slot | Random, single-use reference bound to an active execution |
| Survives controller restart | Yes | No |
| Browser reads | Presence and configuration metadata only | Request status only |
| Agent access | Existing authorized provider credential resolution | Explicit secret-request tool and authorized consumer |
| Executor access | On-demand, subject to profile assignment and revision | One successful consumption by the original execution |
| Deletion | After durable replacement or removal of the owning configuration | Before transferring the value to the consumer |

The two tiers share private-filesystem primitives, sensitive-value handling, validation conventions and security tests. They do **not** share a general key-value API.

The permanent store is not an agent-accessible vault. The one-time store is not a way to modify permanent settings.

### V1 scope

Implement:

1. Permanent storage for custom provider API keys, custom provider header values and the Telegram bot token.
2. Strict write-only browser settings contracts, including removal of browser-side executor connection-secret revelation.
3. A provider-neutral secret-request capability, with Codex as its first integration.
4. A browser secret-request card using the existing permission lifecycle and transient feed.
5. Two delivery modes:
   - `ref`: an opaque, single-use reference for a constrained tool that tests a replacement key against the chat's current custom provider endpoint.
   - `file`: immediate delivery into an owner-only, short-lived file on the requesting executor.
6. Managed Local and both remote executor connection directions.

Explicitly defer:

- External secret-provider drivers such as 1Password.
- A general user-managed secret catalog.
- Arbitrary MCP server and environment-variable configuration.
- Secret injection into arbitrary shell commands through Garcon.
- A general `garcon-cli secret` command.
- Multi-field secret requests, permanent storage from a chat and pasted-secret detection.

The most important scope decision is that **an authenticated executor or CLI process is not an authenticated chat**. The first agent-facing implementation must use a native tool call whose owning integration can establish the concrete chat and run. A CLI command accepting `--chat-id` would not establish that authority.

## 2. Architectural constraints

This design follows:

- [Rust workspace ownership](rust/MAP.md) and [Rust engineering rules](rust/RULES.md).
- [ADR-022, ADR-033, ADR-034, ADR-035 and ADR-037](rust/DECISIONS.md).
- [Event-loop and storage boundaries](rust/EVENT-LOOP.md).
- [Server structure](file-structure.md).
- [Executor transport](executor/transport.md).
- [Custom provider ownership and credential release](providers.md).
- [CLI behavior](cli.md) and [executor CLI authority](executor/cli.md).
- [Security notes](security.md).
- [Transcript Ledger V5](transcript-ledger-v5-design.md), especially sections 5, 6, 8, 9, 11 and 15.

The governing rules are:

- Rust is the behavioral authority.
- Controller-owned settings stay on the controller.
- Executor-owned processes, paths and files stay on the selected executor.
- Execution state is ephemeral. Restart never recovers pending inputs, command acceptance records, secret requests or unused references.
- The transcript ledger is an append-only record of what happened, not an execution-state recovery mechanism.
- The existing permission-response capability establishes authority over a pending request.
- The browser is a presentation and input surface, not a credential database.
- Local is a managed worker using the same executor contract as a remote worker.
- Secret handling must not introduce synchronous filesystem access on either event loop.

## 3. Existing behavior and required changes

### 3.1 Provider profiles

Garcon already has the correct policy boundary for permanent provider credentials.

- [`crates/garcon-stores/src/api_providers/store.rs:43-128`](../crates/garcon-stores/src/api_providers/store.rs#L43-L128) owns stored profiles and their catalog projection.
- [`store.rs:201-234`](../crates/garcon-stores/src/api_providers/store.rs#L201-L234) opens `<config-dir>/api-providers.json`.
- [`store.rs:279-395`](../crates/garcon-stores/src/api_providers/store.rs#L279-L395) creates and updates profiles, including their configuration revision.
- [`store.rs:468-498`](../crates/garcon-stores/src/api_providers/store.rs#L468-L498) handles key replacement and clearing.
- [`store.rs:588-631`](../crates/garcon-stores/src/api_providers/store.rs#L588-L631) reads stored API keys and headers.
- [`store.rs:772-787`](../crates/garcon-stores/src/api_providers/store.rs#L772-L787) generates a key label containing the first and last four characters of longer keys.
- [`crates/garcon-stores/src/api_providers/service.rs:60-92`](../crates/garcon-stores/src/api_providers/service.rs#L60-L92) produces browser management, editor and catalog projections.

The browser does not ordinarily receive the full stored API key. However, the key is embedded in the provider configuration file, is cloned with stored profile snapshots, and is partially disclosed through `apiKeyLabel`.

Additionally, custom header values currently travel in ordinary execution metadata:

- [`crates/garcon-stores/src/api_providers/endpoint_resolver.rs:398-415`](../crates/garcon-stores/src/api_providers/endpoint_resolver.rs#L398-L415).
- [`crates/garcon-execution/src/execution_planning.rs:10-52`](../crates/garcon-execution/src/execution_planning.rs#L10-L52).
- [`crates/garcon-contract/src/agent_execution.rs:17-51`](../crates/garcon-contract/src/agent_execution.rs#L17-L51).
- [`contract/agent-execution.ts`](../contract/agent-execution.ts).

These headers are not necessarily public metadata. The scripted Codex endpoint coverage explicitly exercises a synthetic gateway credential in a dotted header name in [`integration-tests/tests/server/codex-scripted-provider-admission.test.ts:178-231`](../integration-tests/tests/server/codex-scripted-provider-admission.test.ts#L178-L231).

**Decision:** Remove literal keys, key-derived labels and arbitrary header values from the profile snapshot. Preserve the profile, endpoint and revision identities and their existing policy owners.

### 3.2 Assignments, revisions and publication

Provider configuration and provider access are intentionally separate:

- [`crates/garcon-stores/src/api_providers/access.rs:44-154`](../crates/garcon-stores/src/api_providers/access.rs#L44-L154) checks the configured executor, assignment, profile, endpoint, revision and supported protocol.
- [`crates/garcon-stores/src/api_providers/assignments.rs:308-373`](../crates/garcon-stores/src/api_providers/assignments.rs#L308-L373) serializes assignment publication and retains executor references.
- [`crates/garcon-stores/src/api_providers/reference_writes.rs`](../crates/garcon-stores/src/api_providers/reference_writes.rs) prevents deletion while saved selections are being published.
- [`crates/garcon-base/src/reference_retention.rs`](../crates/garcon-base/src/reference_retention.rs) provides the underlying leases.
- [`crates/garcon-controller/src/provider_configuration.rs:25-83`](../crates/garcon-controller/src/provider_configuration.rs#L25-L83) composes profiles, workspace assignments and reference retention.

Profiles belong to the config root. Assignments belong to the workspace. The new credential files must follow the profile's scope, not the assignment file's scope.

**Decision:** A credential generation is an implementation detail of the profile store. It is not an alternative authorization mechanism. Assignment and profile revision checks remain mandatory.

### 3.3 Credential release to executors

The existing reverse credential RPC is the right transport for permanent provider credentials.

- [`crates/garcon-controller/src/chat_surface/startup/stages.rs:11-36`](../crates/garcon-controller/src/chat_surface/startup/stages.rs#L11-L36) binds credential resolution to provider access.
- [`crates/garcon-remote-client/src/executor_manager/remote.rs:397-470`](../crates/garcon-remote-client/src/executor_manager/remote.rs#L397-L470) validates the authenticated caller and integration.
- [`crates/garcon-remote-client/src/executor_manager/local.rs:292-321`](../crates/garcon-remote-client/src/executor_manager/local.rs#L292-L321) implements the corresponding managed Local path.
- [`crates/garcon-executor/src/worker.rs:888-924`](../crates/garcon-executor/src/worker.rs#L888-L924) performs the worker-side reverse request.
- [`crates/garcon-runtime/src/agents/integration_host.rs`](../crates/garcon-runtime/src/agents/integration_host.rs) binds the integration's host services.
- [`crates/garcon-interface/src/host.rs`](../crates/garcon-interface/src/host.rs) defines `AgentApiProviderReader` and `AgentResolvedCredential`.
- [`crates/garcon-agents-common/src/execution/resolve_endpoint.rs`](../crates/garcon-agents-common/src/execution/resolve_endpoint.rs) resolves endpoint credentials and fails closed when a credential reference cannot be resolved.

The credential reference intentionally identifies a provider endpoint and revision, not a particular chat.

**Decision:** Keep `credentials.resolve` for permanent provider access. Do not extend it into a generic secret lookup or use it to authorize one-time secrets.

### 3.4 Telegram

[`crates/garcon-stores/src/telegram_settings_store.rs:27-161`](../crates/garcon-stores/src/telegram_settings_store.rs#L27-L161) stores `botToken` in `<config-dir>/notifications.json`, keeps a live copy in the settings snapshot and exposes `botTokenAvailable` in the public projection.

The token is also copied into the controller notifier:

- [`crates/garcon-controller/src/telegram.rs:111-148`](../crates/garcon-controller/src/telegram.rs#L111-L148).
- [`crates/garcon-controller/src/workspace_features/settings_broadcast.rs:55-65`](../crates/garcon-controller/src/workspace_features/settings_broadcast.rs#L55-L65).
- [`crates/garcon-http/src/routes/telegram.rs:271-340`](../crates/garcon-http/src/routes/telegram.rs#L271-L340).

The existing public status is already close to the desired contract.

**Decision:** Move the bot token into the permanent store. Keep Telegram configuration, recipient information, bot identity and link workflow in their existing owner. Replace token-copy synchronization with an authorized token reader bound to the current Telegram configuration.

### 3.5 Authentication, executor credentials and other existing secrets

Not every secret belongs in the new store.

| Existing material | Decision | Reason |
|---|---|---|
| Provider API keys | Migrate | Reusable settings credentials |
| Custom provider header values | Migrate | Can contain credentials; currently escape through endpoint metadata |
| Telegram bot token | Migrate | Long-lived outbound service credential |
| Account password hash, JWT signing secret | Keep in `auth.json` | Authentication-specific atomicity, initialization and revision fencing |
| Browser session registry | Keep in `auth-sessions.json` | Authentication and revocation authority |
| Controller-side executor PSKs | Keep in private `executors.json` | Connection configuration, uniqueness, rotation and durability are one existing security transaction |
| Worker listener PSK | Keep in executor-owned private storage | Worker bootstrap authority |
| Dialing worker connection credential | Keep existing consumed-environment behavior | Worker startup credential, not a controller settings slot |
| Telegram pending recipient-link code | Keep in its existing link workflow | Expiring pairing capability, not a reusable bot credential |
| Share tokens | Keep in share storage | Public access capability with an independent lifecycle |
| Provider-native login credentials and native environment | Keep executor-owned | Garcon must not assume ownership of external provider profiles |

Relevant owners:

- [`crates/garcon-stores/src/auth/store.rs:29-132`](../crates/garcon-stores/src/auth/store.rs#L29-L132), [`auth/service.rs`](../crates/garcon-stores/src/auth/service.rs), [`auth/sessions.rs`](../crates/garcon-stores/src/auth/sessions.rs).
- [`crates/garcon-stores/src/executors/config_store.rs:71-139`](../crates/garcon-stores/src/executors/config_store.rs#L71-L139), [`config_store.rs:605-624`](../crates/garcon-stores/src/executors/config_store.rs#L605-L624), [`config_store.rs:709-807`](../crates/garcon-stores/src/executors/config_store.rs#L709-L807).
- [`crates/garcon-executor/src/worker.rs:946-969`](../crates/garcon-executor/src/worker.rs#L946-L969).
- [`crates/garcon-executor/src/cli.rs`](../crates/garcon-executor/src/cli.rs).
- [`crates/garcon-stores/src/shares/store.rs`](../crates/garcon-stores/src/shares/store.rs).

The permanent credential store will not become a dependency of account authentication or executor bootstrapping.

### 3.6 Browser settings and executor connection revelation

[`crates/garcon-http/src/routes/app_settings.rs:26-97`](../crates/garcon-http/src/routes/app_settings.rs#L26-L97) already constructs an application settings projection and returns a narrower projection to forwarded CLI requests.

The relevant browser contracts are [`contract/settings.ts`](../contract/settings.ts), [`contract/api-providers.ts`](../contract/api-providers.ts) and [`contract/ws-events.ts`](../contract/ws-events.ts).

Executor onboarding is an exception to the current write-only behavior:

- [`crates/garcon-http/src/routes/executors.rs:158-202`](../crates/garcon-http/src/routes/executors.rs#L158-L202) returns a full connection descriptor after creation.
- [`executors.rs:286-342`](../crates/garcon-http/src/routes/executors.rs#L286-L342) exports existing connection credentials.
- [`web/src/lib/api/executors.ts`](../web/src/lib/api/executors.ts) reads these descriptors.
- [`web/src/lib/components/executors/executor-editor.svelte.ts:46-118`](../web/src/lib/components/executors/executor-editor.svelte.ts#L46-L118) loads and retains the connection URL.
- [`web/src/lib/components/executors/ExecutorsSection.svelte`](../web/src/lib/components/executors/ExecutorsSection.svelte) provides a copy action.

A design that claims stored credentials are never returned to browsers cannot silently preserve this exception.

**Decision:** Remove stored executor secret revelation from browser ingress. Retain explicit connection export through the existing private CLI management operation. Section 6 defines the resulting onboarding contract.

### 3.7 Existing permission and question flows

Garcon already has an appropriate mid-turn interaction model.

The integration creates a concrete permission occurrence and owns its response closure. Shared provider facilities turn that into a scoped response capability. The ledger commits the request and records the live capability separately from durable history.

The relevant implementation is:

- [`crates/garcon-interface/src/producer.rs:162-181`](../crates/garcon-interface/src/producer.rs#L162-L181).
- [`crates/garcon-interface/src/resources.rs:26-94`](../crates/garcon-interface/src/resources.rs#L26-L94).
- [`crates/garcon-agents-common/src/execution/runtime_events.rs:94-97`](../crates/garcon-agents-common/src/execution/runtime_events.rs#L94-L97).
- [`crates/garcon-agents-common/src/execution/producer_adapter.rs:937-1004`](../crates/garcon-agents-common/src/execution/producer_adapter.rs#L937-L1004).
- [`crates/garcon-ledger/src/service/producer.rs:624-649`](../crates/garcon-ledger/src/service/producer.rs#L624-L649).
- [`crates/garcon-ledger/src/service/permissions.rs:166-291`](../crates/garcon-ledger/src/service/permissions.rs#L166-L291).
- [`crates/garcon-chats/src/chat_transient_feed.rs`](../crates/garcon-chats/src/chat_transient_feed.rs).
- [`crates/garcon-execution/src/runtime_router.rs:250-329`](../crates/garcon-execution/src/runtime_router.rs#L250-L329).
- [`crates/garcon-http/src/server_event_wiring.rs:92-204`](../crates/garcon-http/src/server_event_wiring.rs#L92-L204).

Ordinary question answers are deliberately unsuitable for secrets.

[`crates/garcon-execution/src/session_commands/permission.rs:101-189`](../crates/garcon-execution/src/session_commands/permission.rs#L101-L189) constructs command-ledger payloads containing decision responses. [`crates/garcon-ledger/src/service/permissions.rs:416-449`](../crates/garcon-ledger/src/service/permissions.rs#L416-L449) persists the decision after successful delivery.

The existing Codex question parser even has an `isSecret` flag:

- [`crates/garcon-agent-codex/src/user_input.rs:39-115`](../crates/garcon-agent-codex/src/user_input.rs#L39-L115).
- [`crates/garcon-contract/src/chat_message_coercion.rs:113`](../crates/garcon-contract/src/chat_message_coercion.rs#L113).
- [`web/src/lib/components/chat/transcript/QuestionForm.svelte:176-205`](../web/src/lib/components/chat/transcript/QuestionForm.svelte#L176-L205).

That flag changes presentation. It does not establish secret custody. The form still passes the answer through reactive question state, and the native question response returns answers to the provider.

**Decision:** Reuse permission occurrence ownership, claims, transient actionability, cancellation, expiry and transcript ordering. Never send a secret through `PermissionDecisionPayload.response`, an asynchronous question reply, a user message, or an existing question form.

### 3.8 MCP and environment handling

Garcon does not currently have a controller-owned MCP configuration catalog.

The shared ACP implementation accepts provider-owned MCP policy in [`crates/garcon-agents-acp/src/policy.rs`](../crates/garcon-agents-acp/src/policy.rs), [`protocol.rs:58-85`](../crates/garcon-agents-acp/src/protocol.rs#L58-L85) and [`agent_runtime/sessions.rs`](../crates/garcon-agents-acp/src/agent_runtime/sessions.rs).

Provider-specific runtime configuration already knows how to translate credentials to the provider's required transport. Examples include:

- [`crates/garcon-agent-claude/src/endpoint_runtime.rs:16-41`](../crates/garcon-agent-claude/src/endpoint_runtime.rs#L16-L41).
- [`crates/garcon-agent-codex/src/app_server/endpoint_runtime.rs:37-111`](../crates/garcon-agent-codex/src/app_server/endpoint_runtime.rs#L37-L111).
- [`crates/garcon-agent-direct/src/openai_compatible_chat_runtime.rs:93-101`](../crates/garcon-agent-direct/src/openai_compatible_chat_runtime.rs#L93-L101).

**Decision:** Do not add a general environment map to chat settings or expose the credential store through an MCP configuration editor in this project. Future credential-bearing settings must declare specific typed credential slots, with their own authorization and executor-delivery policy.

## 4. Permanent credential storage

### 4.1 Ownership and layout

Add the following modules:

```text
crates/garcon-base/src/
  private_file.rs
  private_file/
    secure_directory.rs
  sensitive.rs

crates/garcon-stores/src/
  credentials.rs
  credentials/
    identity.rs
    files.rs
    publication.rs
    migration.rs
    tests.rs
```

`garcon-base` provides reusable filesystem and sensitive-value primitives. It does not know about providers, Telegram, chats or credential policy.

`garcon-stores::credentials` owns permanent credential storage, mutation and garbage collection.

The controller constructs one store per config root:

```text
<config-dir>/
  credentials/
    v1/
      <generation>.json
  api-providers.json
  notifications.json
  auth.json
  auth-sessions.json
  executor/
    ...
```

The existing controller lease protects the config root independently of the selected workspace. See [`crates/garcon-controller/src/workspace_lease.rs:16-80`](../crates/garcon-controller/src/workspace_lease.rs#L16-L80).

Open the credential store during controller configuration startup, before the provider and Telegram stores. The relevant composition boundaries are [`crates/garcon-controller/src/server/startup_stages.rs:48-80`](../crates/garcon-controller/src/server/startup_stages.rs#L48-L80) and [`crates/garcon-controller/src/server.rs:493-494`](../crates/garcon-controller/src/server.rs#L493-L494).

Do not put credential files inside the workspace's transcript, metadata, search or executor storage.

### 4.2 Identity and disk format

Use an immutable, randomly generated credential generation for each replacement.

A generation is 32 random bytes encoded as 64 lowercase hexadecimal characters. Only the store constructs filenames. No provider ID, endpoint ID, header name, user-supplied label or reference string becomes a path component.

The internal slot identity is a closed Rust enum:

```rust
enum CredentialSlot {
    ProviderApiKey {
        provider_id: String,
        endpoint_id: String,
    },
    ProviderHeader {
        provider_id: String,
        endpoint_id: String,
        name: String,
    },
    TelegramBotToken,
}
```

Header names are validated as HTTP header names and normalized to lowercase for identity. Reject duplicate names after normalization.

A stored file contains a versioned envelope:

```json
{
  "version": 1,
  "slot": {
    "type": "provider-api-key",
    "providerId": "synthetic-provider",
    "endpointId": "synthetic-endpoint"
  },
  "value": "<synthetic credential>"
}
```

The settings file contains only the generation reference:

```json
{
  "id": "synthetic-endpoint",
  "protocol": "openai-compatible",
  "baseUrl": "https://provider.example/v1",
  "apiKeyCredential": {
    "generation": "<64 lowercase hex characters>"
  },
  "headerCredentials": {
    "x-gateway-key": {
      "generation": "<64 lowercase hex characters>"
    }
  }
}
```

These are **private disk types**, not browser DTOs and not executor credential references.

A read supplies both the expected slot and generation. Reject malformed generations, mismatched slot identities, unsupported versions, invalid sizes, missing files, unexpected file types and invalid encodings.

An absent `apiKeyCredential` represents an intentionally keyless configuration. A configured credential that cannot be read is an error, never an empty key.

Public, fixed headers supplied by Garcon's provider templates may remain ordinary metadata. Derive them from the template rather than accepting an arbitrary persisted header as public. All other configured header values are private. Preserve the distinction between an explicitly empty header and an absent header.

### 4.3 Why immutable generations

A stable filename derived from the credential's binding identity is useful for a standalone credential, but replacing a stable filename would create a publication race in Garcon.

For example:

1. Profile revision 12 references an old key.
2. Revision 13 replaces the key and changes the URL.
3. The key file is replaced.
4. The profile write fails.
5. Revision 12 now resolves the new key against the old URL.

Immutable generations eliminate that failure mode. A profile revision always refers to the exact credential generations selected for it.

**The durable settings reference is the publication point.** Creating a credential file alone grants no authority to use it.

### 4.4 Filesystem security

Use these requirements for permanent credential files and executor-delivered secret files:

- Directory mode `0700` on Unix.
- File mode `0600` on Unix, established at creation rather than after writing.
- Owner-only access on Windows through an explicit protected DACL.
- Verify directory ownership and containment.
- Reject symlinks, reparse points, non-regular files and unexpected hard links.
- Never follow caller-supplied paths into a credential directory.
- Use exclusive creation, non-inheritable handles and handle-relative filesystem operations where the platform supports them.
- Fail closed on an unsupported filesystem or when private access cannot be established.
- Apply bounded read limits before allocating buffers.
- Do not use a permissive temporary directory and then move the credential into a private directory.

Reuse and strengthen [`crates/garcon-base/src/private_file.rs`](../crates/garcon-base/src/private_file.rs). Its Unix creation modes are a useful starting point. Its Windows read-only handling is **not** an owner-only ACL implementation.

The existing Windows SID and DACL validation in [`crates/garcon-ipc/src/windows.rs:196-249`](../crates/garcon-ipc/src/windows.rs#L196-L249) is a precedent. Extract reusable platform primitives into an appropriate lower-level owner rather than introducing a dependency from `garcon-base` to `garcon-ipc`.

Use the platform-specific filesystem APIs already available to the workspace. Any necessary unsafe boundary must satisfy the repository's safety rules.

### 4.5 Atomic publication and replacement

Use the owning configuration store's existing serialized mutation boundary.

For replacing one or more credential slots:

1. Acquire the existing profile or Telegram write lock.
2. Validate the requested mutation, expected revision and authority.
3. Retain the current and candidate credential generations.
4. Create each new immutable generation with exclusive creation and owner-only access.
5. Write the complete envelope, sync the file, close it and establish directory durability.
6. Construct the candidate settings snapshot containing only generation references.
7. Write that snapshot through the existing atomic JSON writer.
8. Publish the in-memory snapshot and invalidate derived projections only after confirmed durability.
9. Release references to superseded generations.
10. Remove unreferenced generations through tracked cleanup.

The immutable file may be written directly under its random final generation name because it cannot be reached through a published configuration until step 7. A crash during creation produces an unreachable orphan, not a partially readable credential.

The existing atomic-write and uncertainty semantics are in [`crates/garcon-base/src/json_file_store.rs:475-532`](../crates/garcon-base/src/json_file_store.rs#L475-L532) and [`crates/garcon-stores/src/api_providers/store.rs:442-465`](../crates/garcon-stores/src/api_providers/store.rs#L442-L465).

| Failure | Required behavior |
|---|---|
| New generation creation or sync fails | Keep the old configuration; remove candidates when safe |
| Configuration write fails before rename | Keep the old configuration; candidate generations are unreachable |
| Rename succeeds but durability is uncertain | Fence affected credential resolution and writes; retain old and candidate generations |
| Configuration commit succeeds but cleanup fails | Keep the committed configuration; retry orphan cleanup later |
| Caller disconnects during a write | Continue the admitted mutation under its owning tracker and lock |
| Controller crashes | On restart, the durable settings snapshot determines the authoritative generation |

Never roll back a confirmed credential publication merely because a later assignment update failed. Preserve the separate profile-save and assignment outcome contract in [`crates/garcon-stores/src/api_providers/service.rs:130-245`](../crates/garcon-stores/src/api_providers/service.rs#L130-L245).

Clearing an API key or deleting a provider follows the same publication sequence without creating a replacement generation.

### 4.6 Reference retention and cleanup

Use the existing reference-retention primitives rather than a second ad hoc locking system.

A generation is retained while:

- A committed configuration points to it.
- A candidate configuration is being written.
- A previous or candidate configuration may be authoritative after an uncertain write.
- An authorized read is in flight.

Startup reconciliation runs after both credential-owning configuration stores have been validated. It builds the set of reachable generations and removes abandoned, structurally valid entries in bounded batches.

Do not sweep a namespace whose owning configuration could not be read or whose durability is uncertain. A storage error must not turn into credential deletion.

Maintain separate namespace accounting for provider and Telegram credentials so that an unrelated configuration outage does not authorize cleanup of its secrets.

Use [`crates/garcon-stores/src/persistence.rs`](../crates/garcon-stores/src/persistence.rs), including `Persistence` and `DetachedWrites`, for admitted mutation ownership. Drain admitted operations before releasing the controller lease.

### 4.7 At-rest encryption

**V1 uses owner-only filesystem protection, not application-managed encryption at rest.**

Garcon starts unattended on desktop and server installations, including headless Linux and Windows hosts. An encryption key automatically loaded from another file in the same config root does not meaningfully improve protection against compromise of that account or its complete backup.

Adding encryption without a separately protected key also introduces key rotation, recovery, startup availability and backup consistency problems.

The security contract is therefore explicit:

- Permanent credential files contain plaintext.
- Their confidentiality depends on the OS account, filesystem permissions and deployment security.
- Operators should use filesystem or volume encryption and protected backups.
- An attacker with equivalent account access can read credentials.
- Deleting a credential file is not guaranteed physical erasure from SSDs, snapshots or backups.

A future independently protected key source may justify encryption at rest. It must not require storing a plaintext master key alongside the ciphertext.

### 4.8 External secret references

**Defer external secret-provider references.**

An external reference model is useful, but Garcon has no current owner for credential-provider installation, account selection, unlock interaction, authorization, availability or refresh policy.

Do not accept `op://` strings, environment-variable interpolation, executable commands or arbitrary JSON as implicit references.

Reserve the conceptual distinction between:

- A stored literal generation.
- A future externally resolved credential source.

V1 implements only the former. Do not add a dormant driver registry, unused resolver trait or unused browser configuration.

A future external resolver must be controller-owned, use explicit provider identifiers, validate references, reject unreadable or empty results, and recheck assignment and revision after asynchronous resolution. It must not silently fall back to native environment credentials or a different account.

Do not add a server-lifetime resolution cache. Garcon's frequently changing executor assignments and configuration revisions require an explicit invalidation and revocation model before caching externally resolved values.

## 5. Permanent credential consumers

### 5.1 Provider execution

Retain the current `AgentCredentialReference`:

```ts
interface AgentCredentialReference {
  kind: 'api-provider-endpoint';
  apiProviderId: string;
  endpointId: string;
  revision: number;
}
```

The executor never receives a credential generation or a filesystem path.

Extend the private `credentials.resolve` reply to return a typed endpoint credential bundle containing:

- The API key, including an intentional empty key.
- The private header name/value map.

The request remains bound to the authenticated executor and integration.

Remove private header values from `AgentEndpointSelection`. Update:

- [`crates/garcon-contract/src/agent_execution.rs`](../crates/garcon-contract/src/agent_execution.rs).
- [`contract/agent-execution.ts`](../contract/agent-execution.ts).
- [`crates/garcon-stores/src/api_providers/endpoint_resolver.rs`](../crates/garcon-stores/src/api_providers/endpoint_resolver.rs).
- [`crates/garcon-execution/src/execution_planning.rs`](../crates/garcon-execution/src/execution_planning.rs).
- [`crates/garcon-interface/src/host.rs`](../crates/garcon-interface/src/host.rs).
- [`crates/garcon-agents-common/src/execution/resolve_endpoint.rs`](../crates/garcon-agents-common/src/execution/resolve_endpoint.rs).

Keep the sensitive bundle separate from the serializable execution selection. `ResolvedAgentEndpoint` is the existing private provider-side boundary for joining execution metadata with credentials.

#### Resolution sequence

1. Validate the authenticated primary session and integration descriptor.
2. Apply `ApiProviderAccess::require`.
3. Check the requested endpoint protocol against the installed integration.
4. Capture the exact profile revision, assignment authority and credential generations.
5. Read the credentials asynchronously.
6. Recheck the captured executor, session, integration, assignment, revision and generation identities.
7. Encode the reply only if still authorized.
8. Apply an RPC reply-publication guard immediately before enqueue.

The final guard is important. Returning successfully from a handler is not enough if the executor can be revoked or replaced before the reply is enqueued. Reuse the guard pattern already used by delegated CLI dispatch in [`crates/garcon-remote-client/src/executor_manager/remote.rs:473-555`](../crates/garcon-remote-client/src/executor_manager/remote.rs#L473-L555).

An unavailable configured credential fails the operation. It must not be converted to a keyless endpoint.

#### Provider-specific adaptation

Keep credential translation in the owning integration.

For example, Codex already places nonempty endpoint header values in environment variables and references those variables in the generated provider configuration. Preserve that behavior in [`crates/garcon-agent-codex/src/app_server/endpoint_runtime.rs:67-106`](../crates/garcon-agent-codex/src/app_server/endpoint_runtime.rs#L67-L106), but obtain the values from the resolved credential bundle.

Review all `ResolvedAgentEndpoint` consumers, including endpoint identity generation in [`crates/garcon-agent-direct/src/router.rs:347-359`](../crates/garcon-agent-direct/src/router.rs#L347-L359).

Do not introduce a generic core-level environment injector or broaden which provider integrations support custom headers. An integration that cannot honor a configured credential-bearing header must reject that configuration rather than silently omit a required credential.

### 5.2 Provider Test and Fetch Models

Preserve existing discovery ownership:

- [`crates/garcon-http/src/routes/api_provider_discovery.rs`](../crates/garcon-http/src/routes/api_provider_discovery.rs).
- [`crates/garcon-stores/src/api_providers/service.rs:247-348`](../crates/garcon-stores/src/api_providers/service.rs#L247-L348).
- [`crates/garcon-execution/src/api_provider_discovery.rs`](../crates/garcon-execution/src/api_provider_discovery.rs).
- [`crates/garcon-remote-client/src/remote_client/executor_client.rs:1012-1032`](../crates/garcon-remote-client/src/remote_client/executor_client.rs#L1012-L1032).
- [`crates/garcon-runtime/src/providers/discovery.rs`](../crates/garcon-runtime/src/providers/discovery.rs).

Change prepared discovery so it does not contain a saved literal copied out of a profile snapshot.

A saved-credential discovery operation carries a validated, revisioned credential reference until the selected executor resolves it. The controller validates the same assignment, endpoint, protocol, discovery mode, URL origin and proxy policy as it does today.

Add a narrowly typed saved-discovery credential resolution purpose to the existing reverse credential service. It must validate the saved discovery context separately from provider integration execution; it must not manufacture an integration identity or accept an arbitrary URL as authority.

An explicitly entered draft credential remains a deliberate, one-operation disclosure to the selected executor. It is not inserted into the permanent store until Save.

Prevent discovery retries from disclosing a draft credential to a replacement executor session. A saved-credential discovery can retain its existing journaled operation semantics because the request contains only the validated reference and the worker reauthorizes the read. Handle draft credentials through a short-lived, operation-scoped controller credential grant resolved by that same worker session, not by embedding the literal in a journaled discovery request.

This grant is internal to provider discovery. It is not an agent-visible one-time ref and cannot be redeemed through a secret-request consumer.

Never combine a saved key with an edited proxy or incompatible origin. Never reuse stored private headers for an unassigned or incompatible draft.

Model discovery must filter credential-bearing response fields and return sanitized errors rather than arbitrary upstream error text. The current conversion of errors to strings in [`crates/garcon-runtime/src/providers/discovery.rs:240-272`](../crates/garcon-runtime/src/providers/discovery.rs#L240-L272) is part of that review.

### 5.3 Telegram delivery

Replace the stored bot-token string with an internal credential reference.

`TelegramNotifier` receives a narrow token reader, not the entire credential store. Sending a notification, testing a saved token and resolving a recipient link obtain the current credential through that reader.

Capture an internal Telegram configuration generation before an asynchronous request. Use that generation, bot identity and pending link identity when applying its result. Replace comparisons against copied plaintext tokens in [`crates/garcon-stores/src/telegram_settings_store.rs:208-226`](../crates/garcon-stores/src/telegram_settings_store.rs#L208-L226).

Preserve token validation through Telegram's identity lookup before publication.

A failed replacement leaves the previous token and recipient configuration intact. A successful replacement preserves the existing recipient-reset semantics. An uncertain configuration commit fences Telegram delivery until recovery.

## 6. Permanent settings and browser contract

### 6.1 Write-only credential updates

Use a discriminated write contract instead of magic redacted strings or the current combination of `apiKey`, empty string and `clearApiKey`.

```ts
type CredentialEdit =
  | { action: 'keep' }
  | { action: 'replace'; value: string }
  | { action: 'clear' };
```

Rules:

- `keep` is valid only for an existing slot.
- `replace` requires a nonempty, valid value.
- `clear` explicitly removes the configured credential.
- Omission on a partial update means no change.
- Creation without a key is valid only when the endpoint allows it.
- Reject unknown actions and unexpected fields.
- Never treat a placeholder, masked value or redaction marker as a command to preserve an existing secret.

Require the expected profile revision for every credential-bearing profile update, not just proxy edits.

Use a separate header-edit contract scoped to the profile endpoint. The browser receives configured header names and the fact that a value exists, never the saved values. Empty header values use an explicit empty-header representation rather than an empty credential replacement.

V1 does not require a new generic custom-header editor. Existing configured header values must survive unrelated edits without entering browser payloads.

For Telegram, preserve its dedicated `PUT` and `DELETE` operations. Define typed replacement bodies, prohibit token echo in responses and retain its existing test operation.

### 6.2 Read projections

All browser-facing provider projections use the same allowlisted metadata contract:

```ts
interface ApiProviderCredentialStatus {
  hasApiKey: boolean;
  configuredHeaderNames: readonly string[];
}
```

Remove `apiKeyLabel` entirely. Do not return key prefixes, suffixes, lengths, digests, internal generation identifiers or filesystem paths. The browser erases model catalogs cached under an older schema, which contained that label, when the application starts.

Keep the non-secret provider revision and existing model, endpoint and proxy metadata.

Reject provider base URLs containing userinfo as well as queries and fragments. The existing URL normalization in [`crates/garcon-stores/src/api_providers/store.rs:736-750`](../crates/garcon-stores/src/api_providers/store.rs#L736-L750) already rejects nonempty queries and fragments but needs an explicit userinfo check.

Do not infer that arbitrary provider labels, model names or URLs are safe places to encode credentials. They remain public configuration.

### 6.3 HTTP and WebSocket inventory

| Boundary | V1 behavior |
|---|---|
| `GET /api/v1/api-providers` | Redacted profile editor snapshot |
| `POST /api/v1/api-providers` | Accept write-only credential edits; return redacted created profile and assignment outcome |
| `PUT /api/v1/api-providers?id=...` | Revision-checked edit; return redacted updated profile and assignment outcome |
| `DELETE /api/v1/api-providers` | Remove configuration, then retire unreferenced generations |
| `/api/v1/api-provider-assignments` | Existing assignment behavior; redacted management entries only |
| `POST /api/v1/api-providers/test` | Explicit draft or authorized saved credential; no credential in result |
| `POST /api/v1/api-providers/models` | Same credential rules as Test |
| `GET /api/v1/app/settings` | No reusable credential material |
| `/api/v1/app/telegram/token` | Revision-checked write or delete only |
| `POST /api/v1/app/telegram/token/test` | Saved or explicit token; sanitized identity result |
| `settings-changed` | Public settings projection only |
| `api-providers-invalidated` | Existing payload-free invalidation |
| Executor catalog and readiness events | No credential values, key labels or internal references |

The current provider HTTP route registration is in [`crates/garcon-http/src/routes/api_providers.rs:29-139`](../crates/garcon-http/src/routes/api_providers.rs#L29-L139). The current settings and invalidation messages are in [`contract/ws-events.ts:374-381`](../contract/ws-events.ts#L374-L381) and [`contract/ws-events.ts:925-930`](../contract/ws-events.ts#L925-L930).

Use `Cache-Control: no-store` on sensitive management reads, credential mutations, test requests and their error responses.

Remove Telegram's pending `linkUrl` from general settings snapshots and broadcasts. Return that temporary pairing URL only from the explicit browser recipient-link operation. A pairing URL has a different purpose from a stored bot credential and must not be distributed to every connected browser as ordinary settings state.

### 6.4 Executor connection credentials

Keep the executor PSK in its existing private owner but change its public contract.

- Browser executor creation returns the new executor ID and non-secret connection metadata.
- Browser executor editing receives the connection direction, public address and TLS settings, without a secret fragment.
- Editing an existing executor leaves the credential unchanged unless the user explicitly submits a replacement connection descriptor.
- The browser never obtains a stored full connection URL.
- Remove the browser Copy connection URL action.
- For a controller-generated dialing-worker credential, direct the operator to the explicit private CLI export command.

```text
garcon-cli --runtime controller executor connection <executor-id> --output <private-file>
```

The existing private CLI export operation retains its current delegated management authorization. Do not weaken or silently expand it. A delegated executor with the explicit management grant is already a trusted management principal; that authority remains separate from chat secret redemption.

Use ingress-specific DTOs for executor creation and connection details. Browser and CLI response projections must be structurally distinct, rather than serializing a complete descriptor and deleting fields afterward.

Relevant files:

- [`crates/garcon-contract/src/executors.rs:147-195`](../crates/garcon-contract/src/executors.rs#L147-L195) and [`executors.rs:404-445`](../crates/garcon-contract/src/executors.rs#L404-L445).
- [`crates/garcon-http/src/http_route_types.rs:87-115`](../crates/garcon-http/src/http_route_types.rs#L87-L115).
- [`crates/garcon-cli/src/client/executors.rs`](../crates/garcon-cli/src/client/executors.rs).
- [`crates/garcon-cli/src/commands/executor.rs`](../crates/garcon-cli/src/commands/executor.rs).
- [`crates/garcon-link/src/cli_protocol.rs:521-528`](../crates/garcon-link/src/cli_protocol.rs#L521-L528).

The CLI contract need not change its response shape merely because browser ingress now has a narrower response.

This deliberately changes the onboarding instructions in [Security Notes](security.md#connection-credentials-and-revocation) and [CLI Executor Management](cli.md#executor-management).

### 6.5 Permanent credential editor behavior

The provider dialog must distinguish:

- Not configured.
- Configured.
- Replacement entered.
- Removal explicitly selected.
- Configured but temporarily unavailable.

Do not initialize input values from stored metadata. Do not persist replacements in application drafts, URL state, storage or reconnect recovery.

Review the current key handling in:

- [`web/src/lib/components/settings/ApiKeyProviderSetup.svelte`](../web/src/lib/components/settings/ApiKeyProviderSetup.svelte).
- [`web/src/lib/components/settings/ApiProviderEndpointDialog.svelte`](../web/src/lib/components/settings/ApiProviderEndpointDialog.svelte).
- [`web/src/lib/components/settings/api-provider-endpoint-dialog-state.svelte.ts`](../web/src/lib/components/settings/api-provider-endpoint-dialog-state.svelte.ts).
- [`web/src/lib/components/settings/telegram-settings-state.svelte.ts`](../web/src/lib/components/settings/telegram-settings-state.svelte.ts).
- [`web/src/lib/agents/model-catalog-snapshot.ts`](../web/src/lib/agents/model-catalog-snapshot.ts).

Keep unsaved credential material local to the active editor. Clear it on successful save, close, identity change, logout and credential-revocation repair. A failed save must not cause automatic resubmission.

An uncertain save requires refreshing the redacted configuration before another mutation. The browser must not infer which key was committed from a partial label.

## 7. One-time secret requests

### 7.1 Ownership

Add a controller-side `SecretRequestService` to `garcon-execution`.

```text
crates/garcon-execution/src/
  secret_requests.rs
  secret_requests/
    authority.rs
    lifecycle.rs
    custody.rs
    tests.rs
```

The service owns:

- Live secret-request metadata not already owned by the permission system.
- Staged answers awaiting successful permission settlement.
- Issued one-use references.
- Execution and session authorization checks.
- Expiration and invalidation.
- Delivery orchestration.

It does not own a separate pending-permission registry, chat queue, transcript writer or command ledger.

The controller wires the service into the existing chat execution foundation and routes. The executor owns the consuming operation and private file delivery.

```mermaid
flowchart LR
    Browser["Browser secret card"]
    HTTP["garcon-http"]
    Requests["garcon-execution<br/>SecretRequestService"]
    Permissions["Existing permission<br/>claims and transient feed"]
    Ledger["garcon-ledger<br/>status only"]
    Link["Existing Noise primary lane"]
    Runtime["garcon-runtime<br/>secret delivery"]
    Provider["Provider integration"]
    Agent["Native agent tool call"]

    Browser -->|"Write-only answer"| HTTP
    HTTP --> Requests
    Requests --> Permissions
    Permissions -->|"Lifecycle facts"| Ledger
    Requests <-->|"Scoped release and consume"| Link
    Link <--> Runtime
    Runtime <--> Provider
    Provider <--> Agent
```

There is no permanent file for an unredeemed one-time credential.

### 7.2 Provider capability

Add a nullable `secret_requests` facet to `AgentIntegration` in [`crates/garcon-interface/src/integration.rs:28-55`](../crates/garcon-interface/src/integration.rs#L28-L55).

The facet exposes the operation required to release an approved secret request to its original native tool call. It does not add optional methods to `AgentPermissions`.

Define provider-neutral interfaces for:

- A registered native secret-request occurrence.
- A scoped release grant.
- An executor-local secret consumer.
- The supported delivery and consumer kinds.

The generic executor-side delivery service is injected through `AgentHost` and the integration host factory. Providers receive a narrow operation returning a safe result, not a function returning the plaintext credential.

Only an integration advertising this facet may publish an actionable secret request or receive a release grant. Include the capability in the executor integration manifest and conformance checks.

Put shared provider-side registration and response adaptation in `garcon-agents-common`. All native protocol parsing and translation remains in the owning provider crate.

### 7.3 First tool surface: Codex dynamic tools

Use Codex app-server dynamic tools for the first integration.

Garcon already:

- Negotiates experimental app-server capabilities in [`crates/garcon-agent-codex/src/app_server/client.rs:1023-1048`](../crates/garcon-agent-codex/src/app_server/client.rs#L1023-L1048).
- Builds thread-start parameters in [`app_server/request_builders.rs:429-448`](../crates/garcon-agent-codex/src/app_server/request_builders.rs#L429-L448).
- Routes server requests using the client, thread and native turn in [`app_server/runtime/managed.rs:636-659`](../crates/garcon-agent-codex/src/app_server/runtime/managed.rs#L636-L659).
- Captures the Garcon chat, `runId` and publisher in [`app_server/operation_routes.rs:28-52`](../crates/garcon-agent-codex/src/app_server/operation_routes.rs#L28-L52).
- Tracks concrete approval occurrences in [`app_server/runtime/permission_events.rs`](../crates/garcon-agent-codex/src/app_server/runtime/permission_events.rs).

The repository pins Codex `0.177.1` in [`integration-tests/package.json:27`](../integration-tests/package.json#L27).

Upstream evidence, pinned to Codex [`68bee04c62461278e97c4b88a9b04770aaa8539b`](https://github.com/openai/codex/tree/68bee04c62461278e97c4b88a9b04770aaa8539b):

- [`thread/start.dynamicTools`](https://github.com/openai/codex/blob/68bee04c62461278e97c4b88a9b04770aaa8539b/codex-rs/app-server-protocol/src/protocol/v2/thread.rs#L161-L167).
- [Dynamic tool definitions](https://github.com/openai/codex/blob/68bee04c62461278e97c4b88a9b04770aaa8539b/codex-rs/protocol/src/dynamic_tools.rs#L11-L48).
- [`item/tool/call` request](https://github.com/openai/codex/blob/68bee04c62461278e97c4b88a9b04770aaa8539b/codex-rs/app-server-protocol/src/protocol/common.rs#L2006-L2010).
- [Request and result shapes](https://github.com/openai/codex/blob/68bee04c62461278e97c4b88a9b04770aaa8539b/codex-rs/app-server-protocol/src/protocol/v2/item.rs#L1805-L1841).
- [Dynamic tool invocation dispatch](https://github.com/openai/codex/blob/68bee04c62461278e97c4b88a9b04770aaa8539b/codex-rs/app-server/src/bespoke_event_handling.rs#L1099-L1134).

This provides a concrete, provider-owned call with a native thread and turn, rather than a shell process claiming a chat ID.

Register the tools on eligible interactive threads. Do not register them for single-query execution, utility operations or sessions without an interactive browser-answer path.

A resumed native thread may lack these dynamic tool definitions. Advertise availability only where the integration can establish that the tools are installed. Do not invent a chat-text fallback, inject credentials into prompts, or force a new native session solely to enable the feature.

### 7.4 V1 tool definitions

#### `garcon_request_secret`

Request one credential from the user.

Ref delivery:

```json
{
  "delivery": "ref",
  "purpose": "test-current-provider-key"
}
```

File delivery:

```json
{
  "delivery": "file",
  "purpose": "shell-credential"
}
```

The schema is closed. It has no secret value field, user-supplied chat ID, project path, executor ID, endpoint URL, destination path, command, environment variable or arbitrary HTML.

Purpose is an enum. The card title and warning are generated by Garcon from that enum and the captured execution context. The agent can explain its reason in ordinary conversation, but an arbitrary agent-supplied prompt is not trusted card chrome.

Successful ref response:

```json
{
  "status": "provided",
  "ref": "secret-ref:<32 lowercase hex characters>"
}
```

Successful file response:

```json
{
  "status": "provided",
  "file": "<absolute executor-owned file path>"
}
```

Failure responses contain a fixed status such as `declined`, `expired`, `cancelled` or `unavailable`, without error bodies from internal services.

#### `garcon_test_provider_key`

Consume a one-time ref to test a candidate key against the current custom provider endpoint.

```json
{
  "ref": "secret-ref:<32 lowercase hex characters>"
}
```

The result contains only a bounded outcome:

```json
{
  "status": "accepted"
}
```

Other outcomes are `rejected`, `unavailable` and `outcome-unknown`.

The tool does not return response bodies, discovered models, identity information, headers or the credential.

It does not update the saved profile.

This is the first non-file consumer because it can use an existing, constrained outbound operation rather than providing an agent-controlled shell or arbitrary HTTP destination with secret access.

### 7.5 Ref consumer restrictions

Enable `test-current-provider-key` only when all of the following are true:

- The current execution uses a custom provider endpoint.
- The endpoint is assigned to the execution's executor.
- The provider revision matches the captured execution.
- The endpoint uses an explicitly supported authenticated discovery operation.
- The destination uses HTTPS.
- The controller can describe the exact destination and configured proxy policy on the card.

V1 supports the OpenAI-compatible authenticated model-list probe already implemented in [`crates/garcon-runtime/src/providers/discovery.rs:153-214`](../crates/garcon-runtime/src/providers/discovery.rs#L153-L214).

Extract the constrained request construction and status interpretation from that implementation. Send one fixed request with the candidate key. Do not follow redirects, retry with different credentials, substitute a native fallback, or process returned model descriptions.

Use the endpoint URL and proxy policy captured from the authorized execution. The tool cannot supply or modify them.

Do not combine the one-time key with additional saved private headers in V1. Reject profiles requiring such headers for this consumer.

Check authorization before consuming the reference and again immediately before the outbound request. If the configuration changes or the execution is retired after consumption, discard the value.

The user is authorizing disclosure to the displayed endpoint and executor, not merely authorizing Garcon to hold the value.

An arbitrary-command environment consumer is intentionally excluded. A command such as `printenv`, a process inspecting its own environment, or a program writing an error containing the credential could immediately place the secret in model context. Garcon cannot make arbitrary command output secret-safe through string replacement.

### 7.6 File delivery

`file` is an explicit transfer of custody to the executor's OS account.

Use an executor-local private directory beneath the worker's existing data root:

```text
<worker-data-root>/
  secret-deliveries/
    <worker-instance-id>/
      <random-file-id>
```

For a remote worker, use its executor data directory. For managed Local, use its supplied worker storage root. Do not reconstruct either path from a browser setting or a controller-side assumption.

The existing worker paths are established in [`crates/garcon-executor/src/worker.rs:548-572`](../crates/garcon-executor/src/worker.rs#L548-L572) and [`worker.rs:641-663`](../crates/garcon-executor/src/worker.rs#L641-L663).

The file-delivery service lives in `crates/garcon-runtime/src/agents/secret_delivery.rs`.

It must:

1. Verify the original worker instance, integration, native operation and release grant.
2. Prepare an owner-only destination directory and random filename.
3. Consume the controller's stored value exactly once.
4. Create a private file exclusively, write the exact bytes, close it and publish its path only after successful completion.
5. Return the absolute executor path to the original native tool call.
6. Retire the file on expiry, terminal execution cleanup or orderly worker shutdown.

Use a private staging filename and no-replace publication. The agent cannot select the name or destination. Do not add an extension derived from user input.

Use a **15-minute maximum file lifetime**, shortened by execution completion. Perform cleanup using an executor-owned task tracker and a periodic bounded sweep. On worker startup, remove abandoned files belonging to previous instances before enabling new file deliveries.

Do not automatically recreate a file after an uncertain write or lost response. A file write failure after consumption is a spent credential. Ask the user for a new secret.

The corresponding result and card warning must distinguish:

> This creates a private file on the selected executor. The agent and other processes running as that operating-system account can read it. Garcon removes the file automatically, but cannot revoke copies.

The credential is not a model input. The file path is intentionally visible to the agent. Once an agent-controlled shell can read the file, Garcon cannot prevent that shell from copying it or printing it. This is a deliberate disclosure boundary, not a sandbox guarantee.

## 8. Transcript and permission contract

### 8.1 Reuse the permission lifecycle

Represent a secret request as a specialized requested tool inside the existing permission lifecycle.

Add explicit shared tool-use variants:

```ts
type SecretRequestDelivery = 'ref' | 'file';

type SecretRequestPurpose =
  | 'test-current-provider-key'
  | 'shell-credential';

interface SecretRequestToolUseMessage {
  type: 'secret-request-tool-use';
  timestamp: string;
  toolId: string;
  delivery: SecretRequestDelivery;
  purpose: SecretRequestPurpose;
}

interface SecretConsumerToolUseMessage {
  type: 'secret-consumer-tool-use';
  timestamp: string;
  toolId: string;
  consumer: 'test-current-provider-key';
}
```

Use a synthetic public tool ID derived from the permission occurrence or another generated public identity, never a native request ID or secret ref.

Implement the variants and parsers in:

- [`crates/garcon-contract/src/chat_types/tool_use.rs`](../crates/garcon-contract/src/chat_types/tool_use.rs).
- [`crates/garcon-contract/src/chat_types/messages.rs`](../crates/garcon-contract/src/chat_types/messages.rs).
- [`contract/chat-types.ts`](../contract/chat-types.ts).
- [`web/src/lib/chat/tools/tool-display-registry.ts`](../web/src/lib/chat/tools/tool-display-registry.ts).

The permission request row is the canonical card. Do not append a second ordinary tool-use row for the same request.

| Durable lifecycle | Secret card interpretation |
|---|---|
| `permission-requested` with a secret request tool | Requested |
| `permission-resolved`, `allow: true` | User provided a credential |
| `permission-resolved`, `allow: false` | Declined |
| `permission-cancelled` | Cancelled |
| `permission-expired` | Expired |
| Historical request with no live control | No longer actionable |

The allowed decision means that the answer was accepted and the release was authorized. It is not evidence that a remote file was successfully created or an external service accepted the key.

When a consumer operation is represented in the transcript, its result is a normalized, fixed status. No raw tool result, provider response, ref or file path is included in the credential lifecycle row.

Do not add a mutable `secretStatus` field to an existing ledger row or introduce a second chat database.

### 8.2 Secret-specific restrictions on permission decisions

The secret request's durable decision must have:

- `allow` set to the user's decision.
- `alwaysAllow` absent or false.
- `response` absent.

Reject any other shape before it can be recorded.

The generic permission HTTP route remains available for ordinary permissions:

```text
POST /api/v1/chats/permissions/decision
```

It must reject a secret occurrence for both allow and deny decisions. Secret answers and declines use the dedicated browser route.

Enforce that restriction in the shared command/admission boundary, not only in the browser. Otherwise a CLI, script, automatic permission policy or delegated executor could bypass it.

In particular, perform the tool-kind check **before** constructing the command acceptance payload in [`crates/garcon-execution/src/session_commands/permission.rs:101-130`](../crates/garcon-execution/src/session_commands/permission.rs#L101-L130).

Secret requests cannot be auto-approved by:

- Manual bypass.
- Provider permission defaults.
- Always-allow actions.
- Automated permission handlers.
- CLI permission commands.
- Scheduled or unattended execution policies.

The Codex manual-bypass exception for `AskUserQuestion` in [`crates/garcon-agent-codex/src/app_server/runtime/permission_events.rs:102-123`](../crates/garcon-agent-codex/src/app_server/runtime/permission_events.rs#L102-L123) is a precedent, but the new secret tool must be explicitly excluded before generic approval handling.

### 8.3 Ordinary secret-marked questions

A masked password input must not imply a secure answer channel.

For the existing Codex `item/tool/requestUserInput` path, reject native questions marked `isSecret: true` as unsupported secret transport. Return a fixed, non-secret native refusal and direct the agent toward the explicit secret-request tool when that capability is available.

Do not reinterpret arbitrary native question requests as Garcon secret requests. Their provider contract expects an ordinary answer, and silently returning a different kind of result would be ambiguous.

Also reject attempts to answer such a question through the generic controller decision path. Existing historical rows remain displayable, but they must not render an actionable masked form that sends plaintext through ordinary question handling.

The asynchronous question contract already excludes secret-marked questions in [`crates/garcon-contract/src/async_user_questions.rs:72`](../crates/garcon-contract/src/async_user_questions.rs#L72) and [`contract/async-user-questions.ts:61`](../contract/async-user-questions.ts#L61).

### 8.4 Provider normalization and native Reload

Codex dynamic tool calls currently fall back to ordinary external tool messages and publish their input and result content in [`crates/garcon-agent-codex/src/app_server/converter.rs:332-362`](../crates/garcon-agent-codex/src/app_server/converter.rs#L332-L362).

That behavior must not apply to the new tools.

Recognize the exact Garcon-owned tool definitions before generic conversion. Normalize or suppress their raw native inputs and results at every ingestion boundary:

- Live app-server notifications.
- Paginated native history.
- Legacy JSONL normalization.
- Explicit Reload.
- Fork and native-history reconstruction.

Relevant implementation:

- [`crates/garcon-agent-codex/src/app_server/converter.rs`](../crates/garcon-agent-codex/src/app_server/converter.rs).
- [`crates/garcon-agent-codex/src/history_normalizer.rs:285-318`](../crates/garcon-agent-codex/src/history_normalizer.rs#L285-L318).
- [`crates/garcon-agent-codex/src/jsonl_tool_use_converter.rs`](../crates/garcon-agent-codex/src/jsonl_tool_use_converter.rs).
- [`crates/garcon-agent-codex/src/legacy_history_projection.rs`](../crates/garcon-agent-codex/src/legacy_history_projection.rs).
- [`crates/garcon-agent-codex/src/history_loader.rs`](../crates/garcon-agent-codex/src/history_loader.rs).

A live request becomes actionable only through its registered response capability, never through recognition of a historical tool row.

Imported historical calls may produce normalized, non-actionable status rows. They must not manufacture permission capabilities or duplicate active cards.

The opaque ref and file path necessarily enter the native tool response and may be retained in provider-native history. They are not the credential. Remove them from Garcon's normalized tool history. The actual answer must never be present in the native protocol, native history or model prompt.

### 8.5 Derived projections

The source rows must be safe before publication. Client-side redaction is not a substitute.

Exclude secret request and consumer evidence from transcript-search extraction and preview generation. In particular, avoid generic tool-input extraction in [`crates/garcon-search/src/message_projector.rs:27-60`](../crates/garcon-search/src/message_projector.rs#L27-L60).

Update exhaustive message handling in [`crates/garcon-ledger/src/presentation.rs`](../crates/garcon-ledger/src/presentation.rs) and the owning chat projection code.

Public shares, exports, handoff artifacts and CLI transcript presentations may show a fixed status such as “Credential provided” or “Credential request declined.” They must not reconstruct the secret request, credential reference, path, native arguments or answer.

Secret rows are not user-input candidates, resend candidates or prompt-composition content.

## 9. One-time custody and state machine

### 9.1 Scope

Each one-time credential is bound to an immutable execution identity:

```text
controller serverInstanceId
workspace identity
chatId
chat incarnation
transcriptViewId
runId
permissionOccurrenceId
executorId
worker instanceId
integrationId
producer binding
original native operation
authorized consumer
project identity
issuance primary-session generation
```

For a provider-key probe, also bind:

```text
apiProviderId
endpointId
profile revision
authorized destination and proxy policy
```

Use Garcon's actual project representation: the registered, executor-qualified project path and its captured execution binding. Do not introduce a fictional globally unique `projectId` for this purpose.

The registry's project and provider fields are defined in [`crates/garcon-chats/src/registry_contracts.rs:95-102`](../crates/garcon-chats/src/registry_contracts.rs#L95-L102). The execution context and producer binding are in [`crates/garcon-interface/src/execution.rs:246-285`](../crates/garcon-interface/src/execution.rs#L246-L285).

Capture project identity from the owning execution, not from the current browser selection or an agent-provided path. A project-path change invalidates outstanding grants.

Use the existing ledger incarnation and view capture mechanisms in [`crates/garcon-ledger/src/service/producer.rs:210-280`](../crates/garcon-ledger/src/service/producer.rs#L210-L280).

Possession of a visible ref alone is insufficient. Redemption requires an additional private release capability held by the trusted executor runtime and bound to the original operation.

### 9.2 Reference format

Generate a fresh 128-bit random identifier for each successful answer:

```text
secret-ref:<32 lowercase hexadecimal characters>
```

Use a cryptographically secure random source with an injectable test implementation.

Generate a separate 256-bit redemption capability for the executor's private runtime. The model never sees that capability.

Neither identifier is derived from the credential value. Neither is a permanent credential generation.

Reject malformed refs before lookup. Treat nonexistent, expired, spent, wrong-scope and wrong-consumer refs as the same externally visible unavailable result.

Do not implement a reference listing endpoint.

Garcon does not need a stored HMAC salt. Deterministic reference reconstruction is unnecessary because no unredeemed reference survives a controller restart.

### 9.3 Bounds and expiry

| Resource | V1 limit |
|---|---|
| One-time secret value | 8 KiB UTF-8 |
| Pending answer lifetime | 10 minutes from request registration |
| Unredeemed ref lifetime | 5 minutes from answer acceptance, never beyond the originating run |
| File lifetime | 15 minutes maximum, never beyond active execution cleanup |
| Simultaneously pending secret requests per chat | 1 |
| Staged and issued credentials globally | 256 |
| Global in-memory credential payload budget | 2 MiB |
| Maintenance interval | 1 minute |

Use an injected monotonic clock for deadlines. Wall-clock timestamps are for display only.

Reject invalid UTF-8, empty values, NUL bytes and oversized answers. Preserve meaningful whitespace. Apply additional consumer-specific validation before accepting a credential for an HTTP-header consumer.

Expiry is checked on every transition and consumption. The periodic sweep bounds resource retention; it does not establish whether an expired ref is usable.

Use existing permission limits and admission infrastructure in addition to these stricter limits. Do not evict another chat's live credential to admit a new request.

### 9.4 States

```mermaid
stateDiagram-v2
    [*] --> Pending
    Pending --> Claimed: Browser claims occurrence
    Pending --> Declined: Explicit decline
    Pending --> Expired: Deadline
    Pending --> Cancelled: Run or binding retired
    Claimed --> Pending: Definite non-dispatch, still valid
    Claimed --> Staged: Valid answer admitted
    Staged --> Issued: Permission acknowledged and ledger commit succeeds
    Staged --> Retired: Failure, ambiguity or invalidation
    Issued --> Spent: Atomic authorized take
    Issued --> Expired: Deadline
    Issued --> Retired: Execution or session retired
    Spent --> [*]
    Expired --> [*]
    Declined --> [*]
    Cancelled --> [*]
    Retired --> [*]
```

`Pending` and `Claimed` are represented by existing permission actionability. `Staged` and `Issued` belong to the secret service. `Spent` is the removal of an entry, not a durable tombstone.

### 9.5 Answer and release protocol

A secret value must not be inserted into the existing journaled permission RPC.

Use a two-phase operation.

#### Phase A: authorize and commit the decision

1. The browser submits a write-only answer.
2. Validate the current browser principal and request body.
3. Acquire the existing chat command serialization boundary with the normal interactive deadline.
4. Validate the transient occurrence, expected view, request kind, active execution and captured owner.
5. Claim the existing permission occurrence with its ledger pin.
6. Reserve the bounded secret-storage budget.
7. Stage the credential in process memory. It is not yet redeemable.
8. Send the existing `permissions.respond` RPC with a credential-free decision.
9. The provider adapter acknowledges that the native request is still owned and reserves it for secret release. It does not yet answer the native model call with a ref.
10. Complete the existing permission claim, appending `permission-resolved` with the sanitized decision.
11. Recheck the active run, view, project, executor, worker and primary-session identity.
12. Promote the staged value to an issued entry.
13. Deliver its release grant to the captured executor operation.

The existing permission completion implementation in [`crates/garcon-ledger/src/service/permissions.rs:232-257`](../crates/garcon-ledger/src/service/permissions.rs#L232-L257) already rejects stale claims, runs and views. Preserve that behavior.

Use a service-owned task tracker for the admitted mutation, rather than tying its lifetime to the browser's HTTP connection.

On definite non-dispatch, discard the staged answer and restore the permission claim only if it is still valid. A user must re-enter the credential.

On ambiguous delivery, failed ledger commit, stale identity or cancelled execution, discard the staged answer and retire the occurrence. Never retry the secret automatically.

A release grant that cannot be delivered also invalidates the issued entry. A prior durable approval remains an accurate historical record of the user's decision, not proof of successful delivery.

The provider's reserved native call must have a bounded deadline and complete with a safe failure if release never arrives.

#### Phase B: release the result or consume the value

The executor's secret-request facet receives a scoped release grant containing the opaque ref, private redemption capability, occurrence and consumer identity.

For `ref`, the integration completes the native request with the opaque ref. Its operation-local registry retains the private redemption capability for the next authorized tool invocation.

For `file`, the executor immediately invokes the file consumer. Only the resulting file path goes to the native tool call.

The native integration cannot obtain the secret value through the grant. Only the executor-local delivery service may invoke the reverse consumption operation.

### 9.6 Single-use guarantee

The controller's authoritative redemption operation is an atomic, non-yielding removal from the issued map.

Conceptually:

```text
takeAuthorized(request):
    validate authenticated transport and integration
    locate issued entry
    validate reference, private capability and complete execution scope
    validate deadline and consumer
    remove entry from the map
    transfer sole ownership of the stored value to the delivery operation
```

There is no separate `get` followed by an asynchronous `delete`.

Because the controller runs on one local event loop, the validation and removal can execute without an intervening await. The second concurrent redemption observes no entry.

Remove the value before serialization into a reply. If encoding, authorization revalidation, transmission, worker delivery or the final consuming operation fails, do not restore it.

Use a non-cloneable sensitive-value owner for staged and issued values. Minimize intermediate copies and clear owned buffers on drop where practical.

This is an **at-most-once disclosure guarantee**, not exactly-once successful external execution.

| Event | Result |
|---|---|
| Two simultaneous authorized consumes | At most one obtains the value |
| Wrong chat or consumer attempts redemption | Denied; original entry remains usable |
| Ref expires before consumption | Value discarded |
| Controller crashes before take | Value lost |
| Controller crashes after take | No recoverable copy |
| Worker disconnects after take but before receipt | Value lost; outcome unknown |
| External service accepts request but response is lost | Ref remains spent |
| Executor creates file but reply is lost | File may exist until cleanup; ref remains spent |

A secret is never handed out unless its stored entry has already ceased to exist.

### 9.7 Invalidation and restart

Invalidate outstanding values on:

- Run termination, interruption or abandonment.
- Native operation retirement.
- Producer binding replacement or retirement.
- Executor instance replacement.
- Primary-session replacement after answer issuance.
- Project reassignment.
- Transcript-view replacement.
- Chat deletion or ownership transfer.
- Provider profile or assignment change for a bound provider-key consumer.
- Controller shutdown.
- Expiry.

Use existing callbacks including `subscribe_run_ended_committed`, `subscribe_run_abandoned` and `subscribe_permission_retired` in [`crates/garcon-ledger/src/service/producer.rs:269-280`](../crates/garcon-ledger/src/service/producer.rs#L269-L280) and [`crates/garcon-ledger/src/service/permissions.rs:386-399`](../crates/garcon-ledger/src/service/permissions.rs#L386-L399).

Index the small live set by owning run and executor generation so routine invalidation does not scan transcripts or all chats.

Pending, unanswered permissions can follow Garcon's existing same-worker reconnect behavior until their shorter secret deadline. An answer in flight or an issued grant does not survive primary-session replacement. A replacement connection must never receive a previous session's credential delivery.

Controller restart starts with no secret requests, staged values, issued refs or redemption capabilities. Historical ledger facts remain historical. Do not synthesize terminal rows on restart.

A remote worker may still have an old native turn or a previously delivered file. It must retire outstanding release reservations when the controlling authority disappears. Previously delivered files remain subject to local cleanup; a controller restart cannot guarantee their immediate removal.

No new busy-ness predicate is necessary. Continue using [`ChatExecutionCoordinator::owns_execution`](../crates/garcon-execution/src/chat_execution_coordinator.rs#L268) and [`ChatProcessingActivity::phase`](../crates/garcon-chats/src/chat_processing_activity.rs#L24). Pending action is already derived from the transient feed by [`ChatTransientFeedStore::has_pending_user_action`](../crates/garcon-chats/src/chat_transient_feed.rs#L303-L309).

## 10. Executor protocol

### 10.1 RPC inventory

The current protocol revision is `126` in [`crates/garcon-link/src/rpc_protocol.rs:19`](../crates/garcon-link/src/rpc_protocol.rs#L19).

Bump it for each independently committed wire-contract change. The first such change uses revision `127` on this baseline.

| RPC | Direction | Lane | Continuity | Change |
|---|---|---|---|---|
| `credentials.resolve` | Worker → controller | Primary | Session | Extend the typed provider credential result; support scoped discovery resolution |
| `apiProviders.discoverModels` | Controller → worker | Primary | Journaled | Replace credential literals with authorized operation references |
| `permissions.respond` | Controller → worker | Primary | Journaled | Existing decision shape; secret approvals contain no sensitive payload |
| `secretRequests.release` | Controller → worker | Primary | Session | New; bind an approved grant to the reserved native occurrence |
| `secretRequests.consume` | Worker → controller | Primary | Session | New; atomic removal and one-time transfer |
| `controllerCli.request` | Worker → controller | Operation-specific | Session | No secret-request operations added |

The existing classifications are defined in [`crates/garcon-link/src/rpc_protocol.rs:198-268`](../crates/garcon-link/src/rpc_protocol.rs#L198-L268).

`secretRequests.release` and `secretRequests.consume` are session operations because the capabilities and authorization end with that session. They must not be replayed or delivered to a replacement session.

Do not classify consumption as journaled. [`crates/garcon-link/src/rpc_journal.rs`](../crates/garcon-link/src/rpc_journal.rs) intentionally retains completed replies for reconciliation. A journaled credential reply would violate the custody and single-use contract.

File delivery uses the credential lane, not the Files bulk lane. The transfer is a bounded credential payload to a dedicated authorized consumer, not a general-purpose file write.

### 10.2 Request shape

`secretRequests.release` carries:

- The original scoped operation and occurrence identities.
- The intended delivery and consumer.
- The opaque ref.
- A private, random redemption capability.
- A remaining validity duration.

It contains no credential value or caller-selected file path.

`secretRequests.consume` carries:

- The opaque ref.
- The private redemption capability.
- The captured operation identity.
- The exact consumer kind.

The controller derives executor identity from the authenticated connection and validates the bound integration. It does not trust an `executorId` supplied by the worker as proof of ownership.

The response is a dedicated, strictly bounded wire type carrying the one-time value to the executor's private delivery service.

Neither RPC is permitted through a generic browser or CLI envelope.

Use a maximum encoded request or response of 64 KiB and a short operation deadline. The actual one-time value is limited to 8 KiB. Reject oversize payloads before dispatch or serialization.

### 10.3 Session fencing

Implement the controller-side facet in [`crates/garcon-remote-client/src/remote_client/remote_agent_integration.rs`](../crates/garcon-remote-client/src/remote_client/remote_agent_integration.rs).

Use the captured session backing rather than the normal reconnect-and-reacquire behavior of [`crates/garcon-remote-client/src/remote_client/sessions.rs:216-293`](../crates/garcon-remote-client/src/remote_client/sessions.rs#L216-L293).

A secret release is specifically addressed to the session that authorized it.

Register reverse consumption alongside credential resolution for both:

- [`crates/garcon-remote-client/src/executor_manager/remote.rs`](../crates/garcon-remote-client/src/executor_manager/remote.rs).
- [`crates/garcon-remote-client/src/executor_manager/local.rs`](../crates/garcon-remote-client/src/executor_manager/local.rs).

`garcon-remote-client` must not gain a direct chat or ledger dependency. Inject the authorization and consumption callback from the controller, following the existing credential-resolver composition pattern.

Adapt worker dispatch in [`crates/garcon-executor/src/executor_rpc_server.rs`](../crates/garcon-executor/src/executor_rpc_server.rs) and reverse-call construction in [`crates/garcon-executor/src/worker.rs`](../crates/garcon-executor/src/worker.rs).

Update exhaustive RPC routing, manifest capability validation and wire bounds in:

- [`crates/garcon-link/src/rpc_protocol.rs`](../crates/garcon-link/src/rpc_protocol.rs).
- [`crates/garcon-link/src/rpc_routing.rs`](../crates/garcon-link/src/rpc_routing.rs).
- [`crates/garcon-link/src/rpc_admission.rs`](../crates/garcon-link/src/rpc_admission.rs).

Revalidate session and execution authority immediately before reply publication. If authorization is lost after atomic consumption, discard the reply and leave the credential spent.

Bulk failure must neither invalidate a healthy primary credential operation nor cause any fallback or retargeting.

## 11. Browser HTTP and WebSocket contracts

### 11.1 Answer endpoint

Add a browser-only workspace mutation:

```text
POST /api/v1/chats/secret-requests/answer
```

Define the contract in:

```text
crates/garcon-contract/src/secret_requests.rs
contract/secret-requests.ts
```

Use the existing transient control identity from [`contract/chat-transient-feed.ts:38-43`](../contract/chat-transient-feed.ts#L38-L43).

```ts
type SecretRequestAnswer =
  | { type: 'provide'; value: string }
  | { type: 'decline' };

interface SecretRequestAnswerRequest {
  control: ChatTransientControlAction;
  transcriptViewId: string;
  answer: SecretRequestAnswer;
}

interface SecretRequestAnswerResponse {
  permissionOccurrenceId: string;
  status: 'provided' | 'declined';
}
```

The extra view ID is checked against the current transient row and claimed ledger view.

Do not accept:

- An executor, provider or project override.
- A ref supplied by the browser.
- A replacement destination or consumer.
- A permanent credential generation.
- An external credential reference.
- A generic permission response.
- Unexpected fields.

The browser does not receive the resulting ref, release capability, file path or credential.

Use strict request decoding, body admission and fixed error messages. The bounded, cancellation-aware authentication body reader in [`crates/garcon-http/src/auth_body.rs:16-100`](../crates/garcon-http/src/auth_body.rs#L16-L100) is the precedent. Extract reusable bounded-body machinery where appropriate.

Use an encoded JSON body cap of 64 KiB, a five-second body-read deadline and separate small admission capacity. Validate the decoded value's independent 8 KiB limit.

Authenticate before accepting the answer. Require a current browser principal, as distinguished from direct and delegated CLI ingress by [`HttpRouteContext::browser_principal`](../crates/garcon-http/src/http_route_types.rs#L98-L106). Preserve the existing workspace write fence and authorization checks through dispatch.

Register the route through [`crates/garcon-controller/src/chat_surface/commands.rs`](../crates/garcon-controller/src/chat_surface/commands.rs) and a dedicated `garcon-http` route module.

Do not use a general replayable command helper for this operation. The claimed occurrence is the single-use mutation identity.

### 11.2 Error behavior

Use stable codes in the Rust and TypeScript error contracts.

| HTTP status | Code | Meaning |
|---|---|---|
| 400 | `SECRET_ANSWER_INVALID` | Invalid request shape or credential format |
| 401/403 | Existing authentication or authorization error | Browser authority missing or no longer current |
| 409 | `SECRET_REQUEST_NOT_ACTIONABLE` | Already claimed, answered, expired, retired or stale |
| 409 | `SECRET_REQUEST_CONTEXT_CHANGED` | The original authorized execution context changed |
| 413 | `SECRET_ANSWER_TOO_LARGE` | Body or decoded value exceeds its bound |
| 429 | `SECRET_REQUEST_CAPACITY` | Bounded admission exhausted |
| 503 | `SECRET_DELIVERY_UNAVAILABLE` | Definite non-dispatch or unavailable executor |
| 503 | `SECRET_DELIVERY_OUTCOME_UNKNOWN` | Delivery may have occurred; no automatic retry |

Never return validation input, rejected field values, serialized provider errors or upstream response bodies.

On an unknown outcome, refresh the authoritative chat state. If the occurrence remains actionable after a confirmed non-dispatch, the user can enter a new answer. Otherwise the agent must make a new request.

### 11.3 Transient feed and WebSocket events

Reuse the existing:

- `chat-messages`.
- `chat-transient-feed-mutation`.
- Chat snapshot's transient feed.
- Processing and activity projections.

Definitions:

- [`crates/garcon-contract/src/chat_transient_feed.rs`](../crates/garcon-contract/src/chat_transient_feed.rs).
- [`contract/chat-transient-feed.ts`](../contract/chat-transient-feed.ts).
- [`crates/garcon-contract/src/ws_events.rs`](../crates/garcon-contract/src/ws_events.rs).
- [`contract/ws-events.ts`](../contract/ws-events.ts).

Extend the transient feed row with a typed, optional secret-request presentation context valid only for the secret-request tool:

```ts
interface SecretRequestPresentation {
  executorId: string;
  projectPath: string;
  expiresAt: string;
  destination?: {
    providerLabel: string;
    origin: string;
    proxyMode: 'inherit' | 'direct' | 'custom';
  };
}
```

The controller derives this context from the captured execution. It is not trusted provider-supplied display metadata.

The transient context has no credential value, ref, private capability, connection secret, private header or internal storage identifier.

The existing permission claim removes actionability immediately. Preserve its restoration only after definite non-dispatch.

Use the existing server-event-wiring queue so lifecycle-dependent transcript delivery retains the ordering defined by ADR-033 and Transcript Ledger V5. Do not publish a second synchronous secret-event stream.

## 12. Web UI

### 12.1 Placement

```text
web/src/lib/api/
  secret-requests.ts

web/src/lib/chat/conversation/
  secret-request-service.ts

web/src/lib/chat/transcript/
  secret-request-presentation.ts

web/src/lib/components/chat/transcript/
  SecretRequestCard.svelte
```

Integrate with the existing:

- [`PermissionRequestRow.svelte`](../web/src/lib/components/chat/transcript/PermissionRequestRow.svelte).
- [`ConversationTranscriptItem.svelte`](../web/src/lib/components/chat/transcript/ConversationTranscriptItem.svelte).
- [`conversation-permission-service.ts`](../web/src/lib/chat/conversation/conversation-permission-service.ts).
- [`transient-feed-state.ts`](../web/src/lib/chat/transcript/transient-feed-state.ts).
- [`conversation-feed-items.ts`](../web/src/lib/chat/transcript/conversation-feed-items.ts).
- [`web/src/lib/events/handlers/permissions.ts`](../web/src/lib/events/handlers/permissions.ts).

Use a specialized card branch rather than adding another input type to `QuestionForm.svelte`.

### 12.2 Card presentation

A live ref request displays:

```text
Provider key requested

The agent wants to test a replacement API key.

Executor: Build host
Project: /work/project
Destination: https://provider.example
Proxy: Inherit

The key is used for one model-list request.
It will not be saved to the provider profile.

[ Password input                              ]

[Decline]                         [Provide key]
```

A file request displays:

```text
Private credential file requested

Executor: Build host
Project: /work/project

The agent and other processes running as this operating-system
account can read the file. It will be deleted automatically,
but copies cannot be revoked.

[ Password input                              ]

[Decline]                        [Create file]
```

Use the existing visual language for permission cards, semantic color tokens, localized copy and accessible native form controls.

Historical cards display status only. They never render an answer form.

Do not provide an Always allow action.

### 12.3 DOM-only secret handling

The one-time credential exists in the password input until submission. It must not be bound to a Svelte `$state` value, writable store, parent callback state, question-answer map, browser notification, draft or recovery cache.

Use the Svelte 5 DOM reference pattern documented in [Svelte 5 `bind:this`, pinned at `bd4f4bd3d451ededfea2fdbb43f9d4cb497b3645`](https://github.com/sveltejs/svelte/blob/bd4f4bd3d451ededfea2fdbb43f9d4cb497b3645/documentation/docs/03-template-syntax/12-bind.md#L378-L399).

The component owns:

- The input element reference.
- Non-sensitive validity and submission flags.
- The current occurrence identity.
- A sanitized error classification.

On submit:

1. Capture the owning occurrence and validate the common admission predicate.
2. Read the input's DOM value.
3. Construct the write-only request immediately.
4. Clear the DOM input before awaiting the network operation.
5. Submit once through the dedicated API function.
6. Retain no answer for retry.

The unavoidable short-lived JavaScript string and HTTP serialization buffers are transport material, not application state. JavaScript cannot guarantee physical memory zeroization.

Use `type="password"`, disable spellchecking and autocorrection, avoid browser form submission to a URL, and request that browsers avoid autofill. Do not promise control over password-manager extensions or browser internals.

Clear the input on:

- Submission or decline.
- Chat, view or occurrence change.
- Loss of actionability.
- Card destruction or virtualization.
- Authentication repair, logout or authorization loss.
- Page suspension or navigation.

A keyed remount of the small input subtree by occurrence identity is acceptable for isolation. Do not remount the composer, dock or conversation panel.

Use `$derived` for presentation and admission, callback props for actions and `$effect` only for necessary DOM clearing or lifecycle cleanup. Do not mirror server data through effects.

Click and Enter use the same form submission handler. The handler must recheck the same predicate used to disable the button.

### 12.4 Transport and stale responses

Use the existing authenticated HTTP client in [`web/src/lib/api/client.ts`](../web/src/lib/api/client.ts). Add a dedicated, non-replaying request function that does not retain request bodies in error objects, diagnostics or recovery queues.

Do not call the existing `submitReplayedCommand` flow used by ordinary permission decisions.

A late response belongs to the original occurrence, not the currently selected chat. On completion, compare the captured chat, occurrence, server instance and view before changing presentation.

Do not optimistically claim that a file exists or that a key was accepted by a provider. The answer HTTP receipt represents the user's decision; the consuming tool's status represents the subsequent operation.

## 13. CLI and delegated authority

### 13.1 Why V1 does not use a CLI secret command

The existing CLI uses private local IPC, not authenticated per-agent identity.

- [`crates/garcon-cli/src/client/discovery.rs`](../crates/garcon-cli/src/client/discovery.rs).
- [`crates/garcon-cli/src/client/ipc_http.rs`](../crates/garcon-cli/src/client/ipc_http.rs).
- [`crates/garcon-http/src/cli_listener.rs`](../crates/garcon-http/src/cli_listener.rs).
- [`crates/garcon-executor/src/cli_gateway.rs`](../crates/garcon-executor/src/cli_gateway.rs).
- [`crates/garcon-http/src/controller_cli_routes.rs`](../crates/garcon-http/src/controller_cli_routes.rs).
- [`crates/garcon-remote-client/src/remote_client/cli_dispatcher.rs`](../crates/garcon-remote-client/src/remote_client/cli_dispatcher.rs).

The current delegated policy is defined in [Executor CLI, Delegated Authority](executor/cli.md#delegated-authority). It explicitly distinguishes authenticated executor identity from a caller's declared chat attribution.

A CLI process can share an OS account and project directory with other agents and terminals. Neither the current directory, `GARCON_RUNTIME`, a `chatId` argument nor the executor principal proves that the process belongs to the requesting run.

Therefore V1 adds:

- No `garcon-cli secret request`.
- No `garcon-cli secret get`.
- No `garcon-cli secret run`.
- No CLI read or write endpoint for permanent credential values.
- No CLI or gateway operation for answering a secret card.

This avoids building a second agent-identity protocol inside the CLI bridge.

### 13.2 Existing CLI behavior

Preserve provider management and executor management through the existing direct and forwarded paths.

The effective CLI grant may allow provider assignment, executor management or ordinary permission decisions. It never authorizes one-time secret answers or redemption.

Specifically:

- A delegated executor with a full or custom permission grant cannot answer a secret card through `/api/v1/chats/permissions/decision`.
- The verified private controller CLI cannot answer it either.
- The browser-only secret endpoint is absent from `CLI_OPERATIONS`.
- CLI history and status views expose only safe status.
- The explicit executor connection export remains an existing, separately authorized management action.

The relevant route classifications are in [`crates/garcon-link/src/cli_protocol.rs:68-104`](../crates/garcon-link/src/cli_protocol.rs#L68-L104) and [`cli_protocol.rs:508-550`](../crates/garcon-link/src/cli_protocol.rs#L508-L550).

Keep the existing direct-controller and forwarded command implementations aligned. Do not introduce a gateway fallback, additional listener, caller-supplied origin or generic proxy.

A future CLI consumer would require an authenticated operation-bound capability that cannot be selected by a caller, plus a separate security design for inheritance into shared provider processes and arbitrary shell children.

## 14. Security model

### 14.1 Protected assets

The design protects:

- Reusable provider and notification credentials from accidental browser disclosure.
- Credential contents from ordinary configuration snapshots and derived indexes.
- One-time answers from transcript publication, native agent input, model context and command-ledger retention.
- One-time values from cross-chat, cross-project and cross-executor redemption.
- Credential delivery from retry, reconnect and duplicate-consumption races.
- Private credential files from other OS accounts.

### 14.2 Trust boundaries and limitations

Trust:

- The controller process and its storage account.
- The selected executor runtime and its OS account once authorized.
- The browser instance used to enter an answer.
- The explicitly authorized destination of a credential-consuming operation.

Do not trust:

- Provider-generated tool arguments as execution authority.
- Browser-provided executor or project identity.
- An opaque ref alone.
- A delegated CLI principal as a chat identity.
- Native history as an actionable request.
- A recycled worker, RPC session or browser socket.

This follows [Executor Trust Boundary](security.md#executor-trust-boundary).

The design does not protect against:

- A compromised controller account.
- A malicious browser extension, injected application script or browser developer-tools capture.
- A compromised executor receiving an authorized credential.
- An external service deliberately echoing credentials into its responses.
- A user pasting a secret into ordinary chat.
- An agent deliberately exposing a secret after receiving file access.

A browser input is not an isolation boundary against software running within that browser. An owner-only file is not an isolation boundary between processes running under the same account.

### 14.3 Protected filesystem roots

Private credential storage must not be accidentally browsable through Garcon's own Files surface.

The current runtime file service enforces a project-base boundary through [`crates/garcon-runtime/src/files/service.rs`](../crates/garcon-runtime/src/files/service.rs) and [`crates/garcon-base/src/path_boundary.rs`](../crates/garcon-base/src/path_boundary.rs). The default project base can include the account's config directory.

Register credential directories, secret-delivery directories and existing private configuration files as protected paths for the host's general file-serving operations.

Apply protection to:

- Directory listings.
- Direct reads and downloads.
- File revision and identity operations where they would expose protected material.
- Editor saves and directory creation.
- Symlink aliases and resolved targets.
- File attachment and file-mention resolution.
- Other Garcon-owned file export surfaces.

Share canonical protected-root checks across those operations. Do not rely on hiding dotfiles or on browser-side filtering.

Do not place delivery files in a Git worktree. A credential must not appear as an untracked project file, staged change or editor recovery draft.

These checks prevent accidental exposure through Garcon's ordinary file APIs. They do not sandbox terminals, arbitrary Git subprocesses or provider shells running under the same account.

### 14.4 Sensitive-value types

Introduce narrow, non-cloneable sensitive-value types for:

- Credential literals.
- One-time answer bytes.
- Private redemption capabilities.
- Serialized credential-bearing transport material.

Do not derive ordinary `Debug`, `Display` or unrestricted `Serialize` implementations for internal secret owners.

Use explicit serializers only at authorized boundaries. Make conversion to plaintext a narrow, reviewable operation inside the consuming owner.

Use zeroizing buffers where ownership permits. Avoid unnecessary `String`, `Value`, `Opaque`, environment-map and JSON clones.

The existing wire and provider libraries may still allocate copies. The guarantee is controlled ownership and absence from durable/public projections, not perfect erasure of every allocator or OS buffer.

### 14.5 Logging, tracing and error handling

Never log:

- Credential values, fragments or digests.
- One-time refs or private redemption capabilities.
- Secret answer bodies.
- Credential-bearing settings mutations.
- Authorization headers or Telegram token-bearing URLs.
- Secret delivery paths.
- Arbitrary native tool arguments or results for secret tools.
- Raw credential RPC payloads or replies.
- Provider error bodies which could contain credentials.

Use fixed error codes, bounded allowlisted error detail and aggregate metrics.

Permitted diagnostic dimensions include operation kind, delivery kind, outcome category, duration and non-secret executor identity.

Do not include full request objects in panic-containment logs or automatic tracing spans. Apply redaction before errors reach the general error adapter, not only in the final browser response.

Audit HTTP body handling, RPC diagnostics, provider launch diagnostics, websocket publication, developer diagnostics and test failure output. Reverse proxies must also be configured not to record request bodies.

### 14.6 Transport protection

Require HTTPS for non-loopback browser credential entry (not enforced; see "Browser transport" in section 17.9). A deployment terminating TLS at a trusted proxy must use the existing trusted deployment configuration; do not trust arbitrary forwarding headers.

Continue using authenticated Noise transport for Local and remote executor credential operations. No additional credential channel, websocket endpoint or transport encryption scheme is introduced.

Do not transmit answers through browser WebSockets. Apart from avoiding accidental fanout and replay, this keeps credential-bearing browser traffic outside ordinary websocket event debugging and compression paths.

## 15. Event-loop and shutdown behavior

The permanent store uses bounded asynchronous filesystem operations. Synchronous security-sensitive platform calls, ownership checks and durability operations run through bounded off-loop work, following [`docs/rust/EVENT-LOOP.md`](rust/EVENT-LOOP.md).

Rules:

- No synchronous filesystem walk on either event loop.
- No unbounded credential-directory scan during startup.
- No detached persistence operation holding a filesystem handle across teardown.
- No `RefCell` borrow held across an await.
- No global credential lock held during a user interaction, remote call or external HTTP request.
- No whole-transcript scan to find, validate or expire credentials.
- No additional SQLite database for either tier.

Use `Rc`, `RefCell`, `Cell` and injected clocks and identifier generators for controller-local state. Use bounded `spawn_blocking` tasks for platform file operations and tracked admissions for mutations.

On controller shutdown:

1. Seal new credential admissions.
2. Invalidate staged and issued one-time values.
3. Cancel pending release operations and expiry tasks.
4. Drain admitted permanent writes and file cleanup.
5. Drain existing execution, publication and storage owners.
6. Release the controller lease last.

On executor shutdown:

1. Fence new delivery operations.
2. Fail pending native secret reservations with sanitized outcomes.
3. Close delivery handles.
4. Attempt cleanup of delivered and partial files.
5. Drain the delivery tracker before releasing worker storage custody.

Use the existing controller cleanup composition in [`crates/garcon-controller/src/server/cleanup.rs`](../crates/garcon-controller/src/server/cleanup.rs) and existing executor lifecycle owners. Startup failure must unwind the credential owners as well as normal shutdown.

## 16. Migration and rollout

### 16.1 Disk format changes

Upgrade:

- `api-providers.json` from version 2 to version 3.
- `notifications.json` from version 1 to version 2.

The existing versions are defined in [`crates/garcon-stores/src/api_providers/store.rs:165-182`](../crates/garcon-stores/src/api_providers/store.rs#L165-L182) and [`crates/garcon-stores/src/telegram_settings_store.rs:325-363`](../crates/garcon-stores/src/telegram_settings_store.rs#L325-L363).

Perform a one-way extraction during startup while the controller holds its config-root lease:

1. Read and validate the complete existing configuration.
2. Determine credential slots.
3. Create private credential generations.
4. Build and atomically publish the new reference-only configuration.
5. Validate the resulting references.
6. Continue startup only after the relevant owner has established its authoritative configuration.

Preserve profile IDs, endpoint IDs, assignments, model inventory, provider revisions, Telegram identity and recipient configuration. Moving a credential without changing its value does not itself change the public profile revision.

Remove old `apiKey`, `apiKeyLabel`, arbitrary header values and `botToken` fields from the new disk format.

A crash before settings publication leaves the old configuration authoritative. A crash afterward leaves the new configuration authoritative. The startup sweep handles unreachable candidate generations.

Do not maintain dual-format normal readers or continue writing the old shape. Legacy-format parsing exists only in the one-way migration boundary.

Do not create a new plaintext backup file in the application directory. Document that existing backups, old workspace copies and filesystem snapshots may still contain credentials.

### 16.2 Failure policy

Migration must not:

- Convert a malformed existing credential to an empty key.
- Publish settings referring to missing files.
- Clear a profile's assignments.
- Rewrite the original file before replacement credential files are durable.
- Log the contents of invalid configurations.
- Delete possibly referenced generations after an uncertain write.

A malformed or inaccessible configured credential fails closed for the affected consumer.

Preserve provider management's existing distinction between an unavailable custom provider store and the availability of native integrations. Unrelated executor or native-provider availability must not depend on reading every stored credential at startup.

### 16.3 Coordinated release

Controller, executor, CLI, browser and shared contracts ship together.

Do not implement mixed-version compatibility, legacy browser credential editing, or a second executor protocol.

Update:

- [`docs/providers.md`](providers.md).
- [`docs/security.md`](security.md).
- [`docs/cli.md`](cli.md).
- [`docs/executor/cli.md`](executor/cli.md).
- [`docs/executor/transport.md`](executor/transport.md).
- [`docs/file-structure.md`](file-structure.md).
- [`docs/rust/MAP.md`](rust/MAP.md).
- [`docs/transcript-ledger-v5-design.md`](transcript-ledger-v5-design.md), with a narrow amendment covering safe secret-request permission evidence and its nonrecoverable custody.
- Applicable agent tool and onboarding guidance.

The release note must explicitly call out the disk extraction, removal of key-derived labels, changed executor onboarding, browser-only answer authority, and the fact that one-time credentials do not survive restart.

## 17. Test strategy

All credential tests use synthetic, unique canary values. A failed assertion must not print a credential-bearing body, environment, native capture or stored envelope.

Do not commit real transcripts, credentials or captured provider sessions.

### 17.1 Permanent storage unit tests

Owning crates: `garcon-base` and `garcon-stores`.

Test:

- Private file and directory modes.
- Protected Windows DACL creation and validation.
- Existing insecure directories, symlinks, hard links, reparse points and traversal attempts.
- Generation collision and exclusive creation.
- Slot mismatch and malformed generation rejection.
- Missing, unreadable and oversized envelopes.
- Intentionally absent keys versus unavailable configured credentials.
- Replacement, clearing and deletion.
- Multiple header slots and case-insensitive duplicate rejection.
- Failure before credential sync.
- Failure before settings rename.
- Failure after settings rename but before confirmed directory durability.
- Caller cancellation during a write.
- Cleanup failure after successful publication.
- Startup orphan sweep with malformed and unavailable owning configurations.
- Migration interrupted before and after publication.
- Config-root sharing across different sequentially opened workspaces.

Use fixture-controlled writers and deterministic filesystem barriers, following the existing persistence tests in [`crates/garcon-stores/src/persistence.rs`](../crates/garcon-stores/src/persistence.rs) and [`crates/garcon-stores/src/executors/config_store.rs:1050-1115`](../crates/garcon-stores/src/executors/config_store.rs#L1050-L1115).

### 17.2 Provider and Telegram tests

Owning crates:

- `garcon-stores`.
- `garcon-controller`.
- `garcon-execution`.
- `garcon-runtime`.
- `garcon-remote-client`.
- `garcon-executor`.
- Affected provider crates.

Prove:

- Catalog and management projections contain no secret or key fragments.
- No literal appears in execution selections or launch metadata.
- Provider eligibility and assignment rules apply equally to Local and remote calls.
- Profile replacement during asynchronous resolution invalidates the pending result.
- Unassign/reassign does not resurrect an old credential release.
- Revocation between handler completion and reply enqueue prevents disclosure.
- Saved discovery rejects mismatched origin, protocol, proxy, endpoint and executor.
- Unsaved discovery discloses only the explicitly supplied draft to the intended executor.
- Custom header values reach their intended provider without entering ordinary metadata.
- Telegram replacement, clearing, notification delivery and pending-link invalidation use the correct generation.
- A notification for a previous bot cannot apply a recipient link to the replacement bot.
- Error messages and diagnostics contain no canary.

Extend existing endpoint selection cases in [`crates/garcon-stores/tests/cases/api-provider-endpoint-resolver`](../crates/garcon-stores/tests/cases/api-provider-endpoint-resolver) and execution projection tests in [`crates/garcon-execution/src/execution_planning.rs`](../crates/garcon-execution/src/execution_planning.rs).

### 17.3 One-time custody unit tests

Owning crate: `garcon-execution`.

Use injected clocks, random sources and delivery barriers.

Test:

- Successful answer, decline and expiry.
- Duplicate answers from concurrent browser actors.
- Answer after stop, view replacement, deletion or run replacement.
- Failure to claim an occurrence.
- Claim restoration after definite non-dispatch.
- Unknown permission delivery retirement.
- Rollback after ledger commit failure.
- Terminal event between acknowledgment and release.
- Ref format, TTL and collision handling.
- Concurrent consumes yielding a single value.
- Missing, expired, spent and wrong-scope refs.
- Wrong private redemption capability.
- Wrong chat with an identical project path.
- Wrong project under the same chat identity.
- Wrong executor with identical chat and path strings.
- Wrong worker instance, integration, session, run or binding.
- Wrong consumer.
- Successful take followed by cancelled reply publication.
- Disconnect before and after consumption.
- Bounded resource exhaustion.
- Empty service state on restart.

The core witness is a deterministic race with two consumers stopped immediately before the atomic take. Exactly one may obtain ownership, and the issued entry must be absent before either delivery operation can run.

### 17.4 Ledger and contract tests

Owning crates: `garcon-contract`, `garcon-ledger`, `garcon-chats`, `garcon-search`.

Test:

- Rust and TypeScript message round trips.
- Strict parsing of supported delivery/purpose pairs.
- Rejection of secret-bearing fields in lifecycle evidence.
- Generic permission decision rejection for secret requests.
- Native request identities and private capabilities absent from durable rows.
- Existing permission claim, restoration and retirement behavior.
- Pending-action activity during a live request.
- Ordered transcript and terminal websocket publication.
- Historical secret requests becoming non-actionable after restart.
- No secret rows entering search extraction, previews, resend composition or model input.
- Safe export, share, handoff, fork and native Reload projections.

Extend the relevant native witnesses alongside [`crates/garcon-contract/tests/integration/permission_message_contracts.rs`](../crates/garcon-contract/tests/integration/permission_message_contracts.rs), [`crates/garcon-execution/tests/integration/execution_coordinator/permission_commands.rs`](../crates/garcon-execution/tests/integration/execution_coordinator/permission_commands.rs) and [`crates/garcon-execution/tests/cases/permission-commands`](../crates/garcon-execution/tests/cases/permission-commands).

### 17.5 Executor and transport tests

Owning crates: `garcon-link`, `garcon-remote-client`, `garcon-executor`, `garcon-runtime`, `garcon-composition-tests`.

Test:

- Exact RPC method classification and direction.
- Capability advertisement and absence.
- Old protocol revision handshake rejection.
- Strict request and reply bounds.
- Secret release and consume never entering reply-journal retention.
- Stale primary-session rejection.
- Primary replacement while delivery is outstanding.
- Bulk loss leaving primary secret operations available.
- Wrong integration and false executor attribution.
- Disconnect after delivery admission.
- Worker restart and controller restart independently.
- Partial-file cleanup, owner-only file publication and expiry.
- No read or write through ordinary Files APIs.
- Windows handle closure before cleanup.

Build on:

- [`crates/garcon-composition-tests/tests/remote_client/permission_reconnect.rs`](../crates/garcon-composition-tests/tests/remote_client/permission_reconnect.rs).
- [`crates/garcon-composition-tests/tests/remote_client/permission_timeout.rs`](../crates/garcon-composition-tests/tests/remote_client/permission_timeout.rs).
- [`crates/garcon-composition-tests/tests/remote_client/provider_discovery.rs`](../crates/garcon-composition-tests/tests/remote_client/provider_discovery.rs).

### 17.6 Scripted provider tests

Use the real pinned Codex CLI behind the existing scripted model. A protocol double alone does not establish that tool registration, native turn ownership, response routing or history normalization are correct.

Add:

```text
integration-tests/tests/server/
  codex-scripted-secret-requests.test.ts
  codex-scripted-secret-history.test.ts
```

Follow [`codex-scripted-questions.test.ts`](../integration-tests/tests/server/codex-scripted-questions.test.ts), [`codex-scripted-async-questions.test.ts`](../integration-tests/tests/server/codex-scripted-async-questions.test.ts) and [`codex-scripted-provider-admission.test.ts`](../integration-tests/tests/server/codex-scripted-provider-admission.test.ts).

Exercise:

- Tool registration on eligible starts.
- Resume behavior with and without installed tools.
- Ref and file request shapes.
- Manual bypass still requiring explicit input.
- Unsupported ordinary secret-marked question refusal.
- Native request cancellation.
- Duplicate native tool invocation.
- Foreign thread and foreign turn rejection.
- Stale client and subagent routing.
- Successful ref consumption.
- File delivery on the selected executor.
- Model requests containing a ref or path but no answer.
- Native history, explicit Reload, fork and restart behavior.

The canary must be absent from every captured model request, including tool-result continuations.

### 17.7 Browser, server and CLI integrations

Add black-box suites:

```text
integration-tests/tests/server/
  credential-store.test.ts
  provider-credential-release.test.ts
  secret-request-lifecycle.test.ts
  executor-secret-requests.test.ts
  garcon-cli-credential-boundaries.test.ts
  executor-cli-credential-boundaries.test.ts

integration-tests/tests/e2e/
  credential-settings.test.ts
  secret-request-card.test.ts
```

Run cross-boundary cases against managed Local and both remote dial directions.

CLI tests must use real CLI processes and cover:

- Direct controller and forwarded provider management projections.
- Explicit connection export with and without management authority.
- Browser connection reveal denial.
- CLI create and update behavior after browser DTO separation.
- Generic permission allow and deny refusal for secret requests.
- Absence of a forwarded secret-answer operation.
- Revoked management authority and stale session fencing.
- Controller-instance mismatch and uncertain mutation outcomes.

Extend [`crates/garcon-composition-tests/tests/remote_client/cli_allowlist.rs`](../crates/garcon-composition-tests/tests/remote_client/cli_allowlist.rs), [`integration-tests/tests/server/executor-cli-management.test.ts`](../integration-tests/tests/server/executor-cli-management.test.ts) and the existing CLI discovery and lifecycle coverage.

Browser tests must verify:

- Secret fields never receive saved credential text.
- Explicit keep, replace and clear semantics.
- Password input clearing on every lifecycle boundary.
- Click and Enter use the identical admission predicate.
- No secret in application stores, localStorage, sessionStorage or IndexedDB.
- No secret in websocket messages.
- No secret in browser notifications, error banners or retry state.
- Background-chat requests update activity without stealing focus.
- Historical and expired cards are inert.
- Rapid switching does not transfer an input or answer to another chat.
- Lost answer responses do not cause automatic replay.

Include a rapid-switch manual verification note for composer position, focus, scroll stability and dock behavior.

### 17.8 End-to-end leak witness

Use a unique synthetic canary per secret operation. Inspect every relevant output boundary after answer, consumption, failure, restart and Reload.

| Boundary | Permanent literal | One-time answer |
|---|---|---|
| Authorized inbound browser request | Allowed | Allowed |
| Private permanent credential file | Allowed | Forbidden |
| Ordinary settings files | Forbidden for migrated fields | Forbidden |
| Controller volatile custody | Allowed during authorized use | Allowed until consumption |
| Authorized private credential RPC | Allowed | Allowed only after take |
| Authorized provider or consumer | Allowed | Allowed only at final consumer |
| Executor-delivered private file | Not used | Allowed only for `file` |
| Browser response and websocket payload | Forbidden | Forbidden |
| Command ledger and queue | Forbidden | Forbidden |
| Transcript ledger, including WAL | Forbidden | Forbidden |
| Chat metadata and search database | Forbidden | Forbidden |
| Provider-native history | Forbidden by Garcon's credential path | Forbidden |
| Model input and tool-result context | Forbidden by Garcon's credential path | Forbidden |
| Logs, traces and diagnostics | Forbidden | Forbidden |
| Export, share and handoff artifacts | Forbidden | Forbidden |

Test decoded JSON, nested tool results and relevant escaped encodings, not only raw substring scans.

Inspect ledger and search contents through their actual readers as well as raw artifacts where meaningful. Compressed or encoded storage makes a raw-byte scan alone insufficient.

A planted regression at each major boundary must cause its witness to fail.

### 17.9 As built: slices 1-5

Slices 1-5 are implemented. Where the code's architecture required a different
shape, the implementation keeps the intent above and differs as follows. This
section supersedes the earlier text where they disagree.

**Storage layout and ownership.** Each credential-owning settings store opens
its own namespace-scoped `CredentialStore`
([`crates/garcon-stores/src/credentials.rs`](../crates/garcon-stores/src/credentials.rs))
under `<config-dir>/credentials/v1/<namespace>/`, with namespaces
`api-providers` and `telegram`. There is no controller-wide store object; the
provider and Telegram stores open their namespaces while the controller holds
the config-root lease, before anything can read them. Namespace directories
replace the flat `v1/<generation>.json` layout so that startup cleanup of one
namespace never needs to read or reason about another owner's files. The
module split is `credentials/identity.rs` (slots, generations, references) and
`credentials/files.rs` (envelope encoding and validation). Publication
(candidate, settings write, discard) lives in each owner's commit path, and
one-way extraction lives in the owner's legacy parser
([`api_providers/store/legacy.rs`](../crates/garcon-stores/src/api_providers/store/legacy.rs)
and `telegram_settings_store.rs`), so no separate `publication.rs` or
`migration.rs` exists.

**Filesystem primitives.** `SecureDirectory`
([`crates/garcon-base/src/private_file/secure_directory.rs`](../crates/garcon-base/src/private_file/secure_directory.rs))
opens each directory component with `O_NOFOLLOW | O_DIRECTORY`, creates it
`0700` with `mkdirat` and sets that mode explicitly so the process umask cannot
narrow it, and verifies the owner and an exact `0700`. The mode is set on a
handle opened without following links (when the umask left the new directory
unreadable, on Linux through an `O_PATH` handle, elsewhere with a no-follow
`chmodat`), and only while the directory belongs to this account and grants
nothing to others, so whatever replaces a new directory is refused with its
permissions untouched; files are created with
`O_CREAT | O_EXCL | O_NOFOLLOW`, set to `0600` on the new descriptor before
anything is written, synced, verified owner-readable and private, and the
directory is synced. Owner-only settings candidates are likewise set to `0600`
on their descriptor. Every chain component, whether this open created it or an earlier
interrupted open did, is made durable by syncing its parent before the chain
is used, so a reference can never be published into a directory entry that a
crash could lose. Directory sync shares the single
platform policy of `JsonFileStore::sync_directory`: the errors that policy
classifies as unsupported directory sync are tolerated, every other error fails
the operation. Credential references are published through that same atomic
writer, so a credential-only stricter policy would not raise the pair's
durability and would stop controller startup on such filesystems. Windows has
no directory flush for these handles, matching the atomic writer. Reads verify a regular, single-link, owner-only file within a size
limit before reading. All filesystem work runs in `spawn_blocking`. On Windows
the directory is created with a protected owner-only inheritable DACL and files
with an explicit owner-only DACL, both verified after creation. The Windows
store keeps a handle to every directory of the chain, opened without delete
sharing, so none of them can be renamed or replaced while the store is open, and
each operation confirms that the configured path still identifies the opened
directory; the SID and
DACL helpers moved from `garcon-ipc` into
[`private_file/windows_security.rs`](../crates/garcon-base/src/private_file/windows_security.rs),
which `garcon-ipc` now reuses. `SensitiveString` and `SensitiveBytes`
([`crates/garcon-base/src/sensitive.rs`](../crates/garcon-base/src/sensitive.rs))
are non-cloneable, zeroizing holders with redacted `Debug`.

**Retention and cleanup.** Candidates and in-flight reads hold a typed
`CredentialLease` (an in-memory generation counter) instead of the string-keyed
`reference_retention` primitives. After a confirmed settings write the owner
discards superseded generations that no lease retains; a generation still held
by an in-flight read, an abandoned candidate whose removal failed, an abandoned
candidate whose settings file had changed meanwhile (the file now in place may
already refer to it), or the
candidate of an uncertain write remains until the next startup sweep, which
removes only structurally valid generation names in bounded batches after the
owner has loaded its authoritative settings. A directory scan keeps one open
iterator and examines a bounded number of entries per blocking step, counting
foreign names toward that bound; the sweep reads each entry once, and the
missing-owner check stops at the first generation it finds. On Unix the store
works through the directory it opened at startup, so it confirms that this is
still the directory at the configured path before every create, read, listing
and removal, and both owners confirm it again right before each settings write,
including clears and deletions. The check walks the chain again without
following links and requires every component to still be private to this account
(on Windows the held handles are checked again). If a restore moved or replaced the
directory, or a component was opened to other accounts,
the change is refused, no generation is removed from either copy, and saved
credentials stay unreadable until a restart. The startup sweep is
best effort: once the authoritative settings are published, a removal failure is
logged by error kind and retried at the next startup instead of blocking it. One
entry that cannot be removed does not stop the sweep: the remaining orphans are
still removed and synced, and the first error is reported at the end. Superseded generations are
filtered against the newly committed snapshot's reachable set before removal,
and a version 3 file that gives one generation to more than one slot is
corrupt, so one provider's cleanup can never delete another provider's live
credential. An uncertain settings write
(renamed, durability unknown) makes the owning store unavailable until restart
and discards nothing; for Telegram the failing request itself already answers
`NOTIFICATION_STORAGE_UNAVAILABLE` and announces the settings change, so every
browser learns about it. Clearing the token first switches notifications off and
then removes the token, so a failure between the two never leaves notifications
enabled for the next bot. A Telegram change that committed but whose reply
cannot be built answers `NOTIFICATION_SETTINGS_REFRESH_REQUIRED`; a
failing change listener is logged and never turns a committed change into an
error. The editor treats both codes, and any reply that did not come from the
controller, as an unknown outcome of a token, link or recipient change. The
browser settings store owns that state, so it survives closing the panel: it
pauses every Telegram change until a settings refresh started after the failure
succeeds or the status reports a newer Telegram revision. While the store is unavailable the redacted Telegram
status carries `storageUnavailable: true` (omitted otherwise), because the
controller still reports its previous in-memory snapshot and a refresh cannot
establish what was committed; the editor then keeps every Telegram change
paused, shows the restart notice and treats Telegram as not ready. The
notification switch always shows the saved preference; turning it on requires a
readable token and a linked recipient, turning it off does not. The
unavailable status leaves the Telegram revision unchanged, so at an equal
revision the browser store prefers it, and accepts an available status again
only from a refresh started after the unavailable one arrived. A pairing link
expires without a write, so at an equal revision a delayed status never turns an
expired link back into a pending one. The settings read itself reports a missing owner file
([`CredentialStore::load_owner`](../crates/garcon-stores/src/credentials.rs)),
so no separate existence check can disagree with it. Only a missing settings
file over an empty namespace is a first initialization, and it publishes the
empty settings with a non-overwriting create (a synced, exclusively created
temporary file hard-linked into place; every atomic write creates its temporary
file exclusively, retries a name collision, and removes only a temporary it
created and did not rename) and never sweeps; if the owner file appears
concurrently the read restarts and loads it. Startup refuses, without
publishing or sweeping, when the namespace already holds generations but its
settings file is missing, and when the settings path is a symbolic link to a
missing target (a regular file that appears between the read and that check is
read again, a bounded number of times), and it propagates any other metadata
error, so a namespace
restored before its owner file, or a temporarily unavailable symlink target,
keeps every generation. A credential-owning settings path that is a symbolic
link or another reparse point is refused before it is read or migrated, so a
linked legacy file is never followed and then replaced, leaving plaintext in
its target. A legacy file that has another hard link is refused before
extraction for the same reason, with a message that asks for the other links to
be removed; a current-format file holds no secrets, so its links (including the
temporary one an interrupted initialization leaves) do not matter. Any other non-regular settings path (a FIFO, socket, device or
directory) is refused the same way, and the read itself opens the file with
`O_NOFOLLOW | O_NONBLOCK` (Windows: without following reparse points) and
verifies the opened handle is a regular file before reading
(`private_file::read_regular_file` behind
`JsonFileStore::read_regular_json_state_file`), so a special file substituted
after the check fails at once instead of blocking startup or a mutation that
holds the write lock, and no credential generation is swept. After startup, every
Telegram and provider mutation requires the
settings file to be a regular file with the committed contents; a missing or
externally replaced file refuses the mutation, before a key replacement revokes
any access, instead of publishing over it and later sweeping its credentials.
Startup likewise refuses to publish, and sweeps nothing, when the settings file
no longer has the contents it loaded. Both checks compare the JSON content that
was parsed or last committed, and run after the candidate file is synced,
directly before the rename (`StoredJsonWriter::replace_json` with a
`ReplacementCheck`). The same check then also requires the credential directory
to be the one that was opened, the candidate settings file to still hold the
serialized settings, every credential staged for this publication to
still hold exactly the bytes that were written, and, when a plaintext file is
migrated, that the file still has no other hard link. Before each removal batch
of a startup sweep, and before removing a superseded generation, the settings
file must still hold the committed content; otherwise the credentials are kept.
Filesystems offer no portable rename that depends on the destination's contents,
so a file replaced between that last read and the rename itself is still
overwritten; restore settings while Garcon is stopped.

**Disk formats.** `api-providers.json` version 3 endpoints carry an optional
`apiKeyCredential` reference and an optional `headerCredentials` map whose
values are a reference or `{"empty": true}`. Header names are validated as
HTTP tokens and stored lowercase. A version 3 file containing `apiKey`,
`apiKeyLabel` or `headers` is corrupt. Template-managed public headers
(OpenRouter attribution) are no longer persisted; they are derived from the
profile's template when an endpoint selection is built, and migration drops a
legacy header only when its name and value exactly match the template. Every
other legacy header becomes a private header credential. Migration
distinguishes an absent, `null` or empty value from a malformed one: a legacy
`apiKey` that is not a string, a `headers` value that is not an object, a
header value that is not a string, or a Telegram `botToken` that is not a
string makes the file corrupt (quarantined, never rewritten), instead of being
treated as an intentionally missing credential. Both credential-owning files
must be exact text: an invalid UTF-8 byte or an unpaired surrogate escape also
quarantines the file instead of migrating a credential with replacement
characters, and a stored credential file with either is unreadable. A repeated
object member (compared after unescaping) quarantines it too, because keeping
only one of the two would drop the other's credential; the comparison before a
replacement refuses such a file as well. A legacy file that carries a
reference field (`apiKeyCredential`, `headerCredentials` or
`botTokenCredential`) is corrupt as well, so a mixed-version restore is
quarantined instead of being rewritten keyless and swept. Startup never sweeps
a namespace whose settings file failed to load, and the reader refuses to
start while a quarantined copy exists without a restored file. A corrupt file is
moved aside only if a second read returns the same contents; a changed or
unreadable path is left alone and startup asks for a restart. `notifications.json`
version 2 carries an optional `botTokenCredential`; version 2 with `botToken`
is corrupt. Slot identifiers are bounded (header names to 256 bytes) and the
encoder refuses any envelope larger than the 64 KiB read limit before a
candidate file is created, so every published credential is readable.

**Edits.** Creation accepts an omitted key or `replace`. `keep` is valid only
when a key is saved, in edits and in endpoint tests alike; an omitted key or
`clear` tests the endpoint without a key. `replace` and `clear` require the profile revision. The
provider store owns the template requirement: a profile whose template declares
`apiKeyRequired` cannot be created without a key, and no profile mutation may
introduce a newly missing required key (so `clear` is refused there). Endpoints
that were already missing a required key, as migrated legacy profiles can be,
stay editable and can be repaired one endpoint at a time. The editor requires
key entry only when creating, offers removal only for optional-key templates,
and adopts the edited endpoint by its submitted ID after a save. The endpoint
object of create, test and update requests is an explicit field allowlist; an
unknown field such as `clearApiKey` is a validation error instead of a silently
ignored edit. When the endpoint fields other than the key are unchanged, the
editor sends only the endpoint ID and the key edit (with the revision and any
changed label or proxy), so saving a key replacement or removal never rewrites
the model list and its per-model metadata.
A save whose outcome is unknown (a reply that did not come from the controller,
`API_PROVIDER_STORAGE_UNAVAILABLE`, a reply without the edited endpoint, or an
unknown assignment) pauses saving in the browser's `ApiProvidersStore`, not only
in the editor that sent it, so closing and reopening an editor cannot submit the
same profile twice. A successful reply that does not carry exactly the expected
endpoint counts as unknown too, and so does any error reply without a controller
error code, such as a proxy's 403 page; Telegram changes follow the same rule. Deleting a profile follows the same pause
(`ApiProvidersStore.changesPaused`): it waits for unresolved saves, and a
deletion without a definite answer pauses saves and deletions alike. A deletion
carries the profile revision it was confirmed against, compared under the store
lock, and the confirmation is withdrawn when the shown revision changes. When a
key replacement removed executors before its access change failed, the retry
accepts exactly the access its own request left behind as the new baseline, and
only when the controller confirmed that the key was saved; any
other difference still asks for the profile to be reopened. The pause also covers a save that is still
running after its editor closed. It ends when a provider read started after the
outcome succeeds with a complete snapshot (`parseProviderEditorSnapshot`); opening an editor while paused first waits for the unresolved
changes and then for such a read (`ApiProvidersStore.settle`), and
the form stays disabled until that read has settled and the profile is loaded. The
controller answers that read only after every create, update and delete admitted
before it has settled, including its access assignment
(`persistence::AdmittedWrites`), so the read cannot overtake a write whose reply
was lost.

Unsaved credential material does not outlive the browser session. When
authentication becomes unavailable the workspace stays mounted behind the
sign-in overlay, so the provider editor, the quick key setup, the Telegram panel
and the executor editor each discard their entered secret, and the Telegram
panel its pairing URL
([`discard-credentials.svelte.ts`](../web/src/lib/components/auth/discard-credentials.svelte.ts)).
Results of probes and link requests that were running are ignored, also while a
save runs beside them; a running
save settles normally but never restores the secret.

Changing an endpoint's base URL requires the profile revision, like proxy and
credential edits. Inside the profile lock the store compares the origins
(scheme, host and port) of the saved and the new URL, and refuses a
cross-origin change while the endpoint would keep a saved API key or private
header: the same request must replace or clear the key and carry
`endpoint.privateHeaders: {"action":"clear"}`. That clear-only header edit is
the whole header contract (there is no header editor), is accepted only on
updates, counts as a credential edit (so it requires the revision) and retires
every header generation. The editor also offers it as an explicit removal of the
listed headers for an unchanged server, which is how a profile recovers from an
unreadable header: a credential read failure says whether the API key or a
private header could not be read and names the matching action. While that
removal is selected the saved key cannot be tested, because a test would still
use the saved headers. Otherwise existing private headers survive every edit
and are only listed by name. When the edited URL leaves the saved origin, the
editor explains why, requires a new key (or the explicit removal that an
optional-key template offers) before Save or Test, and sends the header clear
when headers are configured. A same-origin path change keeps both.

**Integration adaptation.** `ResolvedAgentEndpoint` carries
`private_headers` beside the API key. A private header, including an explicitly
empty one, replaces the template-managed public header of the same
case-insensitive name: the store omits it when building the endpoint selection,
and `ResolvedAgentEndpoint::headers` drops any public header a private one
shadows, so a migrated OpenRouter attribution override is sent exactly once.
Discovery reads and sends only the API key, never private headers, as before this change;
a gateway that requires them for its model list needs its models entered by
hand. Codex merges public and private headers
into its environment-variable header configuration. Claude and the direct API
integrations cannot send custom headers and reject an endpoint that has private
headers with `INVALID_ENDPOINT` rather than omitting them.

**Open editors.** When the provider store shows a newer revision of the profile
an editor has open, or no longer lists it, the editor discards the entered key,
ignores running probes and refuses saves and probes until it is reopened; its own
confirmed save moves its revision along. A save whose outcome is unknown discards
the entered key too, and the editor takes no other until it is reopened. A
profile created by a partial save counts as deleted once a later provider read
does not list it. The access list also shows assigned
executors that the browser's executor list does not contain, so a save never
keeps access that was not visible.

**Deleted executors.** A grant that a failed prune left behind for an executor
that is no longer configured is not reported, does not count as current access,
and is dropped by the next access change of its profile. Offline or disabled
executors stay configured and keep their grants.

**Combined saves.** An update that also sets executor access carries the
editor's baseline executor set as `expectedExecutorIds` (refused without
`executorIds`; a request without it uses the set current at admission, and a
create expects none), and the store compares that baseline, with the profile
revision, inside the lock that every assignment change takes, so an assignment
committed after the editor loaded, whether before or during the request, is
never overwritten.
An assignment committed meanwhile, such as a CLI unassignment queued behind the
credential save, makes the assignment phase a partial-save conflict
(`not-assigned`): the committed profile and the newer assignments both stand.
After a key replacement ends that way, the editor's only baseline is the narrowed
set its own request left, so a retry never undoes access restored elsewhere, also
when that matches the set the editor first loaded. A create, or an update that
sets executor access, whose reply carries no assignment outcome is unconfirmed.
Access reductions are the exception to the profile-first order. When an update
that also sets executor access replaces an API key, the store checks the baseline
before publishing the profile, so a conflict that already exists changes nothing.
If the selection also drops an executor, the store validates the
edit and the baseline, writes the new generation, durably removes the dropped
executors, and only then publishes the profile; additions follow as usual, all
removals and the publication under one lock. A dropped executor therefore never
resolves the replacement key. If the baseline differs or the removal fails, the
profile is not saved. If the profile write fails after the removal, the removal
stands. The browser therefore sends its executor selection and baseline with
every key replacement, also when the selection is unchanged, so a replacement
is refused when an executor the editor never showed has gained access.

**Credential release.** The executor manager depends on an
`ExecutorCredentialAuthority` port
([`executor_manager/credentials.rs`](../crates/garcon-remote-client/src/executor_manager/credentials.rs));
the controller supplies `ApiProviderCredentialAuthority` over
`ApiProviderAccess`. A release returns the value and a `current` predicate that
re-runs the assignment, revision, generation, protocol, URL and proxy checks.
The assignment check compares the assignment revision at which the executor was
granted the provider, so removing and restoring access never revives an earlier
release, while other executors' releases are unaffected.
Both reverse handlers (remote and managed Local) verify the call arrived on the
current primary transport and register an RPC reply guard combining the
session check with that predicate, so revocation or replacement between handler
completion and enqueue refuses the reply.

**Discovery.** Saved and draft credentials use a dedicated session-scoped RPC,
`credentials.resolveDiscovery`, instead of a purpose field on
`credentials.resolve`, because discovery has no integration identity. The
journaled `apiProviders.discoverModels` request is
`{target, credential}` where `credential` is `none`, `saved` (a revisioned
reference) or `draft` (a grant ID). Draft grants live in the executor manager,
are single-use, bounded (64), bound to the executor, its primary session ID at
dispatch time, and the exact probe target, and are dropped when the probe
completes. An executor without a link (test doubles) therefore cannot run a
draft probe. The worker redacts the key from discovery error text and refuses
a successful result whose model identifiers or labels contain the key, with a
fixed error, so a gateway echoing the credential cannot return it to the
browser or seed it into the editable model list. A Test of an endpoint whose
template declares no model discovery (`modelDiscovery: "none"`, such as Z.AI)
cannot contact the provider, so the controller answers it with a non-success
result ("does not support testing") right after validating the executor,
before reading a saved reference or creating a draft grant; the editor shows
that answer as a failure. Fetch Models substitutes the protocol's default
listing and is unaffected. The worker never resolves a credential for a
discovery request without a discovery protocol, and the runtime reports such a
request as unsupported rather than as an empty success. When a probe that used
the saved key completes, the controller checks the reference and the assignment
grant it started with again and answers with the change instead of the result; the editor likewise
publishes a saved-profile probe only while the provider store still shows the
revision and access it was opened with.

**Telegram.** `TelegramNotifier` reads the token through the
`TelegramTokenSource` port on every operation; nothing copies the token. A
recipient-link resolution passes its pending link, and the read refuses a token
whose credential reference differs from the one the link was created with.
`PUT /api/v1/app/telegram/token` no longer starts a recipient link; the browser
creates one through the explicit link operation, which is the only response
that carries `linkUrl`. Settings snapshots and broadcasts keep `pendingLink`
but no URL. Four error codes were added: `NOTIFICATION_STORAGE_UNAVAILABLE`,
`NOTIFICATION_SETTINGS_REFRESH_REQUIRED`, `NOTIFICATION_SETTINGS_CHANGED` and
`NOTIFICATION_CREDENTIAL_UNREADABLE`. The store reads the token at startup and
remembers whether the latest read of the current reference succeeded; while it
did not, the status carries `botTokenUnreadable: true` (omitted otherwise),
a change of that state is announced like a settings change, enabling
notifications is refused, and the editor accepts a new token. Testing the token
reads it again, so a repaired file is noticed without a restart; the test is
unavailable while a replacement is entered, which only a save validates. This
state does not advance the Telegram revision (an entered token is bound to the
revision it was entered at, submitted with it, and discarded with a notice once a
newer one is shown), so at an equal revision the
browser takes it only from a broadcast or from a refresh started after the last
change it saw. A token clear that turned notifications off, also when that
save's durability could not be confirmed, but could not remove
the token answers `NOTIFICATION_SETTINGS_REFRESH_REQUIRED`, so the browser reads
the settings again instead of showing the earlier switch. A token save (`expectedRevision` in the
body) and a token clear (`expectedRevision` in the query) carry the persisted
Telegram revision the browser was showing, and the store compares it inside the
write lock. A request prepared on another device before a newer change, or a
validation that finishes after one, is refused with
`NOTIFICATION_SETTINGS_CHANGED` instead of overwriting or removing the newer
configuration, and the browser refreshes its settings. A clear disables
Telegram notifications only after that check, still inside the lock. Creating or
replacing a recipient link and removing a recipient carry the same
`expectedRevision` in the query, and a check for messages names the link it is
for (`linkId`), so none of them can act on a bot, link or recipient the browser
was not showing. A test message and a test of the saved token carry it too and
are refused before anything is sent. Enabling Telegram notifications through `PUT
/api/v1/app/settings` requires a top-level `expectedTelegramRevision`; the flag
is persisted under the Telegram write lock after the revision check, so it
cannot land after a token clear that already disabled it. The revision alone is
sufficient: a matching one means the bot and recipient are those the user saw.
Enabling also requires a readable token and a linked recipient (`VALIDATION_FAILED`
otherwise). Disabling needs no revision. A patch that enables Telegram may not carry feature
settings, which are applied separately, so a refused enable changes nothing.
Every Telegram mutation first compares the whole settings file with the last
committed state, not only its token reference, and refuses before any side
effect when they differ, so an earlier file restored under a running controller
cannot bring back a removed recipient. Enabling notifications makes the same
comparison. A notification toggle in either direction is admitted as a Telegram
change, so `telegramSettled=true` waits for it; the editor treats every toggle
failure other than a coded client error as unknown (in every browser client, a
408, 425, 429 or 5xx reply carries an error code only inside the controller's
complete error envelope, so a gateway's own code is not a rejection) and reads the settings again,
and only that read (not a newer Telegram revision, which a toggle does not
advance) ends the pause, also when another change with an unknown outcome follows. Token and message test results, and the confirmation of a token, link or recipient
change, are shown only while the
Telegram revision they belong to is still current. A change's reply names the
revision that change committed (`telegramRevision`), because the settings beside
it may already include a later change. Every result is dropped, and none is
published by an operation still running, when the session ends. A settled token
or message test refreshes the settings, so a changed token readability shows
without waiting for a broadcast.
A browser that lost the reply of a Telegram change recovers with
`GET /api/v1/app/settings?telegramSettled=true`, which first waits for every
Telegram change admitted before it, from token validation through persistence.
Ordinary settings reads never wait, because a validation or a link poll can take
many seconds.
Every notification captures a delivery target (token reference and recipient)
when it is scheduled, reads the token against that reference, and re-checks
the whole target after the read and before dispatch, so a replaced token or a
removed recipient cancels a queued notification. The editor treats a reported
pending link as resumable without its URL and replaces it only on an explicit
action. Every committed Telegram write advances a persisted `revision` (refused
once it reaches the largest JavaScript-safe integer; a malformed or out-of-range
stored revision makes the file corrupt, and only an absent one reads as zero), reported
in the Telegram status; the browser settings store accepts the Telegram
projection by that revision independently of the general settings version, so
a delayed response cannot replace newer pairing state. Every pending link
carries a random, non-secret `pendingLinkId`,
persisted beside its code, reported in the Telegram status and returned with
`linkUrl` by the link operation. Migrating an older file gives its pending link
an identity too; a link without one is never pending, and a check's result applies
only to the link it was started for. When a check for messages answers that the link expired or changed, the editor
drops the URL of that link and refreshes the status. The editor shows a URL only while the status
reports the identity it was returned with, so a lost reply, or replacements from
two panels that finish out of order, leave the pending link without a URL rather
than an outdated one.

**Browser transport.** The controller does not enforce HTTPS for credential
entry, as it did not before this change for provider keys, the bot token or the
login password: it cannot tell a plain-HTTP deployment from one whose proxy
terminates TLS without trusting forwarding headers. [`security.md`](security.md)
asks for HTTPS in front of the listener. Whether to warn or refuse in the
browser is an open product decision.

**Provider failure text.** The direct API runtimes publish only the HTTP status
and an explicitly allowlisted provider error code or type
([`garcon-agent-direct/src/provider_errors.rs`](../crates/garcon-agent-direct/src/provider_errors.rs));
upstream bodies, messages and other codes from HTTP, JSON and streaming failures
never reach errors, their debug output or `AgentRunFailureDetail`. The Claude integration clears every
inherited authentication variable (`ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_API_KEY`,
`CLAUDE_CODE_OAUTH_TOKEN`, `ANTHROPIC_CUSTOM_HEADERS`) for any custom endpoint
and installs only that endpoint's released credential, so a keyless endpoint
never inherits the executor's own token. Telegram connector failures are fixed
messages carrying only the method, HTTP status and Telegram's numeric error
code; upstream descriptions, transport error text and response bodies are
neither logged nor returned.

**Protected roots.** Section 14.3 is implemented for the stored secrets.
Both worker roles register the same host-level policy,
[`private_file::host_protected_paths`](../crates/garcon-base/src/private_file.rs)
over [`path_boundary::ProtectedRoots`](../crates/garcon-base/src/path_boundary.rs),
so a controller and a standalone listener sharing a config root protect each
other's secrets. The policy protects the `<config-dir>/credentials` subtree and
secret file families anywhere under the config root and the explicitly
configured workspace: `executors.json` (executor connection secrets, so every
`workspace-*` directory is covered), the listener's `executor-secret.json`,
`api-providers.json` and `notifications.json`, each by exact name and with its
atomic-write candidates (`.<name>.<pid>.<uuid>.tmp`) and quarantined copies
(`<name>.corrupt-*`) that can hold plaintext. The settings owners are protected
by exact name even though a migrated file holds only references, because a
standalone listener cannot know whether the controller has migrated a shared
config root (an unmigrated or interrupted file still holds keys, headers and the
bot token) and because `notifications.json` keeps the pending recipient-link
code that the browser contract returns only from the explicit link operation. A
standalone listener cannot know a controller's explicit workspace outside its
config root.
The runtime Files service refuses or omits protected real paths in tree,
browse and project listings, reads and downloads, revision, identity, saves and
directory creation, after symlink resolution, so aliases are covered; file
mentions never inline them. On Linux with `/proc`, content reads and saves
open the admitted file's parent directory first, confirm from its descriptor
that it is the admitted directory, and open or create the file through that
descriptor without following links, on every retry. A parent replaced before
the open is refused and one replaced during it is not followed, so nothing is
read, truncated or created elsewhere. Other platforms open by path and then
compare canonical path and file identity before reading or truncating; a parent
swapped repeatedly at exact moments could still pass, or leave an empty new
file behind, which the follow-up below covers. A
protected path is reported as a project-boundary error (`FILE_OUTSIDE_ROOT`,
403) and listings skip it. The Git runtime receives the same policy and
interprets it relative to the canonical repository top level only (read from
`git rev-parse --show-toplevel` with only its line ending removed, so a
directory name ending in whitespace is kept), so a
protected root outside the repository never hides an unrelated repository's
files with coincidentally matching names, and a project opened below the top
level still protects its own config. Status, working-tree comparisons and
review documents omit protected paths, working file reads refuse them, staging,
selected-file commits and untracked deletion refuse pathspecs that contain or
lie inside them (below a directory where protected file names count, the check
looks for such files on disk, in bounded steps off the event loop, and in the
index, also when the directory was deleted or replaced by a file, so an ordinary
directory stays usable), the initial commit, stash and commit-message context exclude
them with `:(top,exclude,glob)` pathspecs for subtrees and file families (with
`icase`, and file family names compared without case, on Windows and macOS, where a differently
cased name opens the same file), and index commits and stash
creation are refused while a protected path is staged (Git builds a stash's
index commit from the whole index, so exclusions alone cannot keep it out).
Staging and selected-file commits also pass these exclusions to every `git add`
and `git commit --only`, so a protected file created after the check is left out.
The first character of each pattern is written as a class such as `[c]onfig`,
because Git fails an add or a stash when an exclusion starts with the literal path
of an ignored directory.
Every caller of those exclusions first checks whether the repository itself
lies inside a protected root: the initial commit and stash refuse, and
commit-message context is empty. Accepting a conflict side requires
the path to be one unprotected unmerged entry before checkout, and marking a
conflict resolved refuses protected paths and every directory, so a directory
pathspec cannot stage credentials. Pathspec checks resolve only the parent
directory and judge the leaf entry itself, because Git stages a leaf symbolic
link as a link; a dangling or outside-pointing leaf symlink stays stageable. Worktree removal, forced or not, refuses a
worktree that contains or lies inside a protected path. Commit-message context
for a path that is not a repository stays empty, as a failed diff does. Other
pre-existing private files (for example `auth.json`) are outside this
registration.

**Executor onboarding.** Browser ingress receives `BrowserCreatedExecutor`
and `BrowserExecutorConnection` (`revision`, `direction`, `targetUrl` without its secret for
controller-connects, `noTls`, `allowUnverifiedTls`). Private CLI and forwarded
CLI ingress keep the full `CreatedExecutor` and `ExecutorConnection`, so the CLI
allowlist, gateway and response shapes are unchanged. Because the browser
projection never derives a connection URL, a browser read of
`GET /api/v1/executors/:id/connection` succeeds even when the request host
cannot form a public URL; the CLI export still derives and validates it and
reports that error. A browser onboarding without a configured public URL and
without an advertised URL records the browser-derived public base on the
executor (`publicBase`, never the secret), and the CLI export uses its origin,
with the controller's current base path, instead of its own request origin, which is the listener's loopback address on a
wildcard bind. Any browser update of a dialing executor that has neither an
advertised URL nor a recorded base records it as well, so an executor created
earlier gains an exportable address the first time it is saved in the browser;
an existing base is never replaced this way, and a base whose expanded connection
URL would exceed the limit is not recorded. A configured public URL wins over
the recorded base, and an advertised URL replaces it. Converting a listener into a dialing worker without
a URL discards the listener address and records the base the same way, so the
CLI export never points the worker at its old listener. Such a conversion fails
before saving when the controller base cannot be resolved or when the expanded
connection URL would exceed its limit. The browser projection
carries a random `revision`, regenerated at startup and whenever the direction,
address, secret or TLS settings change. A connection edit may carry it as
`expectedRevision`; the browser always does, a mismatch is refused with
`EXECUTOR_CONNECTION_CHANGED` before anything is saved, and converting without a
URL requires it. When a save is not confirmed, the editor discards the pasted
URL and requires the current connection to be loaded before saving again. Provider, discovery and Telegram routes use
`RouteMetadata::sensitive()` for `Cache-Control: no-store`.

**Protocol.** `EXECUTOR_PROTOCOL_REVISION` is 127.

**Unsaved credential drafts.** The provider editor, the quick key field, the
Telegram panel and the executor editor discard their secrets and fence their
outstanding probes when the browser loses its session, and also when it accepts
another session or a newer credential revision of the same owner without a
signed-out state in between.

**Telegram notification scope.** The bot and recipient belong to the config
root and the notification toggle belongs to the workspace, as before this
change. An enabled workspace notifies whichever recipient its owner has linked
at that moment, so a relink, from the same or another workspace of the same
config root, redirects enabled workspaces by design. Binding the toggle to one
bot and recipient would be a separate product change.

#### Follow-up: Files/Git protected-path hardening

The protected-path policy above judges the resolved real path of a request and
covers working-tree observations, comparisons, staging and deletion. Five
gaps are known and deliberately left to a follow-up change; line numbers refer
to this working tree.

1. Symlinked executor secret files. The policy matches secret filenames against
   the resolved path
   ([`path_boundary.rs:245-259`](../crates/garcon-base/src/path_boundary.rs#L245-L259)),
   but the owners follow links when they load the files:
   `assert_private_file` checks permissions through `tokio::fs::metadata`
   ([`private_file.rs:287-288`](../crates/garcon-base/src/private_file.rs#L287-L288)),
   and both the controller executor configuration
   ([`executors/config_store.rs:254-259`](../crates/garcon-stores/src/executors/config_store.rs#L254-L259))
   and the listener secret
   ([`listener_secret.rs:30-34`](../crates/garcon-executor/src/listener_secret.rs#L30-L34)
   and [`listener_secret.rs:43-52`](../crates/garcon-executor/src/listener_secret.rs#L43-L52))
   read through the link. Failure: `workspace/executors.json` (or
   `executor/executor-secret.json`) is a symlink to an owner-only
   `private/worker-config.json` inside the project base. The controller or
   listener accepts and uses it, while Files resolves the link to
   `worker-config.json`, which matches neither the credential subtree nor a
   protected name, and returns the connection secret. Intended fix: refuse
   symbolic links, reparse points and non-regular files when loading
   `executors.json` and `executor-secret.json` (the `assert_regular_owner_file`
   and `read_regular_file` pattern the provider and Telegram owners use), so
   the protected name is always the real file; cover the link path and direct
   access to its target in Files, file-mention and Git tests.
2. Git history, blame and conflict-stage reads. Commit review registers every
   changed file of a commit
   ([`commit_history.rs:408-430`](../crates/garcon-runtime/src/git/commit_history.rs#L408-L430))
   without applying the repository-relative protected policy, blame returns the
   requested historical file's lines
   ([`file_history.rs:142-160`](../crates/garcon-runtime/src/git/file_history.rs#L142-L160)),
   and conflict details load the three index-stage blobs
   ([`conflicts.rs:290-302`](../crates/garcon-runtime/src/git/conflicts.rs#L290-L302),
   `read_stage_blob` at [`conflicts.rs:115`](../crates/garcon-runtime/src/git/conflicts.rs#L115));
   only the working-file read is guarded. Failure: a repository already
   contains a committed `config/workspace-default/executors.json`, or a merge
   leaves it unmerged in the index; status hides it, but a commit review, blame
   or conflict-details request returns its connection secret. Intended fix:
   apply the canonical repository-relative policy before registering commit
   review files (including rename sources) and before blame and stage-blob
   reads; test with a protected file placed in history and in the unmerged
   index.
3. Git discard. Discard lacks the pathspec and subtree guards that staging and
   untracked deletion use: its untracked branch checks only the resolved path
   itself through `assert_git_working_path`
   ([`operation_context.rs:290-297`](../crates/garcon-runtime/src/git/operation_context.rs#L290-L297))
   before `remove_dir_all`
   ([`discard.rs:109-124`](../crates/garcon-runtime/src/git/discard.rs#L109-L124)),
   and its tracked branches call `git restore` and `git reset` with no
   protected-path check
   ([`discard.rs:125-143`](../crates/garcon-runtime/src/git/discard.rs#L125-L143)).
   Failure: a tracked `executors.json` modified by a credential rotation is
   restored to its previous secret by a direct discard request, so the next
   controller start uses the old secret; an untracked embedded repository that
   Git reports as a directory is removed recursively even when it contains the
   credential directory. Intended fix: guard discard before any mutation with
   `assert_git_pathspec_unprotected`
   ([`operation_context.rs:411`](../crates/garcon-runtime/src/git/operation_context.rs#L411)),
   including any rename source, require the subtree guard before recursive
   deletion, and test tracked protected files and ancestor directories.
4. Git quick summary. The summary's change flags and line totals come from
   unfiltered Git output
   ([`quick_summary.rs`](../crates/garcon-runtime/src/git/quick_summary.rs)),
   while the workbench status hides protected paths. Failure: a repository whose
   only change is a protected file shows changes in the summary and an empty
   workbench. Counts, never contents, are exposed. Intended fix: apply the
   repository-relative policy to the summary's status and numstat commands.
5. File opens without `/proc`. macOS, Windows and Linux without `/proc` verify an
   opened file by separate path and identity checks
   ([`file_revision.rs`](../crates/garcon-runtime/src/files/file_revision.rs),
   `verify_opened`). Intended fix: directory-relative opens on those platforms.

**Not yet implemented from slice 5.** The "configured but temporarily
unavailable" editor state is not shown because no projection carries
per-credential availability. Slice 8 must add its secret-delivery directories
to the same protected-root registration.

**Known limits.** Recorded by the last review and left as they are, because none
arises in normal use:

- When one save replaces an API key and removes executors, and the provider
  settings or credential directory are altered outside Garcon between the two
  writes, the error says nothing was saved although the executors have already
  lost access. The removal fails closed and is not rolled back.
- A Telegram status built at the instant its link expires can report
  `pendingLink` without `pendingLinkId`. Checking that link then answers that it
  expired, and a new link can be started.

## 18. Ordered implementation plan

Each slice is independently reviewable and includes its owning tests. Wire-affecting commits bump the executor protocol revision as required.

### Slice 1 — Private filesystem and credential ownership primitives (implemented)

**Files and crates**

- `crates/garcon-base/src/private_file.rs`
- `crates/garcon-base/src/private_file/secure_directory.rs`
- `crates/garcon-base/src/sensitive.rs`
- `crates/garcon-stores/src/credentials.rs`
- `crates/garcon-stores/src/credentials/`

Implement secure private directories, sensitive-value ownership, generation creation, slot validation, reference retention and bounded cleanup.

**Proof**

Filesystem permission and ACL tests, collision tests, traversal and symlink refusal, atomic publication failure injection, cleanup and cancellation ownership tests.

No browser or executor wire change.

### Slice 2 — Provider configuration extraction (implemented)

**Files and crates**

- `crates/garcon-stores/src/api_providers/store.rs`
- `crates/garcon-stores/src/api_providers/service.rs`
- `crates/garcon-stores/src/api_providers/access.rs`
- `crates/garcon-stores/src/api_providers/reference_writes.rs`
- `crates/garcon-controller/src/provider_configuration.rs`
- `crates/garcon-controller/src/server/startup_stages.rs`
- `crates/garcon-controller/src/server/cleanup.rs`

Introduce the version 3 configuration format, one-way extraction and immutable credential generations. Preserve assignment and profile revision semantics.

Implement typed write-only edits and remove key-derived labels from all projections.

**Proof**

Migration interruption, replacement and clearing, uncertain writes, concurrent saves, reference retention, redacted editor and management snapshots, existing provider store cases.

### Slice 3 — Executor provider credential release (implemented)

**Files and crates**

- `crates/garcon-contract/src/agent_execution.rs`
- `contract/agent-execution.ts`
- `crates/garcon-interface/src/host.rs`
- `crates/garcon-agents-common/src/execution/resolve_endpoint.rs`
- `crates/garcon-execution/src/execution_planning.rs`
- `crates/garcon-execution/src/api_provider_discovery.rs`
- `crates/garcon-remote-client/src/executor_manager/`
- `crates/garcon-remote-client/src/remote_client/executor_client.rs`
- `crates/garcon-runtime/src/agents/integration_host.rs`
- `crates/garcon-runtime/src/providers/discovery.rs`
- `crates/garcon-executor/src/worker.rs`
- `crates/garcon-link/src/rpc_protocol.rs`
- Affected `crates/garcon-agent-*/` endpoint adapters

Move private headers out of execution metadata. Extend reverse credential resolution and fence asynchronous reads and reply publication. Make discovery credential references explicit.

**Proof**

Protocol revision gate, endpoint projection witnesses, saved and draft discovery, assignment revocation races, both remote directions, managed Local and scripted provider credential tests.

Slices 2 and 3 must land as a coordinated release unit. Do not temporarily ship an endpoint adapter that silently ignores migrated headers.

### Slice 4 — Telegram credential extraction (implemented)

**Files and crates**

- `crates/garcon-stores/src/telegram_settings_store.rs`
- `crates/garcon-controller/src/telegram.rs`
- `crates/garcon-controller/src/workspace_features/settings_broadcast.rs`
- `crates/garcon-http/src/routes/telegram.rs`
- `crates/garcon-http/src/routes/app_settings.rs`
- `crates/garcon-contract/src/settings.rs`
- `contract/settings.ts`
- `web/src/lib/api/settings.ts`
- `web/src/lib/components/settings/telegram-settings-state.svelte.ts`

Migrate the bot token. Remove notifier snapshot copying and general broadcast of recipient-link URLs.

**Proof**

Token replacement and clearing, stale polling result refusal, restart, uncertain writes, sanitized Telegram errors and settings payload leak checks.

### Slice 5 — Browser credential contract and onboarding (implemented)

**Files and crates**

- `crates/garcon-contract/src/api_providers.rs`
- `crates/garcon-contract/src/executors.rs`
- `contract/api-providers.ts`
- `contract/executors.ts`
- `crates/garcon-http/src/routes/api_providers.rs`
- `crates/garcon-http/src/routes/executors.rs`
- `crates/garcon-http/src/controller_cli_routes.rs`
- `web/src/lib/api/api-providers.ts`
- `web/src/lib/api/executors.ts`
- `web/src/lib/components/settings/`
- `web/src/lib/components/executors/`
- `web/src/lib/agents/model-catalog-snapshot.ts`

Implement the write-only editor and credential status projections. Separate secret-free browser executor onboarding from existing private CLI connection export.

Add protected-root checks to the runtime file-serving owners before exposing any new user workflow.

**Proof**

Rust and TypeScript contract tests, browser setup, duplicate/edit/clear cases, CLI direct and forwarded management parity, connection export authorization and protected-path regressions.

### Slice 6 — Secret-request evidence and permission isolation

**Files and crates**

- `crates/garcon-contract/src/chat_types/`
- `crates/garcon-contract/src/chat_transient_feed.rs`
- `crates/garcon-contract/src/secret_requests.rs`
- `contract/chat-types.ts`
- `contract/chat-transient-feed.ts`
- `contract/secret-requests.ts`
- `crates/garcon-ledger/src/service/permissions.rs`
- `crates/garcon-ledger/src/presentation.rs`
- `crates/garcon-chats/src/chat_transient_feed.rs`
- `crates/garcon-search/src/message_projector.rs`
- `crates/garcon-execution/src/session_commands/permission.rs`
- `web/src/lib/chat/tools/tool-display-registry.ts`

Add the normalized request and consumer variants, strict lifecycle restrictions and transient presentation context. Block generic permission handling of secret occurrences and insecure ordinary secret-marked questions.

Update the transcript design amendment and protocol revision.

**Proof**

Shared round trips, ledger status-only witnesses, search and preview exclusion, generic permission route refusal, historical actionability and transcript-order tests.

### Slice 7 — Controller one-time custody and answer API

**Files and crates**

- `crates/garcon-execution/src/secret_requests/`
- `crates/garcon-execution/src/runtime_router.rs`
- `crates/garcon-execution/src/runtime_router/ledger.rs`
- `crates/garcon-http/src/routes/chat_commands/`
- `crates/garcon-http/src/auth_body.rs`
- `crates/garcon-controller/src/chat_surface/commands.rs`
- `crates/garcon-controller/src/chat_surface/startup/`
- `crates/garcon-controller/src/server/cleanup.rs`

Implement staged custody, run ownership, bounded expiration, independent private redemption proof, atomic take and the browser-only answer route.

Inject delivery ports for deterministic tests.

**Proof**

Concurrent answers and consumes, expiration, wrong-scope refusal, stop races, ledger failure, cancellation, restart-empty state and HTTP admission tests.

### Slice 8 — Executor release and consumer services

**Files and crates**

- `crates/garcon-interface/src/integration.rs`
- `crates/garcon-interface/src/host.rs`
- `crates/garcon-interface/src/secret_requests.rs`
- `crates/garcon-agents-common/src/execution/producer_adapter.rs`
- `crates/garcon-agents-common/src/execution/runtime_events.rs`
- `crates/garcon-runtime/src/agents/secret_delivery.rs`
- `crates/garcon-runtime/src/providers/discovery.rs`
- `crates/garcon-remote-client/src/remote_client/remote_agent_integration.rs`
- `crates/garcon-remote-client/src/executor_manager/`
- `crates/garcon-executor/src/executor_rpc_server.rs`
- `crates/garcon-executor/src/worker.rs`
- `crates/garcon-link/src/rpc_protocol.rs`
- `crates/garcon-link/src/rpc_routing.rs`

Implement the nullable facet, scoped reservation and release, session-only reverse consumption, constrained key probe and private executor file delivery.

Update integration manifest construction, test doubles and protocol revision.

**Proof**

Capability conformance, lane and continuity tests, session replacement, lost reply, bounded file cleanup, protected destination and no-journal-retention tests.

### Slice 9 — Codex native tool integration

**Files and crates**

- `crates/garcon-agent-codex/src/integration.rs`
- `crates/garcon-agent-codex/src/app_server/request_builders.rs`
- `crates/garcon-agent-codex/src/app_server/runtime/managed.rs`
- `crates/garcon-agent-codex/src/app_server/runtime/permission_events.rs`
- `crates/garcon-agent-codex/src/app_server/operation_routes.rs`
- `crates/garcon-agent-codex/src/app_server/converter.rs`
- `crates/garcon-agent-codex/src/user_input.rs`
- `crates/garcon-agent-codex/src/history_normalizer.rs`
- `crates/garcon-agent-codex/src/jsonl_tool_use_converter.rs`
- `crates/garcon-agent-codex/src/legacy_history_projection.rs`
- `integration-tests/support/fake-codex-model.ts`
- New scripted secret-request suites

Register the native tools, bind them to concrete native operations and normalize live and historical evidence.

**Proof**

Real pinned Codex scripted calls, request and consumer round trips, manual bypass, cancellation, turn ownership, history Reload, fork, model-input canaries and unsupported native question refusal.

### Slice 10 — Browser secret-request card

**Files and crates**

- `web/src/lib/api/secret-requests.ts`
- `web/src/lib/chat/conversation/secret-request-service.ts`
- `web/src/lib/chat/transcript/secret-request-presentation.ts`
- `web/src/lib/components/chat/transcript/SecretRequestCard.svelte`
- `web/src/lib/components/chat/transcript/PermissionRequestRow.svelte`
- Existing conversation and transient-feed owners
- Localization source messages

Implement the DOM-only password input, delivery warnings, common admission predicate, clear-on-lifecycle behavior and sanitized status presentation.

**Proof**

Component tests, API adapter tests, websocket filter/router/handler tests, Lightpanda browser workflows and rapid-switch verification.

### Slice 11 — Cross-boundary verification and documentation

**Files and crates**

- `integration-tests/tests/server/`
- `integration-tests/tests/e2e/`
- `crates/garcon-composition-tests/tests/remote_client/`
- Applicable `garcon-cases` tables
- `parity/scenarios/` and intentional native expectations
- Security, provider, CLI, executor and transcript documentation

Complete the adversarial lifecycle matrix and end-to-end leak witnesses.

Do not enable the shipped secret tools until the controller, executor, normalization and browser portions are present together.

**Proof**

All verification gates in section 19, including public startup on Local and both remote dial directions.

## 19. Verification gates

Run the existing repository checks with pinned Bun `1.4.3`.

At minimum:

```text
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked -p garcon-base
cargo test --locked -p garcon-stores
cargo test --locked -p garcon-contract
cargo test --locked -p garcon-interface
cargo test --locked -p garcon-ledger
cargo test --locked -p garcon-chats
cargo test --locked -p garcon-search
cargo test --locked -p garcon-execution
cargo test --locked -p garcon-http
cargo test --locked -p garcon-runtime
cargo test --locked -p garcon-link
cargo test --locked -p garcon-remote-client
cargo test --locked -p garcon-executor
cargo test --locked -p garcon-controller
cargo test --locked -p garcon-cli
cargo test --locked -p garcon-agents-common
cargo test --locked -p garcon-agent-codex
cargo test --locked -p garcon-cases
cargo test --locked -p garcon-composition-tests
```

Run the affected provider crate suites and scripted-model suites as well.

For workspace boundaries:

```text
cargo test --locked -p garcon-composition-tests --test composition workspace_structure
bun scripts/protocol-review-gate.ts <base>
```

For the browser and public contract:

```text
bun run test
bun run parity:replay:native
```

From `web/`:

```text
bun run i18n:compile
bun run check
bun run lint
bun run test
```

Run the targeted native server, CLI and browser integration suites. Include [`integration-tests/tests/server/long-chat-responsiveness.test.ts`](../integration-tests/tests/server/long-chat-responsiveness.test.ts) to verify that maintenance and credential filesystem work do not stall either event loop.

Run the storage decision gate with `--option-a` if implementation changes controller storage scheduling, residency or scan behavior.

For implemented code, build and start an isolated release controller from the repository root:

```text
cargo build --release -p garcon-controller -p garcon-executor
timeout 15s target/release/garcon-controller --port 0 --config-dir <isolated-config-root>
```

Use an isolated config root and new server. Do not interact with an existing server process.

For test runs, capture combined output once and inspect that capture rather than repeating suites for different log filters.

## 20. Acceptance criteria

The feature is complete when all of the following are true:

1. Migrated permanent credentials exist only in private credential generations and authorized runtime delivery paths.
2. No browser management read, mutation response, settings broadcast or executor catalog reveals a stored reusable credential or key fragment.
3. A provider configuration revision cannot resolve another revision's credential.
4. Assignment revocation, executor replacement and late asynchronous completion cannot cause unauthorized credential publication.
5. An agent can request a credential during a real interactive Codex turn and the user can answer or decline through the browser.
6. The answer never enters the command ledger, queue, transcript ledger, chat metadata, search index, browser application state, native agent protocol or model context.
7. The agent receives only the intended opaque ref, constrained result or executor-local file path.
8. A different chat, project, run, consumer, executor, worker instance or RPC session cannot redeem the ref.
9. An authorized redemption removes the stored value before transfer, including under concurrency and crash injection.
10. No credential-bearing one-time reply is retained for transport replay.
11. Controller restart restores permanent credentials but no pending secret requests, staged answers or unredeemed refs.
12. Historical cards remain readable and inert.
13. File delivery occurs only on the captured executor, with owner-only access and bounded cleanup.
14. Direct and forwarded CLI paths preserve their existing policy boundaries and cannot bypass browser-only answer authority.
15. Managed Local, both remote dial directions, native provider history reconstruction, browser workflows and responsiveness checks pass with synthetic credential canaries.

**The invariant to preserve throughout implementation is that Garcon records the decision to provide a credential, never the credential itself.**