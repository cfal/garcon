# Local Executor Decoupling

This is the governing design for running the Local executor as a
`garcon-executor --managed-local` child process that the controller spawns and
reaches over a loopback executor link, and for retiring the combined
`garcon-server` binary. The decision is recorded in
[ADR-037](DECISIONS.md#adr-037-spawned-managed-local-executor-over-loopback-websocketlink).

The worker mode (stage D1 below) is implemented in `crates/garcon-executor`.
The executor manager slot, the controller supervisor and the retirement of
`garcon-server` are later stages; until they land, `garcon-server` still
composes Local in process.

## Motivation

[ADR-022](DECISIONS.md#adr-022-the-controller-and-the-executor-are-separate-crate-graphs)
kept Local in process because routing it through the link would have changed
recorded Local behavior while the TypeScript reference was the parity oracle
([ADR-020](DECISIONS.md#adr-020-three-levels-of-recorded-behavior)).
[ADR-036](DECISIONS.md#adr-036-freeze-the-typescript-reference-and-end-differential-parity)
ended differential parity, so that constraint no longer applies.

The combined binary now costs more than it saves. The `dist` build of
`garcon-server` is 94.33 MiB beside 57.46 MiB for `garcon-controller` and
49.43 MiB for `garcon-executor` ([BENCHMARKS.md](BENCHMARKS.md)), and it
exists to join the two roles in a few dozen lines of composition. Running
Local as a child of the controller gives:

- Fault isolation. A provider, PTY, SQLite or other native fault, an
  out-of-memory kill or descriptor exhaustion in Local cannot end the
  controller, its browser sockets, remote executor turns, or the warm
  per-chat transcript writers of
  [ADR-035](DECISIONS.md#adr-035-bounded-synchronous-controller-storage).
- Event-loop isolation. Controller HTTP, socket fanout and ledger commits keep
  the controller's single core thread
  ([ADR-017](DECISIONS.md#adr-017-one-core-thread)); Local provider parsing,
  native history passes, PTY pumping and Files and Git projection run on the
  worker's.
- One execution path. Local and remote executors share the same client, link,
  RPC server and codecs, so Local exercises the remote boundary continuously.
- Cleanup when the controller dies. Today a killed `garcon-server` leaves the
  process groups its providers started. A managed worker notices the
  controller's exit and disposes its executor, which stops those groups.

The cost is a second process: higher idle memory and cold start, a supervision
state machine in the controller, and Local calls that pay link framing and
encryption.

## Architecture

```mermaid
flowchart LR
  subgraph Controller["garcon-controller"]
    Manager["ExecutorManager"] --> Client["RemoteExecutorClient (local)"]
    Supervisor["LocalExecutorSupervisor"]
    Listener["CliListener (config/.ipc/cli.sock)"]
  end
  subgraph Worker["garcon-executor --managed-local"]
    Server["ExecutorRpcServer"] --> Executor["Executor (integrations, Files, Git, PTYs)"]
    Watch["garcon-parent-watch thread"]
  end
  Client <-->|"primary and bulk lanes on ws://127.0.0.1"| Server
  Supervisor -->|"spawn, bootstrap line, wait"| Worker
  Supervisor -.->|"stdin held open until exit"| Watch
  Executor -->|"children run with GARCON_RUNTIME=controller"| Listener
```

## Transport

The controller binds a `WebSocketLink` listener on `127.0.0.1:0` with no TLS
and a fresh executor secret for each child launch, generated as every executor
secret is (32 random bytes). The Noise handshake authenticates both ends.
Both lanes run as they do for a remote executor, with the same admission
budgets, producer relay and reply journal, so `garcon-link` is unchanged and
`EXECUTOR_PROTOCOL_REVISION` keeps its value.

Two alternatives were rejected:

- Framing the link over the child's stdin and stdout. Providers, the logger and
  linked C libraries write to stdout, so one stray write would desynchronize
  the stream. One pipe would also put bulk Files, history and Git replies in
  front of aborts, permission replies and PTY input unless a new multiplexer
  with its own flow control were written. Tokio's stdio runs on the blocking
  pool and a pending read cannot be cancelled at shutdown, and Windows
  anonymous pipes cannot use overlapped I/O.
- A second executor thread inside one process. The `garcon-interface` traits
  are `?Send` and hold `Rc` facets, so crossing threads still needs the RPC
  boundary over an in-memory stream, a third transport in `garcon-link`, and
  the combined binary, while giving up fault isolation.

If loopback ports become a problem in locked-down environments, the listener
and dialer can move to the private local streams of `garcon-ipc` without
changing the layers above the link.

## Bootstrap And Parent Lifetime

The controller starts the worker as:

```text
garcon-executor --managed-local --config-dir <dir> --workspace-dir <dir> --project-base-dir <dir> --user-shell <shell>
```

All four values are required and come from the controller's configuration.
`--managed-local` is not listed in `--help`. Listener, dial and TLS options and
`connection-url` are refused, and an inherited `GARCON_CONTROLLER_URL` is
ignored and removed from the environment.

The link credential never appears in argv or the environment. The controller
writes one line to the child's stdin and then holds the write end open for the
child's lifetime:

```text
{"url":"ws://127.0.0.1:<port>/<path>","secret":"<executor secret>"}
```

The worker accepts only these two fields, at most 4,096 bytes including the
newline. The URL must use `ws:` with an IPv4 or IPv6 loopback address (not a
host name, credentials or a fragment), and the secret must have the executor
secret format. An end of input before the newline, an oversized line, or an
invalid line ends the worker with an error before its runtime starts, and the
error never contains the secret.

The worker reads the line one byte at a time from a duplicate of its stdin that
provider children do not inherit, so the process-wide stdin buffer never
holds the secret and nothing
after the newline is consumed. The line buffer is overwritten after parsing;
the secret moves into the link options, which keep it to redial.

A dedicated `garcon-parent-watch` thread then blocks on that duplicate. It
discards any further input, retries interrupted reads, and cancels the
worker's stop token at end of input or on a failed read. The controller's end
closes when it closes the pipe or when its process ends for any reason,
including `SIGKILL`, so the worker always runs its orderly shutdown and exits
with status 0. The watcher does not use Tokio's stdin, whose blocked read would
hold runtime shutdown; it is a detached native thread, so a shutdown signal
that arrives while stdin is still open exits normally.

The supervisor may add operating-system backstops. On Linux,
`PR_SET_PDEATHSIG` with `SIGTERM` (not `SIGKILL`, which would skip cleanup) can
be set in `pre_exec`, but only from a long-lived controller thread, because the
signal fires when the spawning thread exits. On Windows, a job object with
`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` ends the tree if the controller dies.

## Worker Contract

The managed worker differs from a standalone worker only where Local
already behaves differently:

| Concern | Standalone worker | Managed Local worker |
| --- | --- | --- |
| Executor ID | Named by the controller in the link handshake | Always `local`; a session naming another executor takes the existing mismatch path and is never served |
| Integration storage | `<config-dir>/executor` | `<workspace-dir>`, as in-process Local |
| Workspace lease | Acquires the lease on its storage directory | None; the controller holds `<workspace-dir>/.garcon-workspace.lock` |
| CLI gateway | `<config-dir>/executor/.ipc/cli.sock` | None |
| Child environment | Worker snapshot with `GARCON_RUNTIME=executor` | Inherited process environment with `GARCON_CONFIG_DIR=<config-dir>` and `GARCON_RUNTIME=controller` |
| Project base and shell | `--project-base-dir` or the home directory; default shell | `--project-base-dir` and `--user-shell` from the controller |
| Stdout frames | `executor-listening`, `executor-connected`, `executor-started` | None |
| Shutdown | A shutdown signal, or an unrecoverable listener | A shutdown signal, or end of input on stdin |

The storage root keeps every existing Local session where it is: Shell stores
`<workspace-dir>/agent-data/shell/sessions-v1/<session>.sqlite` and the Direct
integrations store `<workspace-dir>/agent-data/<agent>/direct-sessions-v1/<session>.jsonl`.
Moving them under `<config-dir>/executor` would orphan existing sessions, merge
workspaces that share a config root, and collide with a standalone worker
using the same root.

The worker skips the lease because the controller already holds it; acquiring
it would fail with the workspace in use.

Local children and PTYs must keep talking to the controller's CLI listener as
the Local principal. A worker gateway would add a second endpoint under the
same config root, which makes `garcon-cli --runtime auto` refuse to choose, and
delegated executor requests would lose Local behavior such as ticket commands
and full-size turn receipts. The worker therefore starts no gateway, and its
children inherit `GARCON_RUNTIME=controller`, as they do from `garcon-server`.

Readiness is proven on the link, not on stdout: the authenticated handshake
on both lanes, `executor.describe`, and the controller starting each
integration through lifecycle RPCs, as for a remote executor. Link warnings
stay on stderr and ordinary log lines keep their streams; stdout carries no
protocol.

## Executor Manager

Stage D2a. The Local slot of `ExecutorManager` in `crates/garcon-remote-client`
wraps the managed `RemoteExecutorClient`:

- Local runtime information and integrations are replaced on each new
  instance, and availability and change subscriptions are wired as for remote
  executors.
- `credentials.resolve` reverse calls for `local` resolve through the same
  provider access policy as in-process Local. The reply must keep typed errors
  such as an abort rather than downgrading them to a provider failure.
  `controllerCli.*` calls are refused because the worker has no gateway.
- The executor snapshot is unchanged for `local`: kind `Local`, no
  direction, enabled, CLI and executor management allowed, and `bulk: null`.

Local now inherits link behavior: reverse credential calls have the RPC
deadline and session continuity, and `git.getQuickSummary` replies are bounded
by the primary small-reply limit.

## Controller Supervisor

Stage D2b. `LocalExecutorSupervisor` in `crates/garcon-controller` owns the
child:

- `--no-local-executor` or `GARCON_NO_LOCAL_EXECUTOR=1` starts no child and
  reports Local unavailable as
  [ADR-030](DECISIONS.md#adr-030-a-controller-without-a-local-executor-lists-local-as-unavailable)
  describes. Otherwise a missing worker binary fails startup.
- The binary is `--executor-binary` or `GARCON_EXECUTOR_BINARY` when given,
  otherwise `garcon-executor` (`garcon-executor.exe` on Windows) beside the
  controller executable. `PATH` is never searched.
- Startup acquires the workspace lease, opens the workspace (so fresh-workspace
  validation runs before `agent-data/` can appear), binds the loopback link,
  spawns the worker, writes the bootstrap line, and waits within a deadline for
  both lanes, `executor.describe` and integration start before it binds HTTP
  and prints `Started at <url>`. Local is ready on the first request.
- When the child exits, the supervisor ends the link's reconnect grace at once
  and fails the bindings the worker lost, instead of holding Local runs in
  reconnecting for hours. It respawns after 0 ms when the child had been
  healthy for at least 10 s, otherwise after 250 ms, 1 s, 2 s and 5 s. After
  five consecutive crashes without a healthy period, Local settles unavailable
  with the last error until an explicit retry or a restart.

### Shutdown Custody

Shutdown, and any startup failure after the child was spawned, follows the
[ADR-035](DECISIONS.md#adr-035-bounded-synchronous-controller-storage)
custody rule:

1. Drain controller turns and mutations, close the Local link, close the
   child's stdin, and on Unix send `SIGTERM`.
2. Wait a bounded grace (5 s) for the child, then `SIGKILL` it and wait again.
3. Confirm the child's exit before releasing the workspace lease. If the exit
   cannot be confirmed, withhold the lease release, as unproven ledger custody
   does, so a surviving worker can never write `agent-data/` under the next
   controller's lease.

On its side, the worker closes the link, disposes the executor (stopping each
integration, which ends Shell turns and their process groups and closes Shell
and Direct stores), and waits for admitted work before it exits.

## Rollout

```mermaid
flowchart LR
  D0["D0: link throughput"] --> D2b
  D1["D1: worker mode, this design"] --> D2b
  D2a["D2a: executor manager slot"] --> D2b
  D2b["D2b: controller supervisor"] --> D3["D3: retire garcon-server"]
```

| Stage | Scope | Gate |
| --- | --- | --- |
| D0 | `garcon-link`: reuse the AES-GCM key schedule per connection and decode file payloads canonically without re-encoding them. | Bulk file benchmark before and after; full test suite. |
| D1 | This document, ADR-037, and `garcon-executor --managed-local`. | Process tests below. |
| D2a | `garcon-remote-client`: the managed Local slot, reverse credential calls, and immediate session loss on child exit. | Snapshot contract and reverse-call tests. |
| D2b | `garcon-controller`: the supervisor, binary discovery, startup order, respawn, and the shutdown custody barrier; the controller switches to the spawned worker. | Native scenario replay, Local and both remote dial lanes in the server and browser suites. |
| D3 | Move the composition tests of `garcon-server` into a test-only crate and remove the binary from packaging, CI and documentation. | Workspace structure, bundle and Docker smoke checks, and all CI workflows. |

## Verification Of The Worker Mode

The [process tests](../../crates/garcon-executor/tests/integration/managed_local.rs)
run the real binary behind a controller-role link on `127.0.0.1:0`, with
`--user-shell /bin/sh`:

- With the parent holding the workspace lease, the worker reports `local` and
  the given project base, completes a Shell turn whose command sees
  `GARCON_RUNTIME=controller` and the config root, stores the Shell session
  under `<workspace-dir>/agent-data/shell/sessions-v1/`, creates no
  `executor` directory or CLI socket, writes no lifecycle frame to stdout, and
  exits with status 0 when stdin closes, leaving the parent's lease intact.
- Closing stdin during a Shell turn that backgrounds `sleep 30` stops the
  worker within 5 s and the sleeper is gone.
- `SIGTERM` while stdin is still open exits normally.
- A missing, oversized or invalid bootstrap line fails before startup with
  empty stdout and without the secret.

Unit tests in [managed_local.rs](../../crates/garcon-executor/src/managed_local.rs)
and [cli.rs](../../crates/garcon-executor/src/cli.rs) cover the bootstrap
parser, the line bound, the watcher's end-of-input handling, the required and
refused arguments, and the controller runtime selected for children.
