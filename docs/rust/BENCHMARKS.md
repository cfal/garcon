# Benchmarks

Compare Bun and Rust within each session only. The earlier run and the lift candidate used different machines.

## Agent Catalog, Pin, Delete and Paging Lift (2026-12-02, 8 vCPUs)

Targets from [BENCHMARKS-E2E.md](BENCHMARKS-E2E.md), where native trailed Bun: the agent catalog (+81%), pin (+16%) and delete (+8%), and transcript pages at 16 clients, still 8 to 10% behind Bun after the section below. Base is `cd4e2fd20`. "Probe" is base plus the PATH probe change; "new" is probe plus stable ledger statement plans. All native builds use the `dist` profile.

### Method

- Intel Xeon E3-1270 v6, 8 available cores, Linux 6.8.0-142-generic, overlay root filesystem, Bun 1.4.3, rustc 1.99.1 (58cf8f9c3 2026-10-13).
- Chat actions: a focused driver (not committed) on the end-to-end benchmark's integration fixture (authentication, the scripted OpenAI-compatible provider, the fixture's system `PATH`) and one Direct chat with one turn. Per configuration it times sequential catalog reads, then reads the catalog from `garcon-bench` for 5 s after 1 s of warm-up at one client (rate and CPU per request of the server process tree), then times 40 pin toggles and, after 20 unmeasured forks, 20 deletes.
- Pages: the transcript-page rows of [the driver](parity/bench.ts) (seeded 10,000-row ledger, 100-row pages, 16 clients, 5 s after 2 s of warm-up), run by a focused copy.
- Configurations rotate per round, three rounds per run. Each value is the median of the per-round values with the observed range. Every build and run held the machine-wide lock, and before each configuration the driver waited for a 1-minute load below 3. In run B that wait timed out in the first two rounds (start loads 10.2 to 10.7, from other sessions' work outside the lock); runs A, C and P started every configuration at 2.3 to 2.98. Start loads are listed with each table.

### Where the Time Went

A temporary instrumented build (removed before commit) timed each step.

- **Agent catalog:** the route waits for every integration's catalog snapshot. Pi's snapshot runs model discovery on every read while the Pi CLI is missing, as the original does, since a missing binary is not cached. On this host `/usr/local/bin/pi` links into a directory the user cannot search. Bun's spawn searches `PATH` as `which` does and fails without starting a process; the native probe skipped the launch only when every candidate's `stat` failed with `ENOENT` or `ENOTDIR`, so `EACCES` made it try a spawn for each `PATH` entry up to the unsearchable one and then a forked `execvp`. In the instrumented build at loads of 7 to 10 that held the event loop for 4 to 66 ms per read (1.1 ms of CPU per read in the `dist` build at a load below 3), and every other entry of the response waited behind it. The outcome reported, `Executable not found in $PATH: "pi"`, was the same as without the launch.
- **Pin:** the pin write publishes a settings snapshot, which reads the same catalog inline before the response is written, so pin carried the same Pi launch. The writes themselves match the original step by step (one atomic write with a file and a directory sync).
- **Delete:** the same steps, writes and syncs as the original in the same order: the ownership journal, `chats.json`, closing and renaming the chat's ledger, the journal again, then the two settings writes, with provider release detached. No extra sync, rewrite or wait was found, and at a load below 3 base did not trail Bun (table below). Nothing was changed.
- **Pages:** of the route's 405 us per read under 16 clients, the lookups of the current session row and of the newest resend candidate took about 34 us each although they return at most one row, and the 100-row page query 73 to 83 us before its rows were decoded. SQLite 3.54.1, bundled with rusqlite, recompiles a cached statement of the form `view_id = ? ... ORDER BY ordinal` every time the view is bound again (`StatementStatus::RePrepare` equals runs minus one); Bun's SQLite 3.53.4 keeps the plan. On the seeded ledger, alone: the session query took 19.9 us with and 3.9 us without recompilation, the newest resend row 15.4 and 4.5 us, the 100-row page 40.3 and 27.9 us.

### Changes

- `probe_executable` also treats `EACCES`, `ELOOP` and `ENAMETOOLONG` from a candidate's `stat` as absence. `execve` meets the same error on that path, so no candidate it skips could have started; any other existing candidate is still launched and classified by the real spawn. Pi model discovery, Cursor's CLI probes and the Claude and Amp auth checks use it.
- Ledger connections enable SQLite's query planner stability guarantee (`SQLITE_DBCONFIG_ENABLE_QPSG`), so a statement keeps the plan chosen when it was prepared, as the original's SQLite does for these statements. `EXPLAIN QUERY PLAN` is unchanged for the page and resend statements, the session statement names its index, and a plan never changes results.

### Results

Agent catalog from `garcon-bench` at one client (run C, start loads 2.84 to 2.98):

| Configuration | Requests/s | CPU per read (us) | p50 (us) |
| --- | ---: | ---: | ---: |
| Bun original | 2,550 (2,540..2,558) | 406 (405..409) | 368 |
| Native base | 702 (698..711) | 1,422 (1,401..1,439) | 1,396 |
| Native probe | 2,927 (2,925..2,950) | 316 (315..317) | 331 |
| Native new | 2,936 (2,899..2,994) | 316 (313..320) | 328 |

Run B (start loads 10.2 to 10.7, third round 2.87 to 5.32) gave the same order: Bun 2,433 req/s and 423 us, base 695 and 1,439 us, probe 2,877 and 323 us, new 2,839 and 329 us. Native now serves the catalog 15% faster than Bun at 22% less CPU; base was at 28% of Bun's rate.

Chat actions, request to response (run A: Bun, base and new, start loads 2.88 to 2.98; run C: all four, 2.84 to 2.98):

| Flow | Run | Bun original | Native base | Native probe | Native new |
| --- | --- | ---: | ---: | ---: | ---: |
| Agent catalog, 200 sequential reads (ms) | A | 2.14 (2.04..2.36) | 2.41 (2.35..2.62) | | 1.83 (1.82..2.23) |
| Pin chat, 40 toggles (ms) | A | 84.13 (73.63..97.98) | 87.54 (75.50..101.79) | | 72.74 (63.56..78.83) |
| Pin chat, 40 toggles (ms) | C | 83.95 (80.62..92.42) | 93.18 (91.08..96.30) | 70.01 (61.93..74.41) | 70.54 (64.82..75.02) |
| Delete chat, 20 deletes (ms) | A | 253.36 (246.99..307.49) | 254.86 (238.31..375.85) | | 228.01 (227.97..307.52) |
| Delete chat, 20 deletes (ms) | C | 267.65 (233.43..364.98) | 233.84 (233.73..249.71) | 247.06 (219.76..268.71) | 245.65 (235.34..249.07) |

Pin was lower than base in every round of both runs, and the probe change alone accounts for it. Delete is bound by file and directory syncs on this disk (single syncs took 36 to 185 ms under load); the native builds overlap each other and Bun, so this session shows no delete gap to close.

The end-to-end benchmark itself (`integration-tests/bench/e2e-benchmark.ts`, 10 iterations in sessions of 5, once with base and once with new; start loads 1.98 and 2.94, end loads 3.59 and 5.12) confirms the catalog: native minus Bun went from +3.9 ms (6.5 against 2.6 ms) to +0.2 ms (2.7 against 2.5 ms). Its 10-sample medians of the sync-bound actions are within that session's noise: pin went from -8.0 to +11.6 ms against Bun and delete from -49.9 to -0.3 ms, while rename, whose code neither change touches, went from +8.1 to +18.9 ms.

Transcript pages at 16 clients (run P):

| Workload | Bun original | Native base | Native new | New vs. Bun | New vs. base | Start loads (Bun / base / new) |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| Transcript page, newest (req/s) | 2,868.4 (2,836.0..2,902.0) | 2,622.0 (2,560.8..2,630.0) | 3,234.6 (3,051.6..3,328.0) | +12.8% | +23.4% | 2.86, 2.47, 2.56 / 2.88, 2.54, 2.34 / 2.78, 2.75, 2.43 |
| Transcript page, deep (req/s) | 2,804.0 (2,798.0..2,816.0) | 2,651.6 (2,648.4..2,670.0) | 3,140.0 (3,005.8..3,318.0) | +12.0% | +18.4% | same |

| Workload | Bun CPU/op (us) | Base CPU/op (us) | New CPU/op (us) | Bun p99 (ms) | Base p99 (ms) | New p99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Transcript page, newest | 371 | 382 | 310 | 11.68 | 8.31 | 6.12 |
| Transcript page, deep | 370 | 377 | 318 | 11.66 | 8.00 | 6.40 |

Every round of the new build was faster than every round of base and of Bun.

### Tried Without Effect

- Building the bundled SQLite without `SQLITE_ENABLE_STAT4`, which Bun's build lacks: the page statements were still recompiled on every rebind, at the same cost. Not committed.

### Regression Guards

- `a_candidate_behind_an_unsearchable_directory_is_not_launched` (`garcon-agents-common`) fails if a probe launches through a directory it cannot search.
- `ledger_reads_keep_their_compiled_plan_when_the_view_is_bound_again` (`garcon-ledger` storage tests) fails if ledger statements are recompiled when the view is bound again.

## Merged Optimizations (2026-12-02, 8 vCPUs)

The two lift branches below, merged at `cd4e2fd20`, against their base `4399d3633` and the Bun original, in one session. This checks the rows each branch targeted after both are combined, plus two control rows neither branch should move.

### Method

- Intel Xeon E3-1270 v6, 8 available cores, Linux 6.8.0-142-generic, Bun 1.4.3, rustc 1.99.1 (58cf8f9c3 2026-10-13). Both native builds use the `dist` profile, each built from a checkout of its own commit.
- The committed driver, with the row filter added after the merge, ran all three stacks in one rotation. `<base>` is a checkout of `4399d3633`:

```sh
bun parity/bench.ts --repetitions 3 --max-load 3 \
  --native 'Native merged=target/dist' --native 'Native base=<base>/target/dist' \
  --only 'Pre-append ledger timestamp to last subscriber' \
  --only 'transcript page, newest@16' --only 'transcript page, deep@16' --only 'chat list, 1000 chats@1' \
  --only 'Reload 10,000 rows' --only 'Fork 10,000 rows' --only 'Bulk lane file read, 2 MiB' \
  --only 'WebSocket ping' --only 'Settings read' --output <report> --raw <samples>
```

- The rows are the driver's: 5 s HTTP and ping windows after 2 s of warm-up; fan-out to 1, 16 and 64 sockets of the reloaded 10,000-row chat after its 513 appended notice rows, 256 rows each; 12 sequential Reload and Fork operations of that chat; 24 sequential 2 MiB identity-encoded reads through a controller-dials worker, where each native controller is paired with its own build's executor and the Bun controller with the merged executor.
- Each cell is the median of three rounds, with the lowest and highest round in parentheses. CPU/op is user plus system time of the server process tree divided by operations; the remote rows add the controller and worker trees.
- Every stack started only once the 1-minute load average was below 3. The host was shared with other sessions, whose processes are invisible to the driver; the start loads were:

| Phase | Round 1 | Round 2 | Round 3 |
| --- | --- | --- | --- |
| HTTP and ping | Bun 2.89, merged 2.94, base 2.43 | merged 2.31, base 2.21, Bun 2.24 | base 2.25, Bun 2.42, merged 2.22 |
| Stateful workloads | Bun 2.48, merged 2.99, base 2.92 | merged 2.89, base 2.92, Bun 2.62 | base 2.69, Bun 2.77, merged 2.64 |

### Results

| Workload | Clients | Bun | Native base | Native merged | Merged vs. base | Merged vs. Bun | CPU/op Bun / base / merged (us) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Transcript page, newest (req/s) | 16 | 2,832.8 (2,639.8..2,839.0) | 2,437.8 (2,397.2..2,448.0) | 2,662.0 (2,635.2..2,691.6) | +9.2% | -6.0% | 379 / 411 / 376 |
| Transcript page, deep (req/s) | 16 | 2,840.2 (2,550.8..2,867.4) | 2,382.2 (2,353.2..2,411.6) | 2,688.2 (2,582.0..2,690.6) | +12.8% | -5.4% | 367 / 420 / 372 |
| Chat list, 1,000 chats, gzip (req/s) | 1 | 234.0 (207.6..239.6) | 214.4 (213.8..267.0) | 294.8 (285.0..299.8) | +37.5% | +26.0% | 4,624 / 4,562 / 3,277 |
| Fan-out (rows/s) | 1 | 294.8 (243.6..296.9) | 261.1 (259.9..271.9) | 345.7 (345.5..358.8) | +32.4% | +17.3% | 2,813 / 3,281 / 2,070 |
| Fan-out (rows/s) | 16 | 208.5 (193.1..217.1) | 171.9 (169.7..172.9) | 270.9 (267.6..271.3) | +57.6% | +29.9% | 4,258 / 5,234 / 2,891 |
| Fan-out (rows/s) | 64 | 148.6 (133.7..156.9) | 116.9 (115.0..118.0) | 188.5 (170.6..190.3) | +61.1% | +26.8% | 6,016 / 7,852 / 3,906 |
| 2 MiB bulk read, Rust worker (reads/s) | 1 | 49.3 (48.8..52.7) | 36.9 (36.0..38.0) | 56.8 (39.2..57.5) | +53.8% | +15.1% | 24,583 / 29,583 / 17,917 |
| 2 MiB bulk read, Bun worker (reads/s) | 1 | 50.7 (49.9..51.0) | 39.3 (35.9..39.5) | 45.5 (44.3..54.5) | +15.8% | -10.3% | 27,500 / 31,250 / 27,083 |
| WebSocket ping (pongs/s), control | 1 | 27,054.4 (24,460.6..27,498.4) | 28,413.0 (28,046.4..29,067.6) | 28,955.8 (28,118.2..29,543.0) | +1.9% | +7.0% | 23 / 22 / 21 |
| WebSocket ping (pongs/s), control | 16 | 56,182.4 (52,388.0..56,436.0) | 52,184.2 (51,704.2..52,971.6) | 53,869.0 (52,841.8..54,529.4) | +3.2% | -4.1% | 18 / 19 / 19 |
| WebSocket ping (pongs/s), control | 64 | 51,432.4 (47,387.4..52,323.4) | 50,557.6 (50,131.8..50,607.8) | 51,272.0 (51,258.6..52,817.2) | +1.4% | -0.3% | 20 / 20 / 19 |
| Settings read (req/s), control | 1 | 1,020.3 (980.4..1,036.7) | 2,029.8 (1,784.9..2,037.0) | 2,033.4 (1,881.5..2,078.2) | +0.2% | +99.3% | 1,406 / 469 / 430 |

| Long-chat operation | Bun | Native base | Native merged | Merged vs. base |
| --- | ---: | ---: | ---: | ---: |
| Reload 10,000 rows, p50 (ms) | 692.03 (689.57..1,557.52) | 742.59 (708.10..748.67) | 635.99 (586.71..703.47) | -14.4% |
| Reload 10,000 rows, CPU per operation (ms) | 266.67 (264.17..295.83) | 251.67 (250.00..257.50) | 215.83 (213.33..215.83) | -14.2% |
| Fork 10,000 rows, p50 (ms) | 514.14 (466.23..929.60) | 487.11 (473.92..493.03) | 458.71 (451.76..470.67) | -5.8% |
| Fork 10,000 rows, CPU per operation (ms) | 147.50 (142.50..160.83) | 134.17 (133.33..138.33) | 108.33 (107.50..110.00) | -19.3% |

Every merged round beat every base round on pages, the chat list, fan-out at each socket count, both bulk reads, and Reload and Fork wall time and CPU, so each targeted gain held after the merge. Against the branches' own measurements, the long-chat and bulk-read gains were larger here (Reload CPU -14% against -7.2%, Fork CPU -19% against -4.9%, all-Rust bulk p50 -35% against -20%) and the other gains similar (fan-out +32 to +61% against +47 to +62%, pages +9 to +13% against +11 to +14%, chat list +38% against +29%). Fan-out to 64 sockets halved its CPU per row. Against Bun, the merged build leads on fan-out, the chat list, Reload and Fork, and still trails on pages, by 5 to 6%. The control rows moved by 3.2% or less; their ranges overlap except for 64-socket ping (+1.4%).

The all-Rust bulk read ran at 39.2 reads/s in its first round and at 56.8 and 57.5 in the other two. Its median p50 was 17.22 ms against 26.60 for base and 19.34 for the Bun controller with the same worker, so at the median the native controller no longer trails Bun on this row. With a Bun worker the merged controller beat base in every round but still trails the Bun controller (21.42 against 19.01 ms p50).

During Reload, both native builds logged event-loop stalls of 252 to 457 ms in `ledger view discard` with the transcript commit fanout, or in `ledger staging batch`: 12 stall lines across the three merged rounds and 9 for base. Merged also logged one 272 ms stall in the export that verifies the forks after the Fork sample. The largest probe round trip during Reload was 379 ms for merged, 462 ms for base and 656 ms for Bun.

## Fan-out, Paging and Chat-list Lift (2026-12-02, 8 vCPUs)

Targets from the lift candidate below: fan-out to 1, 16 and 64 sockets, newest and deep transcript pages at 16 clients, and the 1,000-chat list at one client. Base is `4399d3633`; the changes are the perf-1 commits that follow it. Both native builds use the `dist` profile.

### Method

- Intel Xeon E3-1270 v6, 8 available cores, Linux 6.8.0-142-generic, Bun 1.4.3, rustc 1.99.1 (58cf8f9c3 2026-10-13).
- A focused driver (not committed) reused this driver's pieces: `startServer`, the seeded workspaces (10 chats with an identical 10,000-row ledger; 1,000 chats), and `garcon-bench` for HTTP with the same 5 s windows after 2 s of warm-up. Fan-out is the driver's operation: one writer appends a notice row through `POST /api/v1/chats/rows` and waits until every subscribed socket has received its `chat-messages` event, 256 times. It runs on the seeded 10,000-row chat rather than the reloaded long chat. In the final run, 513 notice rows are appended before fan-out, as in the driver, where fan-out follows the 513-row append workload; every idle fan-out reads resend candidates back through those rows.
- Rates are operations per second over the whole window. CPU/op is user plus system time of the server process tree divided by operations; it includes kernel time for socket writes.
- Configurations rotate per round; each row is the median of three rounds with the observed range.
- The host was shared with another optimization session. Every build and run held a machine-wide lock, but processes outside it (orphaned `opencode serve` children of other sessions' suites, about 30 GiB resident and swapped) raised the load during parts of the session. Start 1-minute load averages are listed per row. The first round of the new build ran while the load rose from 6.0 to 13.3; its results are the low ends of the new build's ranges, and each median is the lower of the other two rounds.

### Final Comparison

Final code; fan-out after 513 appended notice rows.

| Workload | Clients | Bun | Native base | Native new | New vs. Bun | New vs. base | Start loads (Bun / base / new) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Transcript page, newest (req/s) | 16 | 2,805.0 (2,354.0..2,826.6) | 2,287.4 (2,143.8..2,313.8) | 2,538.0 (1,368.4..2,566.4) | -9.5% | +11.0% | 8.2, 4.1, 2.3 / 5.7, 9.3, 2.0 / 6.0, 5.9, 3.2 |
| Transcript page, deep (req/s) | 16 | 2,755.2 (2,263.8..2,755.8) | 2,231.6 (2,077.2..2,273.8) | 2,532.8 (1,244.0..2,556.4) | -8.1% | +13.5% | 7.3, 3.6, 2.3 / 5.5, 8.5, 1.9 / 6.5, 5.5, 3.0 |
| Fan-out (rows/s) | 1 | 284.7 (248.0..286.0) | 239.6 (215.4..246.0) | 351.5 (119.7..367.7) | +23.5% | +46.7% | 7.3, 3.6, 2.3 / 5.4, 8.5, 1.8 / 6.9, 5.5, 3.0 |
| Fan-out (rows/s) | 16 | 194.2 (183.7..205.1) | 159.0 (157.3..167.6) | 257.6 (95.7..265.6) | +32.6% | +62.0% | 7.0, 3.6, 2.3 / 5.4, 8.5, 1.8 / 13.3, 5.5, 3.0 |
| Fan-out (rows/s) | 64 | 152.9 (133.9..153.1) | 114.4 (105.8..115.0) | 177.2 (146.7..186.8) | +15.9% | +54.9% | 7.0, 3.7, 2.2 / 5.2, 8.0, 1.9 / 12.5, 5.2, 2.9 |
| Chat list, 1,000 chats, gzip (req/s) | 1 | 252.0 (216.8..254.2) | 222.6 (177.8..227.2) | 286.4 (285.8..289.6) | +13.7% | +28.7% | 6.2, 3.3, 2.2 / 4.8, 7.1, 1.6 / 10.9, 4.7, 2.6 |

| Workload | Clients | Bun CPU/op (us) | Base CPU/op (us) | New CPU/op (us) |
| --- | ---: | ---: | ---: | ---: |
| Transcript page, newest | 16 | 380 | 437 | 394 |
| Transcript page, deep | 16 | 377 | 447 | 396 |
| Fan-out | 1 | 3,164 | 3,438 | 2,266 |
| Fan-out | 16 | 4,375 | 5,313 | 3,047 |
| Fan-out | 64 | 6,172 | 7,930 | 4,063 |
| Chat list, 1,000 chats | 1 | 4,351 | 4,376 | 3,387 |

With the prefilled rows, base native trailed Bun at every socket count (by 16%, 18% and 25%), as in the lift-candidate table; the new build led at every count. Paging gained 11 to 14% over base and still trails Bun by 8 to 10%. At 16 clients Bun's process tree used about 1.06 CPU-seconds per second, while the native controller's work stays on its one core thread (ADR-017), so the remaining gap is CPU per request on that thread. The chat list led Bun by 14%.

### Steps

Each run compares Bun, base and the build at that step, 3 rounds each, without the prefilled rows.

| Step | Run start loads | Measured change against base in the same run |
| --- | --- | --- |
| Shared broadcast deflate | 5.8 to 9.2 | Fan-out to 64 sockets 155.3 to 183.0 rows/s, CPU/op 5,664 to 3,789 us; to 16 sockets 259.4 to 295.6 |
| Plus registry borrow for the chat list, cached resend statements, notice detail without a copy | 1.6 to 5.3 | Chat list 225.0 to 289.0 req/s; pages 2,278.0 to 2,318.8; fan-out to 64 sockets 157.7 to 230.4 |
| Plus leaf-skipping normalize and drop, owned page projection | 1.4 to 2.3 | Pages 2,312.2 to 2,449.0 (Bun 2,824.2); chat list 228.8 to 297.6; fan-out to 64 sockets 151.8 to 222.3 |
| Plus text reader without per-string UTF-8 checks, bracket-count depth bound, cached escape finder | 19.9 to 40.0 (A/B against the previous step, pages only) | Pages 2,418.6 to 2,493.0 newest and 2,410.4 to 2,430.0 deep, a small difference at that load. An interleaved reader benchmark of the two pipelines (start load 17.8) measured 748 to 602 ns per stored assistant row (paired ratio 0.794, range 0.758 to 0.931 over 15 pairs) and 1,822 to 1,509 ns per stored notice row (0.840, 0.781 to 0.877) |

### What Changed

- **Fan-out:** Each browser socket compressed every published message with its own deflate state and reset it afterwards; with the 388-byte `chat-messages` event the instrumented base spent 41 us per socket in that send. Every browser socket negotiates the same permessage-deflate parameters without server context takeover, so publication now deflates a message once and stages the encoded frame on each such socket after any control frames the codec owes. Sockets without compression keep the per-socket path. Frames inflate to the same text; their bytes can differ from a socket's own because the codec's output depends on its buffer history. Backpressure still counts encoded bytes per socket.
- **Resend scan:** An idle fan-out reads resend candidates backwards through every notice since the last provider row, as the original does. A notice detail was copied and normalized before being parsed into its typed form; it is now parsed from the already normalized payload. The resend statements are cached like the ledger's other statements.
- **Pages:** Stored rows are parsed with less per-row work (normalization and release skip scalar values instead of queueing them; text is read without the byte reader's UTF-8 recheck; the depth check counts brackets when that bound is below serde's recursion limit). A page read moves provider messages into the response instead of copying them.
- **Chat list:** The route projected entries from a full copy of every registry entry; it now borrows the registry while projecting.

### Scope Checks

- No payload, status or ordering change: parity replay passed 13,414 of 13,414 cases and 129 of 129 disk snapshots against the release build.
- The page gap is not closed. In an instrumented build, reading the 100 stored rows (the SQLite query and parsing each row into a JSON tree before typed validation) took about 230 of the route's 354 us per request.
- `deflates_a_broadcast_once_for_every_subscriber_that_negotiated_compression` fails if publication returns to one compression per socket.

## Long-chat and Bulk-read Lift (2026-12-02, 8 vCPUs)

Targets the rows of the lift candidate where native trailed Bun: Reload and Fork of a 10,000-row chat, and the 2 MiB bulk file read through a remote worker. Before and after are `dist` builds of `4399d3633` and of this change, measured in the same session on a different host from the lift candidate, so the absolute numbers are not comparable with the sections below.

### Method

- Host: Intel Xeon E3-1270 v6 (4 cores, 8 threads), Linux 6.8.0-142-generic, overlay root filesystem, Bun 1.4.3, rustc 1.99.1 (58cf8f9c3 2026-10-13), `dist` profile for both native builds.
- The workloads are those of `parity/src/benchmark-workloads.ts`, run by a focused copy of that driver so only these rows run: the same 10,000-row Direct fixture with 12 sequential Reload and Fork operations after one warm-up, and 24 sequential 2 MiB identity-encoded `files/text` reads through a controller-dials worker after one warm-up. Base, after and the Bun original rotate in each of three rounds. CPU per operation is user plus system time of the process trees over the measured operations, from `/proc` ticks; for the bulk read it is reported for the controller and the worker separately.
- The host was shared: every build and benchmark ran under a machine-wide lock, but unrelated work outside the lock kept the load high. 1-minute load averages are given with each table. Medians are of the three per-round p50s; the range is the lowest and highest round.
- On this host SQLite inserts and deletes are disk-bound: a long-chat operation took 0.5 to 3.7 s of wall time against 0.2 s on the lift host, with large run-to-run spread. bun:sqlite 3.53.4 and the bundled SQLite 3.54.1 took the same time for the 10,000-row staging inserts and bounded deletes when run alone (inserts 225 to 360 ms and 255 to 400 ms, deletes 190 to 690 ms on both), so the native gap is not in SQLite. CPU per operation is the primary measure for the long-chat rows here; wall time is listed but mostly measures the disk.

### Where the Time Went

A temporary instrumented `release` build (removed before commit) split the native work by phase over one round. Reload, main-thread CPU per operation: reading and decoding the current 10,000 rows 41 ms, loading the Direct native session 31 ms of a 43 ms import, staging the replacement 100 ms (of 448 ms wall), and the chat-list preview fold over the new view 77 ms (of 310 ms wall, interleaved with the bounded deletion of the replaced view, which the reply waits behind). Fork: reading and decoding 45 ms, seeding the target 109 ms. Per 10,000 staged rows, re-parsing every stored payload to validate it cost 22 to 27 ms.

For the bulk read, controller CPU per 2 MiB file was spread over AES-256-GCM decryption of the 86 Noise records (2.14 to 2.24 ms with the RustCrypto `aes-gcm` crate), counting the UTF-16 length of the 2.8 MB base64 field one character at a time (1.41 to 1.45 ms), a lossy UTF-8 copy of the file (1.27 ms), base64 decoding (1.65 ms), parsing the reply frame (0.84 ms), copying the reply value out of the parsed frame (0.20 to 0.23 ms), and serializing the HTTP reply (0.79 ms).

### Changes

- `garcon_js::utf16::len` counts UTF-8 lead bytes in vectorizable chunks: 1.43 to 0.30 ms for 2.8 MB, 1.63 to 0.26 ms for 10,000 strings of 280 bytes. `utf16::cmp` compares bytes and corrects only a four-byte lead against EE or EF. Both are checked against `encode_utf16` on every pair of a boundary corpus.
- Staging (Reload, Fork, seeding) validates each batch from the payload tree it just encoded instead of parsing the stored text again; appends still return rows decoded from the text. 10,000 rows: 22 to 27 ms to 7.5 to 9.1 ms. A test checks that both accept and refuse the same drafts with the same error.
- The replacement preview fold consumes the rows instead of cloning each message and builds the last-message preview once: 4.3 to 4.6 ms to 1.5 to 2.4 ms per 10,000 messages. Stable JSON sorts borrowed entries instead of copying keys and looking them up again: 11.8 to 12.3 ms to 9.1 to 11.0 ms per 10,000 rows.
- The Noise cipher uses ring's AES-256-GCM, expanded once per cipher state and wiped on drop, instead of the `aes-gcm` crate: 2.14 to 0.70 ms to decrypt the 86 records. The wire format is unchanged; the link's recorded vectors and interop tests pass.
- The RPC reply value moves out of the parsed frame instead of being copied, and `files/text` takes valid UTF-8 without a lossy copy (in process: 1.92 to 0.00 ms).

### Results

Long-chat operations, start 1-minute load 10.19, end 2.51:

| Row | Base | After | Bun original |
| --- | ---: | ---: | ---: |
| Reload 10,000 rows, CPU per operation (ms) | 335.83 (335.00 to 349.17) | 311.67 (300.83 to 312.50) | 376.67 (371.67 to 384.17) |
| Reload 10,000 rows, p50 (ms) | 753.46 (750.16 to 2,624.40) | 801.57 (720.63 to 822.19) | 851.33 (786.27 to 897.33) |
| Fork 10,000 rows, CPU per operation (ms) | 202.50 (177.50 to 210.00) | 192.50 (190.00 to 194.17) | 253.33 (250.00 to 262.50) |
| Fork 10,000 rows, p50 (ms) | 634.26 (587.95 to 663.60) | 538.74 (496.72 to 545.21) | 557.95 (546.41 to 566.60) |

Reload CPU fell 7.2%, below the base in every round; its wall time is within the disk noise (one base round ran at load 10.6 and is the 2,624 ms outlier). Fork CPU fell 4.9% at the median but the rounds overlap; its wall p50 was lower in every round. Bun's CPU includes its JIT and garbage collector threads, so CPU is not a like-for-like latency comparison between the stacks. Whether the lift candidate's wall-time gap closes needs a host with fast storage.

2 MiB bulk read, controller dials, start 1-minute load 25.10, end 13.92:

| Configuration | Base p50 (ms) | After p50 (ms) | Base MB/s | After MB/s | Controller CPU per read (ms), base / after | Worker CPU per read (ms), base / after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Rust controller + Rust worker | 28.27 (27.88 to 31.31) | 22.60 (19.10 to 22.93) | 71.2 (66.4 to 71.7) | 90.5 (90.4 to 105.4) | 19.17 / 12.92 | 13.33 / 11.25 |
| Rust controller + Bun worker | 26.11 (22.41 to 27.41) | 21.85 (21.66 to 23.58) | 78.6 (73.7 to 90.6) | 92.7 (87.5 to 94.3) | 18.75 / 13.75 | 14.17 / 14.17 |
| Bun controller + Rust worker (after) | 20.23 (19.28 to 21.91) | | 99.0 (95.2 to 100.6) | | 15.00 | 11.25 |
| Bun controller + Bun worker | 20.83 (20.10 to 21.55) | | 97.2 (91.1 to 102.7) | | 15.83 | 13.75 |

Every after round of the all-Rust pairing was faster than every base round: p50 20% lower, throughput 27% higher at the median, controller CPU 33% lower and worker CPU 16% lower. With the Bun worker the median p50 fell 16%, though the fastest base round overlaps the after rounds. The native controller now uses less CPU per read than the Bun controller, but its p50 still trails it by 2.4 ms (12%) with the Rust worker and 1.0 ms (5%) with the Bun worker on this host.

### Tried Without Effect

- Dropping shallow JSON trees in place instead of through the iterative work list: 5.5 to 8.4 ms against 3.0 to 8.1 ms per 10,000 payloads, no difference; reverted.
- Not changed after measuring: base64 decoding (1.65 ms per read), the Direct session's date round-trip check (4.8 to 5.1 ms per 10,000 records), and SQLite itself (same as bun:sqlite above).

`staging_validation_is_cheaper_than_decoding_the_stored_text` (ignored; run with `--ignored`) fails if staging validation goes back to parsing the stored text.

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
