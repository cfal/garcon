# Garcon Rust Workspace

Garcon's controller serves the browser API and owns workspace state. Execution
runs either in the same process through the Local executor or on a remote
executor. The TypeScript server remains a reference for compatibility tests,
not a service that the native deployment needs to run.

## Binaries

| Binary | Role |
| --- | --- |
| `garcon-server` | A controller with an in-process Local executor. It can also connect to remote executors. Its `executor` subcommand runs only the worker role. |
| `garcon-controller` | A controller without an in-process executor. It serves the same workspace and browser interfaces, uses remote executors for execution, and reports Local as unavailable. |
| `garcon-executor` | A standalone worker. It hosts provider processes, native history, files, Git/GH and PTYs, but does not own the controller workspace or serve its browser API. It can accept a controller connection or dial the controller. |
| `garcon-cli` | The command-line client. It connects to the controller or executor gateway over the selected private local endpoint; it does not access controller storage directly. |

Use the same Garcon release for the controller, worker and CLI. See the
[command-line guide](../cli.md) for configuration, runtime selection and
executor pairing, and the [executor transport contract](../executor/transport.md)
for the two authenticated lanes.

## Build And Run

Use the pinned [Rust toolchain](../../rust-toolchain.toml) and a C toolchain for
native dependencies. Use the Bun version pinned by CI (currently 1.4.3) for
the web build, TypeScript reference and test tooling. Bun is not required to
run the native server.

From the repository root, install the JavaScript dependencies and build the
web assets and native binaries:

```sh
bun install --frozen-lockfile
bun run build
cargo build --locked --release \
  -p garcon-server -p garcon-controller -p garcon-executor -p garcon-cli
bin="${CARGO_TARGET_DIR:-target}/release"
```

If you configure `CARGO_TARGET_DIR` for the build, use an absolute path so
both the build and subsequent commands resolve it the same way.

Start a disposable Local workspace without touching an existing installation:

```sh
config=$(mktemp -d)
mkdir "$config/projects"
GARCON_WEB_BUILD_DIR="$PWD/web/build" "$bin/garcon-server" \
  --config-dir "$config" --workspace-dir "$config/workspace" \
  --project-base-dir "$config/projects" --bind-address 127.0.0.1 --port 0
```

Open the URL printed as `Started at <url>` and complete first-run setup. In
another shell, pass the same configuration root to the CLI with
`garcon-cli --config-dir <directory> --runtime controller list agents`. It
connects to the private endpoint independently of the web port. To use a
remote-only controller, substitute `garcon-controller`; start a worker with the
listener or dial options from the
[pairing guide](../cli.md#executor-connections). Do not point two running
controllers at the same workspace or two workers at the same executor state.

`bun run build-exe` builds the host bundle in `dist/rust` (`bin/`, `web/build/`
and a `SHA256SUMS` covering both) and smoke-tests it with Bun absent from PATH.
Keep its `bin/` and `web/build/` together. The packaging scripts run on Bun;
the packaged binaries do not need it.

On x86-64 Linux, `bun scripts/build-exe.js --static-executor` packages
only the musl-linked `garcon-executor` and its checksum, without a web build.
It still uses host programs such as Git, a shell and enabled provider CLIs.
See [Static Linux Executor](../executor/static-linux.md) for toolchain
setup and deployment in both dial directions.

Shipped binaries use the `dist` profile in [Cargo.toml](../../Cargo.toml): release
with thin LTO and one codegen unit, unwinding kept for panic containment, and
debug info and symbol stripping at the release defaults, so backtraces still
name functions. The host bundle, the static executor package and the
Docker image's Rust stage build it into `target/dist/` (or
`target/<triple>/dist/`), and the [benchmark driver](../../parity/bench.ts) reads
that directory. Tests, the parity gate and source launches stay on `release`,
which links each test binary much faster. The CI `rust-dist` job runs the
smoke stage and both replays against the `dist` binaries.

The profile was chosen from the release profile comparison in
[BENCHMARKS.md](BENCHMARKS.md) (Release Profiles). Against the release
default, thin LTO cut the server binary from 132 to 88 MiB, the executor from
71 to 47 MiB and idle RSS by 14%. Throughput was mixed: single-chat Direct
turns were 6% slower and the 1,000-chat list 7% faster in every run. A serial
clean build peaked at 2.65 GiB, against 1.36 GiB for release. Fat LTO cut
more but streamed 9% slower in every run and needed 5.5 GiB to link.

## Crate Ownership

See the [workspace map](MAP.md) for the full inventory. Start with the owner
of the behavior, not the binary that hosts it:

- `garcon-controller` composes the controller and owns startup and shutdown.
  `garcon-http` owns HTTP and browser WebSocket delivery. `garcon-execution`
  owns chat execution, scheduling and controller-side executor orchestration.
- `garcon-ledger` owns authoritative per-chat transcript rows.
  `garcon-chats` owns the chat registry, metadata and carryover;
  `garcon-stores` owns other workspace stores. `garcon-search` owns the
  derived, rebuildable search index.
