export const CHECK_IDS = [
  'web', 'lightpanda', 'chromium', 'webkit', 'acceptance', 'server_matrix', 'search_scale', 'live_providers',
  'rust_tests', 'rust_lint', 'linux_dist', 'darwin_dist', 'macos_smoke', 'windows_smoke',
] as const;
export type CheckId = (typeof CHECK_IDS)[number];

export const SHARED_BUILDS: Readonly<Record<string, readonly CheckId[]>> = {
  browsers: ['lightpanda', 'chromium', 'webkit', 'acceptance'],
  integration: ['lightpanda', 'chromium', 'webkit', 'acceptance', 'server_matrix', 'search_scale', 'live_providers'],
};

export const MACOS_MARKER = '"(macos|darwin|apple)"|apple-darwin';

interface ChangeClass {
  readonly checks: readonly CheckId[];
  readonly reason: string;
  readonly owns?: readonly string[];
  readonly also?: readonly string[];
}

const workflowsOutsidePlan = [
  'bombadil', 'code-health', 'docker-publish', 'docs', 'native-app', 'native-clips', 'rerun-unassigned-jobs', 'rust-coverage',
  'rust-property-exploration', 'search-endurance', 'server-tests', 'storage-decision-gate', 'web-coverage',
];

const maintainerTools = [
  'ci-report', 'protocol-review-gate', 'repository-layout-checks', 'rerun-unassigned-jobs', 'rust-coverage-summary',
  'source-comment-checks', 'translation-review-gate',
];

const browserHelpers = [
  'accepted-response-loss', 'browser-errors', 'chat-list-fixture', 'chromium-fixture', 'chromium-workspace', 'color-contrast',
  'composer-actions', 'dialog-resize', 'e2e-fixture', 'executor-ui', 'fixture-setup', 'library-prompt', 'lightpanda-preambles',
  'lightpanda-virtual-scroll', 'lightpanda-workspace-geometry', 'local-settings-seed', 'local-terminal-fonts', 'preamble-dialog',
  'spa-driver', 'terminal-appearance', 'transcript-cache-seed', 'typography', 'viewport-fit', 'web-browser-bundle',
  'web-build-gate', 'workflow-browser', 'workflow-browser-scenarios', 'workspace-titlebar-scenarios', 'workspace-window-add-action',
];

const distributionSuites = [
  'executor-cli-ipc-restart', 'executor-rpc-continuity', 'executor-restart', 'executor-*-reconnect', 'executor-scripted-worker-replacement',
  'remote-provider-credential-release', 'standalone-remote-capabilities', 'support-contract', 'claude-scripted-interrupt',
];

const shardInputs = ['integration-tests/suite-durations.json', 'scripts/run-test-files.js'];

