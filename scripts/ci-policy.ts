export const CHECK_IDS = [
  'web', 'lightpanda', 'chromium', 'webkit', 'acceptance', 'server_matrix', 'search_scale', 'live_providers',
  'rust_tests', 'rust_lint', 'linux_dist', 'darwin_dist', 'macos_smoke', 'windows_smoke',
] as const;
export type CheckId = (typeof CHECK_IDS)[number];

export const INTEGRATION_CHECKS: readonly CheckId[] = [
  'lightpanda', 'chromium', 'webkit', 'acceptance', 'server_matrix', 'search_scale', 'live_providers',
];

export interface ClassRule {
  readonly checks: readonly CheckId[];
  readonly reason: string;
}

export interface PathRule {
  readonly glob: string;
  readonly class: ChangeClass;
}

const everything: readonly CheckId[] = CHECK_IDS;
const everythingButDarwin: readonly CheckId[] = everything.filter(check => check !== 'darwin_dist');
const sourceFiles = '{js,mjs,cjs,ts,tsx}';

export const CLASSES = {
  'prose': { checks: [], reason: 'documentation that no gated check reads' },
  'site': { checks: [], reason: 'documentation site, checked by its own workflow' },
  'native': { checks: [], reason: 'native shell, built by its own workflow' },
  'own-workflow': { checks: [], reason: 'covered by a workflow outside this plan' },
  'bombadil': { checks: [], reason: 'Bombadil exploration, run nightly' },
  'script-tests': { checks: [], reason: 'script unit tests and maintainer tools, covered by the server tests' },
  'web': { checks: ['web', 'lightpanda', 'chromium', 'webkit', 'acceptance', 'search_scale'], reason: 'shipped web app' },
  'web-tests': { checks: ['web'], reason: 'web unit tests' },
  'web-tooling': { checks: ['web'], reason: 'configuration of the web unused-code check' },
  'knip': { checks: ['web'], reason: 'input of the web unused-code check' },
  'lightpanda-tests': { checks: ['lightpanda'], reason: 'Lightpanda E2E tests' },
  'chromium-tests': { checks: ['chromium'], reason: 'Chromium E2E tests' },
  'chromium-input': { checks: ['chromium'], reason: 'read by the Chromium lane' },
  'webkit-tests': { checks: ['webkit'], reason: 'WebKit E2E tests' },
  'acceptance-harness': { checks: ['acceptance'], reason: 'UI acceptance harness' },
  'search-suite': { checks: ['search_scale'], reason: 'transcript search scale suite' },
  'live-suite': { checks: ['live_providers'], reason: 'live provider suites' },
  'windows-suite': { checks: ['windows_smoke'], reason: 'Windows executor CLI tests' },
  'server-input': { checks: ['server_matrix'], reason: 'read by the server lanes' },
  'gh-fixture': {
    checks: ['server_matrix', 'lightpanda', 'chromium', 'acceptance', 'linux_dist'],
    reason: 'fake gh CLI shared by server, browser, acceptance and replay tests',
  },
  'server-suite': {
    checks: ['server_matrix', 'rust_tests'],
    reason: 'server integration suite',
  },
  'browser-harness': {
    checks: ['lightpanda', 'chromium', 'webkit', 'acceptance'],
    reason: 'helpers used only by browser tests',
  },
  'integration-harness': {
    checks: [
      'server_matrix', 'lightpanda', 'search_scale', 'chromium', 'webkit', 'acceptance', 'live_providers',
      'rust_tests', 'linux_dist', 'windows_smoke', 'macos_smoke',
    ],
    reason: 'shared integration harness',
  },
  'distribution': { checks: ['linux_dist'], reason: 'run by the Linux distribution build' },
  'rust-input': { checks: ['rust_tests'], reason: 'read by Rust tests' },
  'macos': { checks: ['darwin_dist'], reason: 'macOS-specific Rust' },
  'rust-tests': {
    checks: ['rust_tests', 'rust_lint', 'macos_smoke', 'windows_smoke'],
    reason: 'Rust test targets',
  },
  'rust': { checks: everythingButDarwin, reason: 'Rust sources and their inputs' },
  'contract': { checks: everythingButDarwin, reason: 'shared contract' },
  'packaging': { checks: everything, reason: 'build and packaging input' },
  'ci': { checks: everything, reason: 'workflow or planner file' },
  'script': { checks: everything, reason: 'script without a lane analysis' },
  'unknown': { checks: everything, reason: 'no classification rule matched' },
} satisfies Record<string, ClassRule>;

export type ChangeClass = keyof typeof CLASSES;

const workflowsOutsidePlan = [
  'bombadil', 'code-health', 'docker-publish', 'docs', 'native-app', 'native-clips', 'rerun-unassigned-jobs', 'rust-coverage',
  'rust-property-exploration', 'search-endurance', 'server-tests', 'storage-decision-gate', 'web-coverage',
];

