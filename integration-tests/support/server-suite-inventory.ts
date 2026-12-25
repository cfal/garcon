import type { ExecutionBackend } from './execution-backend.js';

export const FIXTURE_ONLY_SUITES: Readonly<Record<string, string>> = Object.freeze({
  'tests/server/antigravity-probes.test.ts': 'ACP probe wrapper supervision.',
  'tests/server/antigravity-rejected-start-probe.test.ts': 'ACP probe behavior when startup is rejected.',
  'tests/server/codex-fixture.test.ts': 'Scripted CLI fixture isolation.',
  'tests/server/fake-chat-completions-model.test.ts': 'Fake model behavior.',
  'tests/server/fake-claude-model.test.ts': 'Fake model behavior.',
  'tests/server/git-fixture.test.ts': 'Git fixture isolation.',
  'tests/server/ledger-publication-witness.test.ts': 'Synthetic ledger and socket histories exercise the witness checker without a server.',
  'tests/server/live-claude-protocol-probe.test.ts': 'Pinned CLI probe harness.',
  'tests/server/live-codex-credential-proxy.test.ts': 'Credential proxy test harness.',
  'tests/server/live-codex-protocol-probe.test.ts': 'Pinned CLI probe harness.',
  'tests/server/opencode-supervisor.test.ts': 'Scripted process supervisor.',
  'tests/server/persisted-chat-support.test.ts': 'Persisted chat test helpers.',
  'tests/server/reload-helper.test.ts': 'Transcript reload test helper.',
  'tests/server/server-suite-inventory.test.ts': 'Integration lane inventory.',
  'tests/server/ws-protocol-order-verifier.test.ts': 'Synthetic WebSocket frames exercise the live order verifier.',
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

export const SINGLE_RUN_SUITES: Readonly<Record<string, string>> = Object.freeze({
  'auth-request-bounds': 'Controller HTTP authentication body limits; no executor dispatch.',
  'workflow-responsiveness': 'Measures controller WebSocket latency during purely simulated workflows.',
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
  'executor-scripted-settings-restart': 'Restarts the controller during an unconfirmed settings change in both remote dial directions.',
  'permission-delivery-cleanup-precedence': 'Exercises a claimed permission and a history read fence on a scripted remote worker.',
  'web-build-replacement': 'The controller serves and reloads web archives without executor dispatch.',
  'runtime-base-path': 'Owns the root/nested mount and Local/remote transport matrix.',
  'codex-scripted-fork-projection-race': 'Coordinates two local Codex processes at the SQLite writer lock on a Local executor.',
  'pi-model-discovery': 'Discovers pinned Pi CLI models from isolated Local installations.',
  'session-name': 'Verifies committed title publication on Local.',
  ...Object.fromEntries([
    'account-credentials', 'garcon-cli-schedules', 'scheduled-prompt-toggles',
    'shell-agent', 'shell-search',
    'api-provider-assignments', 'cross-executor-handoff', 'executor-admission', 'executor-app',
    'executor-bulk-isolation', 'executor-bulk-reconnect', 'executor-save-worker-restart',
    'executor-cli', 'executor-cli-loopback-proxy', 'executor-cli-management', 'executor-cli-targets',
    'executor-config-updates',
    'executor-delete-cleanup', 'executor-files', 'executor-generation-settings',
    'executor-gh', 'executor-git-admission', 'executor-git-cancellation',
    'executor-git-generation', 'executor-git-normalization', 'executor-git-output-limits',
    'executor-git-concurrency',
    'executor-git-symlinks', 'executor-git',
    'executor-isolation', 'executor-path-preferences',
    'executor-project-base',
    'executor-projects', 'executor-provider-discovery', 'executor-proxy-url', 'executor-queue-reconnect',
    'executor-reference-deletion', 'executor-restart', 'executor-rpc-continuity',
    'executor-retained-configuration',
    'executor-scripted-permission-reconnect', 'executor-scripted-steer-reconnect',
    'executor-shutdown', 'executor-shutdown-features',
    'executor-terminals', 'executor-ticket-defaults',
    'executor-unknown-agent', 'git-input-boundaries',
    'lazy-native-sessions', 'shell-notes', 'shell-offline-fork', 'shell-schedules',
    'workflow-bundle-capture',
  ].map(name => [name, 'Owns its Local/remote fixtures or explicit transport/management matrix.'])),
  ...Object.fromEntries([
    'scheduled-prompt-migration',
    'auth-corrupt-state',
  ].map(name => [name, 'Seeds controller storage or tests process discovery/startup directly.'])),
  ...Object.fromEntries([
    'chat-boards', 'chat-canvases', 'chat-reorder', 'chat-sort',
    'tickets', 'websocket-backpressure', 'websocket-payload-limit', 'websocket-request-validation',
  ].map(name => [name, 'Controller persistence, ordering or browser delivery; no runtime contract under test.'])),
  ...Object.fromEntries([
    'antigravity-probes', 'codex-fixture', 'fake-claude-model',
    'opencode-supervisor',
    'execution-backend', 'fake-chat-completions-model', 'fixture-auth', 'git-fixture', 'support-contract',
    'persisted-chat-support', 'reload-helper', 'live-claude-protocol-probe',
    'live-codex-protocol-probe', 'live-codex-credential-proxy',
    'antigravity-rejected-start-probe',
  ].map(name => [name, 'Support-library or injected controller unit contract, not executor dispatch.'])),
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

export function selectServerSuites(files: readonly string[], backend: ExecutionBackend): string[] {
  return files.filter(file => {
    const name = serverSuiteName(file);
    return !Object.hasOwn(DISTRIBUTION_SERVER_SUITES, name)
      && (backend === 'local' || !Object.hasOwn(SINGLE_RUN_SUITES, name));
  }).sort();
}