export const CLASSES: Readonly<Record<string, ChangeClass>> = {
  'rust-input': {
    checks: ['rust_tests'], reason: 'read by Rust tests',
    owns: ['docs/{garcon_workflow.pyi,garcon-script-preambles.md,transcript-ledger-v5-cts.md}'],
    also: ['scripts/install-{antigravity,fx}-cli.ts'],
  },
  'no-check': {
    checks: [], reason: 'needs no planned check',
    owns: [
      `.github/workflows/{${workflowsOutsidePlan}}.yml`, '.github/pull_request_template.md',
      '{.dockerignore,Dockerfile,docker-compose*.yml}', `scripts/{${maintainerTools}}.ts`, 'scripts/__tests__/**', 'native/**',
      'integration-tests/{bombadil,tests/bombadil}/**', 'integration-tests/support/bombadil-fixture.ts', 'integration-tests/**/*.md',
      '*.md', 'docs/**/*.md', 'docs/{website,brand,screenshots,qa,font-optimization}/**', 'screenshots/**',
      'docs/rust/research/fixtures/number-to-string.jsonl',
    ],
  },
  'web-input': {
    checks: ['web'], reason: 'web unit test or input of the unused-code check',
    owns: ['web/src/**/*.{test,spec}.{ts,js}', 'web/src/**/__tests__/**', 'web/src/test/**', 'knip.ts'],
    also: [
      '{scripts,parity,integration-tests,crates}/**/*.{js,mjs,cjs,ts,tsx}', 'native/{scripts,tests,src}/**/*.{js,mjs,cjs,ts,tsx}',
      'crates/*/tests/**/*.rs',
    ],
  },
  'web': {
    checks: ['web', 'lightpanda', 'chromium', 'webkit', 'acceptance', 'search_scale'], reason: 'shipped web app',
    owns: ['web/**'], also: ['web/src/test/app/**'],
  },
  'chromium-input': {
    checks: ['chromium'], reason: 'read by the Chromium lane',
    owns: ['integration-tests/tests/chromium/**'],
    also: ['web/**/__tests__/*-{contrast,font}-fixture.ts', 'native/src/**', 'native/scripts/launcher-icon.js', 'integration-tests/acceptance/clip.ts'],
  },
  'webkit-tests': { checks: ['webkit'], reason: 'WebKit E2E tests', owns: ['integration-tests/tests/webkit/**'] },
  'lightpanda-tests': { checks: ['lightpanda'], reason: 'Lightpanda E2E tests', owns: ['integration-tests/tests/e2e/**'] },
  'acceptance-harness': {
    checks: ['acceptance'], reason: 'UI acceptance journeys',
    owns: ['integration-tests/{acceptance,tests/acceptance}/**', 'scripts/acceptance-*.ts'],
  },
  'search-suite': { checks: ['search_scale'], reason: 'transcript search scale suite', owns: ['integration-tests/tests/search-gate/**'] },
  'live-suite': { checks: ['live_providers'], reason: 'live provider suites', owns: ['integration-tests/tests/live/**'] },
  'windows-suite': {
    checks: ['windows_smoke'], reason: 'Windows executor CLI tests',
    owns: ['integration-tests/tests/windows/**'],
    also: ['integration-tests/tests/server/{executor-cli-ipc-pairing,executor-cli-ipc-restart,workspace-writes-shutdown}.test.ts'],
  },
  'server-suite': {
    checks: ['server_matrix', 'rust_tests'], reason: 'server integration suite', owns: ['integration-tests/tests/{server,sacs}/**'],
  },
  'server-input': {
    checks: ['server_matrix'], reason: 'read by the server lanes',
    owns: [...shardInputs, 'scripts/install-{antigravity,fx}-cli.ts'],
    also: ['web/src/lib/workflows/simulation/workflow-presets.ts', 'crates/garcon-http/tests/cases/json-boundary/**'],
  },
  'browser-harness': {
    checks: ['lightpanda', 'chromium', 'webkit', 'acceptance'], reason: 'helpers used only by browser tests',
    owns: [
      `integration-tests/support/{${browserHelpers}}.ts`, 'integration-tests/fixtures/{canvas-provider,chat-feed-app-switch}/**',
      'scripts/install-playwright-browser.sh',
    ],
    also: shardInputs,
  },
  'integration-harness': {
    checks: CHECK_IDS.filter(check => !['web', 'rust_lint', 'darwin_dist'].includes(check)), reason: 'shared integration harness',
    owns: ['integration-tests/**'],
  },
  'gh-fixture': {
    checks: ['server_matrix', 'lightpanda', 'chromium', 'acceptance', 'linux_dist'],
    reason: 'fake gh CLI shared by server, browser, acceptance and replay tests',
    also: ['crates/garcon-runtime/tests/fixtures/fake-gh.js'],
  },
  'distribution': {
    checks: ['linux_dist'], reason: 'run by the Linux distribution build',
    also: [
      `integration-tests/tests/server/{${distributionSuites}}.test.ts`, 'crates/{garcon-cli,garcon-eval-client}/tests/**',
      'native/{scripts/distribution.js,src-tauri/Cargo.lock,src-tauri/tauri.conf.json}',
    ],
  },
  'rust-tests': {
    checks: ['rust_tests', 'rust_lint', 'macos_smoke', 'windows_smoke'], reason: 'Rust test targets', owns: ['crates/*/tests/**'],
  },
  'macos': {
    checks: ['darwin_dist'], reason: 'macOS-specific Rust', also: ['crates/**/{macos,darwin}*.rs', 'crates/**/{macos,darwin}/**'],
  },
  'rust': {
    checks: CHECK_IDS.filter(check => check !== 'darwin_dist'), reason: 'Rust source, its inputs or the shared contract',
    owns: ['{crates,parity,contract}/**', '{THIRD_PARTY_NOTICES.txt,docs/garcon_script.pyi}'],
    also: ['crates/garcon-cli/tests/support/**', 'native/src-tauri/Cargo.toml'],
  },
  'everything': {
    checks: CHECK_IDS, reason: 'build, packaging, CI or unclassified file',
    also: ['crates/*/Cargo.toml', 'crates/**/build.rs', 'native/package.json'],
  },
};
