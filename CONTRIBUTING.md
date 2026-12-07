# Contributing

Thanks for contributing to Garcon.

## Before opening a pull request

- Fork the repository and create a feature branch from `main`.
- Keep changes focused and include tests for behavior changes.
- Run local validation:
  - `bun run check`
  - `bun run test`
  - `cargo run --release -p garcon-server -- --port 0` (with a timeout)

## Pull request guidelines

- Describe the problem and the behavioral change clearly.
- Link related issues when applicable.
- Add screenshots for UI changes.
- Ensure CI and required checks are green before requesting merge.

## Development setup

```bash
bun run setup
bun run setup:integration
bun run build
cargo run --release -p garcon-server
```

Bun installs dependencies, builds the web app, and runs the TypeScript tests and tooling. Server, provider, and CLI changes belong in `crates/`; [ADR-036](docs/rust/DECISIONS.md#adr-036-freeze-the-typescript-reference-and-end-differential-parity) freezes `legacy/` pending removal.

## Code quality expectations

- Keep modules focused and avoid cross-boundary coupling.
- Prefer explicit typed contracts for API and WebSocket payloads.
- Follow established Svelte 5 runes patterns in `web/`.
