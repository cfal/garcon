# Garcon Rust Workspace

Garcon's controller serves the browser API and owns workspace state. Execution
runs on the Local executor, a `garcon-executor` worker process the controller
starts and supervises, or on a remote executor. Rust is the sole product implementation and behavioral authority.
Implement changes in `crates/` and update `contract/` and `web/` when
shared DTOs or UI change.

## Binaries

| Binary | Role |
| --- | --- |
| `garcon-controller` | The controller. It serves the workspace and browser interfaces and runs Local as a managed `garcon-executor` child over a loopback link ([ADR-037](DECISIONS.md#adr-037-spawned-managed-local-executor-over-loopback-websocketlink)). It also connects to remote executors. With `--without-local-executor` it reports Local as unavailable ([ADR-030](DECISIONS.md#adr-030-a-controller-without-a-local-executor-lists-local-as-unavailable)). |
| `garcon-executor` | The worker. It hosts provider processes, native history, files, Git/GH and PTYs, but does not own the controller workspace or serve its browser API. As a remote executor it accepts a controller connection or dials the controller; the controller runs it as Local with `--managed-local`. |
| `garcon-cli` | The command-line client. It connects to the controller or executor gateway over the selected private local endpoint; it does not access controller storage directly. |

Use the same Garcon release for the controller, executor and CLI. See the
[command-line guide](../cli.md) for configuration, runtime selection and
executor pairing, and the [executor transport contract](../executor/transport.md)
for the two authenticated lanes.

## Build And Run

Use the pinned [Rust toolchain](../../rust-toolchain.toml) and a C toolchain for
native dependencies. Use the Bun version pinned by CI (currently 1.4.3) for
the web build and test tooling, including native scenario fixtures. Packaging the web app
requires GNU tar or bsdtar. The native server needs neither Bun nor tar.

From the repository root, install the JavaScript dependencies and build the
web assets and native binaries:

```sh
bun install --frozen-lockfile
bun run build
bun run rust:build
bin="${CARGO_TARGET_DIR:-target}/release"
```

The controller and executor link the `garcon-monty-worker` library. Each
runs its [Python evaluator](../cli.md#python-evaluator) in a fresh child
of the same executable ([ADR-039](DECISIONS.md#adr-039-run-the-evaluator-in-a-child-of-each-host)).

If you configure `CARGO_TARGET_DIR` for the build, use an absolute path so
both the build and subsequent commands resolve it the same way.

Start a disposable Local workspace without touching an existing installation:

```sh
config=$(mktemp -d)
mkdir "$config/projects"
"$bin/garcon-controller" \
  --config-dir "$config" --workspace-dir "$config/workspace" \
  --project-base-dir "$config/projects" --bind-address 127.0.0.1 --port 0
```

Open the URL printed as `Started at <url>` and complete first-run setup. In
another shell, pass the same configuration root to the CLI with
`garcon-cli --config-dir <directory> --runtime controller list agents`. It
connects to the private endpoint independently of the web port. The controller
runs the `garcon-executor` beside it as Local. For a remote-only controller, add
`--without-local-executor`; start a worker with the listener or dial options
from the [pairing guide](../cli.md#executor-connections). Do not point two running
controllers at the same workspace or two workers at the same executor state.

In a source checkout, the controller discovers `garcon-web.tar` at the repository
root. In an installed bundle, leave `bin/garcon-web.tar` intact beside
`bin/garcon-controller`. The controller serves the archive directly.
Set `GARCON_WEB_BUILD_FILE` to select another
archive or `GARCON_WEB_BUILD_DIR` to serve a loose directory during development.
Setting both fails startup. Without a web build the controller can still run
its API. It never automatically serves the staging directory.

To update a running controller, stage a complete uncompressed archive on the
same filesystem and atomically rename it over `garcon-web.tar`. Never overwrite the live
file in place. The next web request picks up the replacement. In-flight
responses finish from the previous file. If validation fails, the controller
keeps serving the last valid build. To roll back, rename a saved copy over
the active file. Refresh older tabs if they request a chunk that was removed.

On x86-64 Linux, `bun run build-exe` builds and smoke-tests the static glibc
bundle in `dist/rust` with `garcon-controller`, `garcon-executor`, `garcon-cli`
and `garcon-web.tar` in `bin/` and `SHA256SUMS` at the bundle root.
With a prebuilt `garcon-web.tar` at the repository root, run `cargo xtask dist`
(glibc) or `cargo xtask dist musl`. Both invoke `scripts/build-linux.sh` using
Cargo and standard Linux tools. Packaging requires no Bun.
Each build also stages the standalone executor and its checksum in
`dist/rust-static-executor`. To build just the executor without web assets,
run `cargo xtask dist glibc --executor-only` or substitute `musl`.
It still uses host programs such as Git, a shell and enabled provider CLIs.
See [Static Linux Executor](../executor/static-linux.md) for toolchain
setup and deployment in both dial directions.

On Apple Silicon, run `bun run build` followed by
`bash scripts/build-darwin.sh` to stage the same server layout in `dist/rust`
and the standalone executor in `dist/darwin-executor`. Run
`bun scripts/packaged-worker-probe.js` and `bun run build-exe:smoke` to
exercise the bundle. See [server installation](../releases.md#server-installer)
for macOS signing limitations.

Shipped binaries use the `dist` profile in [Cargo.toml](../../Cargo.toml): release
with thin LTO and one codegen unit, unwinding kept for panic containment, and
debug info and symbol stripping at the release defaults, so backtraces still
name functions. The host bundle, the static executor package and the
Docker image's Rust stage build it into `target/dist/` (or
`target/<triple>/dist/`), and the [benchmark driver](../../parity/bench.ts) reads
that directory. Source launches stay on `release`, which links much faster.
CI runs workspace tests with `ci-test`, which inherits from `release`,
sets optimization level 1 and enables debug assertions and integer overflow
checks. The Codex Code Mode parser's
stack tests also run on `release`, because its production stack budgets
depend on debug assertions. A test latency bound relaxes only for an
unoptimized build, read from `garcon_base::UNOPTIMIZED_BUILD` rather than
`cfg!(debug_assertions)`, so `ci-test` keeps the release bound. The CI
`rust-dist` job runs the native scenario replay, distribution checks and the
remote continuity suites against the `dist` binaries, including the
standalone `garcon-controller`.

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
  owns chat execution, scheduling, ticket project resolution, fork and handoff.
  `garcon-remote-client` owns the controller-side executor directory, link
  lifecycle and continuity, and reverse CLI dispatch.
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

Rust libtest executables cannot dispatch the private evaluator mode.
`bun run rust:test` automatically builds a test-only example host. Release
packages exclude this host, and you do not need to install it.

If you use `cargo test` directly for script or workflow evaluation, build
the host first. Match the test profile by passing the same `--release` or
`--profile ci-test` option to both commands, or omit both for default builds.

```sh
cargo build --locked -p garcon-monty-worker --example garcon-eval-test-host
```

From the Cargo workspace directory, start with the crate you change:

```sh
cargo fmt --all --check
cargo clippy --locked -p garcon-controller --all-targets -- -D warnings
cargo test --locked -p garcon-controller
```

Substitute the owning crate. A crate that declares a `test-support` feature
needs it for its own tests, for example
`cargo test --locked -p garcon-agents-acp --features test-support` or
`cargo test --locked -p garcon-pull-request-reviews --features test-support`; only a
workspace build enables it by unification. Run affected dependents for shared changes and
use `--release` to reproduce release-only behavior, or `--profile ci-test` to
reproduce the CI unit test build. For manifest or role
boundary changes, run `cargo test --locked -p garcon-composition-tests --test composition workspace_structure`.
See the [Linux native checks](../../.github/workflows/rust-parity.yml) and
[Windows smoke](../../.github/workflows/rust-windows.yml) workflows for CI commands.
The [Rust Coverage](../../.github/workflows/rust-coverage.yml) workflow publishes
line, function and region coverage per crate for each push to main; it is
informational, not a merge gate.

The [verification inventory](MAP.md#end-to-end-verification) separates unit
contracts, public scenarios, and full integrations. Use the narrowest check
that exercises the behavior, then run the relevant boundary checks:

- **Unit and table tests:** Use `cargo test` in the owning crate to run
  native assertions and `garcon-cases` dispatchers. Edit `cases.jsonl`
  directly; an optional `manifest.json` only labels the corpus.
- **Scenario replay:** With a release build in the default target directory,
  run `bun run parity:replay:native` from the repository root. The scenarios
  pin HTTP, WebSocket and on-disk behavior. A green replay does not cover
  behavior outside its scenarios.
  See [the parity CLI](../../parity/cli.ts) for custom binaries and reports.
- **Native integration:** Build the release binaries and install the
  integration test dependencies. Run the relevant suites on the `local`,
  `remote-controller-dials` and `remote-executor-dials` lanes where
  applicable.

```sh
cargo build --locked --release --workspace
bun install --cwd integration-tests --frozen-lockfile
GARCON_TEST_CONTROLLER=rust GARCON_TEST_WORKER=rust \
  GARCON_TEST_RUST_CLI_BINARY="$PWD/target/release/garcon-cli" \
  bun test integration-tests/tests/server/persistence-lifecycle.test.ts
```

Verify that the test exercised each required native role and did not skip
the assertion. `GarconTestClient` checks live contract order per chat and
socket, not incidental scheduler interleaving
([ADR-033](DECISIONS.md#adr-033-match-contract-order-not-scheduler-order)).
For a provider change, also run its compatibility suite (SACS) and scripted
provider tests where available, not a live credential-backed substitute.

### Platform Coverage

Linux CI runs every crate's tests ([Linux native checks](../../.github/workflows/rust-parity.yml))
and then requires each storage fence test listed in
[check-storage-fence-tests.ts](../../scripts/check-storage-fence-tests.ts) to have passed under
its listed path in that run; Windows and macOS run only the targets below, and where a workflow asserts an
exact `test result: ok. N passed` line, N is listed. The workflows are the
source of truth, and this table must change in the same commit as they do.

| Platform | Crate | Target and filter | Asserted |
| --- | --- | --- | --- |
| Windows ([rust-windows.yml](../../.github/workflows/rust-windows.yml)) | `garcon-ipc` | `--lib`, with a second local account | |
| Windows | `garcon-controller` | `--lib`, including the 32 storage decision gate fence tests | |
| Windows | `garcon-pull-request-reviews` | `--lib` | |
| Windows | `garcon-executor` | `--lib` | |
| Windows | `garcon-executor` | `--test integration managed_local::` | 1 passed |
| Windows | `garcon-ledger` | `--lib blocking_store::tests::` | 25 passed |
| Windows | `garcon-ledger` | `--lib`, six exact migration barrier, WAL and recovery cases | 6 passed |
| Windows | `garcon-runtime` | `--lib terminals::pty::thread_refusal_tests` | 6 passed |
| Windows | `garcon-base` | `--lib path_boundary::windows_tests::` | 3 passed |
| Windows | `garcon-base` | `--lib private_file::windows_tests::` | 5 passed |
| Windows | `garcon-base` | `--lib json_file_store::tests::path_operations_match_the_javascript_path_helpers_for_joined_state_files --exact` | 1 passed |
| Windows | `garcon-stores` | `--test integration state_file_paths::resolved_state_directories_join_state_files_like_the_javascript_path_helpers --exact` | 1 passed |
| Windows | `garcon-stores` | `--lib scheduled_prompts::store::tests::backup_lookup_` with `test-support`, two named `backup_lookup_` cases | 2 passed |
| Windows | `garcon-ledger`, `garcon-stores`, `garcon-search` | `--lib read_only_windows` | 5 ledger, 1 store, 1 search |
| Windows | `garcon-agent-direct` | `--lib append_repairs_a_read_only_windows_session` | 1 passed |
| Windows | `garcon-interface` | `--test integration errors_fs_interop::maps_win32_codes_to_buns_diagnostic_names --exact` | 1 passed |
| Windows | `garcon-agent-codex` | `--lib code_mode_command_parser` | 28 passed |
| Windows | `garcon-agent-codex` | `--test cases code_mode_command_parser` | 8 passed |
| Windows | `garcon-agent-codex` | `--lib app_server::client::tests::reaper_observes_a_real_exit_or_reports_loss_on_a_live_child --exact` | 1 passed |
| Windows | `garcon-cli` | `--lib config_directory_tests` | 1 passed |
| Windows | `garcon-cli` | `--test integration ipc_teardown_descendants::` | 4 passed |
| macOS ([rust-macos.yml](../../.github/workflows/rust-macos.yml)) | `garcon-ipc` | `--lib` | two named `unix::tests` cases pass |
| macOS | `garcon-ipc` | `--lib unix::tests::accounts::real_accounts_and_namespace --exact --ignored`, through `scripts/test-unix-ipc-accounts.sh` | 1 passed |
| macOS | `garcon-contract` | `--lib` | |
| macOS | `garcon-stores` | `--lib scheduled_prompts::store::tests::backup_lookup_` with `test-support`, the UTF-16 order case | 1 passed |
| Windows and macOS ([native-app.yml](../../.github/workflows/native-app.yml), only when `native/` or its listed inputs change) | `garcon-native` (`native/src-tauri`, outside the workspace) | all targets | |

Every other crate has no test run on that platform: on Windows, all workspace
crates except `garcon-agent-codex`, `garcon-agent-direct`, `garcon-base`, `garcon-cli`,
`garcon-controller`, `garcon-executor`, `garcon-ipc`, `garcon-ledger`,
`garcon-pull-request-reviews`, `garcon-runtime`, `garcon-search` and
`garcon-stores`; on macOS, all except `garcon-contract`, `garcon-ipc` and `garcon-stores`. Both smoke workflows also build the
controller, executor and CLI for Bun process smokes, and Rust Lint type-checks
every target for `x86_64-pc-windows-gnu` without running it.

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
- Add a failing witness at the affected boundary. Update native expectations
  only for intentional behavior changes, never to hide a regression. Keep
  real transcripts, credentials and raw captures out of the repository.
- Keep the controller and worker event loops responsive. Use bounded work or
  a worker for transcript-sized operations, and join admitted persistence
  before releasing workspace ownership.

[DECISIONS.md](DECISIONS.md) is the historical ADR record and
[EVENT-LOOP.md](EVENT-LOOP.md) the maintainer guide for the event loop and
storage boundary of
[ADR-035](DECISIONS.md#adr-035-bounded-synchronous-controller-storage).
See [TODO.md](TODO.md) for remaining work and decisions.
