# End-to-end benchmarks

Run `bun integration-tests/bench/e2e-benchmark.ts` to measure user-level flows on the native controller. Unlike [BENCHMARKS.md](BENCHMARKS.md), which isolates single requests, these measure what a user waits for. The results below are historical port comparisons, not a current native baseline.

## Method

- The historical run used isolated fixtures with authentication, the production web build, and a deterministic scripted OpenAI-compatible provider. After one unmeasured warm-up, 15 iterations ran each flow against both controllers in alternating order.
- A chat turn is timed from the start or run request until the turn terminal arrives on the WebSocket. Page loads use a fresh Chromium context (cold) and then a reload in it (warm), and are timed until the assistant reply is visible; the other page metrics are the browser's navigation timing.

## Results

| Flow | Legacy median | Rust median | Change | Legacy p90 | Rust p90 |
| --- | ---: | ---: | ---: | ---: | ---: |
| new chat turn | 358.9 ms | 357.4 ms | -1.5 ms | 656.4 ms | 464.4 ms |
| follow-up turn | 79.0 ms | 72.4 ms | -6.6 ms | 93.2 ms | 89.7 ms |
| transcript fetch | 1.8 ms | 1.7 ms | -0.1 ms | 3.3 ms | 3.5 ms |
| cold load: reply visible | 1511.8 ms | 1486.3 ms | -25.5 ms | 1577.7 ms | 1568.1 ms |
| cold load: first byte | 3.9 ms | 4.4 ms | +0.5 ms | 12.2 ms | 8.0 ms |
| cold load: DOM content loaded | 267.2 ms | 278.7 ms | +11.5 ms | 289.0 ms | 323.2 ms |
| cold load: load event | 267.5 ms | 279.0 ms | +11.5 ms | 289.4 ms | 323.5 ms |
| cold load: requests | 188 | 188 |  | 188 | 188 |
| warm reload: reply visible | 679.5 ms | 678.8 ms | -0.7 ms | 1121.9 ms | 1101.0 ms |
| warm reload: first byte | 12.4 ms | 12.7 ms | +0.3 ms | 13.4 ms | 15.2 ms |
| warm reload: DOM content loaded | 156.5 ms | 171.6 ms | +15.1 ms | 170.4 ms | 185.2 ms |
| warm reload: load event | 159.7 ms | 172.8 ms | +13.1 ms | 173.2 ms | 188.0 ms |
| warm reload: requests | 187 | 187 |  | 188 | 188 |
