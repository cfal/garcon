# Benchmarks

Bun original, release Rust native, and the default front door at the same source revision.

## Method

- `5a667d2ba7e7937906caa4e301bd5ae5f273b349`: crabbox-garcon-rs-build-r4-f5ff9f0c, Intel Core Processor (Skylake, IBRS, no TSX), 4 available cores, Linux 6.8.0-149-generic, Bun 1.4.3, rustc 1.99.1 (58cf8f9c3 2026-10-13).
- One server configuration runs at a time, in rotating order, with isolated directories, authentication enabled, and the production web build. HTTP and ping windows are 3 s after 1 s warm-up, with 3 repetitions.
- Clients share the host CPUs with the server. HTTP uses one persistent connection per client and drains the body. WebSocket clients send the next ping only after its matching application pong.
- CPU is user plus system time of the server process tree (including children reaped by their parents); sampled at the measurement boundaries in kernel ticks. RSS sums resident bytes across the tree and can count shared pages more than once.
- Assets: 1,831.1 KiB largest JS and 4.6 KiB CSS. Paging selects 100 rows at the tail and at ordinals 901 through 1,000 of an identical 10,000-row ledger.
- Native is launched with `GARCON_RS_CONTROLLER=native` and its fallback log must be empty. The default front door still launches the original; its fallback logging is enabled in this comparison.

## A. Process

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

## B. HTTP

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

## C. WebSocket Ping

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

## Stateful Workloads

- The Bun benchmark driver uses the integration-test HTTP/WebSocket client for stateful operations. It warms each workload with one concurrent round, then drives a fixed number of successful operations; JSON parsing and socket receipt are included in client latency. Wall time for throughput includes validation.
- The long-operation fixture uses a Direct chat rebuilt from 10,000 synthetic native rows. Reload, fork and export use that source; append and fan-out then grow it. Search waits for the index and a known hit before sampling.
- Fan-out has one writer and measures from the ledger timestamp assigned before append (millisecond resolution) to the last subscribed client observing the row. It includes the append and does not start at commit. Turn latency is from POST dispatch to receipt of the correlated terminal; a turn counts only if both POST and terminal succeeded.
- The remote controller and worker share the host and connect over loopback. CPU and resident memory include both process trees. File reads use identity encoding and wait for bulk readiness. The terminal workload issues 16 consecutive 1 MiB transfers, each gated on receipt of the complete preceding transfer. The unpaced 2 MiB pilot detached under native terminal backpressure and is not a comparable timing.

## B. Settings and Search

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

## C. WebSocket Fan-out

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

## D. Provider-free Turns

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

### Streaming Throughput

| Configuration | Model chunks/s | Durable assistant rows/s | Broadcast assistant rows/s | CPU/assistant row (us) |
| --- | ---: | ---: | ---: | ---: |
| Bun original | 78,539.79 | 26.18 | 26.18 | 38,333.33 |
| Rust native | 48,322.88 | 16.11 | 16.11 | 56,666.67 |
| Default front door | 79,323.20 | 26.44 | 26.44 | 40,000.00 |

The streaming workload sends 3,000 model text deltas per turn and checks the coalesced assistant row in the socket and ledger. The after-turn RSS snapshot is from the end of this streaming workload, not the 32-chat Direct short-turn workload. A p99 over fewer than 100 operations is the sample maximum.

## E. Long-chat Operations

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

## F. Long-chat Responsiveness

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

## G. Remote Executor, Controller Dials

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

## Scope Checks

- 207 HTTP/ping samples and 180 stateful/remote samples completed. The original and native each logged zero fallbacks in the core pass. The default front door logged 592,409, so its dynamic results are not native-controller results.
- The remote recheck replaced all Section G samples: all 27 completed batches contain both the controller and worker root PIDs at both accounting endpoints, and all nine native-controller batches passed the empty fallback log check after teardown.
- All three Rust-worker PTY attempts detached under backpressure with each controller (nine attempts total). Every failed attempt is recorded as an omission with its error. No partial PTY timings appear in any table.

