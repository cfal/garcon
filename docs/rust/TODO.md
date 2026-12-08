# Rust Roadmap

[#1075](https://github.com/cfal/garcon/pull/1075) shipped the Rust server without a TypeScript fallback.
[DECISIONS.md](DECISIONS.md) records that history and [ADR-036](DECISIONS.md#adr-036-freeze-the-typescript-reference-and-end-differential-parity) sets the policy for the work below.

## Native Packaging

- Add `crates/garcon-xtask` and `cargo xtask dist` for Bun-free Rust
  packaging of binaries and prebuilt web assets. Bun remains for the web
  build, shared TypeScript contracts, and integration tooling.

## Security, Correctness and CLI Polish

- Redact raw upstream causes from generic transcript-history route warning
  logs in `crates/garcon-http/src/routes/transcript_history_error.rs`
  (closing the remaining OBS.01 route gap).

## Post-Parity JS Compatibility and Internal Debt

[ADR-036](DECISIONS.md#adr-036-freeze-the-typescript-reference-and-end-differential-parity)
unlocks an estimated 5,100 to 6,300 lines of cleanup. Keep observable wire
and disk contracts and change independently tested behavior explicitly.
Native table tests now hold their expected outcomes directly; recorder
manifests, overlays, and unused inputs are gone. Pure specification checks
use frozen Rust assertions; live client and wire peers still use Bun.

- Retire the `Bun.serve` self-probe (`browser-close.ts`) in `server_sockets.rs` and update the `which.rs` and `spawn_failure.rs` module docs to describe native tests.
- Replace `garcon_js::timer_delay` and its JavaScript 32-bit and NaN
  `setTimeout` clamping with typed `Duration`s at the remaining callers
  (`single_query_control.rs` and `git/run.rs`).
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
## Platforms and Profile-Guided Performance

- Package and smoke-test a Windows x64 `dist` bundle, including combined
  `garcon-server`. Expand the Windows native test selection, investigate the
  observed shutdown over six seconds and 4.6-second cold ledger open, and
  use Job Objects to clean up owned provider process trees.
- Package and smoke-test a static Linux `aarch64` musl executor.
- Extend Unix provider process-group cleanup with owned-child tests across
  remaining providers (Codex, OpenCode, Shell, Pi model discovery, Git, and
  `gh` already use process groups).
- Re-baseline [BENCHMARKS.md](BENCHMARKS.md) on `dist` binaries with
  [ADR-035](DECISIONS.md#adr-035-bounded-synchronous-controller-storage)
  managed storage. Profile before pursuing a single-pass preview fold on
  10,000-row Reload, single-pass decode on 10,000-row Fork, shared WebSocket
  frame compression at 64 subscribers, or parent-handle resolution for Git
  comparisons with more than 100 files.
