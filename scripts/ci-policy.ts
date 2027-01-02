export const CHECK_IDS = [
  'web', 'lightpanda', 'chromium', 'webkit', 'acceptance', 'server_matrix', 'search_scale', 'live_providers',
  'rust_tests', 'rust_lint', 'linux_dist', 'darwin_dist', 'macos_smoke', 'windows_smoke',
] as const;
export type CheckId = (typeof CHECK_IDS)[number];

export const INTEGRATION_CHECKS: readonly CheckId[] = [
  'lightpanda', 'chromium', 'webkit', 'acceptance', 'server_matrix', 'search_scale', 'live_providers',
];

const everything: readonly CheckId[] = CHECK_IDS;

export const CLASSES = {
  'no-check': { checks: [], reason: 'needs no planned check' },
  'web': { checks: ['web', 'lightpanda', 'chromium', 'webkit', 'acceptance', 'search_scale'], reason: 'shipped web app' },
  'web-input': { checks: ['web'], reason: 'read by the web checks' },
  'lightpanda-tests': { checks: ['lightpanda'], reason: 'Lightpanda E2E tests' },
  'chromium-input': { checks: ['chromium'], reason: 'read by the Chromium lane' },
  'webkit-tests': { checks: ['webkit'], reason: 'WebKit E2E tests' },
  'acceptance-harness': { checks: ['acceptance'], reason: 'UI acceptance journeys' },
  'search-suite': { checks: ['search_scale'], reason: 'transcript search scale suite' },
  'live-suite': { checks: ['live_providers'], reason: 'live provider suites' },
  'windows-suite': { checks: ['windows_smoke'], reason: 'Windows executor CLI tests' },
  'server-input': { checks: ['server_matrix'], reason: 'read by the server lanes' },
  'server-suite': { checks: ['server_matrix', 'rust_tests'], reason: 'server integration suite' },
  'gh-fixture': {
    checks: ['server_matrix', 'lightpanda', 'chromium', 'acceptance', 'linux_dist'],
    reason: 'fake gh CLI shared by server, browser, acceptance and replay tests',
  },
  'browser-harness': { checks: ['lightpanda', 'chromium', 'webkit', 'acceptance'], reason: 'helpers used only by browser tests' },
  'integration-harness': {
    checks: everything.filter(check => !['web', 'rust_lint', 'darwin_dist'].includes(check)),
    reason: 'shared integration harness',
  },
  'distribution': { checks: ['linux_dist'], reason: 'run by the Linux distribution build' },
  'macos': { checks: ['darwin_dist'], reason: 'macOS-specific Rust' },
  'rust-input': { checks: ['rust_tests'], reason: 'read by Rust tests' },
  'rust-tests': { checks: ['rust_tests', 'rust_lint', 'macos_smoke', 'windows_smoke'], reason: 'Rust test targets' },
  'rust': { checks: everything.filter(check => check !== 'darwin_dist'), reason: 'Rust sources, the shared contract and their inputs' },
  'packaging': { checks: everything, reason: 'build and packaging input' },
  'ci': { checks: everything, reason: 'workflow, planner or shared script' },
  'unknown': { checks: everything, reason: 'no classification rule matched' },
} satisfies Record<string, { checks: readonly CheckId[]; reason: string }>;

export type ChangeClass = keyof typeof CLASSES;
type PathRule = readonly [glob: string, name: ChangeClass];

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

const shardTools = 'scripts/{suite-durations.json,suite-shards.ts,run-test-files.js}';

