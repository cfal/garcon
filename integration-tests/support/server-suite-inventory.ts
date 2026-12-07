import nativeCounterparts from '../../parity/suite-native-counterparts.json';
import originalOnly from '../../parity/suite-original-only.json';
import type { ExecutionBackend } from './execution-backend.js';

const originalOnlyFiles = new Set([
  'tests/server/agent-settings-migration.test.ts',
  'tests/server/carryover-bootstrap-migration.test.ts',
  'tests/server/chat-canvases-durability.test.ts',
  'tests/server/provider-assignment-startup.test.ts',
]);

export const RUST_EXCLUDED_SERVER_SUITES: Readonly<Record<string, string>> = Object.freeze({
  ...nativeCounterparts,
  ...Object.fromEntries(originalOnly.filter(({ file }) => originalOnlyFiles.has(file))
    .map(({ file, nativeCounterpart }) => [file, nativeCounterpart])),
});

export const DISTRIBUTION_SERVER_SUITES: Readonly<Record<string, string>> = Object.freeze({
  'standalone-remote-capabilities': 'Requires packaged standalone and combined controllers plus the standalone worker.',
});

export const PI_SCHEDULE_RESULT_TITLE = 'pi accepts a schedule with explicit selection and receives its private result through its real binary';

export const SERVER_TITLE_PLATFORM_LIMITS = Object.freeze({
  [PI_SCHEDULE_RESULT_TITLE]: {
    suite: 'scripted-agent-commands',
    platform: 'linux',
    reason: 'The schedule save barrier requires a dynamically linked Linux controller and a C compiler.',
  },
} as const);

