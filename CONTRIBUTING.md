# Contributing

Thanks for contributing to Garcon.

## Before opening a pull request

- Fork the repository and create a feature branch from `main`.
- Keep changes focused and include tests for behavior changes.
- Run local validation:
  - `bun run check`
  - `bun run test`
  - `cargo build --release -p garcon-controller -p garcon-executor`, then `target/release/garcon-controller --port 0` (with a timeout)

## Pull request guidelines

- Describe the problem and the behavioral change clearly.
- Link related issues when applicable.
- For visible changes, add or extend a [UI acceptance journey](integration-tests/README.md#ui-acceptance). Run `bun run acceptance --scenario <id> --record` and describe the expected result, current clip and remaining manual checks. For chat layout changes, include a rapid-switch verification note.
- Ensure CI and required checks are green before requesting merge.

## Development setup

```bash
bun run setup
bun run setup:integration
bun run build
cargo build --release -p garcon-controller -p garcon-executor
target/release/garcon-controller
```

Bun installs dependencies, builds the web app, and runs the TypeScript tests and tooling. The web build uses GNU tar or bsdtar to publish `garcon-web.tar` at the repository root. Keep `web/build/` for local build checks and browser comparisons. Server, provider, and CLI changes belong in `crates/`.

## Code quality expectations

- Keep modules focused and avoid cross-boundary coupling.
- Prefer explicit typed contracts for API and WebSocket payloads.
- Follow established Svelte 5 runes patterns in `web/`.
