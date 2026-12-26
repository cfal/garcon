export const STARTUP_PREFERENCES_EXCEPTIONS = {
  concurrentOpenCodeStarts: {
    kind: 'batch',
    suite: 'opencode-scripted-model',
    reason: 'Two starts share a settings baseline; observe both revisions as a batch.',
  },
  concurrentPathPreferences: {
    kind: 'batch',
    suite: 'executor-path-preferences',
    reason: 'Observe the start and both settings writes as one batch without serializing them.',
  },
  silentLinkRefusal: {
    kind: 'raw',
    suite: 'executor-rpc-continuity',
    reason: 'The timed refusal has no publication; do not add a settings GET to the timed request.',
  },
  unreachableExecutor: {
    kind: 'verified-refusal',
    suite: 'executor-unknown-agent',
    status: 503,
    reason: 'An unknown or never-connected executor cannot dispatch the start; verify no settings write.',
  },
  refusedAntigravityStart: {
    kind: 'verified-refusal',
    suite: 'antigravity-scripted-ledger',
    status: 500,
    reason: 'The scripted ACP launch fails before startup preferences are saved; verify no settings write.',
  },
  refusedCodexStart: {
    kind: 'verified-refusal',
    suite: 'codex-scripted-ledger',
    status: 500,
    reason: 'The deliberately invalid native configuration refuses dispatch; verify no settings write.',
  },
  refusedOpenCodeStart: {
    kind: 'verified-refusal',
    suite: 'opencode-scripted-ledger',
    status: 500,
    reason: 'The transport probe independently observes session refusal; verify no settings write.',
  },
  brokenPiExtension: {
    kind: 'verified-refusal',
    suite: 'pi-scripted-permissions',
    status: 500,
    reason: 'Pi must reject startup before saving preferences when the permission extension cannot load.',
  },
  refusedPiStart: {
    kind: 'verified-refusal',
    suite: 'pi-scripted-ledger',
    status: 500,
    reason: 'The scripted native start fails before preferences are saved; verify no settings write.',
  },
  absentCodexCli: {
    kind: 'verified-refusal',
    suite: 'codex-optional-cli',
    status: 500,
    reason: 'The missing CLI prevents the native start; verify the rejected start does not write preferences.',
  },
  refusedPiDefaultModel: {
    kind: 'verified-refusal',
    suite: 'pi-scripted-model',
    status: 500,
    reason: 'Pi refuses a default model before launching; verify the rejected start does not write preferences.',
  },
  oversizedExecutorStart: {
    kind: 'verified-refusal',
    suite: 'executor-isolation',
    status: 503,
    reason: 'The executor link refuses the oversized request before sending it; verify no settings write.',
  },
  beforeSettingsObserver: {
    kind: 'early',
    suite: 'chat-settings-publication',
    reason: 'The observer joins for chat settings updates, not the preceding startup publication.',
  },
  beforeCompactionObserver: {
    kind: 'early',
    suite: 'delegated-start-progress',
    reason: 'The observer joins during compaction, after the parent startup publication.',
  },
  beforeNativeDriftObserver: {
    kind: 'early',
    suite: 'opencode-scripted-ledger',
    reason: 'The observer joins for native drift and must not inherit the earlier startup frame.',
  },
} as const;

type Inventory = typeof STARTUP_PREFERENCES_EXCEPTIONS;
export type StartupPreferencesException<Kind extends Inventory[keyof Inventory]['kind']> = {
  [Key in keyof Inventory]: Inventory[Key]['kind'] extends Kind ? Key : never;
}[keyof Inventory];