// New server suites join all three lanes unless an explicit exception is recorded here.
export const SINGLE_RUN_SUITES: Readonly<Record<string, string>> = Object.freeze({
  'auth-request-bounds': 'Controller HTTP authentication body limits; no executor dispatch.',
  'browser-logout': 'Owns its browser-session and Local/remote execution matrix.',
  'cli-ipc-grants': 'Exercises the delegated CLI grant and revocation in both remote dial directions.',
  'cli-row-admission-policy': 'Exercises Local validation and CLI row publication through both worker gateways.',
  'executor-cli-native-session': 'Exercises both CLI origins and both remote dial directions in one suite.',
  'settings-generation-discovery': 'Uses worker-dials for Local discovery and browser-only generation route checks.',
  'settings-write-error': 'Uses a Linux Local controller and restart to verify failed settings persistence.',
  'executor-cli-ipc-pairing': 'Exercises both remote dial directions with the CLI paired to its local endpoint.',
  'executor-cli-ipc-restart': 'Exercises both remote dial directions and replaces each native process independently.',
  'executor-git-generation-routing': 'Exercises commit generation with held Local discovery in both remote dial directions.',
  'workspace-writes-shutdown': 'Native-only controlled shutdown across the private listener and both gateway dial directions.',
  'remote-provider-credential-release': 'Uses a controller without Local Direct Chat Completions in both remote dial directions.',
  'executor-scripted-worker-replacement': 'Exercises a pending scripted provider turn and a fresh worker in both dial directions.',
  'permission-delivery-cleanup-precedence': 'Exercises a claimed permission and a history read fence on a scripted remote worker.',
  'runtime-base-path': 'Owns the root/nested mount and Local/remote transport matrix.',
  'claude-scripted-steering-protocol': 'Direct pinned CLI protocol; no Garcon executor dispatch.',
  'codex-schema-compatibility': 'Direct pinned CLI protocol; no Garcon executor dispatch.',
  'codex-history-api': 'Direct pinned CLI history API; no Garcon executor dispatch.',
  'codex-scripted-fork-projection-race': 'Coordinates two local Codex processes at the SQLite writer lock; exercised on both stacks.',
  'codex-native-shutdown': 'Direct pinned CLI process cleanup; no Garcon executor dispatch.',
  'pi-model-discovery': 'Direct pinned CLI catalog fixtures; no Garcon executor dispatch.',
  'pi-session-projection': 'Compares native JSONL projection to the pinned Pi SDK.',
  ...Object.fromEntries([
    'account-credentials', 'garcon-cli-schedules', 'scheduled-prompt-toggles',
    'shell-agent', 'shell-search',
    'api-provider-assignments', 'cross-executor-handoff', 'execution-worker-process', 'executor-admission', 'executor-app',
    'executor-bulk-isolation', 'executor-bulk-reconnect', 'executor-save-worker-restart',
    'executor-cli-response-limits', 'executor-cli', 'executor-cli-loopback-proxy', 'executor-cli-management', 'executor-cli-targets',
    'executor-config-updates',
    'executor-delete-cleanup', 'executor-files', 'executor-generation-settings',
    'executor-gh', 'executor-git-admission', 'executor-git-cancellation',
    'executor-git-generation', 'executor-git-normalization', 'executor-git-output-limits',
    'executor-git-prefetch-cancellation', 'executor-git-concurrency',
    'executor-git-symlinks', 'executor-git', 'executor-history-cancellation',
    'executor-isolation', 'executor-launch-cancellation', 'executor-launch-reconnect', 'executor-path-preferences',
    'executor-permission-reconnect', 'executor-project-base', 'executor-project-cancellation',
    'executor-projects', 'executor-provider-discovery', 'executor-proxy-url', 'executor-queue-reconnect',
    'executor-reference-deletion', 'executor-resource-retention', 'executor-restart', 'executor-rpc-continuity',
    'executor-retained-configuration', 'executor-scheduler-isolation',
    'executor-scripted-permission-reconnect', 'executor-scripted-steer-reconnect',
    'executor-session-setup', 'executor-shutdown', 'executor-shutdown-features',
    'executor-terminal-pressure', 'executor-terminals', 'executor-ticket-defaults',
    'executor-unknown-agent', 'git-input-boundaries', 'lazy-native-compaction',
    'lazy-native-sessions', 'pull-request-reviews', 'shell-notes', 'shell-offline-fork', 'shell-schedules',
  ].map(name => [name, 'Owns its Local/remote fixtures or explicit transport/management matrix.'])),
  ...Object.fromEntries([
    'agent-settings-migration', 'carryover-bootstrap-migration', 'scheduled-prompt-migration',
    'provider-assignment-startup', 'auth-corrupt-state', 'cli-runtime-startup',
  ].map(name => [name, 'Seeds controller storage or tests process discovery/startup directly.'])),
  ...Object.fromEntries([
    'chat-boards', 'chat-canvases', 'chat-canvases-durability', 'chat-reorder', 'chat-sort',
    'tickets', 'websocket-backpressure', 'websocket-payload-limit', 'websocket-request-validation',
  ].map(name => [name, 'Controller persistence, ordering or browser delivery; no runtime contract under test.'])),
  ...Object.fromEntries([
    'antigravity-probes', 'codex-fixture', 'delegated-start-interleavings', 'fake-claude-model',
    'opencode-supervisor', 'project-path-publication',
    'execution-backend', 'fake-chat-completions-model', 'fixture-auth', 'git-fixture', 'support-contract',
    'persisted-chat-support', 'reload-helper', 'live-claude-protocol-probe',
    'live-codex-protocol-probe', 'live-codex-credential-proxy',
    'garcon-agent-command-reload', 'garcon-schedule-pipeline',
    'antigravity-rejected-start-probe',
  ].map(name => [name, 'Support-library or injected controller unit contract, not executor dispatch.'])),
  'files-cancellation': 'Owns an HTTP server and a three-way service adapter matrix.',
  'ledger-fixture': 'Checks SQLite fixtures and native read/write interoperability on Local only.',
  'server-suite-inventory': 'Checks lane selection itself.',
  'ws-protocol-order-verifier': 'Checks the live client order verifier with synthetic socket frames.',
});

export function serverSuiteName(file: string): string {
  return file.slice(file.lastIndexOf('/') + 1).replace(/\.test\.[jt]s$/, '');
}

export function scanServerSuiteFiles(cwd: string): string[] {
  return [...new Bun.Glob('tests/server/*.test.{ts,js}').scanSync({ cwd })];
}

export function selectServerSuites(
  files: readonly string[], backend: ExecutionBackend, controller = process.env.GARCON_TEST_CONTROLLER ?? 'rust',
): string[] {
  return files.filter(file => {
    const name = serverSuiteName(file);
    return !Object.hasOwn(DISTRIBUTION_SERVER_SUITES, name)
      && (controller !== 'rust' || !Object.hasOwn(RUST_EXCLUDED_SERVER_SUITES, file))
      && (backend === 'in-process' || !Object.hasOwn(SINGLE_RUN_SUITES, name));
  }).sort();
}
