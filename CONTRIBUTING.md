# Contributing

Thanks for contributing to Garcon.

## Before opening a pull request

- Fork the repository and create a feature branch from `main`.
- Keep changes focused and include tests for behavior changes.
- Run local validation:
  - `bun run check`
  - `bun run test`
  - `cargo run --release --manifest-path rust/Cargo.toml -p garcon-server -- --port 0` (with a timeout)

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
cargo run --release --manifest-path rust/Cargo.toml -p garcon-server
```

Bun installs dependencies, builds the web app, and runs the TypeScript tests and tooling; the server itself is the native binary. `bun run start:original` starts the TypeScript reference server for comparison work only.

## Code quality expectations

- Keep modules focused and avoid cross-boundary coupling.
- Prefer explicit typed contracts for API and WebSocket payloads.
- Follow established Svelte 5 runes patterns in `web/`.
