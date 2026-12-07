# Rust Roadmap

[#1075](https://github.com/cfal/garcon/pull/1075) shipped the Rust server without a TypeScript fallback.
[DECISIONS.md](DECISIONS.md) records that history and [ADR-036](DECISIONS.md#adr-036-freeze-the-typescript-reference-and-end-differential-parity) sets the policy for the work below.

## Milestone 2: Legacy Deletion and Native Packaging

- Decouple the 153 Rust test files identified as depending on the Bun
  reference. Use synthetic inputs and independent expected results for pure
  conversions; use native invariant tests or executable peers for process,
  timing, IPC, and durability behavior. Keep shared wire tests and fake
  providers that do not import the reference.
- Decouple the 122 identified files in [integration-tests](../../integration-tests/):
  move shared fixtures into its support layer, replace TypeScript preload
  faults with native witnesses, and exercise Pi model discovery against
  the native API with the pinned CLI.
- Replace the two remaining web and contract test imports of legacy code
  with synthetic wire fixtures, and make [the release canary](../../scripts/smoke-canary.ts)
  seed and verify an isolated workspace without legacy imports.
- Promote the [129 scenarios and their goldens](MAP.md#end-to-end-verification)
  to native-canonical regression coverage. Preserve raw HTTP and WebSocket,
  restart, and post-shutdown disk checks, including cases currently seeded
  through the reference. Verify the retained baseline and a planted wire or
  disk mismatch before removing roughly 163 MiB of differential `parity/`
  data and tooling.
- Rehearse a clean checkout without either retired directory. Replace
  remaining package, Docker, CI, and test inventory dependencies. Remove
  the legacy revision mirror without weakening executor wire review.
  Verify native suites, packaging, and the v0.4.2 upgrade path on a
  synthetic workspace, then delete `legacy/` and differential tooling.
- Add `crates/garcon-xtask` and `cargo xtask dist` for Bun-free Rust
  packaging of binaries and prebuilt web assets. Bun remains for the web
  build, shared TypeScript contracts, and integration tooling.

## Security, Correctness and CLI Polish

- Redact handoff compaction prompts and warning cause chains without losing
  safe diagnostic context (OBS.01/TEST.09). Cover both the public failure
  response and the logs.
- Make Linux glibc refuse shebang-less executable text with `ENOEXEC` like
  static musl; test that neither build falls back to a shell.
- Reset the SPA resend opt-out on a confirmed same-view server restart,
  without treating a transient disconnect as a restart.
- Correct the bundled control preamble's CLI path and document `--no-tls`
  under `executor create` as well as connection updates.
- Define and test the native CLI response to unsolicited HTTP `101`;
  it must not treat an unrequested upgrade as a successful operation.
- Bind the [ticket streamed-body oracle](../../crates/garcon-http/tests/oracles/ticket-streamed-body.ts)
  listeners to `127.0.0.1`.

## Post-Parity JS Compatibility and Internal Debt

[ADR-036](DECISIONS.md#adr-036-freeze-the-typescript-reference-and-end-differential-parity)
unlocks an estimated 5,100 to 6,300 lines of cleanup. Keep observable wire
and disk contracts and change independently tested behavior explicitly.

- Replace `garcon_js::timer_delay` and its JavaScript 32-bit and NaN
  `setTimeout` clamping with typed `Duration`s at the nine production callers.
  Drop Bun's four-second HTTP idle-timer rounding.
- Remove the roughly 25 to 30 `microtask_hop`s that only match port-era
  scheduler timing. Use held barriers to prove ADR-033 order and shutdown
  ownership still hold.
- Remove `model_catalog_cache.rs`'s `__proto__` stripping and ICU ETag sorting.
  Simplify `Opaque` integer-key ordering where no consumer requires it.
- Replace hard-coded JavaScript engine diagnostics with native errors where
  the public contract permits it; remove the unused `Failure::SyntaxError`
  and its stack parser.
- Replace byte-level lone-surrogate rewriting and the second parse with
  one documented boundary policy. Move ISO-only callers off the 512-line
  JavaScript date parser and use ordinary ordering where sorting is not
  human-facing.
- Remove stale `//! Ports ...` comments and about 585 lines of dead
  unmanaged `garcon-ledger` branches. Consolidate remaining controller startup
  `#[cfg(test)]` hooks and `NEXT_TEST_OPTIONS` thread-locals behind explicit
  test setup.
- Keep `garcon-base` together: shared primitives and common errors do not
  form independent product roles, and splitting them would add crate edges
  for the same consumers. Keep `garcon-contract` flat: shared wire
  vocabulary is one owner, and moving files behind re-exports would churn
  imports and fixture paths without improving the dependency graph.

## Platforms and Profile-Guided Performance

- Package and smoke-test a Windows x64 `dist` bundle, including combined
  `garcon-server`. Expand the Windows native test selection, investigate the
  observed shutdown over six seconds and 4.6-second cold ledger open, and
  use Job Objects to clean up owned provider process trees.
- Unify controller and worker Windows environment lookup to use ASCII
  case-insensitive keys, and refuse missing HOME consistently when no
  explicit configuration directory is available.
- Package and smoke-test a static Linux `aarch64` musl executor.
- Extend Unix provider process-group cleanup beyond Codex and OpenCode with
  owned-child tests. Resolve the worker's `HOME` and `--project-base-dir`
  consistently from its execution environment.
- Re-baseline [BENCHMARKS.md](BENCHMARKS.md) on `dist` binaries with
  [ADR-035](DECISIONS.md#adr-035-bounded-synchronous-controller-storage)
  managed storage. Profile before pursuing a single-pass preview fold on
  10,000-row Reload, single-pass decode on 10,000-row Fork, shared WebSocket
  frame compression at 64 subscribers, or parent-handle resolution for Git
  comparisons with more than 100 files.
