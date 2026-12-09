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

- Remove the roughly 25 to 30 `microtask_hop`s that only match port-era
  scheduler timing. Use held barriers to prove ADR-033 order and shutdown
  ownership still hold.
- Simplify `Opaque` integer-key ordering where no consumer requires it.
- Replace hard-coded JavaScript engine diagnostics with native errors where
  the public contract permits it.
- Replace byte-level lone-surrogate rewriting and the second parse with
  one documented boundary policy. Audit the `garcon-ledger` callers of the
  512-line JavaScript date parser for a move to
  `garcon_js::parse_iso_timestamp`, as the other ISO-only callers have
  made, and use ordinary ordering where sorting is not human-facing.
  Callers whose corpora or external formats need `Date.parse` keep it:
  provider history and usage files, HTTP dates, search filters, chat
  ordering, and the canvas, preamble, CLI-update and file-tree validators.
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
