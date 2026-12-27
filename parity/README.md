# Native Scenario Replay

The black-box runner checks 132 scenarios (13,568 cases, including 132 final
disk snapshots) against the Rust server. It starts an isolated server per
scenario, makes HTTP and WebSocket requests, carries response IDs between
steps, and checks persisted state after shutdown. Restart steps reuse the same
workspace. Fixtures use synthetic data and do not require provider credentials.

```sh
CARGO_BUILD_JOBS=1 cargo build --locked --release -p garcon-controller -p garcon-executor
bun run parity:replay:native
```

On Linux, use a disk-backed `TMPDIR=/tmp`. A different root width changes
some exact HEAD Content-Length expectations, and a tmpfs reports a different
directory size in the executor Files scenario.
Use `bun parity/cli.ts replay --scenario <name>` to select one scenario.
Use `--build <command>` to replay another native binary or
`--reload-jsonl <path>` to retain raw correlated reload frames for diagnosis.
The full run writes [replay-report-native.md](replay-report-native.md).

Recordings replace values of the server start, clock-derived values and
identifiers with placeholders. A UUID that no fixture, scenario or earlier
response named becomes `{{uuid1}}`, `{{uuid2}}`, ... in the order the case
first shows it, with object keys and table rows in recorded order, so replay
still checks which identifiers are equal and which differ. Credential
generations in `credentials/v1/<namespace>/<generation>.json` file names and
`generation` references share that numbering, ordered by their references in
`api-providers.json` and `notifications.json`. Each response, socket exchange
and disk snapshot is numbered separately.

To update an intentional behavior change, run
`bun parity/cli.ts record --scenario <name>` and review the golden diff, including
any changed wildcards, before replaying. The native goldens include the
previously approved differences. The retired differential artifacts and their
rationale remain in the parent baseline, `b779f10007`.

## Native Benchmarks

`bun run rust:bench` uses the production archive `garcon-web.tar` and dist-profile
`garcon-controller` with its managed `garcon-executor`, and `garcon-bench`. It measures native startup
and shutdown, HTTP, WebSocket, local stateful workloads, and remote file and
terminal transfers. See `bun run rust:bench --help` for phases and output paths.

```sh
bun run build
CARGO_BUILD_JOBS=1 cargo build --locked --profile dist -p garcon-controller -p garcon-executor -p garcon-bench
bun run rust:bench
```