const browserHelpers = [
  'accepted-response-loss', 'browser-errors', 'chat-list-fixture', 'chromium-fixture', 'chromium-workspace', 'color-contrast',
  'composer-actions', 'dialog-resize', 'e2e-fixture', 'executor-ui', 'fixture-setup', 'library-prompt', 'lightpanda-preambles',
  'lightpanda-virtual-scroll', 'lightpanda-workspace-geometry', 'local-settings-seed', 'local-terminal-fonts', 'preamble-dialog',
  'spa-driver', 'terminal-appearance', 'transcript-cache-seed', 'typography', 'viewport-fit', 'web-browser-bundle',
  'web-build-gate', 'workflow-browser', 'workflow-browser-scenarios', 'workspace-titlebar-scenarios', 'workspace-window-add-action',
];

const maintainerTools = [
  'ci-report', 'protocol-review-gate', 'refresh-suite-durations', 'repository-layout-checks', 'rerun-unassigned-jobs',
  'rust-coverage-summary', 'source-comment-checks', 'translation-review-gate',
];

export const PATH_RULES: readonly PathRule[] = [
  { glob: `.github/workflows/{${workflowsOutsidePlan.join(',')}}.yml`, class: 'own-workflow' },
  { glob: '.github/pull_request_template.md', class: 'prose' },
  { glob: '.github/**', class: 'ci' },
  { glob: `scripts/{${maintainerTools.join(',')}}.ts`, class: 'script-tests' },
  { glob: 'scripts/ci-*.ts', class: 'ci' },
  { glob: 'scripts/acceptance-*.ts', class: 'acceptance-harness' },
  { glob: 'scripts/{suite-durations.json,suite-shards.ts,run-test-files.js}', class: 'server-input' },

  { glob: 'docs/{garcon_workflow.pyi,garcon-script-preambles.md,transcript-ledger-v5-cts.md}', class: 'rust-input' },
  { glob: 'docs/website/**', class: 'site' },
  { glob: '{THIRD_PARTY_NOTICES.txt,docs/garcon_script.pyi,parity/replay-report-native.md}', class: 'rust' },
  { glob: 'crates/*/Cargo.toml', class: 'packaging' },
  { glob: 'crates/**/build.rs', class: 'packaging' },

  { glob: 'crates/garcon-cli/tests/support/**', class: 'rust' },
  { glob: 'crates/*/tests/**', class: 'rust-tests' },
  { glob: 'crates/**', class: 'rust' },

  { glob: '{package.json,bun.lock,bunfig.toml,Cargo.toml,Cargo.lock,rust-toolchain.toml,clippy.toml,deny.toml}', class: 'packaging' },
  { glob: '{.cargo,patches}/**', class: 'packaging' },
  { glob: '{LICENSE,.gitattributes,.gitignore,install.sh}', class: 'packaging' },
  { glob: '{.dockerignore,Dockerfile,docker-compose*.yml}', class: 'own-workflow' },
  { glob: 'native/package.json', class: 'packaging' },
  { glob: 'scripts/install-{antigravity,fx}-cli.ts', class: 'server-input' },
  { glob: 'scripts/install-playwright-browser.sh', class: 'browser-harness' },
  { glob: 'scripts/{build,smoke,release,install}-*', class: 'packaging' },

  { glob: 'parity/**', class: 'rust' },
  { glob: 'contract/**', class: 'contract' },
  { glob: 'native/src-tauri/Cargo.toml', class: 'rust' },
  { glob: 'native/**', class: 'native' },

  { glob: 'web/src/**/*.{test,spec}.{ts,js}', class: 'web-tests' },
  { glob: 'web/src/**/__tests__/**', class: 'web-tests' },
  { glob: 'web/src/test/app/**', class: 'web' },
  { glob: 'web/src/test/**', class: 'web-tests' },
  { glob: 'web/**', class: 'web' },

  { glob: 'integration-tests/**/*.md', class: 'prose' },
  { glob: 'integration-tests/tests/chromium/**', class: 'chromium-tests' },
  { glob: 'integration-tests/tests/webkit/**', class: 'webkit-tests' },
  { glob: 'integration-tests/tests/e2e/**', class: 'lightpanda-tests' },
  { glob: 'integration-tests/{acceptance,tests/acceptance}/**', class: 'acceptance-harness' },
  { glob: 'integration-tests/{bombadil,tests/bombadil}/**', class: 'bombadil' },
  { glob: 'integration-tests/support/bombadil-fixture.ts', class: 'bombadil' },
  { glob: 'integration-tests/tests/{server,sacs}/**', class: 'server-suite' },
  { glob: 'integration-tests/tests/search-gate/**', class: 'search-suite' },
  { glob: 'integration-tests/tests/live/**', class: 'live-suite' },
  { glob: 'integration-tests/tests/windows/**', class: 'windows-suite' },
  { glob: `integration-tests/support/{${browserHelpers.join(',')}}.ts`, class: 'browser-harness' },
  { glob: 'integration-tests/fixtures/{canvas-provider,chat-feed-app-switch}/**', class: 'browser-harness' },
  { glob: 'integration-tests/**', class: 'integration-harness' },

  { glob: 'scripts/__tests__/**', class: 'script-tests' },
  { glob: 'scripts/**', class: 'script' },

  { glob: 'knip.ts', class: 'web-tooling' },
  { glob: '*.md', class: 'prose' },
  { glob: 'screenshots/**', class: 'prose' },
  { glob: 'docs/**/*.md', class: 'prose' },
  { glob: 'docs/{brand,screenshots,qa,font-optimization}/**', class: 'prose' },
  { glob: 'docs/rust/research/fixtures/number-to-string.jsonl', class: 'prose' },
];

