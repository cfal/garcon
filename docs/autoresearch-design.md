# Autoresearch

Status: proposed, 2026-12-02. Nothing in this document is implemented.

Autoresearch runs an unattended optimization loop in an ordinary chat. The agent
edits code toward a goal. A fixed rule then measures each attempt, keeps an
improvement as a commit, and reverts everything else. The controller starts the
next attempt until the user pauses or finalizes the session. It works with every
conversational provider and on Local and remote executors.

The design adapts [pi-autoresearch](https://github.com/davebcn87/pi-autoresearch)
v2 (MIT), pinned below at
[`e015d46`](https://github.com/davebcn87/pi-autoresearch/tree/e015d463a213327af3b80cdb35b1c58f45c3ce63),
which in turn follows [karpathy/autoresearch](https://github.com/karpathy/autoresearch).
Garcon keeps its session file format and verdict rule. Garcon replaces the Pi
extension runtime with controller, executor, and CLI boundaries that already exist.

## What pi-autoresearch v2 establishes

- **The model proposes; a fixed rule decides.** One `run_experiment` call runs
  `.auto/measure.sh` and the optional `.auto/checks.sh`, parses
  `METRIC <name>=<number>` lines, decides the verdict, commits or reverts, and
  appends the result to `.auto/log.jsonl`. v2 removed the separate logging
  call; the release notes measure about 40% lower cost per experiment.
- **The verdict.** `crash` when the benchmark fails or times out.
  `checks_failed` when checks fail. Otherwise `keep` when there is no baseline
  yet, or the primary metric strictly beats the best kept result in the current
  segment, or it ties and the caller passed `keep_on_tie`. Everything else is
  `discard`.
  ([`index.ts#L2476-L2493`](https://github.com/davebcn87/pi-autoresearch/blob/e015d463a213327af3b80cdb35b1c58f45c3ce63/extensions/pi-autoresearch/index.ts#L2476-L2493))
- **Git.** A keep stages and commits everything except session files
  ([`#L2591-L2606`](https://github.com/davebcn87/pi-autoresearch/blob/e015d463a213327af3b80cdb35b1c58f45c3ce63/extensions/pi-autoresearch/index.ts#L2591-L2606)).
  Every other verdict resets, checks out, and cleans the tree, excluding `.auto/`
  ([`#L2641-L2643`](https://github.com/davebcn87/pi-autoresearch/blob/e015d463a213327af3b80cdb35b1c58f45c3ce63/extensions/pi-autoresearch/index.ts#L2641-L2643)).
  `.auto/` is then committed separately, so learnings survive reverts
  ([`#L2665-L2670`](https://github.com/davebcn87/pi-autoresearch/blob/e015d463a213327af3b80cdb35b1c58f45c3ce63/extensions/pi-autoresearch/index.ts#L2665-L2670)).
- **The harness, not the model, continues the loop.** A pure state machine
  ([`loop.ts`](https://github.com/davebcn87/pi-autoresearch/blob/e015d463a213327af3b80cdb35b1c58f45c3ce63/extensions/pi-autoresearch/loop.ts))
  asks Pi for another request only when an experiment was logged since the
  last continuation, so a run that only chats never continues itself. Esc
  pauses, and so do exhausted retries. Nothing restarts automatically.
- **State lives in the repository.** `.auto/prompt.md` is written so that a
  fresh agent can resume from it alone. Compaction replaces old exchanges with a
  summary derived from `.auto/`.

## Why Garcon cannot host the extension as-is

Garcon spawns `pi --mode rpc` without extension isolation
(`server-agents/pi/src/agents/pi/pi-cli.ts`, `buildPiRpcSpawnCommand`), so a
user-installed pi-autoresearch loads, and its tools run within a turn. Three
problems remain:

- **Garcon retires a Pi session that does work it did not start.**
  `PiRpcRuntime` (`pi-rpc-runtime.ts`) retires the session in three places:
  - an `agent_start` with no Garcon-owned turn (`unowned extension run`);
  - queued steering or follow-ups outside a turn (`unowned queued input`);
  - a native run still open at settle (`input remained uncertain at settle`).

  Those are exactly the ways the extension continues its loop.
- **The extension's UI requests are logged and never answered**
  (`extension_ui_request`), so its widget and dashboard do not exist in Garcon.
- **Only Pi benefits.** Claude, Codex, and opencode have no equivalent, and
  Codex goals are disabled deliberately (`features.goals=false` in
  `server-agents/codex/src/agents/codex/app-server/client.ts`).

Relaxing the unowned-run guards would let a provider publish turns that the
controller never admitted. That would break the queue, ownership, and
transcript-ledger contracts.

## Decision

The loop has three owners, each on an existing boundary:

| Concern | Owner | Mechanism |
| --- | --- | --- |
| Measure, verdict, commit/revert, log | `garcon-cli experiment`, running where the agent runs | Local subprocesses and git in the CLI's cwd on the chat's executor |
| Continuation, pause, rotation, limits | Controller `AutoresearchDriver` | Existing scheduled-input and scheduled-start commands |
| Experiment history | `.auto/log.jsonl` in the repository | Read by the controller through executor `files.read` |

The model never decides a verdict and never schedules its own next turn.

### Running an experiment in the CLI

`garcon-cli experiment run --chat <id> --description <text> [--hypothesis <text>] [--keep-on-tie] [--timeout <seconds>]`
runs in the agent's shell. The CLI therefore executes on the chat's executor, in
the agent's cwd, with the agent's environment. This follows the CLI contract,
which keeps cwd resolution and stdin/file I/O where the CLI runs and never
interprets worker paths on the controller.

The command reproduces pi's verdict and git behavior, including the `.auto/`
exclusions, and appends one log record in pi's `.auto/log.jsonl` format.
Sessions therefore move freely between a terminal Pi session and Garcon. It
prints a compact result for the agent, then reports a bounded summary to the
controller (see [Contracts](#contracts)). If the report fails after git has
been mutated, the command prints the local outcome and exits nonzero with
`CLI_OUTCOME_UNKNOWN` semantics. It never re-runs the benchmark.

`garcon-cli experiment init --chat <id> --metric <name> --unit <unit> --direction lower|higher`
records the primary metric in `.auto/config.json` and reports it. Like pi, it
must run before the first measurement.

The verdict is a pure function in top-level `common/autoresearch.ts`, shared by
the CLI, the controller's report validation, and the web summaries. Git and
subprocess execution stay in a new `cli/experiment/` module and are kept out of
`cli/garcon-client.ts`, which remains HTTP-only.

#### Rejected: running the experiment on the executor runtime by RPC

A controller-driven `experiment.run` executor RPC would make the controller the
verdict authority. It would also put a benchmark of minutes or hours on the
link's no-deadline long pool, and a disconnect mid-benchmark would leave an
unknown outcome with no journaled cleanup. It adds a runtime git
reset/clean primitive that the Git service does not expose today. And it gains
no trust: the agent can edit any file in the checkout, including
`measure.sh`. The CLI-local design keeps long work off the link, and the next
section addresses the real integrity risk.

### Measurement integrity

`experiment init` records SHA-256 digests of `.auto/measure.sh` and
`.auto/checks.sh`. When either digest changes, the next `experiment run` opens a
new segment with a fresh baseline instead of comparing across workloads. The
result and the dashboard show the change explicitly. A deliberate change of
workload is still allowed and remains visible.

### Session binding

Child processes receive no chat-ID environment variable today, so the CLI must
be told which chat it serves. The setup preamble and every continuation prompt
render the chat ID through the existing `{{chat_id}}` template, and
`experiment` commands take `--chat`. On each report the controller verifies two
things:

- the chat belongs to an active autoresearch session;
- the report's authenticated origin matches the session's executor (Local for
  direct HTTP; `defaultExecutorId` from the executor link for the gateway).

A report from any other origin is rejected and leaves the session unchanged.

### Controller driver

`server/controller/autoresearch/` owns sessions and the driver, the same way
`server/controller/pull-request-reviews/` owns its runner.

- **Session record**: identity, `executorId`, `projectPath`, branch, current
  chat, previous chats, primary metric, policy limits, and state (`running`,
  `paused` with a reason, or `finalized`). It is stored in
  `autoresearch-sessions.json` in the workspace directory. A session spans
  several chats over rotation, so it belongs to neither `chats.json` nor a
  per-chat ledger.
- **Continuation**: the driver listens to run terminals through the
  `server-event-wiring.ts` chat task queue, after `checkChatIdle`. It continues
  when the session is `running` and an experiment was reported during the
  ending turn. It then submits the continuation prompt through
  `ChatCommandService.submitScheduledExistingChat` with `busyBehavior: 'skip'`,
  using the deterministic IDs `autoresearch:<session>:<iteration>`.
  - The skip path already consults `ownsExecution`, the queue, and queue pause,
    so the driver composes no busy predicate of its own.
  - A queued user message runs first. The driver re-evaluates at the next
    terminal.
- **Pause**: the session pauses, and does not continue, on any of these:
  - a turn interrupted by Stop (pi's "Esc means pause");
  - a failed turn, which also pauses the queue with `turn-failed`;
  - a turn that ended without a report;
  - a `skipped-busy` outcome caused by a manual queue pause;
  - an unavailable executor;
  - reaching a policy limit.

  The reason appears on the session. Resume submits one continuation
  immediately. The executor is never retargeted.
- **Limits**: optional maximum experiments, a wall-clock deadline, and a
  consecutive `crash`/`checks_failed` streak (default 5) all pause the session.
  A pending permission request leaves the turn open; the loop waits, as for any
  chat.
- **Rotation**: every `rotateEvery` reported experiments (default 25), the next
  iteration starts a fresh chat through `ChatCommandService.submitScheduledStart`.
  - The new chat uses the same executor, project, agent, model, modes, and tags,
    with the previous chat as its parent.
  - It receives the resume prompt and no transcript carryover. `.auto/prompt.md`
    and the log tail carry the state, as in pi's compaction summary. Self-handoff
    is not used because it copies the source transcript.
  - Garcon has no live per-chat context figure today, so rotation is
    count-based. Providers with native auto-compaction still compact within a
    chat.
- **Restart**: execution state is ephemeral. A session that was `running`
  loads as `paused` with reason `controller-restarted` and needs an explicit
  resume, as pull request reviews mark in-flight runs interrupted.
  Experiments are never replayed. A report whose outcome is unknown is
  reconciled from `.auto/log.jsonl`, never re-run.

### Prompts

- **Bundled preamble** in `server/controller/preambles/bundled.ts`: the
  `experiment` command contract, the `.auto/` layout, and the rule that every
  attempt goes through `experiment run`. It is adapted from pi's
  `autoresearch-create` skill with attribution.
- **Setup prompt**: sent by `/autoresearch <goal>`. It infers the metric,
  creates `autoresearch/<goal>-<date>`, writes `.auto/prompt.md`, `measure.sh`,
  and `checks.sh`, runs `experiment init`, and takes the first measurement.
- **Continuation prompt**: short and fixed. It tells the agent to re-read
  `.auto/prompt.md` and the log tail, keep "What's Been Tried" current, and run
  the next experiment.
- **Finalize prompt**: adapted from pi's `autoresearch-finalize` skill. It
  groups kept commits into independent branches from the merge base. Finalize
  stops the loop first.

Scheduled and continuation payloads never run composer app commands, so
`/autoresearch` is a composer command that creates the session and then submits
the setup prompt as ordinary text.

## Contracts

HTTP (`server/controller/routes/autoresearch.ts`):

| Operation | Use | CLI policy |
| --- | --- | --- |
| `POST /api/v1/autoresearch/sessions` | Create from composer or CLI | `write`, bulk |
| `GET /api/v1/autoresearch/sessions/:id` | Session, recent summaries | `read`, bulk |
| `POST /api/v1/autoresearch/sessions/:id/init` | Primary metric from `experiment init` | `write`, bulk |
| `POST /api/v1/autoresearch/sessions/:id/experiments` | Experiment summary report | `write`, bulk |
| `POST /api/v1/autoresearch/sessions/:id/state` | Pause, resume, finalize | `write`, bulk |
| `GET /api/v1/autoresearch/sessions/:id/log` | Bounded log tail through `files.read` | `read`, bulk |

- **Report payload**: the run number, verdict, primary and secondary metrics,
  short commit, segment, description, and timing seconds. Its size is capped
  and the free text is truncated. The full record, including the agent's
  learnings, stays in the repository log.
- **Idempotency**: a report is idempotent by `(session, segment, run)`. A
  duplicate with identical content succeeds; a conflicting duplicate is
  rejected.
- **Forwarding**: every operation is added to `CLI_OPERATIONS`
  (`server/remote/transport/cli-protocol.ts`), `GarconClient`, the gateway, and
  the dispatcher. `cli-allowlist.test.ts` covers each one. Forwarded operations
  change, so `EXECUTOR_PROTOCOL_REVISION` increases.
- **WebSocket**: `autoresearch-session-updated` carries the session and its
  newest summary. As a per-chat lifecycle broadcast it is scheduled through the
  chat task queue, after the turn's `chat-messages`.
- **Log reads**: the log is read through executor `files.read` on the bulk lane
  and is bounded to the newest records. An unavailable executor returns an
  explicit offline state, never an empty history.

## Web

`web/src/lib/autoresearch/` owns session state and summaries.
`web/src/lib/components/autoresearch/` renders:

- a chat header chip, for example `Run 42 · best 425 tok/s (+372%) · Paused: stopped by user`;
- a drawer containing:
  - the metric chart, reusing `usage-chart-geometry.ts`, with kept runs marked
    and segment boundaries drawn;
  - best, baseline, and confidence tiles. Confidence is pi's
    improvement-over-noise ratio after 3 runs;
  - the results table;
  - Pause, Resume, and Finalize, gated by one predicate for click and keyboard
    alike.

Status colors come from semantic intent tokens. Per-chat state is pruned when
its session finalizes or its chats are deleted.

## Later

- **Fan-out**: several sessions share one `measure.sh` across worktrees or
  executors (for example, a remote GPU host), each exploring a different class
  of idea. A coordinator would merge the winners. It needs its own design for
  shared baselines and conflicts.
- **Context-triggered rotation**, once a per-chat context-usage figure exists.
- **Hooks**: pi's `.auto/hooks/before.sh` and `after.sh`, whose stdout becomes
  a steer.

## Verification

- **Unit**: the verdict function against pi's cases (first baseline, strict
  improvement in both directions, ties with and without `keep_on_tie`, crash,
  checks failure, missing primary metric), digest segmentation, and the
  driver's state transitions.
- **CLI**: `experiment run` against temporary repositories with keep, discard,
  crash, untracked files, and `.auto/` preservation, plus a report that fails
  after commit and must surface an unknown outcome.
- **Server integration**, Local and both remote dial directions, using the
  scripted-model tier of Claude, Codex, and Pi:
  - continuation after a reported experiment;
  - no continuation after a turn without one;
  - Stop pauses;
  - a queued user message runs first;
  - a manual queue pause holds the loop;
  - rotation into a fresh chat;
  - a controller restart loads the session paused;
  - an executor outage pauses without retargeting;
  - rejection of reports whose origin or chat does not match.
- **CLI forwarding**: `garcon-cli experiment` through direct controller HTTP and
  the executor gateway, with the default-off CLI grant denied and granted.
- **Browser**: Lightpanda coverage of chip and drawer updates during rapid chat
  switches.