## Why Static Serving Differs

The [default front door](https://github.com/cfal/garcon/blob/5a667d2ba/rust/garcon-server/src/main.rs#L79-L103) serves these assets before routing to Bun. It writes cached `Bytes` to a bare `TcpStream` and schedules connections across a multithreaded Tokio runtime. The [native controller](https://github.com/cfal/garcon/blob/5a667d2ba/rust/garcon-controller/src/server.rs#L145-L155) serves the same cacheable assets through its normal route dispatch and writes on the same current-thread runtime as controller work. Filesystem work can still use blocking threads; the native process is not limited to one thread overall. During 16-client large identity serving the native tree used 1.08 CPU cores, the front door 2.23, and Bun 1.18.

The [native socket wrapper](https://github.com/cfal/garcon/blob/5a667d2ba/rust/garcon-http/src/listener.rs#L287-L328) forwards scalar writes but not `is_write_vectored` or `poll_write_vectored`. Hyper 1.13 therefore flattens the response into a contiguous output buffer instead of queuing the cached body and headers separately. That copies the entire response on the native thread, including 1.79 MiB per identity response. Bun's [file-backed static path](https://github.com/cfal/garcon/blob/5a667d2ba/server/controller/routes/static.ts#L125-L137) avoids that particular copy. This explains a real extra cost, not all of the 730 versus 395 us/op gap: even the vectored front door spent 674 us/op, and no CPU profile isolated the remaining costs. For gzip, caching the compressed body avoids Bun's per-response compression, which is why the comparison reverses.

Forwarding the two vectored-write methods and refreshing the idle deadline after a successful vectored write is a small candidate fix. It would remove the identified copy, but neither its speedup nor its impact on socket idle and backpressure behavior was tested here. Moving static serving off the controller thread would be a separate change.

## Takeaways

- Clearly faster: native reached ready 16.6x faster (23.5 vs 389.2 ms), shut down 2.8x faster after load, and used 49% less idle RSS. Peak sampled RSS was 62% lower during turns (87 vs 228 MiB) and 63% lower during long-chat work (119 vs 325 MiB). At 16 clients, cached large gzip served 44x as many requests, auth status 62% more, and the 1,000-chat list 34% more. The tested indexed search was 2.1x as fast, though its run rates varied.
- Clearly slower: the 16-client large identity asset lost 50% of throughput. Settings read and write lost 58% and 51%; Direct starts lost 16% at one chat and 30% at 32. Native Reload took 382 vs 259 ms at p50; fork took 196 vs 152 ms. Fan-out to 64 subscribers fell from 126 to 81 rows/s. With the original and native controllers, the Rust worker read the 2 MiB file at 23 to 25 MB/s vs 55 to 71 MB/s with the Bun worker. Sustained terminal output with the Rust worker did not complete.
- No clear responsiveness win: Reload held a ping p99 of 22.88 vs 23.78 ms and fork 15.13 vs 17.07 ms (native vs original). Export finished faster at the median but its ping p99 was worse (14.34 vs 6.43 ms); append was similar (5.10 vs 6.00 ms). No operation logged an event-loop stall; the largest observed ping was 28.95 ms native and 36.69 ms original. Single-chat Shell, 1- and 64-client ping throughput, and transcript paging throughput were near ties; native paging p99s were lower. With the Bun worker, remote PTY throughput was also a near tie (41.0 vs 39.7 MB/s).
- Trust the large, repeated startup and memory differences most, and the direction of the big workload differences on this machine. Treat small percent changes and tail rankings as tentative: the driver, server and any worker shared four virtual cores, there were only three runs, and process/short batch p99s are effectively sample maxima. Loopback remote results are not WAN estimates, and the fake-model turn result does not include model inference time.

## Scope Checks

- Bun original: 0 fallback log entries.
- Rust native: 0 fallback log entries.
- Default front door: 592,409 fallback log entries.