export const ADDING_RULES: readonly PathRule[] = [
  { glob: `{scripts,parity,integration-tests,crates}/**/*.${sourceFiles}`, class: 'knip' },
  { glob: `native/{scripts,tests,src}/**/*.${sourceFiles}`, class: 'knip' },
  { glob: 'crates/*/tests/**/*.rs', class: 'knip' },
  { glob: 'crates/**/{macos,darwin}*.rs', class: 'macos' },
  { glob: 'crates/**/{macos,darwin}/**', class: 'macos' },
  { glob: 'integration-tests/tests/server/{executor-cli-ipc-pairing,executor-cli-ipc-restart,workspace-writes-shutdown}.test.ts', class: 'windows-suite' },
  { glob: 'integration-tests/tests/server/executor-{cli-ipc-restart,rpc-continuity,restart}.test.ts', class: 'distribution' },
  { glob: 'integration-tests/tests/server/executor-*-reconnect.test.ts', class: 'distribution' },
  { glob: 'integration-tests/tests/server/executor-scripted-worker-replacement.test.ts', class: 'distribution' },
  { glob: 'integration-tests/tests/server/{remote-provider-credential-release,standalone-remote-capabilities}.test.ts', class: 'distribution' },
  { glob: 'integration-tests/tests/server/{support-contract,claude-scripted-interrupt}.test.ts', class: 'distribution' },
  { glob: 'crates/{garcon-cli,garcon-eval-client}/tests/**', class: 'distribution' },
  { glob: 'native/{scripts/distribution.js,src-tauri/Cargo.lock,src-tauri/tauri.conf.json}', class: 'distribution' },
  { glob: 'scripts/install-{antigravity,fx}-cli.ts', class: 'rust-input' },
  { glob: 'scripts/{suite-durations.json,suite-shards.ts,run-test-files.js}', class: 'browser-harness' },
  { glob: 'web/src/lib/workflows/simulation/workflow-presets.ts', class: 'server-input' },
  { glob: 'crates/garcon-http/tests/cases/json-boundary/**', class: 'server-input' },
  { glob: 'crates/garcon-runtime/tests/fixtures/fake-gh.js', class: 'gh-fixture' },
  { glob: 'web/**/__tests__/*-{contrast,font}-fixture.ts', class: 'chromium-input' },
  { glob: 'native/{src/**,scripts/launcher-icon.js}', class: 'chromium-input' },
];

export const MACOS_CONTENT = {
  glob: 'crates/**/*.rs',
  markers: [
    '"(macos|darwin|apple)"',
    'apple-darwin',
  ],
} as const;

export const SCENARIO_LIMIT = 6;

export const CI_ONLY: Partial<Record<CheckId, string>> = {
  live_providers: 'requires provider credentials',
  darwin_dist: 'requires Apple Silicon',
  macos_smoke: 'requires a macOS runner',
  windows_smoke: 'requires a Windows runner',
};

export const SERVER_CHECKS = [
  'bun run typecheck:server',
  'bun run --cwd integration-tests typecheck',
  'bun run test:server',
];

export const REVIEW_GATES = ['bun scripts/protocol-review-gate.ts', 'bun scripts/translation-review-gate.ts'];

export const WEB_BUILD = 'bun run build';

const backends = ['local', 'remote-controller-dials', 'remote-executor-dials'];
export const BUILD_PROBE = 'cargo build --locked --release -p garcon-cli --example ipc-restart-probe';
export const PROBE_ENV = 'GARCON_TEST_RUST_CLI_PROBE="$PWD/target/release/examples/ipc-restart-probe"';
export const WORKER_ENV = 'GARCON_TEST_RUST_EXECUTOR_BINARY="$PWD/target/ci-test/garcon-executor"';
export const SERVER_TOOLS = [
  { name: 'ANTIGRAVITY_BIN', script: 'scripts/install-antigravity-cli.ts' },
  { name: 'FX_BIN', script: 'scripts/install-fx-cli.ts' },
].map(({ name, script }) => ({
  name, script, setup: `${name}="$(bun ${script})" && test -x "$${name}" && export ${name}`,
}));
export const PARITY_EXTRA = 'CI also runs two-account IPC, case ledger and storage fence accounting, and long renders.';