export const PATH_RULES: readonly PathRule[] = [
  [`.github/workflows/{${workflowsOutsidePlan.join(',')}}.yml`, 'no-check'],
  ['.github/pull_request_template.md', 'no-check'],
  ['.github/**', 'ci'],
  [`scripts/{${maintainerTools.join(',')}}.ts`, 'no-check'],
  ['scripts/acceptance-*.ts', 'acceptance-harness'],
  [shardTools, 'server-input'],
  ['scripts/install-{antigravity,fx}-cli.ts', 'server-input'],
  ['scripts/install-playwright-browser.sh', 'browser-harness'],
  ['scripts/{build,smoke,release,install}-*', 'packaging'],
  ['scripts/__tests__/**', 'no-check'],
  ['scripts/**', 'ci'],

  ['docs/{garcon_workflow.pyi,garcon-script-preambles.md,transcript-ledger-v5-cts.md}', 'rust-input'],
  ['{THIRD_PARTY_NOTICES.txt,docs/garcon_script.pyi}', 'rust'],
  ['parity/**', 'rust'],
  ['contract/**', 'rust'],
  ['crates/*/Cargo.toml', 'packaging'],
  ['crates/**/build.rs', 'packaging'],
  ['crates/garcon-cli/tests/support/**', 'rust'],
  ['crates/*/tests/**', 'rust-tests'],
  ['crates/**', 'rust'],

  ['{package.json,bun.lock,bunfig.toml,Cargo.toml,Cargo.lock,rust-toolchain.toml,clippy.toml,deny.toml}', 'packaging'],
  ['{.cargo,patches}/**', 'packaging'],
  ['{LICENSE,.gitattributes,.gitignore,install.sh}', 'packaging'],
  ['{.dockerignore,Dockerfile,docker-compose*.yml}', 'no-check'],
  ['native/package.json', 'packaging'],
  ['native/src-tauri/Cargo.toml', 'rust'],
  ['native/**', 'no-check'],

  ['web/src/**/*.{test,spec}.{ts,js}', 'web-input'],
  ['web/src/**/__tests__/**', 'web-input'],
  ['web/src/test/app/**', 'web'],
  ['web/src/test/**', 'web-input'],
  ['web/**', 'web'],
  ['knip.ts', 'web-input'],

  ['integration-tests/**/*.md', 'no-check'],
  ['integration-tests/tests/chromium/**', 'chromium-input'],
  ['integration-tests/tests/webkit/**', 'webkit-tests'],
  ['integration-tests/tests/e2e/**', 'lightpanda-tests'],
  ['integration-tests/{acceptance,tests/acceptance}/**', 'acceptance-harness'],
  ['integration-tests/{bombadil,tests/bombadil}/**', 'no-check'],
  ['integration-tests/support/bombadil-fixture.ts', 'no-check'],
  ['integration-tests/tests/{server,sacs}/**', 'server-suite'],
  ['integration-tests/tests/search-gate/**', 'search-suite'],
  ['integration-tests/tests/live/**', 'live-suite'],
  ['integration-tests/tests/windows/**', 'windows-suite'],
  [`integration-tests/support/{${browserHelpers.join(',')}}.ts`, 'browser-harness'],
  ['integration-tests/fixtures/{canvas-provider,chat-feed-app-switch}/**', 'browser-harness'],
  ['integration-tests/**', 'integration-harness'],

  ['{*.md,docs/**/*.md}', 'no-check'],
  ['docs/{website,brand,screenshots,qa,font-optimization}/**', 'no-check'],
  ['docs/rust/research/fixtures/number-to-string.jsonl', 'no-check'],
  ['screenshots/**', 'no-check'],
];

export const ADDING_RULES: readonly PathRule[] = [
  ['{scripts,parity,integration-tests,crates}/**/*.{js,mjs,cjs,ts,tsx}', 'web-input'],
  ['native/{scripts,tests,src}/**/*.{js,mjs,cjs,ts,tsx}', 'web-input'],
  ['crates/*/tests/**/*.rs', 'web-input'],
  ['crates/**/{macos,darwin}*.rs', 'macos'],
  ['crates/**/{macos,darwin}/**', 'macos'],
  ['integration-tests/tests/server/{executor-cli-ipc-pairing,executor-cli-ipc-restart,workspace-writes-shutdown}.test.ts', 'windows-suite'],
  ['integration-tests/tests/server/executor-{cli-ipc-restart,rpc-continuity,restart,*-reconnect,scripted-worker-replacement}.test.ts', 'distribution'],
  ['integration-tests/tests/server/{remote-provider-credential-release,standalone-remote-capabilities}.test.ts', 'distribution'],
  ['integration-tests/tests/server/{support-contract,claude-scripted-interrupt}.test.ts', 'distribution'],
  ['crates/{garcon-cli,garcon-eval-client}/tests/**', 'distribution'],
  ['native/{scripts/distribution.js,src-tauri/Cargo.lock,src-tauri/tauri.conf.json}', 'distribution'],
  ['scripts/install-{antigravity,fx}-cli.ts', 'rust-input'],
  [shardTools, 'browser-harness'],
  ['web/src/lib/workflows/simulation/workflow-presets.ts', 'server-input'],
  ['crates/garcon-http/tests/cases/json-boundary/**', 'server-input'],
  ['crates/garcon-runtime/tests/fixtures/fake-gh.js', 'gh-fixture'],
  ['web/**/__tests__/*-{contrast,font}-fixture.ts', 'chromium-input'],
  ['native/{src/**,scripts/launcher-icon.js}', 'chromium-input'],
  ['integration-tests/acceptance/clip.ts', 'chromium-input'],
];

export const MACOS_MARKER = '"(macos|darwin|apple)"|apple-darwin';