- `garcon-executor` composes the worker using capabilities from
  `garcon-runtime` and the provider crates. `garcon-link` owns the shared
  transport, not application policy. Keep provider-specific IO, history
  parsing and message conversion behind the `garcon-interface` ports.
- `garcon-contract` owns shared data shapes. `garcon-interface` owns runtime
  and integration traits. Neither knows the controller or provider crates.
  `garcon-base` supplies shared primitives; `garcon-js` handles boundaries
  that need JavaScript-compatible semantics.

## Test And Verify

From the Cargo workspace directory, start with the crate you change:

```sh
cargo fmt --all --check
cargo clippy --locked -p garcon-controller --all-targets -- -D warnings
cargo test --locked -p garcon-controller
```

Substitute the owning crate. Run affected dependents for shared changes and
use `--release` to reproduce release-only behavior. For manifest or role
boundary changes, run `cargo test --locked -p garcon-server --test workspace_structure`.
See the [Linux parity](../../.github/workflows/rust-parity.yml) and
[Windows smoke](../../.github/workflows/rust-windows.yml) workflows for CI commands.

The [verification inventory](MAP.md#end-to-end-verification) separates unit
contracts, public scenarios, and full integrations. Use the narrowest check
that exercises the behavior, then run the relevant boundary checks:

- **Recorded unit cases:** The owning crate's tests replay recorded parser,
  converter and service calls through `garcon-cases`. These pin results and
  errors, not end-to-end routing.
- **Scenario replay:** From the repository root, `bun run parity:replay`
  checks the TypeScript reference against its recordings. With a release
  build in the default target directory, `bun run parity:replay:native` checks
  the native server. The scenarios cover recorded HTTP, WebSocket and on-disk
  behavior. A feature without a scenario is not proven by a green replay.
  See [the parity CLI](../../parity/cli.ts) for custom binaries and reports.
- **Integration and traces:** Build the release binaries before comparing
  implementations. Run `bun install --cwd integration-tests --frozen-lockfile`.
  The suite runner's stack fields are controller, worker and CLI in that order;
  the lanes are Local, controller-dials and worker-dials.

```sh
parity=parity/cli.ts
bun "$parity" suites --lanes local,controller-dials,worker-dials \
  --left original,original,original --right rust,rust,rust \
  --report suite-outcomes.md tests/server/persistence-lifecycle.test.ts
```

Use suite selectors relative to the integration-test workspace. The runner
compares assertion outcomes and checks which roles each stack actually
launched. Shared failures, skips, incomplete runs and missing role coverage
are not evidence of equality. Suite traces compare recorded payloads and
contract order per chat and socket; incidental receive order is diagnostic
([ADR-033](DECISIONS.md#adr-033-match-contract-order-not-scheduler-order)).
See [trace provenance](../../parity/README.md) for recording and verifying goldens.
When archiving a comparison, record the source and launch set. Keep the first
failure and its raw artifacts intact; save any rerun separately.
For a provider change, also run its compatibility suite (SACS) and scripted
provider tests where available, not a live credential-backed substitute.

### Unit Coverage Dispositions

The crate-level `tests/unit-coverage.md` tables map reference tests to Rust tests,
recordings, integration suites, or explicit gaps and exemptions.
`bun test parity/src/__tests__/unit-coverage.test.ts` checks the inventory
and the cited targets, not whether a cited test's assertions are sufficient.
Update the table when moving tests or changing what a title covers.

## Rules For Changes

- Read [RULES.md](RULES.md) for error, serialization, async ownership and
  verification rules, and [EVENT-LOOP.md](EVENT-LOOP.md) for what may run on
  the controller and executor loops and which off-loop primitive owns the
  rest. Follow the [ledger design](../transcript-ledger-v5-design.md)
  for changes to transcript authority, storage or publication.
- Preserve browser and executor payloads, error behavior, durable ordering,
  and required per-chat publication. Account for both dial directions and
  direct and delegated CLI access. Bump the executor protocol revision for
  wire changes. For curated wire sources changed without a revision bump,
  explain why the wire is unchanged in a `Protocol-Unchanged:` commit trailer.
  Run the [protocol review gate](../../scripts/protocol-review-gate.ts).
- Add a failing witness at the affected boundary. Do not edit a golden to
  hide a regression; record intentional changes or document reviewed
  exceptions in [known differences](../../parity/known-differences.md). Keep real
  transcripts, credentials and raw captures out of the repository.
- Keep the controller and worker event loops responsive. Use bounded work or
  a worker for transcript-sized operations, and join admitted persistence
  before releasing workspace ownership.

[DECISIONS.md](DECISIONS.md) is the historical ADR record and
[EVENT-LOOP.md](EVENT-LOOP.md) the maintainer guide for the event loop and
storage boundary of
[ADR-035](DECISIONS.md#adr-035-bounded-synchronous-controller-storage).
See [TODO.md](TODO.md) for remaining work and decisions.
