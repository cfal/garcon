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
  'bombadil': { checks: [], reason: 'Bombadil exploration, run nightly' },
  'script-tests': { checks: [], reason: 'script unit tests, run with the server tests' },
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
    checks: ['server_matrix', 'lightpanda', 'chromium', 'linux_dist'],
    reason: 'fake gh CLI shared by server, browser and replay tests',
  },
  'server-suite': {
    checks: ['server_matrix', 'rust_tests'],
    reason: 'server integration suite',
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

export const PATH_RULES: readonly PathRule[] = [
  { glob: '.github/**', class: 'ci' },
  { glob: 'scripts/ci-*.ts', class: 'ci' },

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
  { glob: '{LICENSE,.gitattributes,.gitignore,.dockerignore,Dockerfile,install.sh}', class: 'packaging' },
  { glob: 'docker-compose*.yml', class: 'packaging' },
  { glob: 'native/package.json', class: 'packaging' },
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
