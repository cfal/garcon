# Benchmarks

The first section is the current baseline: the shipped `dist` native server, measured with `bun run rust:bench` ([`parity/bench.ts`](../../parity/bench.ts)) on an otherwise idle host. The 2026-12-01 sections below are historical. They compared the now-frozen Bun original, release-profile native builds and the former front door within each session, on different machines, and remain for provenance; compare numbers across sessions only with the caveats each section states.

## Shipped Dist Baseline (2026-12-08, 8 vCPUs)

### Method

- `8cba9815727e38b735a397cd75f45c52c7738851`: Hetzner `ccx33`, AMD EPYC-Milan Processor, 8 vCPUs (4 cores, 2 threads each), 30.6 GiB RAM, no swap, Ubuntu 24.04.5 LTS, Linux 6.8.0-155-generic, ext4 root holding `/tmp` and the workspace, Bun 1.4.3, rustc 1.99.1 (58cf8f9c3 2026-10-13).
- Binaries come from `cargo build --locked --profile dist -p garcon-server -p garcon-controller -p garcon-executor -p garcon-cli -p garcon-bench`. `dist` inherits `release` with `lto = "thin"`, `codegen-units = 1` and `panic = "unwind"`, keeps the symbol table, and uses the system allocator and default CPU target. The clean parallel build with warm downloads took 5:59 at 662% CPU, and its largest process peaked at 3.53 GiB RSS. The web build is the production `bun run build`.
- Storage is [ADR-035](DECISIONS.md#adr-035-bounded-synchronous-controller-storage) managed storage, the production default since [#1208](https://github.com/cfal/garcon/pull/1208): per-chat ledger residency with off-loop cold open, close, eviction and staging; a warm loop writer with `wal_autocheckpoint = 0` and `busy_timeout = 0`, checkpointed by coalesced off-loop `PASSIVE` passes; and `tickets.sqlite` and the pull-request-review store on dedicated worker threads.
- The driver ran with its defaults: core rounds, then workload rounds, 3 repetitions each, HTTP and ping windows of 5 s after 2 s warm-up, and a 60 s idle window. Each server uses isolated directories, authentication enabled and the production web build. Clients share the host CPUs with the server. HTTP uses one persistent connection per client and drains the body. WebSocket clients send the next ping only after its matching application pong.
- CPU is user plus system time of the server process tree (including children reaped by their parents), sampled at the measurement boundaries in 10 ms kernel ticks. RSS sums resident bytes across the tree and can count shared pages more than once.
- Assets: 1,832.5 KiB largest JS and 4.6 KiB CSS. Paging selects 100 rows at the tail and at ordinals 901 through 1,000 of an identical 10,000-row ledger.
- Rates use the median run, p50 rows the median of per-run p50s, and peak RSS the highest sample. Each row's runs stayed within 5% of its median rate except Append (14.7%), fan-out to 1 and 64 sockets (13.5% and 10.8%), Direct streaming (9.8%), the single-client large identity asset (6.9%), settings write (6.5%) and the remote bulk read (6.1%).

Apart from a once-per-second load-average sampler and two progress reads over SSH, no other job ran on the host during a round. Core round 1 started 3.5 minutes after the build finished, so its 5- and 15-minute averages still include the build; later rounds started immediately after the previous one, so their averages reflect the driver and server themselves. Start load averages below are 1 / 5 / 15 minutes.

| Phase | Round 1 | Round 2 | Round 3 |
| --- | ---: | ---: | ---: |
| Core | 0.13 / 2.14 / 1.70 | 1.41 / 1.69 / 1.60 | 1.45 / 1.53 / 1.54 |
| Workloads | 1.58 / 1.48 / 1.50 | 1.88 / 1.56 / 1.53 | 2.05 / 1.63 / 1.55 |

### What Changed Since 2026-12-01

The lift-candidate host had the same CPU model and vCPU count, but this is a different VM on kernel 6.8.0-155 rather than 6.8.0-151, the driver now measures only the native server with 5 s windows after 2 s warm-up rather than 3 s after 1 s, and 107 commits separate `5310f858e5` from `8cba981572`. The comparisons below use that session's release-profile "Rust native" rows. They cannot isolate any single change, and differences of a few percent are within what a different VM can explain. The large differences are far outside the run-to-run range of either session.

- **Structure:** shipped binaries use the `dist` profile (thin LTO, one codegen unit) chosen from the release-profile comparison below. ADR-035 landed in [#1203](https://github.com/cfal/garcon/pull/1203), [#1204](https://github.com/cfal/garcon/pull/1204) and [#1208](https://github.com/cfal/garcon/pull/1208): bounded transcript scans, managed residency, the warm-writer policy and off-loop checkpoints. The tickets and pull-request-review databases moved to worker threads ([#1197](https://github.com/cfal/garcon/pull/1197), [#1198](https://github.com/cfal/garcon/pull/1198)), the Shell provider's SQLite store and provider `PATH` probes moved off the loop ([#1210](https://github.com/cfal/garcon/pull/1210)), post-legacy loop byte caps and stepped JSONL forks landed in [#1239](https://github.com/cfal/garcon/pull/1239), and the unmanaged ledger was removed in [#1242](https://github.com/cfal/garcon/pull/1242).
- **Ledger writes and fan-out:** appending one ledger row rose from 593.96 to 3,132.07 ops/s (p50 1.51 to 0.29 ms). Fan-out rose from 323.29 to 3,650.87 rows/s at one socket, 228.75 to 1,897.21 at 16 and 136.31 to 670.29 at 64; the last subscriber now sees a row within the ledger timestamp's millisecond at p50 for 1 and 16 sockets.
- **Turns:** Direct short turns rose from 59.20 to 92.29 turns/s at one chat, 74.69 to 167.25 at 8 and 69.12 to 135.50 at 32. Shell short turns rose from 39.48 to 51.61, 41.64 to 112.79 and 36.60 to 79.32. Direct streaming rose from 92,064 to 130,155 model chunks/s.
- **Long chats:** Reload of 10,000 rows took 176.91 versus 250.76 ms at p50, Fork 110.51 versus 138.22 ms and Markdown export 51.39 versus 60.82 ms. The probe socket's median p99 fell from 18.65 to 9.91 ms during Reload and from 13.34 to 3.34 ms during Fork; the largest observed ping in any long-chat workload was 10.19 ms.
- **Settings, search and HTTP:** settings read 5,364.50 versus 1,993.72 ops/s, settings write 814.88 versus 476.94 and indexed search 3,224.39 versus 2,380.79. At 16 clients the large identity asset served 3,721 versus 2,703 requests/s, the large gzip asset 11,861 versus 8,785, the 1,000-chat list 548 versus 404 and the newest transcript page 3,847 versus 3,072. The single-client 1,000-chat list stayed level (284 versus 272).
- **Remote executor:** with both sides native, the 2 MiB bulk read delivered 102.28 versus 84.64 MB/s and sustained PTY output 120.00 versus 95.95 MB/s.
- **Process:** ready took 20.2 versus 24.6 ms at p50, post-load shutdown 9.5 versus 12.0 ms, and idle RSS was 38.3 versus 42.7 MiB (36.69 MiB for the thin-LTO build in the release-profile comparison).
- **Memory regression:** peak RSS during the turn workloads rose from 95.6 to 295.6 MiB, while the long-chat peak stayed level (125.3 versus 125.8 MiB). [Turn-Phase Memory](#turn-phase-memory) traces it to per-chat ledger connections that stay open.
- **Binaries:** `garcon-server` is 94.33 MiB and `garcon-executor` 49.43 MiB, against 87.57 and 47.32 MiB for the thin-LTO build of `5310f858e5`; the profile is the same, so the growth comes from source and dependency changes.

### A. Process

| Configuration | Ready p50 / p99 (ms) | Ready/s | Ready CPU (ms) | Post-load shutdown p50 / p99 (ms) | Shutdown/s | Idle CPU (ms / window) | Idle RSS (MiB) | RSS after HTTP (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Rust native | 20.2 / 23.4 | 49.4 | 0.00 | 9.5 / 10.8 | 105.8 | 30.00 / 60 s | 38.3 | 48.3 |

Ready CPU is sampled in 10 ms ticks; all three startups finished within one tick.

| Configuration | After streaming turns (MiB) | Peak during turns (MiB) | After ledger append (MiB) | Peak during long-chat ops (MiB) |
| --- | ---: | ---: | ---: | ---: |
| Rust native | 294.5 | 295.6 | 125.1 | 125.3 |

After-load RSS is the median at the end of the named workload. Peak is the maximum sampled sum across the turn or long-chat phase (25 ms polls plus endpoints); shorter spikes may be missed.

Startup runs start fresh processes without dropping the host page cache. Login is outside startup timing. Ready/s and shutdown/s are reciprocal latencies, not concurrent process launch rates. With three samples, process p99 is the largest observed value, not a tail estimate.

| Executable (`dist`, symbols kept) | MiB |
| --- | ---: |
| garcon-server | 94.33 |
| garcon-controller | 57.46 |
| garcon-executor | 49.43 |
| garcon-cli | 7.84 |

The production web build is 18.87 MiB.

### B. HTTP

| Scenario | Clients | Configuration | Requests/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| large asset, gzip | 1 | Rust native | 7,062 | 3,610.4 | 0.139 | 0.175 | 130.8 | 41.6 |
| large asset, identity | 1 | Rust native | 2,993 | 5,615.8 | 0.318 | 0.433 | 328.8 | 41.6 |
| small asset, gzip | 1 | Rust native | 13,253 | 16.8 | 0.073 | 0.089 | 56.7 | 41.8 |
| small asset, identity | 1 | Rust native | 13,826 | 65.7 | 0.070 | 0.086 | 57.0 | 41.8 |
| auth status | 1 | Rust native | 32,000 | 2.1 | 0.030 | 0.040 | 17.7 | 42.1 |
| chat list, 0 chats | 1 | Rust native | 15,929 | 1.1 | 0.061 | 0.078 | 44.3 | 43.2 |
| chat list, 10 chats | 1 | Rust native | 9,708 | 6.2 | 0.101 | 0.123 | 83.8 | 44.0 |
| chat list, 1000 chats | 1 | Rust native | 284 | 2.7 | 3.50 | 4.53 | 3,483.8 | 45.0 |
| transcript page, newest | 1 | Rust native | 3,052 | 86.3 | 0.326 | 0.368 | 310.0 | 45.2 |
| transcript page, deep | 1 | Rust native | 3,024 | 84.9 | 0.328 | 0.377 | 313.5 | 45.3 |
| large asset, gzip | 16 | Rust native | 11,861 | 6,063.8 | 1.33 | 1.57 | 116.8 | 43.9 |
| large asset, identity | 16 | Rust native | 3,721 | 6,982.6 | 4.27 | 4.78 | 302.1 | 43.9 |
| small asset, gzip | 16 | Rust native | 51,896 | 65.6 | 0.291 | 0.457 | 50.8 | 44.4 |
| small asset, identity | 16 | Rust native | 52,342 | 248.6 | 0.288 | 0.451 | 50.6 | 44.5 |
| auth status | 16 | Rust native | 86,416 | 5.6 | 0.182 | 0.204 | 11.5 | 44.9 |
| chat list, 0 chats | 16 | Rust native | 49,121 | 3.5 | 0.304 | 0.501 | 32.2 | 48.3 |
| chat list, 10 chats | 16 | Rust native | 23,722 | 15.1 | 0.617 | 1.13 | 68.6 | 45.9 |
| chat list, 1000 chats | 16 | Rust native | 548 | 5.1 | 24.30 | 51.33 | 2,448.0 | 58.4 |
| transcript page, newest | 16 | Rust native | 3,847 | 108.8 | 3.69 | 7.34 | 307.8 | 46.6 |
| transcript page, deep | 16 | Rust native | 3,860 | 108.4 | 3.73 | 7.46 | 303.1 | 46.7 |

### C. WebSocket Ping

| Scenario | Clients | Configuration | Requests/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| WebSocket ping | 1 | Rust native | 32,898 | 6.9 | 0.028 | 0.040 | 16.8 | 49.0 |
| WebSocket ping | 16 | Rust native | 95,219 | 19.8 | 0.163 | 0.208 | 10.5 | 49.1 |
| WebSocket ping | 64 | Rust native | 88,540 | 18.4 | 0.707 | 1.34 | 11.3 | 50.0 |

### Stateful Workloads

- The Bun benchmark driver uses the integration-test HTTP/WebSocket client for stateful operations. It warms each workload with one concurrent round, then drives a fixed number of successful operations; JSON parsing and socket receipt are included in client latency. Wall time for throughput includes validation.
- The long-operation fixture uses a Direct chat rebuilt from 10,000 synthetic native rows. Reload, fork and export use that source; append and fan-out then grow it. Search waits for the index and a known hit before sampling.
- Fan-out has one writer and measures from the ledger timestamp assigned before append (millisecond resolution) to the last subscribed client observing the row. It includes the append and does not start at commit. Turn latency is from POST dispatch to receipt of the correlated terminal; a turn counts only if both POST and terminal succeeded.
- The remote controller and worker share the host and connect over loopback. CPU and resident memory include both process trees. File reads use identity encoding and wait for bulk readiness. The terminal workload issues 16 consecutive 1 MiB transfers, each gated on receipt of the complete preceding transfer.

### B. Settings and Search

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Settings read | 1 | Rust native | 256 | 5,364.50 | 0.00 | 0.18 | 0.36 | 195.31 | 43.81 |
| Settings write (change pin position) | 1 | Rust native | 128 | 814.88 | 0.00 | 1.21 | 1.44 | 703.13 | 43.90 |
| Indexed transcript search | 1 | Rust native | 256 | 3,224.39 | 0.00 | 0.30 | 0.45 | 234.38 | 129.03 |

### C. WebSocket Fan-out

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Pre-append ledger timestamp to last subscriber | 1 | Rust native | 256 | 3,650.87 | 0.00 | 0.00 | 1.00 | 234.38 | 129.11 |
| Pre-append ledger timestamp to last subscriber | 16 | Rust native | 256 | 1,897.21 | 0.00 | 0.00 | 1.00 | 468.75 | 129.11 |
| Pre-append ledger timestamp to last subscriber | 64 | Rust native | 256 | 670.29 | 0.00 | 1.00 | 2.00 | 1,367.19 | 129.11 |

A p50 of 0.00 ms means the last subscriber observed the row within the millisecond of its ledger timestamp.

### D. Provider-free Turns

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Shell short turn | 1 | Rust native | 128 | 51.61 | 0.00 | 19.17 | 26.07 | 10,390.63 | 79.81 |
| Shell short turn | 8 | Rust native | 128 | 112.79 | 0.00 | 69.78 | 87.01 | 14,687.50 | 115.82 |
| Shell short turn | 32 | Rust native | 192 | 79.32 | 0.00 | 396.80 | 469.29 | 18,802.08 | 172.35 |
| Direct short turn | 1 | Rust native | 128 | 92.29 | 0.00 | 10.24 | 13.25 | 7,265.63 | 202.64 |
| Direct short turn | 8 | Rust native | 128 | 167.25 | 0.00 | 33.50 | 46.35 | 8,046.88 | 236.61 |
| Direct short turn | 32 | Rust native | 192 | 135.50 | 0.00 | 132.42 | 206.50 | 9,739.58 | 293.76 |
| Direct streaming turn | 1 | Rust native | 6 | 43.38 | 0.00 | 22.55 | 24.39 | 20,000.00 | 294.52 |

#### Streaming Throughput

| Configuration | Model chunks/s | Durable assistant rows/s | Broadcast assistant rows/s | CPU/assistant row (us) |
| --- | ---: | ---: | ---: | ---: |
| Rust native | 130,154.84 | 43.38 | 43.38 | 20,000.00 |

The streaming workload sends 3,000 model text deltas per turn and checks the coalesced assistant row in the socket and ledger. The after-turn RSS snapshot is from the end of this streaming workload, not the 32-chat Direct short-turn workload. A p99 over fewer than 100 operations is the sample maximum. Every turn starts a new chat, and the RSS column grows with the number of chats started; see [Turn-Phase Memory](#turn-phase-memory).

### E. Long-chat Operations

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Reload 10,000 rows | 1 | Rust native | 12 | 5.59 | 0.00 | 176.91 | 185.62 | 205,000.00 | 79.86 |
| Fork 10,000 rows | 1 | Rust native | 12 | 9.12 | 0.00 | 110.51 | 113.95 | 114,166.67 | 118.50 |
| Export 10,000 rows (Markdown) | 1 | Rust native | 12 | 19.48 | 47.37 | 51.39 | 54.85 | 46,666.67 | 124.94 |
| Append one ledger row | 1 | Rust native | 512 | 3,132.07 | 0.00 | 0.29 | 2.21 | 292.97 | 125.13 |


### F. Long-chat Responsiveness

One separate browser socket probes at roughly 100 Hz while each measured workload runs; the CPU samples include this traffic. The table uses the median of run p99s and the largest observed round trip, not a pooled percentile.

| Scenario | Configuration | Median p99 (ms) | Maximum (ms) | Pings across runs | Stall lines |
| --- | --- | ---: | ---: | ---: | ---: |
| Reload 10,000 rows | Rust native | 9.91 | 10.19 | 547 | 0 |
| Fork 10,000 rows | Rust native | 3.34 | 4.52 | 358 | 0 |
| Export 10,000 rows (Markdown) | Rust native | 2.63 | 2.99 | 175 | 0 |
| Append one ledger row | Rust native | 1.21 | 2.24 | 50 | 0 |

### G. Remote Executor, Controller Dials

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Bulk lane file read, 2 MiB | 1 | Rust native + Rust worker | 24 | 48.77 | 102.28 | 20.45 | 23.10 | 23,333.33 | 112.57 |
| Sustained remote PTY output, 1 MiB per transfer | 1 | Rust native + Rust worker | 16 | 114.44 | 120.00 | 8.65 | 10.09 | 20,625.00 | 117.11 |

### Turn-Phase Memory

The turn workloads start 902 measured and 83 warm-up chats in one server. RSS grows with that count: 79.8 MiB after the single-chat Shell workload and 293.8 MiB after the 32-chat Direct workload. A separate `dist` server on the same host started 1,200 Shell chats, eight at a time, and read `/proc/<pid>/status` and `/proc/<pid>/fd` every 200 chats:

| Chats started | RSS (MiB) | Anonymous (MiB) | File-backed (MiB) | Open per-chat ledger descriptors |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 42.5 | 3.8 | 38.7 | 0 |
| 200 | 99.2 | 49.6 | 49.5 | 600 |
| 600 | 196.2 | 134.0 | 62.2 | 1,800 |
| 1,200 | 342.4 | 261.3 | 81.2 | 3,600 |
| 1,200, after 20 s idle | 342.3 | 261.1 | 81.2 | 3,600 |

- Every chat started keeps its `transcript-ledgers/<chat>/ledger.sqlite`, `-wal` and `-shm` open: three descriptors and about 0.25 MiB of RSS per chat, mostly anonymous. Thirty chats' ledgers were all still open 65 s after the last browser socket closed. The managed store's idle-writer cap (`DEFAULT_CONNECTION_CACHE_SIZE`, 10) did not bound them in either run.
- `MALLOC_ARENA_MAX=2` changed the 1,200-chat RSS from 342.4 to 332.9 MiB, so allocator arenas are not the cause.
- The server does not raise `RLIMIT_NOFILE`. Bun raises its own soft limit, and servers it spawns, including the benchmark's, inherit the raised limit. Started under the host's default 1,024 soft limit, the server completed 331 Shell turns and failed the 332nd with `Working directory not captured: Too many open files (os error 24)`.

Postscript (2026-12-09): the cause was each chat's session-scoped producer lease holding a ledger pin between runs. Leases now pin only per publication, and an event arriving for an evicted writer waits for an off-loop reopen. With that fix, the same 1,200-chat Shell probe on another `ccx33` held 30 to 36 per-chat ledger descriptors throughout and 105.8 MiB RSS at 1,200 chats (105.5 MiB after 65 s idle). Under a 1,024 soft limit it completed all 1,200 turns without `EMFILE`, holding at most 36 per-chat and 63 total descriptors. A one-repetition turn-workload pair on that VM peaked at 295.7 MiB for `6e5ca0be40` and 94.9 MiB with the fix. That VM ran ledger-free requests two to three times slower than the baseline host, so its throughput is not comparable, and the tables above were not re-run.

### Profile-Gated Hypotheses

The roadmap held four optimizations until a `dist` profile justified them. Each was profiled on a separate `dist` server on the same host after the benchmark rounds, with the benchmark's own 10,000-row Direct chat and append fixtures: 30 Reloads, 30 Forks, and 256 appends with 1 and 64 subscribed sockets. Timings come from a run without a profiler. `perf record -F 997 --call-graph dwarf,8192 -p <server>` (perf 6.8.12) sampled a second run; a share below is the fraction of the server's on-CPU samples, across all its threads, whose stack contains the named frame. The loop thread took about two thirds of Reload and Fork samples and 77% of fan-out samples.

| Candidate | Baseline | Profile | Decision |
| --- | --- | --- | --- |
| Single-pass preview fold on 10,000-row Reload | 176.91 ms p50, 205 ms of server CPU per Reload, probe p99 9.91 ms | The commit consumer's metadata rescan (`LedgerMetadataSource::replace_metadata` reading pages back) is 10.6% and the preview fold itself 0.9%. Staging the replacement view is 19.1%, bulk deletion of staged rows (`delete_staging_batch`) 13.0%, and the first read of the current rows 11.0%. | Dropped. Removing the rescan saves at most about 22 ms of CPU per Reload, a manual action that already keeps the loop responsive. |
| Single-pass decode on 10,000-row Fork | 110.51 ms p50, 114 ms of server CPU per Fork, probe p99 3.34 ms | `codec::decode_row` is 29.1%: building the normalized JSON tree 16.8%, typed decoding 7.6% and dropping the tree 5.8%. Re-encoding rows for the new chat is 15.7% and the WAL checkpoint 8.3%. | Dropped. A single pass could remove at most the tree build and drop, about 26 ms of CPU per Fork. Any rework of the parse belongs with the lone-surrogate boundary policy item in [TODO.md](TODO.md). |
| Shared WebSocket frame compression at 64 subscribers | 670.29 rows/s and 1,367 us of server CPU per 100-byte row; append to last subscriber p50 1.41 ms in the probe | Per-peer compression (`yawc` streaming `compress`) is 50.0% and socket writes 19.4%. In a flat profile of the large-row run below, dominated by 16 and 60 KB rows, `zlib_rs` deflate is 78% of server CPU. | Kept. Its cost scales with subscribers and frame bytes; see below. |
| Parent-handle resolution for Git comparisons with more than 100 files | Working-tree snapshot against `HEAD`, p50 of 20: 150 untracked files 139.92 ms, 150 modified tracked files 105.94 ms; at 1,000 files 399.75 and 250.95 ms | Untracked files cost 34 ms more at 150 and 149 ms more at 1,000, although Git does less work for them: sequential `status` and two `diff` runs took 4.7 versus 17.6 ms at 150 files. The serial per-file inspection is therefore about 0.2 to 0.3 ms per untracked file, on top of a floor of about 95 ms in the Git summary phase (`server-timing`) already present at 50 files. | Dropped. Path resolution is only part of the per-file work, and the whole pass is about 35 to 50 ms at 150 untracked files. |

Large rows move compression from a share of a small cost to most of the loop's time. Appending 128 notice rows to one chat with a probe socket pinging every 5 ms:

| Row bytes | Subscribers | Rows/s | Last-subscriber p50 (ms) | Server CPU per row (ms) | Probe p99 / max (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 1 | 2,807.3 | 0.28 | 0.31 | 0.50 / 0.50 |
| 100 | 64 | 527.8 | 1.64 | 1.72 | 2.14 / 2.14 |
| 16,000 | 1 | 1,181.3 | 0.65 | 0.78 | 0.76 / 0.76 |
| 16,000 | 64 | 97.9 | 9.93 | 10.16 | 7.16 / 8.33 |
| 60,000 | 1 | 586.3 | 1.33 | 1.72 | 1.66 / 1.66 |
| 60,000 | 64 | 40.7 | 24.09 | 24.53 | 23.67 / 25.44 |

A 60 KB row costs about 0.36 ms of loop CPU per additional subscriber. At 64 subscribers the probe reached a 23.67 ms p99 and a 25.44 ms maximum, close to the 25 ms p99 bound of ADR-035's serving gate (a different probe). Every subscriber receives identical bytes, so compressing once per message would remove most of that cost; it requires per-message rather than per-connection deflate state. With a few sockets the cost stays small, and the benchmark's 64-socket row uses 100-byte rows, so the gain is for large rows broadcast to many sockets.

### Scope Checks

- All 69 HTTP and ping samples (23 scenarios, 3 rounds) completed with zero request errors, and all 57 workload samples (19 workloads, 3 rounds) completed with no omissions.
- No workload sample logged an event-loop stall line, and neither did the timing, large-row fan-out and memory probe servers.
- All six remote batches contained both the controller and worker root PIDs at both accounting endpoints.
- The profiling and diagnostic runs used separate servers after the rounds; none of their samples enter the tables above Turn-Phase Memory.

## Release Profiles (2026-12-01, 8 vCPUs)

Native controller only. Three release builds of the lift candidate's source were measured on its host with its harness. No profile setting was committed: each build overrode the release profile through Cargo environment variables.

### Method

- `5310f858e592447ca0f838c8b410b0ebdef0b3d2`: the lift candidate's benchmark host, rustc 1.99.1 (58cf8f9c3 2026-10-13).
- A is Cargo's release default: opt-level 3, `lto = false` (LTO only within each crate), and 16 codegen units. A reused the lift candidate's binaries and was measured again for this comparison; a separate clean build of the same source and profile supplied its build cost. B sets `CARGO_PROFILE_RELEASE_LTO=thin` and C sets `CARGO_PROFILE_RELEASE_LTO=fat`, both with `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1`. All three use `panic = "unwind"`, the system allocator, and the default CPU target.
- Profiles ran one after another (A, C, then B), each as three rounds of the selected workloads followed by three of the selected core rows. No other job ran on the host during a round; round-start 1-minute load averages ranged from 0.68 to 2.02.
- Rates use the median run, p50 rows use the median of per-run p50s, and peak RSS is the highest sample. Percentages compare against A from this comparison, not the lift-candidate tables below. With three runs per row, a difference is treated as consistent only when every run of one profile is outside the range of the other.
- Builds are serial (`CARGO_BUILD_JOBS=1`) clean release builds of `garcon-server` and `garcon-executor` with warm download caches and an empty target directory. `/usr/bin/time -v` reports the peak RSS of the largest single process, not the sum of the build tree. The external link command is the `cc` driver and the linker it runs. The final rustc is the binary crate's compile-and-link process, which runs LTO in process; its row reports the larger of rustc and its linker, so A's final rustc rows equal its link rows.

### Results

| Metric | A: default release | B: thin LTO, 1 CGU | C: fat LTO, 1 CGU |
| --- | ---: | ---: | ---: |
| Direct short turn, 1 chat (turns/s) | 85.47 | 80.1 (-6.3%) | 80.62 (-5.7%) |
| Direct short turn, 32 chats (turns/s) | 99.72 | 100.14 (+0.4%) | 97.16 (-2.6%) |
| Direct streaming, 3,000 deltas (chunks/s) | 116,814.94 | 114,523.82 (-2.0%) | 106,227.53 (-9.1%) |
| Reload 10,000 rows (p50 ms) | 240.93 | 240.34 (-0.2%) | 249.45 (+3.5%) |
| Fork 10,000 rows (p50 ms) | 132.24 | 135.29 (+2.3%) | 130.43 (-1.4%) |
| Fan-out to 64 sockets (rows/s) | 372.36 | 367.73 (-1.2%) | 357.18 (-4.1%) |
| Settings read (ops/s) | 2,173.91 | 2,143.38 (-1.4%) | 2,296.95 (+5.7%) |
| Settings write (ops/s) | 498.98 | 488.8 (-2.0%) | 499.95 (+0.2%) |
| Large identity asset, 16 clients (req/s) | 2,639 | 2,881 (+9.2%) | 2,742 (+3.9%) |
| Large gzip asset, 16 clients (req/s) | 8,027.67 | 9,024.67 (+12.4%) | 8,732 (+8.8%) |
| Chat list, 1,000 chats, 16 clients (req/s) | 423.33 | 453.33 (+7.1%) | 421.67 (-0.4%) |
| Indexed transcript search (ops/s) | 2,428.26 | 2,471.67 (+1.8%) | 2,432.33 (+0.2%) |
| Cold start to ready (p50 ms) | 25.73 | 22.95 (-10.8%) | 23.43 (-9.0%) |
| Idle RSS (MiB) | 42.51 | 36.69 (-13.7%) | 28.93 (-31.9%) |
| Peak RSS, turns (MiB) | 88.62 | 77.16 (-12.9%) | 70.52 (-20.4%) |
| Peak RSS, long chat (MiB) | 123.74 | 115.58 (-6.6%) | 110.01 (-11.1%) |
| Server binary (MiB) | 132.22 | 87.57 (-33.8%) | 77.65 (-41.3%) |
| Executor binary (MiB) | 70.59 | 47.32 (-33.0%) | 41.31 (-41.5%) |

Consistent across all runs: both LTO builds were slower on the single-chat Direct turn (A 85.5 to 86.2, B 79.5 to 82.9, C 78.1 to 82.6 turns/s) and had lower idle RSS; C streamed slower (every run below A's slowest); B served the 1,000-chat list faster (every run above A's fastest). The other throughput and latency differences, including the static-asset gains and the startup change, are within the run-to-run range.

### Build Cost

| Build measure | A: default | B: thin | C: fat |
| --- | ---: | ---: | ---: |
| Clean build elapsed | 22:35.93 | 24:52.05 | 23:07.74 |
| Peak build-process RSS (MiB) | 1,393.83 | 2,714.25 | 5,636.08 |
| Server external link command peak RSS (MiB) | 809.55 | 434.52 | 389.83 |
| Executor external link command peak RSS (MiB) | 473.92 | 256.06 | 223.17 |
| Server final rustc peak RSS (MiB) | 809.55 | 1,732.14 | 5,636.08 |
| Executor final rustc peak RSS (MiB) | 473.92 | 878.59 | 2,924.75 |

### Recommendation

Ship B, thin LTO with one codegen unit, for distributed binaries. This would be a new release setting; the measurement run did not commit one.

- Memory and size: B lowered idle RSS by 13.7% (42.5 to 36.7 MiB), peak RSS by 12.9% during turns and 6.6% during long-chat operations, and both binaries by a third (server 132.2 to 87.6 MiB, executor 70.6 to 47.3 MiB).
- Throughput: only two of B's rows differed from A in every run. Single-chat Direct turns were 6.3% slower, and the 1,000-chat list was 7.1% faster. Every other throughput row stayed within the run-to-run range.
- C cut more memory and size (idle RSS 31.9%, binaries 41%). Like B, it was slower on single-chat Direct turns (5.7%) in every run, and it also streamed 9.1% slower in every run. Its build peaked at 5.50 GiB, against B's 2.65 GiB.
- Build cost: serial clean builds took 22:36 for A, 24:52 for B and 23:08 for C, and peak build memory was 1.36, 2.65 and 5.50 GiB. Because every build ran serially, these times do not show how each profile uses parallel code generation on a multi-core build; parallel builds were not timed.

## Lift Candidate (2026-12-01, 8 vCPUs)

### Method

- `5310f858e592447ca0f838c8b410b0ebdef0b3d2`: AMD EPYC-Milan Processor, 8 available cores, Linux 6.8.0-151-generic, Bun 1.4.3, rustc 1.99.1 (58cf8f9c3 2026-10-13).
- One server configuration runs at a time, in rotating order, with isolated directories, authentication enabled, and the production web build. HTTP and ping windows are 3 s after 1 s warm-up, with 3 repetitions.
- Clients share the host CPUs with the server. HTTP uses one persistent connection per client and drains the body. WebSocket clients send the next ping only after its matching application pong.
- CPU is user plus system time of the server process tree (including children reaped by their parents); sampled at the measurement boundaries in kernel ticks. RSS sums resident bytes across the tree and can count shared pages more than once.
- Assets: 1,831.1 KiB largest JS and 4.6 KiB CSS. Paging selects 100 rows at the tail and at ordinals 901 through 1,000 of an identical 10,000-row ledger.
- Native was launched with `GARCON_RS_CONTROLLER=native` and its fallback log had to be empty. The default front door, which launched the original and is listed with its fallback logging enabled, was a mode of `garcon-server` at this commit; it and that variable were removed afterwards, so the "Default front door" rows describe a configuration that no longer exists.

Workloads ran first, followed by core. No other job ran on the host during a round. Start load averages below are 1 / 5 / 15 minutes.

| Phase | Round 1 | Round 2 | Round 3 |
| --- | ---: | ---: | ---: |
| Workloads | 0.72 / 1.46 / 1.75 | 2.93 / 2.01 / 1.92 | 2.61 / 2.08 / 1.95 |
| Core | 1.09 / 1.69 / 1.83 | 2.72 / 2.05 / 1.85 | 2.33 / 2.06 / 1.89 |
| 16-client identity rerun | 0.74 / 0.97 / 1.47 | 1.28 / 0.93 / 1.34 | 1.06 / 1.11 / 1.34 |

### What Changed

- **Startup:** Native reached ready in 24.6 ms versus 281.6 ms on Bun (11.4x faster). Idle RSS was 42.7 versus 87.0 MiB, and post-load shutdown took 12.0 versus 28.4 ms.
- **Static assets:** [197ea85da](https://github.com/cfal/garcon/commit/197ea85da) forwards vectored writes through the native HTTP listener, so Hyper can send cached headers and body as separate buffers instead of copying the identity response into a contiguous buffer. Native served the large identity asset 42% faster than Bun at one client and 34% faster at 16. The native controller still serves on its current-thread runtime; the multithreaded default front door reached 8,325 requests/s versus native's 2,703 at 16 clients.
- **Turns and settings:** Native Direct short turns now sustain 37% to 38% more turns/s than Bun; settings read and write are 79% and 28% ahead. Shell at 8 and 32 chats and Direct streaming are within 10% of Bun. [164488e38](https://github.com/cfal/garcon/commit/164488e38) keeps present provider executables on Linux's `posix_spawn` path, and [ec2c0d841](https://github.com/cfal/garcon/commit/ec2c0d841) skips absent executables during automatic discovery. The turn fixtures do not exercise provider CLI launches, so those changes do not explain the turn result on their own.
- **Long chats:** Reload and fork narrowed their p50 gaps from 47% and 29% to 24% and 13%, respectively. [06be06e42](https://github.com/cfal/garcon/commit/06be06e42) borrows the normalized JSON during ledger decoding instead of normalizing it again. This reduces work on ledger reads; the benchmark does not isolate its contribution. All four long-chat operations had lower median ping p99 on native; there were no logged stalls, and the largest ping was 26.61 ms native versus 24.40 ms Bun. Fan-out to 64 sockets still delivered 27% fewer rows/s.
- **Remote executor:** Rust-worker PTY batches now complete with every controller. All-Rust delivered 95.95 MB/s versus 53.55 MB/s all-Bun. [a18dd5442](https://github.com/cfal/garcon/commit/a18dd5442) gives the terminal writer a turn between ready PTY batches instead of allowing a false full-queue detach. [026cf4baa](https://github.com/cfal/garcon/commit/026cf4baa) wakes buffered sends as the writer drains instead of waiting for a polling retry. Bulk reads with the native controller were similar with the two workers (84.64 and 86.26 MB/s), though native still trailed the Bun controller with either worker.
- **Memory:** Native peak sampled RSS was 95.6 versus 279.0 MiB during turns and 125.8 versus 458.6 MiB during long-chat operations. Native used less memory even where it took longer.

These are same-host comparisons within each session. The two sessions changed both hardware and revision, so the difference between sessions cannot isolate a commit's speedup.

Other rows more than 10% behind on throughput: fan-out to 1 and 16 sockets (12.2% and 16.1%), newest and deep transcript pages at 16 clients (11.3% and 12.0%), and the 1,000-chat list at one client (10.4%). Both 16-client paging p99s were lower on native.

### Previously Slower Workloads

Each pair compares controllers on one host. Mixed-stack remote rows hold the worker fixed; the all-Bun and all-Rust rows compare the complete stacks. Negative percentages mean lower rates; positive percentages on p50 rows mean longer latency.

| Workload | Unit | Earlier Bun / native | Lift Bun / native | Lift native vs. Bun |
| --- | --- | ---: | ---: | ---: |
| Direct short turn, 1 chat | ops/s | 37.93 / 31.94 | 42.91 / 59.2 | +38.0% |
| Direct short turn, 8 chats | ops/s | 44.18 / 32.61 | 54.29 / 74.69 | +37.6% |
| Direct short turn, 32 chats | ops/s | 39.06 / 27.41 | 50.11 / 69.12 | +37.9% |
| Shell short turn, 8 chats | ops/s | 37.99 / 29.04 | 38.31 / 41.64 | +8.7% |
| Shell short turn, 32 chats | ops/s | 32.33 / 24.56 | 36.55 / 36.6 | +0.2% |
| Direct streaming, 3,000 deltas | chunks/s | 78,540 / 48,323 | 93,849 / 92,064 | -1.9% |
| Reload 10,000 rows | p50 ms | 259.27 / 382.25 | 201.89 / 250.76 | +24.2% |
| Fork 10,000 rows | p50 ms | 152.45 / 196.48 | 122.73 / 138.22 | +12.6% |
| Settings read | ops/s | 655.59 / 273.29 | 1,116.47 / 1,993.72 | +78.6% |
| Settings write | ops/s | 274.41 / 134.68 | 373.07 / 476.94 | +27.8% |
| Fan-out to 64 sockets | ops/s | 126.13 / 81.1 | 187.09 / 136.31 | -27.1% |
| Large identity asset, 1 client | req/s | 1,702 / 1,303 | 1,596 / 2,271 | +42.3% |
| Large identity asset, 16 clients | req/s | 2,985 / 1,485 | 2,018 / 2,703 | +33.9% |
| 2 MiB bulk read, Bun worker | MB/s | 70.6 / 54.9 | 99.43 / 86.26 | -13.2% |
| 2 MiB bulk read, Rust worker | MB/s | 23.08 / 24.98 | 103.31 / 84.64 | -18.1% |
| 2 MiB bulk read, all-Bun vs all-Rust | MB/s | 70.6 / 24.98 | 99.43 / 84.64 | -14.9% |
| Sustained PTY output, Bun worker | MB/s | 39.73 / 41.01 | 53.55 / 57.11 | +6.6% |
| Sustained PTY output, Rust worker | MB/s | omitted / omitted | 68.85 / 95.95 | +39.4% |
| Sustained PTY output, all-Bun vs all-Rust | MB/s | 39.73 / omitted | 53.55 / 95.95 | +79.2% |

More than 10% behind on the lift host, by the metric shown: Reload 10,000 rows; Fork 10,000 rows; Fan-out to 64 sockets; 2 MiB bulk read, Bun worker; 2 MiB bulk read, Rust worker; 2 MiB bulk read, all-Bun vs all-Rust.

### A. Process

| Configuration | Ready p50 / p99 (ms) | Ready/s | Ready CPU (ms) | Post-load shutdown p50 / p99 (ms) | Shutdown/s | Idle CPU (ms / window) | Idle RSS (MiB) | RSS after HTTP (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Bun original | 281.6 / 295.1 | 3.6 | 630.00 | 28.4 / 30.6 | 35.3 | 240.00 / 60 s | 87.0 | 123.0 |
| Rust native | 24.6 / 27.0 | 40.6 | 10.00 | 12.0 / 13.1 | 83.1 | 60.00 / 60 s | 42.7 | 58.2 |
| Default front door | 296.2 / 299.0 | 3.4 | 630.00 | 29.6 / 31.3 | 33.8 | 230.00 / 60 s | 98.0 | 139.2 |

| Configuration | After streaming turns (MiB) | Peak during turns (MiB) | After ledger append (MiB) | Peak during long-chat ops (MiB) |
| --- | ---: | ---: | ---: | ---: |
| Bun original | 229.5 | 279.0 | 291.1 | 458.6 |
| Rust native | 83.1 | 95.6 | 121.6 | 125.8 |
| Default front door | 260.9 | 292.6 | 261.8 | 446.0 |

After-load RSS is the median at the end of the named workload. Peak is the maximum sampled sum across the turn or long-chat phase (25 ms polls plus endpoints); shorter spikes may be missed. These probes ran during the workloads for all stacks.

Startup runs start fresh processes without dropping the host page cache. Login is outside startup timing. Ready/s and shutdown/s are reciprocal latencies, not concurrent process launch rates. With three samples, process p99 is the largest observed value, not a tail estimate.

| Executable (unstripped unless the build profile strips it) | MiB |
| --- | ---: |
| bun | 84.86 |
| garcon-server | 132.22 |
| garcon-executor | 70.59 |
| garcon-cli | 15.41 |

The measured checkout's Bun dependency install is 657.59 MiB apparent size (root node_modules, including development and web dependencies). This is not a minimal server-only install. Both stacks used the same 18.86 MiB web build.

### B. HTTP

| Scenario | Clients | Configuration | Requests/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| large asset, gzip | 1 | Bun original | 37 | 19.1 | 26.40 | 29.33 | 27,321.4 | 119.9 |
| large asset, gzip | 1 | Rust native | 5,154 (+13,706%) | 2,633.5 | 0.187 | 0.386 | 172.7 | 46.3 |
| large asset, gzip | 1 | Default front door | 5,219 (+13,879%) | 2,666.5 | 0.185 | 0.399 | 180.1 | 102.1 |
| large asset, identity | 1 | Bun original | 1,596 | 2,991.9 | 0.605 | 1.32 | 660.1 | 125.3 |
| large asset, identity | 1 | Rust native | 2,271 (+42%) | 4,258.8 | 0.445 | 0.937 | 426.9 | 46.3 |
| large asset, identity | 1 | Default front door | 2,151 (+35%) | 4,033.8 | 0.450 | 0.930 | 450.5 | 102.0 |
| small asset, gzip | 1 | Bun original | 4,172 | 5.3 | 0.209 | 1.27 | 270.9 | 123.6 |
| small asset, gzip | 1 | Rust native | 9,450 (+127%) | 11.9 | 0.100 | 0.222 | 74.8 | 46.4 |
| small asset, gzip | 1 | Default front door | 10,075 (+141%) | 12.7 | 0.092 | 0.196 | 78.7 | 102.3 |
| small asset, identity | 1 | Bun original | 5,412 | 25.7 | 0.172 | 0.430 | 215.5 | 133.4 |
| small asset, identity | 1 | Rust native | 9,985 (+84%) | 47.4 | 0.093 | 0.195 | 74.4 | 46.4 |
| small asset, identity | 1 | Default front door | 10,008 (+85%) | 47.5 | 0.093 | 0.187 | 79.3 | 102.4 |
| auth status | 1 | Bun original | 20,915 | 1.4 | 0.042 | 0.101 | 30.7 | 113.6 |
| auth status | 1 | Rust native | 24,532 (+17%) | 1.6 | 0.036 | 0.068 | 21.3 | 46.5 |
| auth status | 1 | Default front door | 10,676 (-49%) | 0.7 | 0.086 | 0.198 | 75.8 | 123.6 |
| chat list, 0 chats | 1 | Bun original | 8,531 | 0.6 | 0.089 | 1.14 | 117.6 | 117.7 |
| chat list, 0 chats | 1 | Rust native | 11,434 (+34%) | 0.8 | 0.081 | 0.197 | 57.4 | 47.7 |
| chat list, 0 chats | 1 | Default front door | 5,649 (-34%) | 0.4 | 0.142 | 1.33 | 180.0 | 130.3 |
| chat list, 10 chats | 1 | Bun original | 5,250 | 3.4 | 0.157 | 1.37 | 195.5 | 112.0 |
| chat list, 10 chats | 1 | Rust native | 7,236 (+38%) | 4.7 | 0.129 | 0.319 | 106.4 | 47.0 |
| chat list, 10 chats | 1 | Default front door | 3,724 (-29%) | 2.4 | 0.228 | 1.55 | 298.9 | 121.0 |
| chat list, 1000 chats | 1 | Bun original | 304 | 3.0 | 2.79 | 6.73 | 3,903.5 | 182.8 |
| chat list, 1000 chats | 1 | Rust native | 272 (-10%) | 2.7 | 3.57 | 4.89 | 3,586.3 | 49.7 |
| chat list, 1000 chats | 1 | Default front door | 294 (-3%) | 2.9 | 2.91 | 7.18 | 4,093.0 | 175.5 |
| transcript page, newest | 1 | Bun original | 2,834 | 80.1 | 0.324 | 1.15 | 358.8 | 144.6 |
| transcript page, newest | 1 | Rust native | 2,734 (-4%) | 77.3 | 0.350 | 0.753 | 337.8 | 47.8 |
| transcript page, newest | 1 | Default front door | 2,294 (-19%) | 64.9 | 0.402 | 1.44 | 438.8 | 154.8 |
| transcript page, deep | 1 | Bun original | 2,735 | 76.8 | 0.336 | 1.24 | 351.0 | 142.1 |
| transcript page, deep | 1 | Rust native | 2,663 (-3%) | 74.8 | 0.355 | 0.784 | 345.5 | 47.9 |
| transcript page, deep | 1 | Default front door | 2,262 (-17%) | 63.5 | 0.407 | 1.43 | 429.0 | 154.8 |
| large asset, gzip | 16 | Bun original | 222 | 113.6 | 69.63 | 98.05 | 32,391.6 | 225.5 |
| large asset, gzip | 16 | Rust native | 8,785 (+3,851%) | 4,488.6 | 1.78 | 2.55 | 160.9 | 48.8 |
| large asset, gzip | 16 | Default front door | 16,834 (+7,472%) | 8,601.0 | 0.863 | 2.52 | 183.0 | 115.6 |
| large asset, identity | 16 | Bun original | 2,018 | 3,783.8 | 7.58 | 16.25 | 581.4 | 106.1 |
| large asset, identity | 16 | Rust native | 2,703 (+34%) | 5,067.5 | 5.88 | 7.85 | 418.1 | 46.5 |
| large asset, identity | 16 | Default front door | 8,325 (+313%) | 15,608.8 | 1.80 | 4.41 | 483.7 | 103.2 |
| small asset, gzip | 16 | Bun original | 8,546 | 10.8 | 1.59 | 4.29 | 194.1 | 121.4 |
| small asset, gzip | 16 | Rust native | 37,970 (+344%) | 48.0 | 0.395 | 0.759 | 70.3 | 49.3 |
| small asset, gzip | 16 | Default front door | 55,784 (+553%) | 70.5 | 0.248 | 0.913 | 76.3 | 113.3 |
| small asset, identity | 16 | Bun original | 10,519 | 50.0 | 1.42 | 3.54 | 158.1 | 120.2 |
| small asset, identity | 16 | Rust native | 40,039 (+281%) | 190.2 | 0.368 | 0.768 | 68.5 | 49.4 |
| small asset, identity | 16 | Default front door | 55,045 (+423%) | 261.5 | 0.249 | 0.987 | 78.3 | 113.2 |
| auth status | 16 | Bun original | 47,153 | 3.1 | 0.301 | 0.762 | 21.8 | 122.5 |
| auth status | 16 | Rust native | 73,248 (+55%) | 4.8 | 0.212 | 0.328 | 13.5 | 49.7 |
| auth status | 16 | Default front door | 38,264 (-19%) | 2.5 | 0.371 | 1.09 | 72.0 | 136.8 |
| chat list, 0 chats | 16 | Bun original | 12,217 | 0.9 | 0.935 | 3.55 | 97.4 | 123.0 |
| chat list, 0 chats | 16 | Rust native | 38,978 (+219%) | 2.8 | 0.380 | 0.696 | 43.4 | 58.2 |
| chat list, 0 chats | 16 | Default front door | 10,588 (-13%) | 0.8 | 1.27 | 4.06 | 160.2 | 139.2 |
| chat list, 10 chats | 16 | Bun original | 7,302 | 4.8 | 1.80 | 5.20 | 155.2 | 144.3 |
| chat list, 10 chats | 16 | Rust native | 18,289 (+150%) | 12.0 | 0.782 | 1.55 | 89.8 | 52.6 |
| chat list, 10 chats | 16 | Default front door | 6,595 (-10%) | 4.3 | 2.02 | 5.65 | 249.2 | 159.1 |
| chat list, 1000 chats | 16 | Bun original | 359 | 3.5 | 42.37 | 89.92 | 4,048.3 | 259.6 |
| chat list, 1000 chats | 16 | Rust native | 404 (+13%) | 4.0 | 39.17 | 65.22 | 3,231.7 | 58.3 |
| chat list, 1000 chats | 16 | Default front door | 356 (-1%) | 3.5 | 39.39 | 87.04 | 4,288.4 | 239.3 |
| transcript page, newest | 16 | Bun original | 3,463 | 97.9 | 4.12 | 9.85 | 302.5 | 141.2 |
| transcript page, newest | 16 | Rust native | 3,072 (-11%) | 86.9 | 5.06 | 6.40 | 325.6 | 52.6 |
| transcript page, newest | 16 | Default front door | 3,213 (-7%) | 90.9 | 4.46 | 10.89 | 382.8 | 158.7 |
| transcript page, deep | 16 | Bun original | 3,529 | 99.1 | 4.01 | 9.67 | 295.6 | 141.4 |
| transcript page, deep | 16 | Rust native | 3,106 (-12%) | 87.2 | 5.01 | 6.49 | 320.8 | 52.6 |
| transcript page, deep | 16 | Default front door | 3,124 (-11%) | 87.7 | 4.60 | 11.02 | 392.6 | 158.7 |

### C. WebSocket Ping

| Scenario | Clients | Configuration | Requests/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| WebSocket ping | 1 | Bun original | 24,722 | 5.1 | 0.034 | 0.075 | 22.8 | 117.7 |
| WebSocket ping | 1 | Rust native | 25,762 (+4%) | 5.4 | 0.034 | 0.064 | 20.2 | 59.4 |
| WebSocket ping | 1 | Default front door | 12,329 (-50%) | 2.6 | 0.075 | 0.158 | 69.5 | 131.0 |
| WebSocket ping | 16 | Bun original | 71,819 | 14.9 | 0.193 | 0.472 | 14.1 | 134.4 |
| WebSocket ping | 16 | Rust native | 74,636 (+4%) | 15.5 | 0.208 | 0.324 | 13.3 | 59.4 |
| WebSocket ping | 16 | Default front door | 55,710 (-22%) | 11.6 | 0.271 | 0.706 | 47.5 | 144.2 |
| WebSocket ping | 64 | Bun original | 70,783 | 14.7 | 0.853 | 2.11 | 14.4 | 134.7 |
| WebSocket ping | 64 | Rust native | 71,303 (+1%) | 14.8 | 0.871 | 1.75 | 14.0 | 60.9 |
| WebSocket ping | 64 | Default front door | 61,223 (-14%) | 12.7 | 0.978 | 2.41 | 44.8 | 147.7 |

### Stateful Workloads

- The Bun benchmark driver uses the integration-test HTTP/WebSocket client for stateful operations. It warms each workload with one concurrent round, then drives a fixed number of successful operations; JSON parsing and socket receipt are included in client latency. Wall time for throughput includes validation.
- The long-operation fixture uses a Direct chat rebuilt from 10,000 synthetic native rows. Reload, fork and export use that source; append and fan-out then grow it. Search waits for the index and a known hit before sampling.
- Fan-out has one writer and measures from the ledger timestamp assigned before append (millisecond resolution) to the last subscribed client observing the row. It includes the append and does not start at commit. Turn latency is from POST dispatch to receipt of the correlated terminal; a turn counts only if both POST and terminal succeeded.
- The remote controller and worker share the host and connect over loopback. CPU and resident memory include both process trees. File reads use identity encoding and wait for bulk readiness. The terminal workload issues 16 consecutive 1 MiB transfers, each gated on receipt of the complete preceding transfer.

### B. Settings and Search

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Settings read | 1 | Bun original | 256 | 1,116.47 | 0.00 | 0.76 | 3.12 | 1,289.06 | 114.86 |
| Settings write (change pin position) | 1 | Bun original | 128 | 373.07 | 0.00 | 2.46 | 6.49 | 2,578.13 | 120.29 |
| Indexed transcript search | 1 | Bun original | 256 | 1,168.99 | 0.00 | 0.81 | 2.65 | 1,132.81 | 288.61 |
| Settings read | 1 | Rust native | 256 | 1,993.72 | 0.00 | 0.46 | 1.48 | 429.69 | 49.68 |
| Settings write (change pin position) | 1 | Rust native | 128 | 476.94 | 0.00 | 1.96 | 4.07 | 1,250.00 | 50.50 |
| Indexed transcript search | 1 | Rust native | 256 | 2,380.79 | 0.00 | 0.39 | 1.13 | 351.56 | 125.70 |
| Settings read | 1 | Default front door | 256 | 966.05 | 0.00 | 0.92 | 3.50 | 1,914.06 | 125.48 |
| Settings write (change pin position) | 1 | Default front door | 128 | 337.51 | 0.00 | 2.73 | 5.87 | 3,906.25 | 131.01 |
| Indexed transcript search | 1 | Default front door | 256 | 906.47 | 0.00 | 0.91 | 6.40 | 1,484.38 | 245.35 |

### C. WebSocket Fan-out

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Pre-append ledger timestamp to last subscriber | 1 | Bun original | 256 | 368.27 | 0.00 | 2.00 | 4.00 | 2,773.44 | 258.41 |
| Pre-append ledger timestamp to last subscriber | 16 | Bun original | 256 | 272.80 | 0.00 | 3.00 | 5.00 | 3,710.94 | 258.64 |
| Pre-append ledger timestamp to last subscriber | 64 | Bun original | 256 | 187.09 | 0.00 | 5.00 | 8.00 | 5,312.50 | 256.00 |
| Pre-append ledger timestamp to last subscriber | 1 | Rust native | 256 | 323.29 | 0.00 | 3.00 | 4.00 | 2,968.75 | 125.79 |
| Pre-append ledger timestamp to last subscriber | 16 | Rust native | 256 | 228.75 | 0.00 | 4.00 | 5.00 | 4,296.88 | 125.79 |
| Pre-append ledger timestamp to last subscriber | 64 | Rust native | 256 | 136.31 | 0.00 | 7.00 | 9.00 | 7,109.38 | 126.80 |
| Pre-append ledger timestamp to last subscriber | 1 | Default front door | 256 | 356.23 | 0.00 | 2.00 | 4.00 | 2,968.75 | 240.08 |
| Pre-append ledger timestamp to last subscriber | 16 | Default front door | 256 | 256.31 | 0.00 | 3.00 | 5.00 | 4,414.06 | 245.17 |
| Pre-append ledger timestamp to last subscriber | 64 | Default front door | 256 | 170.48 | 0.00 | 5.00 | 9.00 | 7,695.31 | 255.37 |

### D. Provider-free Turns

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Shell short turn | 1 | Bun original | 128 | 35.05 | 0.00 | 27.95 | 37.71 | 21,640.63 | 150.97 |
| Shell short turn | 8 | Bun original | 128 | 38.31 | 0.00 | 206.98 | 226.85 | 20,234.38 | 181.45 |
| Shell short turn | 32 | Bun original | 192 | 36.55 | 0.00 | 870.27 | 935.04 | 22,552.08 | 188.25 |
| Direct short turn | 1 | Bun original | 128 | 42.91 | 0.00 | 20.41 | 29.85 | 20,078.13 | 208.73 |
| Direct short turn | 8 | Bun original | 128 | 54.29 | 0.00 | 97.12 | 142.01 | 20,781.25 | 229.38 |
| Direct short turn | 32 | Bun original | 192 | 50.11 | 0.00 | 350.43 | 555.11 | 22,656.25 | 227.52 |
| Direct streaming turn | 1 | Bun original | 6 | 31.28 | 0.00 | 30.77 | 37.29 | 30,000.00 | 229.50 |
| Shell short turn | 1 | Rust native | 128 | 39.48 | 0.00 | 25.11 | 30.53 | 13,750.00 | 60.41 |
| Shell short turn | 8 | Rust native | 128 | 41.64 | 0.00 | 191.63 | 217.11 | 16,093.75 | 65.21 |
| Shell short turn | 32 | Rust native | 192 | 36.60 | 0.00 | 878.78 | 945.39 | 19,531.25 | 70.65 |
| Direct short turn | 1 | Rust native | 128 | 59.20 | 0.00 | 15.88 | 20.46 | 11,328.13 | 73.45 |
| Direct short turn | 8 | Rust native | 128 | 74.69 | 0.00 | 74.01 | 99.05 | 12,968.75 | 77.40 |
| Direct short turn | 32 | Rust native | 192 | 69.12 | 0.00 | 251.43 | 404.97 | 14,635.42 | 82.57 |
| Direct streaming turn | 1 | Rust native | 6 | 30.69 | 0.00 | 32.27 | 33.69 | 25,000.00 | 83.06 |
| Shell short turn | 1 | Default front door | 128 | 34.96 | 0.00 | 27.74 | 37.06 | 23,750.00 | 163.71 |
| Shell short turn | 8 | Default front door | 128 | 39.55 | 0.00 | 200.55 | 230.03 | 21,718.75 | 192.43 |
| Shell short turn | 32 | Default front door | 192 | 35.67 | 0.00 | 899.95 | 954.73 | 24,635.42 | 200.53 |
| Direct short turn | 1 | Default front door | 128 | 41.58 | 0.00 | 21.74 | 30.08 | 22,500.00 | 227.25 |
| Direct short turn | 8 | Default front door | 128 | 54.42 | 0.00 | 98.33 | 122.98 | 22,656.25 | 242.70 |
| Direct short turn | 32 | Default front door | 192 | 50.12 | 0.00 | 351.24 | 548.76 | 24,270.83 | 252.55 |
| Direct streaming turn | 1 | Default front door | 6 | 31.92 | 0.00 | 30.42 | 34.95 | 30,000.00 | 260.86 |

#### Streaming Throughput

| Configuration | Model chunks/s | Durable assistant rows/s | Broadcast assistant rows/s | CPU/assistant row (us) |
| --- | ---: | ---: | ---: | ---: |
| Bun original | 93,849.43 | 31.28 | 31.28 | 30,000.00 |
| Rust native | 92,064.01 | 30.69 | 30.69 | 25,000.00 |
| Default front door | 95,745.15 | 31.92 | 31.92 | 30,000.00 |

The streaming workload sends 3,000 model text deltas per turn and checks the coalesced assistant row in the socket and ledger. The after-turn RSS snapshot is from the end of this streaming workload, not the 32-chat Direct short-turn workload. A p99 over fewer than 100 operations is the sample maximum.

### E. Long-chat Operations

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Reload 10,000 rows | 1 | Bun original | 12 | 4.85 | 0.00 | 201.89 | 221.31 | 247,500.00 | 263.39 |
| Fork 10,000 rows | 1 | Bun original | 12 | 7.92 | 0.00 | 122.73 | 143.44 | 139,166.67 | 269.64 |
| Export 10,000 rows (Markdown) | 1 | Bun original | 12 | 13.30 | 32.34 | 75.06 | 86.75 | 92,500.00 | 377.65 |
| Append one ledger row | 1 | Bun original | 512 | 567.38 | 0.00 | 1.48 | 5.80 | 1,757.81 | 291.07 |
| Reload 10,000 rows | 1 | Rust native | 12 | 3.93 | 0.00 | 250.76 | 280.42 | 244,166.67 | 82.27 |
| Fork 10,000 rows | 1 | Rust native | 12 | 7.17 | 0.00 | 138.22 | 151.61 | 130,000.00 | 120.63 |
| Export 10,000 rows (Markdown) | 1 | Rust native | 12 | 16.45 | 40.00 | 60.82 | 67.38 | 55,000.00 | 121.28 |
| Append one ledger row | 1 | Rust native | 512 | 593.96 | 0.00 | 1.51 | 5.54 | 1,406.25 | 121.55 |
| Reload 10,000 rows | 1 | Default front door | 12 | 4.73 | 0.00 | 206.60 | 225.42 | 255,000.00 | 263.96 |
| Fork 10,000 rows | 1 | Default front door | 12 | 8.01 | 0.00 | 120.24 | 138.78 | 136,666.67 | 295.96 |
| Export 10,000 rows (Markdown) | 1 | Default front door | 12 | 12.75 | 31.00 | 75.97 | 90.61 | 101,666.67 | 350.95 |
| Append one ledger row | 1 | Default front door | 512 | 527.34 | 0.00 | 1.62 | 5.53 | 2,050.78 | 261.79 |

### F. Long-chat Responsiveness

One separate browser socket probes at roughly 100 Hz while each measured workload runs; the CPU samples include this traffic. The table uses the median of run p99s and the largest observed round trip, not a pooled percentile.

| Scenario | Configuration | Median p99 (ms) | Maximum (ms) | Pings across runs | Stall lines |
| --- | --- | ---: | ---: | ---: | ---: |
| Reload 10,000 rows | Bun original | 20.39 | 24.40 | 477 | 0 |
| Fork 10,000 rows | Bun original | 14.43 | 16.82 | 329 | 0 |
| Export 10,000 rows (Markdown) | Bun original | 5.33 | 7.86 | 221 | 0 |
| Append one ledger row | Bun original | 5.79 | 9.86 | 218 | 0 |
| Reload 10,000 rows | Rust native | 18.65 | 26.61 | 639 | 0 |
| Fork 10,000 rows | Rust native | 13.34 | 21.92 | 368 | 0 |
| Export 10,000 rows (Markdown) | Rust native | 4.54 | 10.30 | 192 | 0 |
| Append one ledger row | Rust native | 5.52 | 6.28 | 216 | 0 |
| Reload 10,000 rows | Default front door | 21.48 | 27.21 | 475 | 0 |
| Fork 10,000 rows | Default front door | 15.13 | 20.58 | 326 | 0 |
| Export 10,000 rows (Markdown) | Default front door | 10.39 | 11.02 | 226 | 0 |
| Append one ledger row | Default front door | 5.65 | 6.31 | 236 | 0 |

### G. Remote Executor, Controller Dials

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Bulk lane file read, 2 MiB | 1 | Bun original + Bun worker | 24 | 47.41 | 99.43 | 19.86 | 32.37 | 30,000.00 | 427.58 |
| Sustained remote PTY output, 1 MiB per transfer | 1 | Bun original + Bun worker | 16 | 51.07 | 53.55 | 19.64 | 28.71 | 40,625.00 | 390.29 |
| Bulk lane file read, 2 MiB | 1 | Bun original + Rust worker | 24 | 49.26 | 103.31 | 19.76 | 28.55 | 25,416.67 | 259.53 |
| Sustained remote PTY output, 1 MiB per transfer | 1 | Bun original + Rust worker | 16 | 65.66 | 68.85 | 14.83 | 22.72 | 35,000.00 | 172.82 |
| Bulk lane file read, 2 MiB | 1 | Rust native + Bun worker | 24 | 41.13 | 86.26 | 25.04 | 29.90 | 29,166.67 | 251.12 |
| Sustained remote PTY output, 1 MiB per transfer | 1 | Rust native + Bun worker | 16 | 54.47 | 57.11 | 17.57 | 25.94 | 32,500.00 | 236.49 |
| Bulk lane file read, 2 MiB | 1 | Rust native + Rust worker | 24 | 40.36 | 84.64 | 23.94 | 33.48 | 27,916.67 | 94.92 |
| Sustained remote PTY output, 1 MiB per transfer | 1 | Rust native + Rust worker | 16 | 91.51 | 95.95 | 10.71 | 14.90 | 27,500.00 | 81.73 |
| Bulk lane file read, 2 MiB | 1 | Default front door + Bun worker | 24 | 45.68 | 95.79 | 20.93 | 32.74 | 31,250.00 | 455.05 |
| Sustained remote PTY output, 1 MiB per transfer | 1 | Default front door + Bun worker | 16 | 46.07 | 48.30 | 21.06 | 29.15 | 48,750.00 | 400.90 |
| Bulk lane file read, 2 MiB | 1 | Default front door + Rust worker | 24 | 45.31 | 95.02 | 20.44 | 30.77 | 27,916.67 | 268.48 |
| Sustained remote PTY output, 1 MiB per transfer | 1 | Default front door + Rust worker | 16 | 61.55 | 64.54 | 14.83 | 22.45 | 42,500.00 | 271.25 |

### Scope Checks

- Bun original: 0 fallback log entries.
- Rust native: 0 fallback log entries.
- Default front door: 1,048,997 fallback log entries.
- The initial core pass discarded one 16-client native identity sample (one request error). That row uses three fresh rounds on all configurations; no samples from the initial attempt enter its table.
- All 63 native workload batches passed the post-teardown fallback check. All 36 remote batches proved both process roots at both endpoints, including 12 native batches. No workload batch was omitted.

## Earlier Run (2026-12-01, 4 vCPUs)

Historical comparison of the Bun original, release Rust native, and the former front door at the same source revision. `garcon-server` now starts native directly; the front-door rows describe the measured revision, not a launch mode available today.

### Method

- `5a667d2ba7e7937906caa4e301bd5ae5f273b349`: Intel Core Processor (Skylake, IBRS, no TSX), 4 available cores, Linux 6.8.0-149-generic, Bun 1.4.3, rustc 1.99.1 (58cf8f9c3 2026-10-13).
- One server configuration runs at a time, in rotating order, with isolated directories, authentication enabled, and the production web build. HTTP and ping windows are 3 s after 1 s warm-up, with 3 repetitions.
- Clients share the host CPUs with the server. HTTP uses one persistent connection per client and drains the body. WebSocket clients send the next ping only after its matching application pong.
- CPU is user plus system time of the server process tree (including children reaped by their parents); sampled at the measurement boundaries in kernel ticks. RSS sums resident bytes across the tree and can count shared pages more than once.
- Assets: 1,831.1 KiB largest JS and 4.6 KiB CSS. Paging selects 100 rows at the tail and at ordinals 901 through 1,000 of an identical 10,000-row ledger.
- At the measured revision, the native mode served all requests itself. The former default front door launched the original and logged the requests it proxied to it.

### A. Process

| Configuration | Ready p50 / p99 (ms) | Ready/s | Ready CPU (ms) | Post-load shutdown p50 / p99 (ms) | Shutdown/s | Idle CPU (ms / window) | Idle RSS (MiB) | RSS after HTTP (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Bun original | 389.2 / 423.6 | 2.6 | 780.00 | 31.4 / 37.9 | 31.9 | 210.00 / 60 s | 85.7 | 108.7 |
| Rust native | 23.5 / 23.5 | 42.5 | 10.00 | 11.2 / 13.1 | 89.5 | 80.00 / 60 s | 43.3 | 68.8 |
| Default front door | 403.0 / 408.4 | 2.5 | 750.00 | 29.4 / 33.7 | 34.0 | 200.00 / 60 s | 96.3 | 123.7 |

Shutdown-only recheck: 3 fresh authenticated processes per stack, settled for 5 s without HTTP/ping load. The post-load wall times above are unchanged. Shutdown CPU is not reported: the pre-stop tick counters and final exit accounting are not comparable.

| Configuration | Shutdown-only p50 / p99 (ms) |
| --- | ---: |
| Bun original | 19.9 / 30.2 |
| Rust native | 7.5 / 9.0 |
| Default front door | 20.4 / 29.6 |

| Configuration | After streaming turns (MiB) | Peak during turns (MiB) | After ledger append (MiB) | Peak during long-chat ops (MiB) |
| --- | ---: | ---: | ---: | ---: |
| Bun original | 217.8 | 228.3 | 214.2 | 324.8 |
| Rust native | 85.2 | 87.0 | 118.0 | 119.2 |
| Default front door | 222.4 | 236.3 | 190.4 | 306.3 |

After-load RSS is the median at the end of the named workload. Peak is the maximum sampled sum across the turn or long-chat phase (25 ms polls plus endpoints); shorter spikes may be missed. These probes ran during the workloads for all stacks.

Startup runs start fresh processes without dropping the host page cache. Login is outside startup timing. Ready/s and shutdown/s are reciprocal latencies, not concurrent process launch rates. With three samples, process p99 is the largest observed value, not a tail estimate.

| Executable (unstripped unless the build profile strips it) | MiB |
| --- | ---: |
| bun | 84.86 |
| garcon-server | 132.09 |
| garcon-executor | 70.38 |
| garcon-cli | 15.41 |

The measured checkout's Bun dependency install is 657.59 MiB apparent size (root node_modules, including development and web dependencies). This is not a minimal server-only install. Both stacks used the same 18.86 MiB web build.

### B. HTTP

| Scenario | Clients | Configuration | Requests/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| large asset, gzip | 1 | Bun original | 31 | 15.8 | 31.70 | 39.20 | 33,118.3 | 103.7 |
| large asset, gzip | 1 | Rust native | 3,612 (+11,553%) | 1,845.6 | 0.264 | 0.398 | 246.4 | 47.2 |
| large asset, gzip | 1 | Default front door | 4,194 (+13,428%) | 2,142.6 | 0.230 | 0.341 | 219.4 | 100.2 |
| large asset, identity | 1 | Bun original | 1,702 | 3,191.9 | 0.578 | 0.893 | 616.8 | 102.6 |
| large asset, identity | 1 | Rust native | 1,303 (-23%) | 2,443.1 | 0.733 | 1.19 | 718.9 | 48.5 |
| large asset, identity | 1 | Default front door | 1,671 (-2%) | 3,132.5 | 0.573 | 0.914 | 558.7 | 100.2 |
| small asset, gzip | 1 | Bun original | 2,461 | 3.1 | 0.360 | 1.64 | 463.2 | 96.7 |
| small asset, gzip | 1 | Rust native | 6,945 (+182%) | 8.8 | 0.137 | 0.233 | 111.8 | 48.7 |
| small asset, gzip | 1 | Default front door | 8,574 (+248%) | 10.8 | 0.109 | 0.176 | 97.9 | 100.5 |
| small asset, identity | 1 | Bun original | 5,008 | 23.8 | 0.186 | 0.307 | 245.6 | 100.6 |
| small asset, identity | 1 | Rust native | 8,051 (+61%) | 38.2 | 0.115 | 0.192 | 102.3 | 48.7 |
| small asset, identity | 1 | Default front door | 8,105 (+62%) | 38.5 | 0.115 | 0.199 | 104.0 | 100.6 |
| auth status | 1 | Bun original | 15,005 | 1.0 | 0.058 | 0.133 | 52.9 | 100.9 |
| auth status | 1 | Rust native | 19,127 (+27%) | 1.2 | 0.045 | 0.091 | 33.8 | 48.8 |
| auth status | 1 | Default front door | 6,264 (-58%) | 0.4 | 0.149 | 0.281 | 146.3 | 115.1 |
| chat list, 0 chats | 1 | Bun original | 4,488 | 0.3 | 0.171 | 1.38 | 231.1 | 104.5 |
| chat list, 0 chats | 1 | Rust native | 7,338 (+63%) | 0.5 | 0.129 | 0.206 | 108.1 | 50.3 |
| chat list, 0 chats | 1 | Default front door | 3,096 (-31%) | 0.2 | 0.265 | 1.50 | 341.3 | 119.7 |
| chat list, 10 chats | 1 | Bun original | 2,502 | 1.6 | 0.342 | 1.91 | 414.3 | 105.3 |
| chat list, 10 chats | 1 | Rust native | 4,540 (+81%) | 2.9 | 0.204 | 0.336 | 187.2 | 46.6 |
| chat list, 10 chats | 1 | Default front door | 1,898 (-24%) | 1.2 | 0.467 | 1.81 | 588.2 | 117.4 |
| chat list, 1000 chats | 1 | Bun original | 164 | 1.5 | 5.31 | 12.12 | 7,180.5 | 137.8 |
| chat list, 1000 chats | 1 | Rust native | 167 (+1%) | 1.6 | 5.72 | 9.42 | 5,900.0 | 49.4 |
| chat list, 1000 chats | 1 | Default front door | 170 (+3%) | 1.6 | 5.30 | 11.57 | 7,137.3 | 145.8 |
| transcript page, newest | 1 | Bun original | 1,593 | 45.1 | 0.550 | 1.92 | 619.4 | 124.5 |
| transcript page, newest | 1 | Rust native | 1,634 (+3%) | 46.2 | 0.571 | 1.05 | 569.2 | 47.4 |
| transcript page, newest | 1 | Default front door | 1,385 (-13%) | 39.2 | 0.655 | 1.94 | 705.2 | 132.9 |
| transcript page, deep | 1 | Bun original | 1,601 | 45.0 | 0.535 | 1.88 | 605.7 | 125.1 |
| transcript page, deep | 1 | Rust native | 1,633 (+2%) | 45.9 | 0.580 | 1.07 | 568.9 | 47.7 |
| transcript page, deep | 1 | Default front door | 1,490 (-7%) | 41.8 | 0.613 | 1.84 | 662.3 | 133.6 |
| large asset, gzip | 16 | Bun original | 121 | 61.7 | 124.10 | 199.17 | 32,430.9 | 144.4 |
| large asset, gzip | 16 | Rust native | 5,359 (+4,341%) | 2,737.9 | 2.72 | 5.28 | 240.1 | 51.6 |
| large asset, gzip | 16 | Default front door | 10,631 (+8,710%) | 5,431.8 | 1.40 | 3.56 | 184.0 | 111.4 |
| large asset, identity | 16 | Bun original | 2,985 | 5,596.3 | 5.10 | 10.76 | 395.4 | 137.0 |
| large asset, identity | 16 | Rust native | 1,485 (-50%) | 2,783.8 | 10.13 | 19.68 | 729.7 | 79.9 |
| large asset, identity | 16 | Default front door | 3,283 (+10%) | 6,156.3 | 4.71 | 9.94 | 674.1 | 111.5 |
| small asset, gzip | 16 | Bun original | 4,687 | 5.9 | 3.29 | 6.89 | 290.2 | 119.0 |
| small asset, gzip | 16 | Rust native | 27,837 (+494%) | 35.2 | 0.548 | 1.20 | 82.4 | 52.5 |
| small asset, gzip | 16 | Default front door | 35,191 (+651%) | 44.5 | 0.415 | 1.21 | 80.6 | 110.2 |
| small asset, identity | 16 | Bun original | 9,485 | 45.1 | 1.53 | 3.53 | 158.4 | 113.4 |
| small asset, identity | 16 | Rust native | 26,942 (+184%) | 128.0 | 0.573 | 1.22 | 85.7 | 52.8 |
| small asset, identity | 16 | Default front door | 35,859 (+278%) | 170.3 | 0.407 | 1.22 | 77.5 | 110.7 |
| auth status | 16 | Bun original | 27,935 | 1.8 | 0.483 | 1.67 | 36.6 | 108.1 |
| auth status | 16 | Rust native | 45,269 (+62%) | 2.9 | 0.300 | 0.586 | 22.1 | 52.8 |
| auth status | 16 | Default front door | 21,898 (-22%) | 1.4 | 0.638 | 2.03 | 99.6 | 121.3 |
| chat list, 0 chats | 16 | Bun original | 5,084 | 0.4 | 3.19 | 6.40 | 213.8 | 108.7 |
| chat list, 0 chats | 16 | Rust native | 26,198 (+415%) | 1.9 | 0.575 | 1.40 | 71.1 | 68.8 |
| chat list, 0 chats | 16 | Default front door | 4,848 (-5%) | 0.3 | 3.25 | 7.65 | 304.4 | 123.7 |
| chat list, 10 chats | 16 | Bun original | 3,399 | 2.2 | 4.58 | 9.75 | 314.8 | 128.2 |
| chat list, 10 chats | 16 | Rust native | 11,624 (+242%) | 7.5 | 1.30 | 2.88 | 141.1 | 48.6 |
| chat list, 10 chats | 16 | Default front door | 3,479 (+2%) | 2.3 | 4.48 | 9.74 | 453.8 | 137.0 |
| chat list, 1000 chats | 16 | Bun original | 210 | 2.0 | 68.42 | 182.53 | 6,909.7 | 172.4 |
| chat list, 1000 chats | 16 | Rust native | 281 (+34%) | 2.6 | 54.66 | 87.87 | 4,917.1 | 54.8 |
| chat list, 1000 chats | 16 | Default front door | 217 (+3%) | 2.0 | 66.50 | 144.77 | 7,013.8 | 199.4 |
| transcript page, newest | 16 | Bun original | 1,913 | 54.1 | 7.34 | 18.11 | 555.9 | 125.6 |
| transcript page, newest | 16 | Rust native | 1,820 (-5%) | 51.5 | 8.46 | 13.70 | 547.6 | 48.7 |
| transcript page, newest | 16 | Default front door | 1,982 (+4%) | 56.1 | 7.09 | 16.99 | 635.6 | 137.2 |
| transcript page, deep | 16 | Bun original | 1,830 | 51.4 | 7.76 | 20.54 | 559.2 | 125.8 |
| transcript page, deep | 16 | Rust native | 1,818 (-1%) | 51.1 | 8.41 | 14.82 | 550.0 | 48.7 |
| transcript page, deep | 16 | Default front door | 1,942 (+6%) | 54.5 | 7.11 | 17.36 | 640.1 | 137.8 |

### C. WebSocket Ping

| Scenario | Clients | Configuration | Requests/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| WebSocket ping | 1 | Bun original | 20,455 | 4.3 | 0.041 | 0.094 | 31.8 | 112.7 |
| WebSocket ping | 1 | Rust native | 20,499 (+0%) | 4.3 | 0.043 | 0.080 | 31.3 | 70.0 |
| WebSocket ping | 1 | Default front door | 9,878 (-52%) | 2.1 | 0.093 | 0.179 | 94.8 | 126.1 |
| WebSocket ping | 16 | Bun original | 45,000 | 9.3 | 0.340 | 0.905 | 22.1 | 118.7 |
| WebSocket ping | 16 | Rust native | 56,746 (+26%) | 11.8 | 0.250 | 0.529 | 17.4 | 70.0 |
| WebSocket ping | 16 | Default front door | 39,249 (-13%) | 8.1 | 0.356 | 1.22 | 49.7 | 134.0 |
| WebSocket ping | 64 | Bun original | 53,937 | 11.2 | 1.11 | 2.68 | 18.6 | 118.9 |
| WebSocket ping | 64 | Rust native | 55,110 (+2%) | 11.4 | 1.06 | 2.90 | 18.0 | 70.9 |
| WebSocket ping | 64 | Default front door | 46,334 (-14%) | 9.6 | 1.24 | 3.47 | 45.3 | 133.2 |

### Stateful Workloads

- The Bun benchmark driver uses the integration-test HTTP/WebSocket client for stateful operations. It warms each workload with one concurrent round, then drives a fixed number of successful operations; JSON parsing and socket receipt are included in client latency. Wall time for throughput includes validation.
- The long-operation fixture uses a Direct chat rebuilt from 10,000 synthetic native rows. Reload, fork and export use that source; append and fan-out then grow it. Search waits for the index and a known hit before sampling.
- Fan-out has one writer and measures from the ledger timestamp assigned before append (millisecond resolution) to the last subscribed client observing the row. It includes the append and does not start at commit. Turn latency is from POST dispatch to receipt of the correlated terminal; a turn counts only if both POST and terminal succeeded.
- The remote controller and worker share the host and connect over loopback. CPU and resident memory include both process trees. File reads use identity encoding and wait for bulk readiness. The terminal workload issues 16 consecutive 1 MiB transfers, each gated on receipt of the complete preceding transfer. The unpaced 2 MiB pilot detached under native terminal backpressure and is not a comparable timing.

### B. Settings and Search

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Settings read | 1 | Bun original | 256 | 655.59 | 0.00 | 1.34 | 3.61 | 1,992.19 | 105.75 |
| Settings write (change pin position) | 1 | Bun original | 128 | 274.41 | 0.00 | 3.46 | 6.05 | 3,671.88 | 111.29 |
| Indexed transcript search | 1 | Bun original | 256 | 608.34 | 0.00 | 1.53 | 3.92 | 1,875.00 | 191.93 |
| Settings read | 1 | Rust native | 256 | 273.29 | 0.00 | 3.61 | 4.85 | 3,554.69 | 48.90 |
| Settings write (change pin position) | 1 | Rust native | 128 | 134.68 | 0.00 | 7.14 | 10.33 | 7,031.25 | 49.80 |
| Indexed transcript search | 1 | Rust native | 256 | 1,261.22 | 0.00 | 0.80 | 1.23 | 585.94 | 121.78 |
| Settings read | 1 | Default front door | 256 | 447.37 | 0.00 | 2.17 | 5.17 | 3,437.50 | 115.48 |
| Settings write (change pin position) | 1 | Default front door | 128 | 234.87 | 0.00 | 4.06 | 7.57 | 5,468.75 | 120.66 |
| Indexed transcript search | 1 | Default front door | 256 | 406.45 | 0.00 | 2.40 | 5.12 | 2,773.44 | 190.65 |

### C. WebSocket Fan-out

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Pre-append ledger timestamp to last subscriber | 1 | Bun original | 256 | 233.63 | 0.00 | 3.00 | 6.00 | 4,218.75 | 201.94 |
| Pre-append ledger timestamp to last subscriber | 16 | Bun original | 256 | 178.19 | 0.00 | 4.00 | 8.00 | 5,546.88 | 206.98 |
| Pre-append ledger timestamp to last subscriber | 64 | Bun original | 256 | 126.13 | 0.00 | 6.00 | 12.00 | 7,656.25 | 198.73 |
| Pre-append ledger timestamp to last subscriber | 1 | Rust native | 256 | 194.83 | 0.00 | 4.00 | 8.00 | 4,921.88 | 121.87 |
| Pre-append ledger timestamp to last subscriber | 16 | Rust native | 256 | 137.81 | 0.00 | 6.00 | 9.00 | 7,070.31 | 121.87 |
| Pre-append ledger timestamp to last subscriber | 64 | Rust native | 256 | 81.10 | 0.00 | 11.00 | 18.00 | 11,953.13 | 123.32 |
| Pre-append ledger timestamp to last subscriber | 1 | Default front door | 256 | 215.16 | 0.00 | 3.00 | 6.00 | 4,804.69 | 191.46 |
| Pre-append ledger timestamp to last subscriber | 16 | Default front door | 256 | 157.35 | 0.00 | 5.00 | 9.00 | 6,953.13 | 196.49 |
| Pre-append ledger timestamp to last subscriber | 64 | Default front door | 256 | 115.18 | 0.00 | 7.00 | 13.00 | 10,156.25 | 198.70 |

### D. Provider-free Turns

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Shell short turn | 1 | Bun original | 128 | 34.78 | 0.00 | 28.35 | 40.66 | 26,796.88 | 143.93 |
| Shell short turn | 8 | Bun original | 128 | 37.99 | 0.00 | 207.24 | 242.86 | 25,000.00 | 159.23 |
| Shell short turn | 32 | Bun original | 192 | 32.33 | 0.00 | 986.56 | 1,091.47 | 30,052.08 | 183.82 |
| Direct short turn | 1 | Bun original | 128 | 37.93 | 0.00 | 23.60 | 35.74 | 25,390.63 | 193.62 |
| Direct short turn | 8 | Bun original | 128 | 44.18 | 0.00 | 119.81 | 157.40 | 25,468.75 | 195.64 |
| Direct short turn | 32 | Bun original | 192 | 39.06 | 0.00 | 455.67 | 645.24 | 28,697.92 | 207.40 |
| Direct streaming turn | 1 | Bun original | 6 | 26.18 | 0.00 | 34.73 | 43.37 | 38,333.33 | 217.83 |
| Shell short turn | 1 | Rust native | 128 | 35.04 | 0.00 | 28.05 | 35.04 | 22,500.00 | 59.46 |
| Shell short turn | 8 | Rust native | 128 | 29.04 | 0.00 | 265.18 | 329.36 | 31,093.75 | 66.41 |
| Shell short turn | 32 | Rust native | 192 | 24.56 | 0.00 | 1,295.35 | 1,412.94 | 37,916.67 | 72.58 |
| Direct short turn | 1 | Rust native | 128 | 31.94 | 0.00 | 28.22 | 42.15 | 28,515.63 | 75.08 |
| Direct short turn | 8 | Rust native | 128 | 32.61 | 0.00 | 160.61 | 223.82 | 31,875.00 | 75.02 |
| Direct short turn | 32 | Rust native | 192 | 27.41 | 0.00 | 623.10 | 830.50 | 38,020.83 | 85.02 |
| Direct streaming turn | 1 | Rust native | 6 | 16.11 | 0.00 | 57.56 | 71.81 | 56,666.67 | 85.24 |
| Shell short turn | 1 | Default front door | 128 | 32.96 | 0.00 | 29.75 | 45.61 | 30,546.88 | 155.14 |
| Shell short turn | 8 | Default front door | 128 | 35.29 | 0.00 | 227.19 | 291.87 | 29,218.75 | 169.72 |
| Shell short turn | 32 | Default front door | 192 | 31.93 | 0.00 | 929.26 | 1,133.96 | 32,656.25 | 192.30 |
| Direct short turn | 1 | Default front door | 128 | 37.27 | 0.00 | 23.79 | 35.26 | 28,046.88 | 206.23 |
| Direct short turn | 8 | Default front door | 128 | 42.45 | 0.00 | 125.32 | 165.39 | 29,218.75 | 207.73 |
| Direct short turn | 32 | Default front door | 192 | 37.63 | 0.00 | 486.56 | 721.82 | 32,135.42 | 227.54 |
| Direct streaming turn | 1 | Default front door | 6 | 26.44 | 0.00 | 34.57 | 48.29 | 40,000.00 | 222.38 |

#### Streaming Throughput

| Configuration | Model chunks/s | Durable assistant rows/s | Broadcast assistant rows/s | CPU/assistant row (us) |
| --- | ---: | ---: | ---: | ---: |
| Bun original | 78,539.79 | 26.18 | 26.18 | 38,333.33 |
| Rust native | 48,322.88 | 16.11 | 16.11 | 56,666.67 |
| Default front door | 79,323.20 | 26.44 | 26.44 | 40,000.00 |

The streaming workload sends 3,000 model text deltas per turn and checks the coalesced assistant row in the socket and ledger. The after-turn RSS snapshot is from the end of this streaming workload, not the 32-chat Direct short-turn workload. A p99 over fewer than 100 operations is the sample maximum.

### E. Long-chat Operations

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Reload 10,000 rows | 1 | Bun original | 12 | 3.79 | 0.00 | 259.27 | 289.85 | 318,333.33 | 214.78 |
| Fork 10,000 rows | 1 | Bun original | 12 | 6.44 | 0.00 | 152.45 | 189.27 | 165,833.33 | 225.93 |
| Export 10,000 rows (Markdown) | 1 | Bun original | 12 | 8.13 | 19.77 | 119.38 | 137.56 | 149,166.67 | 295.52 |
| Append one ledger row | 1 | Bun original | 512 | 340.57 | 0.00 | 2.54 | 7.57 | 2,910.16 | 214.22 |
| Reload 10,000 rows | 1 | Rust native | 12 | 2.52 | 0.00 | 382.25 | 480.63 | 388,333.33 | 83.77 |
| Fork 10,000 rows | 1 | Rust native | 12 | 4.84 | 0.00 | 196.48 | 237.26 | 197,500.00 | 117.41 |
| Export 10,000 rows (Markdown) | 1 | Rust native | 12 | 9.23 | 22.44 | 99.60 | 147.31 | 91,666.67 | 117.77 |
| Append one ledger row | 1 | Rust native | 512 | 372.43 | 0.00 | 2.60 | 6.65 | 2,382.81 | 117.96 |
| Reload 10,000 rows | 1 | Default front door | 12 | 3.30 | 0.00 | 291.35 | 384.33 | 375,833.33 | 233.65 |
| Fork 10,000 rows | 1 | Default front door | 12 | 5.90 | 0.00 | 165.42 | 210.00 | 186,666.67 | 240.70 |
| Export 10,000 rows (Markdown) | 1 | Default front door | 12 | 8.25 | 20.06 | 116.93 | 153.27 | 150,000.00 | 278.74 |
| Append one ledger row | 1 | Default front door | 512 | 321.50 | 0.00 | 2.84 | 7.27 | 3,339.84 | 190.38 |

### F. Long-chat Responsiveness

One separate browser socket probes at roughly 100 Hz while each measured workload runs; the CPU samples include this traffic. The table uses the median of run p99s and the largest observed round trip, not a pooled percentile.

| Scenario | Configuration | Median p99 (ms) | Maximum (ms) | Pings across runs | Stall lines |
| --- | --- | ---: | ---: | ---: | ---: |
| Reload 10,000 rows | Bun original | 23.78 | 25.65 | 581 | 0 |
| Fork 10,000 rows | Bun original | 17.07 | 36.69 | 404 | 0 |
| Export 10,000 rows (Markdown) | Bun original | 6.43 | 19.27 | 343 | 0 |
| Append one ledger row | Bun original | 6.00 | 11.61 | 370 | 0 |
| Reload 10,000 rows | Rust native | 22.88 | 28.95 | 940 | 0 |
| Fork 10,000 rows | Rust native | 15.13 | 18.13 | 516 | 0 |
| Export 10,000 rows (Markdown) | Rust native | 14.34 | 18.81 | 302 | 0 |
| Append one ledger row | Rust native | 5.10 | 9.43 | 368 | 0 |
| Reload 10,000 rows | Default front door | 22.17 | 25.67 | 611 | 0 |
| Fork 10,000 rows | Default front door | 17.08 | 20.77 | 409 | 0 |
| Export 10,000 rows (Markdown) | Default front door | 10.85 | 14.43 | 334 | 0 |
| Append one ledger row | Default front door | 7.89 | 9.83 | 380 | 0 |

### G. Remote Executor, Controller Dials

| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Bulk lane file read, 2 MiB | 1 | Bun original + Bun worker | 24 | 33.66 | 70.60 | 27.13 | 44.61 | 42,916.67 | 303.78 |
| Sustained remote PTY output, 1 MiB per transfer | 1 | Bun original + Bun worker | 16 | 37.89 | 39.73 | 26.23 | 34.67 | 44,375.00 | 280.48 |
| Bulk lane file read, 2 MiB | 1 | Bun original + Rust worker | 24 | 11.01 | 23.08 | 88.66 | 112.99 | 51,666.67 | 182.40 |
| Bulk lane file read, 2 MiB | 1 | Rust native + Bun worker | 24 | 26.18 | 54.90 | 36.41 | 50.73 | 45,000.00 | 200.99 |
| Sustained remote PTY output, 1 MiB per transfer | 1 | Rust native + Bun worker | 16 | 39.11 | 41.01 | 23.29 | 33.86 | 44,375.00 | 173.14 |
| Bulk lane file read, 2 MiB | 1 | Rust native + Rust worker | 24 | 11.91 | 24.98 | 83.29 | 94.06 | 33,750.00 | 104.72 |
| Bulk lane file read, 2 MiB | 1 | Default front door + Bun worker | 24 | 34.67 | 72.71 | 28.07 | 46.76 | 42,916.67 | 318.14 |
| Sustained remote PTY output, 1 MiB per transfer | 1 | Default front door + Bun worker | 16 | 38.56 | 40.43 | 25.79 | 38.62 | 50,000.00 | 287.06 |
| Bulk lane file read, 2 MiB | 1 | Default front door + Rust worker | 24 | 11.16 | 23.40 | 89.33 | 105.96 | 50,000.00 | 203.30 |
- Omitted Sustained remote PTY output, 1 MiB per transfer (1 clients), Bun original + Rust worker: terminal-backpressure: Terminal output detached; reattach to resume.
- Omitted Sustained remote PTY output, 1 MiB per transfer (1 clients), Rust native + Rust worker: terminal-backpressure: Terminal output detached; reattach to resume.
- Omitted Sustained remote PTY output, 1 MiB per transfer (1 clients), Default front door + Rust worker: terminal-backpressure: Terminal output detached; reattach to resume.

### Scope Checks

- 207 HTTP/ping samples and 180 stateful/remote samples completed. The original and native each logged zero fallbacks in the core pass. The default front door logged 592,409, so its dynamic results are not native-controller results.
- The remote recheck replaced all Section G samples: all 27 completed batches contain both the controller and worker root PIDs at both accounting endpoints, and all nine native-controller batches passed the empty fallback log check after teardown.
- All three Rust-worker PTY attempts detached under backpressure with each controller (nine attempts total). Every failed attempt is recorded as an omission with its error. No partial PTY timings appear in any table.

### Why Static Serving Differed at the Measured Revision

The [default front door](https://github.com/cfal/garcon/blob/5a667d2ba/rust/garcon-server/src/main.rs#L79-L103) serves these assets before routing to Bun. It writes cached `Bytes` to a bare `TcpStream` and schedules connections across a multithreaded Tokio runtime. The [native controller](https://github.com/cfal/garcon/blob/5a667d2ba/rust/garcon-controller/src/server.rs#L145-L155) serves the same cacheable assets through its normal route dispatch and writes on the same current-thread runtime as controller work. Filesystem work can still use blocking threads; the native process is not limited to one thread overall. During 16-client large identity serving the native tree used 1.08 CPU cores, the front door 2.23, and Bun 1.18.

The [native socket wrapper](https://github.com/cfal/garcon/blob/5a667d2ba/rust/garcon-http/src/listener.rs#L287-L328) forwards scalar writes but not `is_write_vectored` or `poll_write_vectored`. Hyper 1.13 therefore flattens the response into a contiguous output buffer instead of queuing the cached body and headers separately. That copies the entire response on the native thread, including 1.79 MiB per identity response. Bun's [file-backed static path](https://github.com/cfal/garcon/blob/5a667d2ba/server/controller/routes/static.ts#L125-L137) avoids that particular copy. This explains a real extra cost, not all of the 730 versus 395 us/op gap: even the vectored front door spent 674 us/op, and no CPU profile isolated the remaining costs. For gzip, caching the compressed body avoids Bun's per-response compression, which is why the comparison reverses.

The native listener now forwards the two vectored-write methods and refreshes its idle deadline only after progress. The tables above predate that change.

### Takeaways

- Clearly faster: native reached ready 16.6x faster (23.5 vs 389.2 ms), shut down 2.8x faster after load, and used 49% less idle RSS. Peak sampled RSS was 62% lower during turns (87 vs 228 MiB) and 63% lower during long-chat work (119 vs 325 MiB). At 16 clients, cached large gzip served 44x as many requests, auth status 62% more, and the 1,000-chat list 34% more. The tested indexed search was 2.1x as fast, though its run rates varied.
- Clearly slower: the 16-client large identity asset lost 50% of throughput. Settings read and write lost 58% and 51%; Direct starts lost 16% at one chat and 30% at 32. Native Reload took 382 vs 259 ms at p50; fork took 196 vs 152 ms. Fan-out to 64 subscribers fell from 126 to 81 rows/s. With the original and native controllers, the Rust worker read the 2 MiB file at 23 to 25 MB/s vs 55 to 71 MB/s with the Bun worker. Sustained terminal output with the Rust worker did not complete.
- No clear responsiveness win: Reload held a ping p99 of 22.88 vs 23.78 ms and fork 15.13 vs 17.07 ms (native vs original). Export finished faster at the median but its ping p99 was worse (14.34 vs 6.43 ms); append was similar (5.10 vs 6.00 ms). No operation logged an event-loop stall; the largest observed ping was 28.95 ms native and 36.69 ms original. Single-chat Shell, 1- and 64-client ping throughput, and transcript paging throughput were near ties; native paging p99s were lower. With the Bun worker, remote PTY throughput was also a near tie (41.0 vs 39.7 MB/s).
- Trust the large, repeated startup and memory differences most, and the direction of the big workload differences on this machine. Treat small percent changes and tail rankings as tentative: the driver, server and any worker shared four virtual cores, there were only three runs, and process/short batch p99s are effectively sample maxima. Loopback remote results are not WAN estimates, and the fake-model turn result does not include model inference time.

### Scope Checks

- Bun original: 0 fallback log entries.
- Rust native: 0 fallback log entries.
- Default front door: 592,409 fallback log entries.
