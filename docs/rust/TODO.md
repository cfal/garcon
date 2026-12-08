# Rust Roadmap

[#1075](https://github.com/cfal/garcon/pull/1075) shipped the Rust server without a TypeScript fallback.
[DECISIONS.md](DECISIONS.md) records that history and [ADR-036](DECISIONS.md#adr-036-freeze-the-typescript-reference-and-end-differential-parity) sets the policy for the work below.

## Native Packaging

- Add `crates/garcon-xtask` and `cargo xtask dist` for Bun-free Rust
  packaging of binaries and prebuilt web assets. Bun remains for the web
  build, shared TypeScript contracts, and integration tooling.

## Post-Parity JS Compatibility and Internal Debt

[ADR-036](DECISIONS.md#adr-036-freeze-the-typescript-reference-and-end-differential-parity)
unlocks an estimated 5,100 to 6,300 lines of cleanup. Keep observable wire
and disk contracts and change independently tested behavior explicitly.
Native table tests now hold their expected outcomes directly; recorder
manifests, overlays, and unused inputs are gone. Pure specification checks
use frozen Rust assertions; live client and wire peers still use Bun.

- Replace `garcon_js::timer_delay` and its JavaScript 32-bit and NaN
  `setTimeout` clamping with typed `Duration`s at the remaining callers
  (`single_query_control.rs` and `git/run.rs`).
- Remove the roughly 25 to 30 `microtask_hop`s that only match port-era
  scheduler timing. Use held barriers to prove ADR-033 order and shutdown
  ownership still hold.
- Simplify `Opaque` integer-key ordering where no consumer requires it.
- Replace hard-coded JavaScript engine diagnostics with native errors where
  the public contract permits it.
- Replace byte-level lone-surrogate rewriting and the second parse with
  one documented boundary policy. Move ISO-only callers off the 512-line
  JavaScript date parser and use ordinary ordering where sorting is not
  human-facing.
- Remove stale `//! Ports ...` comments.

## Platforms and Profile-Guided Performance

- Package and smoke-test a Windows x64 `dist` bundle, including combined
  `garcon-server`. Expand the Windows native test selection, investigate the
  observed shutdown over six seconds and 4.6-second cold ledger open, and
  use Job Objects to clean up owned provider process trees.
- Package and smoke-test a static Linux `aarch64` musl executor.
- Extend Unix provider process-group cleanup with owned-child tests across
  remaining providers (Codex, OpenCode, Shell, Pi model discovery, Git, and
  `gh` already use process groups).
- Close idle per-chat ledger connections under
  [ADR-035](DECISIONS.md#adr-035-bounded-synchronous-controller-storage)
  managed residency. Every chat started keeps `ledger.sqlite`, `-wal` and
  `-shm` open despite the 10-writer idle cap: three descriptors and about
  0.25 MiB RSS per chat, 342 MiB at 1,200 chats. Peak RSS during the
  benchmark's turn workloads rose from 96 to 296 MiB, and under a 1,024 soft
  `RLIMIT_NOFILE` the 332nd chat's turn failed with `EMFILE`
  ([Turn-Phase Memory](BENCHMARKS.md#turn-phase-memory)).
- Compress identical WebSocket broadcast frames once per message instead of
  once per peer, the one candidate the `dist` and ADR-035 re-baseline kept
  ([Profile-Gated Hypotheses](BENCHMARKS.md#profile-gated-hypotheses)).
  Per-peer compression is 50% of server CPU for 100-byte rows to 64 sockets,
  and a 60 KB row to 64 subscribers costs 24.5 ms of loop CPU with a 23.7 ms
  probe ping p99. Sharing the bytes needs per-message deflate state.
