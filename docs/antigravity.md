# Google Antigravity Agent

Garcon hosts Google's Antigravity CLI (`agy`) as the `antigravity` agent through the Agent Client Protocol (ACP). The scripted suite pins [agy 1.6.7](https://github.com/google-antigravity/antigravity-cli/releases/tag/1.6.7) (`1.6.7-6098544143237120`, Linux x64). The [installer](../scripts/install-antigravity-cli.ts) verifies the archive and binary SHA-512 digests. Executors use their own installations. The pin imposes no general runtime minimum.

Earlier scripted baselines used 1.5.13, 1.5.25, 1.6.0, 1.6.1 and 1.6.4. Version-specific observations below refer to those builds unless otherwise stated.

Gemini models remain separately reachable without an agent through the `gemini` API-provider preset (`contract/api-provider-templates.ts`). This document covers only the agent.

## Reference

[t3code](https://github.com/pingdotgg/t3code) ships an Antigravity driver at [be91767](https://github.com/pingdotgg/t3code/tree/be9176761ce2f6597013678b4538c772ae507400). Its findings that Garcon reuses are cited inline as permalinks at that commit. Garcon does not copy its per-instance private profiles, managed CLI downloads, or quota scraping; see [Comparison With t3code](#comparison-with-t3code).

## Ownership

- `crates/garcon-agents-acp/` owns the provider-neutral ACP client: the stdio JSON-RPC transport, the typed protocol subset, reconnect policy, and `AcpAgentRuntime`, which is shared by Cursor, Antigravity and fx. Provider differences are expressed as an `AcpAgentPolicy` plus an `AcpEventConverter`.
- `crates/garcon-agent-antigravity/` owns the Antigravity policy: launch and authentication, model discovery, mode mapping, tool normalization, executor-error detection, login, and one-shot queries.
- Core never branches on `antigravity`. The web layer adds only its label, provider color tokens, and its Settings card. The card is listed under Native Providers beside Claude and Codex: all three are first-party vendor CLIs whose account sign-in Garcon drives in-app, while the Other Agents tab holds harnesses that manage provider sign-in themselves.

## Why ACP

ACP covers Garcon's interactive and native session needs. The [shared CLI server](https://antigravity.google/docs/cli/agent-view/) keeps turns running when terminals and Agent View disconnect. In 1.6.4, `agy --server acp` ran without a daemon and exposed the same ACP capabilities. Google documents no way for an ACP client to attach to a turn running on the shared server.

| Capability | `agy acp` | `agy -p --input-format stream-json --output-format stream-json` | TUI |
| --- | --- | --- | --- |
| Permission requests | `session/request_permission` (Allow/Deny) | None: actions that need approval are soft-denied with a stderr notice | Interactive |
| Cancel | `session/cancel` | None documented; closing stdin ends the session after the turn | Interactive |
| Resume | `session/resume` | `--conversation <id>`, one process per session | `/resume` |
| Model and mode | `session/set_model`, `mode` config option | Process flags | Interactive |
| Mid-turn steering | An overlapping `session/prompt` joins the running turn; see [Steering](#steering) | A second input line queued a separate turn in the held-model probe | `queuedMessages` setting |
| Fork / rewind | `session/fork` from the tip or a completed turn | Rejected: "/fork is not available in print mode" | `/fork` (alias `/branch`), `/rewind` (alias `/undo`) |

ACP defines an [optional native fork](https://github.com/agentclientprotocol/agent-client-protocol/blob/c9fef684e0ed6686a7b4aac6b9edb89f5187eed9/docs/rfds/session-fork.mdx#L45). `agy` 1.6.0 implements `session/fork` from the tip and from a completed turn. Garcon sends the nested `_meta.jetbrains.air.fork.messageId` only when the CLI advertises fork support and reports version 1.5.28 or later. A flat key silently forks the tip. Because agy includes the entire turn, Garcon records a fork position only on its final assistant reply. Unavailable positions require explicit consent to continue as a handoff fork.

Garcon seeds the new ledger from the child session. Closing the ACP session leaves the child on disk, so rollback runs `agy conversations clean --yes <child-uuid>` after verifying the child has a distinct, canonical UUID.

On 1.6.7, a point fork with the nested message ID copied only the history through the selected reply. The same ID under a flat key still copied the tip. The CLI advertised no fork cursors or session deletion. Exact-ID cleanup removed the closed child and left its parent available. The [new cleanup filters](https://github.com/google-antigravity/antigravity-cli/blob/09e22ec4b53585f3e2ce4bb97a94897f96c79d2e/CHANGELOG.md#L9-L12) are unsuitable for rollback.

Native history Reload uses `session/load` replay. The replay carries text, thoughts, and tool updates with tool-call IDs. User media can be omitted. The CLI's native conversation store remains the SQLite database at `~/.gemini/antigravity-cli/conversations/<id>.db`.

Native forks and Reload show what `agy` received. A steer that Garcon recorded but `agy` refused or never received can remain visible in the original chat and be absent from a native fork. If the worker is still delivering a steer or knows it was refused when a reply finishes, Garcon withholds that reply's fork position. A whole-chat fork or a fork at a later completed reply still uses native history. Use a handoff to preserve the visible conversation.

## Process And Transport

Each Garcon session owns one `agy acp` child process, started in the chat's project directory. The executor's ambient `PATH`, `HOME`, and Antigravity configuration apply, so the agent uses the same sign-in, settings, skills, and conversation store as the user's interactive `agy`. This matches how Claude, Codex, and Cursor use their native homes.

The binary resolves from `GARCON_ANTIGRAVITY_BINARY`, then `agy` on `PATH`. Garcon sets `AGY_CLI_DISABLE_AUTO_UPDATE=true` on its children so the CLI's background updater cannot replace a binary that running sessions use. agy accepts only `true`: with `1`, even `agy models` spawns the updater and replaces the binary (verified on 1.5.13, which updated itself to 1.5.14).

ACP calls:

| Call | Use |
| --- | --- |
| `initialize` | Protocol version 1 and no `fs`/`terminal` client capabilities, so the CLI reads and edits files itself and streams edits back as diffs. Interactive sessions also advertise form elicitation (see [Questions](#questions)). |
| `authenticate` | Depends on `initialize.authMethods` and the [configured method](#authentication). |
| `session/new` | Starts a chat. The result carries `models.availableModels`, `models.currentModelId`, and the `mode` config option. |
| `session/resume` | Reopens a session after process loss without replaying history ([t3code AntigravityAdapterV2.ts](https://github.com/pingdotgg/t3code/blob/be9176761ce2f6597013678b4538c772ae507400/apps/server/src/orchestration-v2/Adapters/AntigravityAdapterV2.ts#L237)). The CLI advertises `sessionCapabilities.resume`, so the shared reconnect order already prefers it. |
| `session/load` | Replays a native conversation for Reload with text, thought, and tool updates that carry tool-call IDs; user media blocks are omitted. |
| `session/fork` | Creates a native fork from the tip or from a completed turn selected by nested `_meta.jetbrains.air.fork.messageId`. |
| `session/set_model` | Selects a model before a prompt when the request differs from the session's current model. |
| `session/set_config_option` (`mode`) | Sets the mapped permission mode before every prompt and checks the mode in the reply. A missing or different mode stops the prompt. The agent can change its own mode, so a cached value is not confirmation. |
| `session/prompt` | Text, inline base64 `image` blocks, or both. Image-only prompts reach the model, but `session/load` can omit the entire input. |
| `session/cancel` | A notification, per the ACP specification. The open prompt resolves with `stopReason: "cancelled"`, so Antigravity aborts cooperatively and keeps its process. Cursor keeps `process-restart`. |

The prompt RPC determines the turn outcome. Closing stdout fails unanswered requests, but does not undo a final reply. Closing stderr alone has no effect on the turn. After transport loss, the next turn resumes the same native session on a new process and sends only its own input; Garcon does not retry the previous prompt. The [1.6.2 release](https://github.com/google-antigravity/antigravity-cli/releases/tag/1.6.2) fixed ACP hangs on clean stream closure and failed follow-ups after cancellation, and both fixes were already included in 1.6.4.

### Stop

A cooperative cancel settles only when the agent answers the open prompt. The next turn on that session waits for the cancelled prompt to settle before it sends a new `session/prompt`, so the two prompts never overlap. If the prompt has not settled after 10 s, the runtime retires the process, and the turn reconnects with `session/resume`. Content the agent streams between the cancel and its settlement belongs to the stopped turn and is published with it, because it is also in the agent's native history.

Stop works the same way while a turn is still being configured (model and mode are applied before the prompt). The turn is reserved from admission, so that window counts as busy, and an abort there ends the turn before its prompt is sent. A follow-up that is waiting on a stopped turn gives up as soon as its own admission closes.

After a cancelled turn, agy merges the next user message into the unanswered one, so the model sees both prompts as one request.

### Steering

agy folds a `session/prompt` sent during a running turn into that turn. Held-model probes against 1.5.13 established:

- The open prompt settles with `end_turn` as soon as the new one arrives. Before the first model response, that reply carries no `usage`. A natural completion also omits usage when Gemini supplies no token counts. A model failure can produce the same reply, preceded by an executor-error marker.
- The turn keeps running. Its next model request carries the new input after the current step: after the pending tool result, or after the reply being streamed when there is no tool call.
- The new prompt settles when the combined turn ends, with `usage` if available. A further prompt supersedes it the same way, and `session/cancel` settles the latest prompt with `cancelled`.
- A prompt sent before the first model request is merged into that request.
- While the turn waits for a permission or question answer, agy refuses the new prompt with JSON-RPC `-32603` ("answer it or send session/cancel, then send this prompt again"). The open prompt keeps running.

A successful steer write and a clean `end_turn` from the **earlier** prompt give `steerAcknowledgement: "submitted"`, in either order. Garcon reports submission without waiting for a tool to finish or an answer to appear. The earlier reply can include `usage` from a prior model step while a tool is running (1.6.1) or while the same answer is still streaming (1.6.4). Neither form of `end_turn` proves that agy read the steer. Two identical steers can reach the next Gemini request together without individual user-message echoes. Assistant message IDs identify output and cannot confirm steering input.

A successful reply to the **steer's own** prompt can give `confirmed` if the command is still awaiting a decision. This confirms receipt, without guaranteeing that the model followed the guidance. Duplicate command requests return the original acknowledgment. Cancellation or failure of the earlier prompt cannot establish submission. An explicit permission or question refusal rejects an undecided steer. A refusal or RPC error after Garcon reports submission fails the run visibly and leaves the original receipt intact.

A transport failure or no decision within 15 s leaves delivery unknown, not safe to retry. If both RPCs are still open after the timeout, the runtime offers no new target until it can attribute any acknowledgment to the right steer. If the newer RPC finishes first, its still-outstanding predecessor is not a steering target.

Once the runtime starts preparing a steer, it holds the Garcon run open. If the previous prompt finishes successfully before the write, agy runs the steer as the next prompt of that same run. A failed prompt keeps its failure: even if an already-written steer goes on to produce an answer, the Garcon run reports the original error exactly once. A turn waiting for a permission or question answer offers no steering target until that request is answered, after which a queued steer can join that turn.

If the permission or question arrives after steering has started, agy's explicit refusal means that turn could not be steered. An embedded Garcon command reply can then use the normal hidden follow-up after the emitting turn settles. An unknown outcome still cannot trigger a follow-up.

On 1.6.4, cancelling after the earlier `end_turn` can still leave a submitted steer absent from both the next model request and native replay, so submission does not prove delivery. Native per-steer receipts remain an upstream follow-up tracked in [google-antigravity/antigravity-cli#2422](https://github.com/google-antigravity/antigravity-cli/issues/2422).

Garcon disables project path changes for Antigravity chats (`supportsProjectPathUpdate: false`). With a new `cwd` on `session/resume` or `session/load`, `agy` 1.6.0 ran shell commands in the original directory. Version 1.6.1 uses the requested directory.

### Message And Thought Text

agy can relay `agent_thought_chunk` updates between the `agent_message_chunk` updates of a single answer. The converter publishes leading thinking when the first non-whitespace answer text arrives. Later thinking is published ahead of the complete answer when the segment closes. Blank segments are omitted. A nonblank answer retains its whitespace, including Markdown code indentation. Splitting one answer at thought boundaries broke inline markup ([#1060](https://github.com/cfal/garcon/issues/1060)).

ACP v1 supplies [message IDs](https://agentclientprotocol.com/protocol/v1/prompt-turn#message-ids) but lacks the Python SDK's [per-step completion signal](https://github.com/google-antigravity/antigravity-sdk-python/blob/52ea1e37e1fbc1474f1983c6c804507f200db2f7/google/antigravity/connections/local/event_processor.py#L452-L472). Garcon buffers text until a tool boundary or turn end. A complete progress update can therefore wait while a background task runs.

Steering can close the earlier prompt RPC mid-sentence. For the answer in progress when this happens, a change between known IDs on nonempty text or thought releases the earlier answer before the new content. Matching IDs continue the answer. The live transcript preserves any leading newlines agy includes in a separate reply. A bare `end_turn` keeps the answer open unless the ID changes.

When the reply carries `usage` and another prompt is open, Garcon defers the boundary only for buffered text with a native ID. If the next text or thought lacks an ID, Garcon closes the earlier answer. If the successor ends without continuing the answer, the earlier text remains in the transcript and cannot supply the successor's final response or fork position.

If agy refuses a steer before write confirmation, a still-buffered answer from the immediately preceding completed prompt can supply the final response without a fork position. An older answer carried through an empty prompt cannot.

### Executor Errors

[Version 1.6.5](https://github.com/google-antigravity/antigravity-cli/blob/09e22ec4b53585f3e2ce4bb97a94897f96c79d2e/CHANGELOG.md#L176) stopped forwarding thoughts and text from failed model steps. A scripted HTTP 400 on 1.6.7 still produced the separate executor error marker during both the live turn and Reload.

Upstream model failures (invalid key, quota, HTTP 4xx/5xx) do not fail the ACP prompt. The CLI emits one complete `agent_message_chunk` whose text begins with `\n⚠ agent executor error: ` and then ends the turn normally with `end_turn`. The converter treats the marker as a failure only when two things hold:

- It opens the chunk or is the chunk's last line.
- It is the native prompt's final output, measured at its RPC reply, not at the end of the Garcon run.

A later message, thought, or new tool call means the chunk was ordinary text that quoted the marker. Empty text chunks do not count as output. A recognized failure is published as an `ErrorMessage` instead of assistant text, and the turn is reported as a provider failure. t3code reaches the same outcome by reading error steps from the CLI's SQLite store ([t3code AntigravityTurnOutcome.ts](https://github.com/pingdotgg/t3code/blob/be9176761ce2f6597013678b4538c772ae507400/apps/server/src/provider/acp/AntigravityTurnOutcome.ts#L16-L31)). Garcon matches the wire marker instead, because the ledger, not native storage, is its serving authority.

## Authentication

The ACP auth method comes from `GARCON_ANTIGRAVITY_AUTH_METHOD` when it is set. Otherwise it is `gemini-api-key` when `GEMINI_API_KEY` is set, and `oauth-personal` when it is not. The accepted values are `oauth-personal`, `gemini-api-key`, and `agent-platform`. `oauth-business` is no longer supported; Google Workspace and enterprise users use `oauth-personal`. Garcon rejects `oauth-business` with an error that says so instead of falling back to another method or credential. An executor without an executable `agy` is not ready, even if it has a Gemini API key. The controller Compose service forwards both variables; workers take them from their executor environment file.

If `initialize` omits `authMethods` or lists the configured method, Garcon sends that method. A nonempty list without it fails the handshake; Garcon never substitutes another method. An explicit `[]` skips `authenticate` without confirming sign-in. Opening or resuming the session can still fail.

- **Google account, including enterprise accounts (`oauth-personal`):** uses credentials the CLI cached from an interactive `agy` or `agy acp --login`. When none are cached on a headless executor, `authenticate` fails fast with the CLI's actionable "Run `agy acp --login`..." message, which surfaces as the run error. With a display, agy may open its browser sign-in instead, and the turn waits for it within the ACP request timeout. Interactive sessions keep the display because commands inherit the agent’s environment. Status probes, in-app sign-in, Reload, and fork omit the display variables.
- **In-app sign-in:** `auth.launchLogin` runs `agy acp --login` through the shared `CliLoginController` in `browser-code` mode, with `DISPLAY` and `WAYLAND_DISPLAY` removed so the CLI prints its Google link instead of opening a browser ([t3code AntigravityDriver.ts](https://github.com/pingdotgg/t3code/blob/be9176761ce2f6597013678b4538c772ae507400/apps/server/src/provider/Drivers/AntigravityDriver.ts#L402-L474)). The user opens the link, then pastes the code or the final URL, which is written to the CLI's stdin. Exit code 0 means the credentials are stored. This works when the executor is headless or remote, and was verified on Linux. A macOS executor may also open its own browser, since removing the display variables does not stop LaunchServices; the printed link and code still complete the sign-in. While a sign-in is running, auth status does not probe the CLI. It repeats the last probed status, or "Sign-in in progress" if there is none.
- **Credential storage:** the CLI stores Google sign-in in the OS keyring (Secret Service over D-Bus on Linux). On a headless executor without a running Secret Service, Antigravity's documented fix is to start a session bus (`export $(dbus-launch)`) before `agy` runs. The Docker image persists `~/.gemini` so CLI settings and history survive container recreation.
- **Gemini API key / Agent Platform:** Garcon drops any `GEMINI_API_KEY` the process inherited and passes the key from the integration's environment reader, only under the `gemini-api-key` method, so no other method can succeed on a stray key. Google Cloud variables pass through unchanged for `agent-platform`. Antigravity documents that `agy models` needs `"modelProvider": "gemini"` in `~/.gemini/antigravity-cli/settings.json` for API-key accounts. Without that setting, model discovery returns no models and chats use the CLI's default model.

`auth.status` checks sign-in without opening a session:

- **API key:** `agy --version` confirms the CLI can run, not that Google accepts the key.
- **OAuth and Agent Platform on Linux:** the probe uses the session's ACP handshake without a display. When authentication is skipped, status is unknown and Garcon does not offer in-app sign-in.
- **OAuth and Agent Platform on macOS:** agy can open a browser even without display variables, so status uses the noninteractive `agy models` check. It cannot distinguish among cached credentials and does not affect the session handshake.

Closing Settings does not stop sign-in, even while the worker is still launching the CLI. Reopening Settings restores the current browser owner's sign-in without reopening its browser link; after a page reload, use Sign in to reattach to an active CLI login.

Once credentials are confirmed, Garcon requests a fresh catalog from that worker. A successful empty model list offers Default. A missing executable or invalid provider configuration instead removes that provider's native models, leaving healthy providers selectable. A transient native listing failure leaves the refresh pending for the next use, subject to the normal throttle. If reconnecting invalidated the prior catalog, an ordinary listing from the same worker restores usable models without claiming that native discovery succeeded. A replacement worker cannot confirm the old sign-in or validate its cached catalog.

Agent Platform requires a project, location, and Application Default Credentials. Compose forwards `GOOGLE_CLOUD_PROJECT` and `GOOGLE_CLOUD_LOCATION`, but not a host credentials path. To use a credentials file, add its mount and its **container** path together in a Compose override:

```yaml
services:
  garcon:
    volumes:
      - ${HOME}/.config/gcloud/application_default_credentials.json:/run/secrets/google-adc.json:ro
    environment:
      GOOGLE_APPLICATION_CREDENTIALS: /run/secrets/google-adc.json
```

For a standalone worker, put the project, location, and container credential path in `executor.env` and add the same read-only mount to the `executor` service in a `docker-compose.executor.yml` override.

## Models And Modes

`agy models` prints `<id>\t<label>` lines such as `gemini-4-neon-high	Gemini 4 Neon (High)`. Each ID encodes the model family and its thinking level. Like Codex and Claude, Garcon lists one catalog model per family (`gemini-4-neon`, label `Gemini 4 Neon`) and offers the thinking level as the agent's thinking mode: none, low, medium, high, and xhigh. IDs without a level suffix, such as `gemini-pro-orchestrator-neon`, are listed as they are. Discovery runs no session, so it leaves no empty conversation in the user's history.

[Gemini Helium](https://antigravity.google/docs/models/) appears as one model (`gemini-helium`) when `agy models` lists it for the executor's account and sign-in method. Choose `low`, `medium`, `high` (default), or `xhigh` (Google's **Extra**) in the thinking selector.

On 1.6.7 the scripted Gemini API-key account listed 25 variants across eight families. Neon and Hydrogen offered all four levels. Carbon, Argon and the three Flash families stopped at high. Gemini 3.1 Pro offered low and high, sent as `thinkingBudget` 1024 and -1 respectively. Other families sent `thinkingLevel`. None offered the [optional Max level](https://antigravity.google/docs/ide/extensions/acp/#models-thinking-level-and-modes). Selecting a family can preserve the previous level, so Garcon checks the returned options before applying the requested effort.

Since [1.6.5](https://github.com/google-antigravity/antigravity-cli/blob/09e22ec4b53585f3e2ce4bb97a94897f96c79d2e/CHANGELOG.md#L132), the Gemini API-key path can include prior thinking without a turn-level signature in the next model request. In 1.6.7 this also worked after a cold resume. The CLI supplies this context from its session.

Before each turn, Garcon sets the family through the ACP `model` config option and the level through `thought_level`, as [t3code](https://github.com/pingdotgg/t3code/blob/797fc4471c1cffa7e78329e5451d072d374ff737/apps/server/src/provider/acp/AntigravityAcpSupport.ts#L271-L351) does. Verified against agy 1.5.25:

- Selecting a family resets `thought_level` to `high`, and each family offers its own levels: Gemini 4 Carbon and the Claude models stop at `high`, and Orchestrator families have no `thought_level` option.
- A requested level that the family does not offer is clamped to the highest offered level below it, or to the lowest offered level when every offered level is higher.
- Thinking mode `none` applies agy's default level (`high`) to a bare family, and keeps the encoded level of a saved ID such as `gemini-4-neon-medium`. An explicit thinking mode replaces a saved level.
- With the Default model, Garcon uses the native default learned for the project with the requested thinking mode. When no default has been learned, an explicit thinking mode sets only the level on the session's current family.
- A session that does not advertise the requested family in its `model` option falls back to `session/set_model`. It sends `<family>-<level>`, clamped to the levels that `models.availableModels` lists for the family, or the bare family when none are listed.

Orchestrator families pair a planner with an executor; Orchestrator (Neon) plans with Gemini 4 Neon and executes with Gemini 4 Hydrogen. ACP exposes no planner or executor choice, so Garcon uses agy's default pairing.

When the executor can launch agy with the configured authentication method, the first catalog entry is **Default** (`default`), even when `agy models` exits unsuccessfully or returns no IDs. A missing or unlaunchable binary, or an invalid method, leaves no selectable models. A new chat without a model override uses the native default, not the first model printed by `agy models`. On an existing chat, omitting the override keeps the saved selection; explicitly select **Default** to return to the native default learned for that project. A resumed session reports only its current model. When no default has been learned for the project since executor startup, Default keeps the current model rather than opening an empty conversation to discover another one.

Model listings that exit unsuccessfully or time out after launch have a 15-second retry cooldown on the executor. Launch failures, configuration errors, and cancellation are not cached. Signing in through Garcon clears the cooldown when the CLI reports success, and the subsequent login confirmation refreshes the aggregate picker response. An external sign-in does not invalidate either cache; a fresh listing can retry after the cooldown, and an already cached picker response still uses its normal expiry.

Permission modes:

| Garcon | `mode` option | Approval handling |
| --- | --- | --- |
| `default` | `default` | Requests go to the user. |
| `acceptEdits` | `accept-edits` | agy approves edits itself; the requests it still sends, such as commands, go to the user. |
| `plan` | `plan` | Requests go to the user. |
| `manualBypass`, `bypassPermissions` | `default` | Requests are auto-approved. |

Once the provider has admitted a bound turn, explicitly saving a permission mode applies it to Garcon's approval decisions at once, even if the saved mode already has that value and only the turn overrides it. Saving an unrelated setting leaves the override intact. While Garcon is preparing a turn or waiting for the provider to admit it, an explicit permission save returns a retryable conflict, even if a previous turn established a session ID. agy's native mode (`accept-edits`, `plan`) changes only with the next turn's `session/set_config_option`, so switching from accept-edits to default mid-turn still lets agy approve the rest of that turn's edits itself.

The shared runtime chooses permission options by their ACP `kind` (`allow_once`, `allow_always`, `reject_once`, `reject_always`), not by option ID. Antigravity's option IDs are `allow` and `deny`. The runtime used to fall back to the first option when an ID was missing, which would have turned Deny into Allow.

The selection rules:

- A one-time choice never falls back to a persistent grant or a persistent deny rule. When nothing safe matches, the runtime answers `cancelled`.
- Untyped options match conventional IDs (`allow`, `deny`, `allow-once`, `reject-once`), never a typed option of another kind.
- Auto-approval is Garcon's policy for the turn, so bypass modes answer with the one-time option. They take a persistent grant only when the agent offers nothing else, because bypass means the tool runs.
- After Stop, any permission request that arrives before the cancelled prompt settles is answered `cancelled`.

## One-Shot Queries

Antigravity is not a default generation agent (`generation: null`, like Cursor), because every one-shot session stays in the user's agy conversation history. When a caller does pick it, `singleQuery` runs one prompt in a disposable session started in a temporary directory, in `plan` mode. In `plan` mode agy asks before running even the commands its own rules would otherwise auto-approve; verified against 1.5.13 with `touch`. Every permission request is answered with the reject option, and an executor-error chunk fails the query. One-shot queries stay noninteractive: they omit `elicitation.form` and refuse `elicitation/create` with JSON-RPC `-32601` instead of showing a question form. The CLI still records that session in its conversation store; Garcon does not delete native files.

## Tool Normalization

Tool updates are correlated by call ID. A terminal update can carry just a status, without output text.

For `run_command`, ACP `completed` means the invocation finished, not that the command succeeded. A nonzero `rawOutput.exit_code` marks the tool result as an error; the enclosing agent turn may still finish normally.

| Antigravity tool | Garcon message |
| --- | --- |
| `run_command` | `bash-tool-use` (`CommandLine`, `toolSummary`) |
| `read_file`, `view_file` | `read-tool-use` (`Path`/`AbsolutePath`, `StartLine`, `EndLine`) |
| `write_file`, `write_to_file` | `write-tool-use` (`Path`/`TargetFile`, `Content`/`CodeContent`) |
| `edit_file`, `replace_file_content`, `multi_replace_file_content` | `edit-tool-use` (`Path`/`TargetFile`, `Target`/`TargetContent`, `Replacement`/`ReplacementContent`) |
| `grep_search`, `find_by_name`, `list_dir` | `grep-tool-use`, `glob-tool-use`, `list-tool-use` |
| `read_url_content` | `web-fetch-tool-use` (`Url`) |
| `search_web` | `web-search-tool-use` (`query`) |
| `invoke_subagent` | `task-tool-use` (`Role`/`TypeName`, `Prompt`, `Model`) |
| `manage_task` | `background-task-tool-use`: list tasks, check status, request stop (`kill`), or send input to a task |
| `update_steps` (also identified by the native title `Run update_steps`) | `update-plan-tool-use`: step titles and statuses; `done` becomes `completed`, while `skipped` and `failed` remain distinct |
| `send_message` | `agent-message-tool-use`: recipient and literal message body |
| `schedule` | `schedule-tool-use`: a delayed wakeup with its prompt and optional cancellation condition, or a cron request with its iteration limit, daemon setting and exact-timing (no jitter) option. In 1.6.0 a one-time wakeup completes within the open prompt. Daemon mode requires a recurring schedule. |
| `enter_plan_mode`, `exit_plan_mode` | Informational Antigravity rows: the reason for entering and the Markdown plan on exit. Neither changes Garcon's permission mode nor asks for approval. |
| MCP calls (`rawInput.server` + `rawInput.tool`) | `mcp-tool-use` |
| `ask_question` form (`elicitation/create`) or `ask_question` input with parseable `questions` | `ask-user-question-tool-use` (see [Questions](#questions)) |
| `ask_question` permission approval request, or `ask_question` input without parseable `questions` | `external-tool-use` with namespace `antigravity` and `name` `ask_question` |
| Any other named agy tool, such as `run_workflow` | `external-tool-use` with namespace `antigravity` |
| A call without an identifiable tool | `unknown-tool-use` |

A background task row describes an operation, not the state of the task. For example, a successful `kill` call is not proof that the process exited. When ACP supplies no output, Garcon does not reconstruct it from native history. Previously stored rows retain their original representation.

For schedules and plan transitions, nonblank terminal text supersedes cached progress. If neither terminal field has text, the report uses the preceding snapshot. Terminal attachments replace cached attachments in the order supplied; text-only updates retain cached attachments. A unique match across whole text blocks lets the ledger store a report once and retain aligned annotations. An ambiguous match never attaches output to a guessed block. Search reads the sole report before attachments or metadata; formatting alone does not change which report is newer.

ACP can split a call's name, arguments, and result across frames. Garcon correlates them by call ID and settles the result with the terminal status. An unresolved call can wait across buffered text and other incomplete calls. It publishes with the available evidence before a later tool row or result, at turn end, or at the pending-call limit. An MCP envelope takes precedence over a native tool label; if its arguments are missing, the call can still accept them on a later frame. Published rows are not revised.

An interactive permission releases calls older than its target, or all waiting calls if the target has not sent a tool frame. An approval for an already published call leaves newer calls alone. Automatic approvals do not force publication. A permission decision or stderr diagnostic does not split a streamed answer.

### Questions

Interactive sessions advertise `clientCapabilities: {"elicitation": {"form": {}}}` and handle `elicitation/create` for `agy` `ask_question` as `ask-user-question-tool-use` (`toolId` = `toolCallId`). Forms use `mode: "form"` with non-empty choice lists and `required` absent or empty. Field `title` is the prompt and option `title` the label.

| Schema | Question and reply `content` |
| --- | --- |
| `string` `oneOf` | Single-select (`const` is option `id`); `"<key>": "<const>"` |
| `array` `items.anyOf` | Multi-select (`allowMultiple: true`); `"<key>": ["<const>"]` |
| `<key>_other` (`string`) | Hidden; sets `allowFreeText` on `<key>` (else `false`); `"<key>_other": "..."` |

Form `title` is `message` unless it repeats the sole prompt. Only these known shapes and shared `AskUserQuestion` bounds are checked; others get `-32602` with no prompt. Forms must target an open `ask_question` tool in this session and turn, one form each: duplicates and tools from unfinished earlier turns get `-32602` (other unknown methods get `-32601`).

Approval and form are separate. Approval (`session/request_permission`) shows an `external-tool-use` card (`ask_question`, namespace `antigravity`) with its own occurrence ID, then the form follows once approved. Bypass auto-approves permission only and still asks. Without `elicitation.form`, 1.6.4 probes gave a text question ending the turn.

Valid answers reply `{"action": "accept", "content": {"q1": "1", "q2_other": "Other"}}` in the same turn and reach the next model request on 1.6.4; free text excludes choices per question. Skip or deny (`allow: false` per contract) replies `{"action": "decline"}`; `allow: true` with missing or invalid answers replies `{"action": "cancel"}`. Live `tool-result` `content` gets `toolUseResult` once (`answers` labels or text, `textAnswers` when text given, empty `answers` on decline). Native history (Reload, import, forks) replays `session/update` only without `elicitation/create` or `toolUseResult`.

Stop sends `session/cancel` then `{"action": "cancel"}`; post-Stop or post-completion forms get immediate `{"action": "cancel"}` without prompts. Pending questions offer no steer target and hold queued steers ([Steering](#steering)). Handling is ACP-only (no user hooks, settings edits, or native database/daemon reads); the approval-forcing `PreToolUse` hook is test-only in disposable isolated-home fixtures and never installed by Garcon.

## Testing

- **Provider tests** in [garcon-agent-antigravity](../crates/garcon-agent-antigravity/tests) and [question_form](../crates/garcon-agent-antigravity/src/question_form.rs) cover configuration and auth-method selection, model parsing, mode mapping, tool and result normalization, question form parsing and settlement, executor-error detection, and login. Fake-agent runtime tests cover permission and question lifecycles, Stop cancellation ordering, invalid-form refusal, and noninteractive one-shot behavior alongside resume and steering.
- **Shared ACP tests** in the [client](../crates/garcon-agents-acp/src/client/tests.rs), [transport](../crates/garcon-agents-acp/src/transport/tests.rs), and [agent runtime](../crates/garcon-agents-acp/src/agent_runtime/tests.rs) cover authentication-method negotiation, permission handling, protocol delivery, and blocking custom requests (invalid versus unknown method errors, Stop before form cancellation, and late forms after prompt completion).
- **Web tests** cover executor-scoped auth diagnostics, submitting a sign-in code, catalog refresh after Settings closes, and selecting Default or a discovered model in New Chat.
- **Scripted-model tier** (`antigravity-scripted-model.test.ts` and `antigravity-scripted-questions.test.ts` under `integration-tests/tests/server/`) runs the real pinned `agy` behind `FakeGeminiModel`, the Gemini sibling of `FakeClaudeModel` and `FakeCodexModel`, in all three execution lanes with an isolated `HOME`. agy honors `GOOGLE_GEMINI_BASE_URL` with the `gemini-api-key` auth method and streams `POST /v1beta/models/<model>:streamGenerateContent?alt=sse`. Requests without tool declarations are auxiliary (title generation, web-search grounding) and get a canned reply outside the script. `antigravity-scripted-model.test.ts` covers catalog discovery, command approval and denial, file edits in accept-edits mode, model switching on resume, Stop, upstream API errors, server restart resume, and refused project path updates. `antigravity-scripted-questions.test.ts` covers same-turn `ask_question` answers, Skip followed by native Reload without a recorded answer, Stop cancellation, held steering, and approval before the question.
  - agy keeps a model-supplied `functionCall.id` as the ACP `toolCallId`, so tool IDs are deterministic.
  - Task listing, checking an absent task, and messaging an absent recipient verify use/result pairing, including empty successes and failures. The 1.6.4 and 1.6.7 API-key probes both completed `update_steps` without returning raw output over ACP. Synthetic ACP frames exercise checklist normalization and sparse updates.
  - With no discovered models, the suite starts a chat with the catalog's Default and checks that the CLI runs `gemini-4-neon` with thinking level `HIGH` and `includeThoughts: true`. Command approval still checks subsequent explicit 3.1 Pro model and thinking-budget selections after the Default requests. A queued image must reach the model only on the next turn, both with and without accompanying text.
  - A nonzero command exit fails the tool, not the turn. A rejected model request fails that turn, not the next one. A disposable title query must not execute a requested command or publish its tool or reply to the chat. Stop must abort the held model request and retain the same agy process for the follow-up.
  - Scripted calls must satisfy agy's tool schema; for example, `run_command` requires `toolSummary` and `WaitMsBeforeAsync`. Otherwise the CLI rejects them without emitting a tool call. agy's own rules also auto-approve some commands, such as `touch`.
  - The shared scripted steering conformance suite (`scripted-steering-conformance.test.ts`) runs the same binary: queued guidance becomes same-turn input exactly once, and accepted guidance survives Stop.
  - `antigravity-scripted-steer.test.ts` checks concurrent steers in committed ledger order and reports submission after command approval while the command is still blocked. A steer between two chunks of a Markdown sentence after a tool call must preserve the whole sentence and the distinct follow-up as separate rows in the transcript and WebSocket stream. The delayed-stdin cases cover completions with and without usage, errors from either prompt and native forks.
  - `ANTIGRAVITY_BIN` supplies the binary. `scripts/install-antigravity-cli.ts` downloads the pinned version and verifies its SHA-512, and CI caches it as it does Lightpanda. When `ANTIGRAVITY_BIN` is unset, the real-CLI scenarios are skipped; synthetic discovery-failure cases still run.
- **Server agent compatibility suite** (`integration-tests/tests/sacs`) registers an Antigravity driver on the same binary and fake model whenever `ANTIGRAVITY_BIN` is set. It exercises transcript lifecycle, interrupt, restart and remote disconnect, and the shared history-import and native-forking cases. Its steering facet runs the shared commit-before-delivery case.

## Comparison With t3code

| Capability | t3code | Garcon |
| --- | --- | --- |
| Transport | ACP stdio, `session/resume` | Same |
| Google sign-in | `agy acp --login` code paste; loopback replay for `oauth-business` | Code paste for `oauth-personal`, including enterprise accounts; other methods via the CLI |
| API key / Vertex | Per-instance secret and settings file | Executor environment |
| Account isolation | Private `GEMINI_HOME` per provider instance | User's native `agy` home (one account per executor) |
| CLI install | Managed, checksummed download with version leases | User-installed `agy` on the executor; pinned download for tests |
| Models | `session/new` config options, probed per model for thinking levels | `agy models` grouped into families; thinking mode applied through `thought_level` |
| Permission modes | default, auto, plan via `/plan`; full access by policy | default, accept-edits, plan; bypass by policy |
| Steering mid-turn | Yes (second `session/prompt`) | Same |
| Images | Yes, plus audio, PDFs, and text resources | Images |
| Executor-error outcome | Native SQLite error steps | Wire marker |
| Subagent child-work tracking | From native `brain/` files | Tool row only |
| Usage limits / quota | OAuth quota API, token cost from native DBs | Not implemented |
| Text generation | Disposable ACP session | `singleQuery` via a disposable ACP session |

Quota reporting remains unimplemented and is a separate follow-up.