export const CHECK_COMMANDS: Record<CheckId, string[]> = {
  web: [
    'bun run --cwd web check:translations',
    'bun run --cwd web check',
    'bun run --cwd web lint',
    'bun run --cwd web check:unused',
    'bun run --cwd web test',
  ],
  lightpanda: [WEB_BUILD, BUILD_PROBE, `${PROBE_ENV} bun run test:integration:e2e`],
  chromium: [WEB_BUILD, 'bun run test:integration:chromium'],
  webkit: [WEB_BUILD, 'bun run test:integration:webkit'],
  acceptance: [WEB_BUILD, 'bun run acceptance --record'],
  server_matrix: [BUILD_PROBE, ...SERVER_TOOLS.map(tool => tool.setup), ...backends.map(
    backend => `${PROBE_ENV} GARCON_TEST_EXECUTION_BACKEND=${backend} bun run test:integration:server`,
  )],
  search_scale: ['bun run test:search-gate'],
  live_providers: ['bun run test:live'],
  rust_tests: [
    'bun run rust:test',
    'cargo build --locked --profile ci-test --workspace --bins --example workspace-shutdown-process --example ipc-restart-probe',
    `${WORKER_ENV} cargo test --locked --profile ci-test --test integration -- --include-ignored remote_client_interop`,
    'bun scripts/test-workspace-writes-shutdown.ts target/ci-test',
    'cargo build --locked --workspace --release',
    'cargo test --locked --release -p garcon-agent-codex --lib --test cases code_mode_command_parser',
    'bun test --max-concurrency=1 integration-tests/tests/server/codex-scripted-fork-projection-race.test.ts integration-tests/tests/server/remote-provider-credential-release.test.ts',
    ...backends.map(backend => `GARCON_TEST_EXECUTION_BACKEND=${backend} bun test --max-concurrency=1 integration-tests/tests/server/opencode-scripted-permission-limit.test.ts`),
  ],
  rust_lint: [
    'cargo fmt --all --check',
    'cargo machete --with-metadata',
    'cargo deny --locked check',
    'cargo clippy --locked --release --all-targets -- -D warnings',
    'cargo clippy --locked --release --target x86_64-pc-windows-gnu --all-targets -- -D warnings',
  ],
  linux_dist: [
    WEB_BUILD, 'bun run build-exe:compile', 'bun run build-exe:smoke',
    'bash scripts/build-linux.sh musl --executor-only',
    'bun parity/cli.ts replay --build dist/rust/bin/garcon-controller --report dist/replay-native.md',
    'diff -u parity/replay-report-native.md dist/replay-native.md',
  ],
  darwin_dist: ['bun run build', 'bash scripts/build-darwin.sh'],
  macos_smoke: ['cargo build --locked -p garcon-cli -p garcon-controller -p garcon-executor', 'bun scripts/smoke-rust-processes.js target/debug'],
  windows_smoke: ['cargo build --locked -p garcon-cli -p garcon-controller -p garcon-executor', 'bun scripts/smoke-rust-processes.js target/debug --cli-ipc'],
};

export const FAST = {
  maxTests: 6,
  maxFiles: 100,
  neighbours: new Map([
    ['scripts/ci-policy.ts', 'scripts/__tests__/ci-plan.test.ts'],
    ['integration-tests/acceptance/catalog.ts', 'scripts/__tests__/acceptance-catalog.test.ts'],
  ]),
  maxCrates: 2,
  webLint: 'bun run --cwd web eslint --no-warn-ignored --max-warnings=0',
  webCheck: 'bun run --cwd web check',
  webTest: 'bun run --cwd web test',
  serverCheck: 'bun run typecheck:server',
  integrationCheck: 'bun run --cwd integration-tests typecheck',
  siteCheck: 'bun run --cwd docs/website check',
  unitTest: 'bun test',
  prepare: 'bun scripts/prepare-integration-binaries.js',
  integrationTest: 'bun test --cwd integration-tests --max-concurrency=1 --timeout=120000',
  rustWorkspaceFormat: 'cargo fmt --all --check',
  rustWorkspaceCheck: 'cargo check --locked --workspace',
  rustFormat: 'cargo fmt --check -p',
  rustLint: 'cargo clippy --locked --all-targets -p',
  evalHost: 'cargo build --locked --profile dev -p garcon-monty-worker --example garcon-eval-test-host',
  rustTest: 'cargo test --locked -p',
} as const;
