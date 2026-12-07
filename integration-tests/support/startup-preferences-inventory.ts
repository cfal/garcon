export const STARTUP_PREFERENCES_EXCEPTIONS = {
  concurrentOpenCodeStarts: {
    kind: 'batch',
    suite: 'opencode-scripted-model',
    title: /^OpenCode against a scripted model > completes concurrent chats in two project directories without cross-attribution$/,
    reason: 'Two starts share a settings baseline; observe both revisions as a batch.',
  },
  concurrentPathPreferences: {
    kind: 'batch',
    suite: 'executor-path-preferences',
    title: /^executor pin mutations preserve concurrent recents and unrelated preferences \(remote-(controller|executor)-dials\)$/,
    reason: 'Observe the start and both settings writes as one batch without serializing them.',
  },
  silentLinkRefusal: {
    kind: 'raw',
    suite: 'executor-rpc-continuity',
    title: /^a new chat start into a silent link fails in time without creating the chat \(remote-(controller|executor)-dials\)$/,
    reason: 'The timed refusal has no publication; do not add a settings GET to the timed request.',
  },
  unreachableExecutor: {
    kind: 'verified-refusal',
    suite: 'executor-unknown-agent',
    title: /^starts on never-connected or unknown executors report executor unavailability$/,
    status: 503,
    reason: 'An unknown or never-connected executor cannot dispatch the start; verify no settings write.',
  },
  refusedAntigravityStart: {
    kind: 'verified-refusal',
    suite: 'antigravity-scripted-ledger',
    title: /^scripted Antigravity ledger > keeps the established Antigravity source after another ACP start fails$/,
    status: 500,
    reason: 'The scripted ACP launch fails before startup preferences are saved; verify no settings write.',
  },
  refusedCodexStart: {
    kind: 'verified-refusal',
    suite: 'codex-scripted-ledger',
    title: /keeps the established Codex source when another native start fails$/,
    status: 500,
    reason: 'The deliberately invalid native configuration refuses dispatch; verify no settings write.',
  },
  refusedOpenCodeStart: {
    kind: 'verified-refusal',
    suite: 'opencode-scripted-ledger',
    title: /preserves an established worker source after a second create is refused \(remote-(controller|executor)-dials\)$/,
    status: 500,
    reason: 'The transport probe independently observes session refusal; verify no settings write.',
  },
  refusedPiStart: {
    kind: 'verified-refusal',
    suite: 'pi-scripted-ledger',
    title: /^keeps an established Pi source after a fresh start fails$/,
    status: 500,
    reason: 'The scripted native start fails before preferences are saved; verify no settings write.',
  },
  refusedPiSessionDirectory: {
    kind: 'verified-refusal',
    suite: 'pi-scripted-session-directory',
    title: /^does not bind a Pi session until its directory can be created$/,
    status: 500,
    reason: 'The blocked directory refuses the start before preferences are saved; verify no settings write.',
  },
  absentCodexCli: {
    kind: 'verified-refusal',
    suite: 'codex-optional-cli',
    title: /^Codex auth distinguishes an absent CLI from a failed probe and uses the installed override for device login$/,
    status: 500,
    reason: 'The missing CLI prevents the native start; verify the rejected start does not write preferences.',
  },
  refusedPiDefaultModel: {
    kind: 'verified-refusal',
    suite: 'pi-scripted-model',
    title: /^Pi against a scripted model > exposes the scripted model in the catalog and rejects the default model$/,
    status: 500,
    reason: 'Pi refuses a default model before launching; verify the rejected start does not write preferences.',
  },
  oversizedExecutorStart: {
    kind: 'verified-refusal',
    suite: 'executor-isolation',
    title: /^oversized chat input does not interrupt another chat on the executor \(remote-(controller|executor)-dials\)$/,
    status: 503,
    reason: 'The executor link refuses the oversized request before sending it; verify no settings write.',
  },
  beforeSettingsObserver: {
    kind: 'early',
    suite: 'chat-settings-publication',
    title: /^publishes committed model and execution settings to another connected client$/,
    reason: 'The observer joins for chat settings updates, not the preceding startup publication.',
  },
  beforeCompactionObserver: {
    kind: 'early',
    suite: 'delegated-start-progress',
    title: /^delegated startup progress > acknowledges before compaction, releases the parent, and replays durable milestones$/,
    reason: 'The observer joins during compaction, after the parent startup publication.',
  },
  beforeNativeDriftObserver: {
    kind: 'early',
    suite: 'opencode-scripted-ledger',
    title: /keeps live addresses and carryover ledger-only across a handoff with native drift$/,
    reason: 'The observer joins for native drift and must not inherit the earlier startup frame.',
  },
} as const;

type Inventory = typeof STARTUP_PREFERENCES_EXCEPTIONS;
export type StartupPreferencesException<Kind extends Inventory[keyof Inventory]['kind']> = {
  [Key in keyof Inventory]: Inventory[Key]['kind'] extends Kind ? Key : never;
}[keyof Inventory];

export function assertStartupPreferencesException(
  key: keyof Inventory,
  test: { suite: string; name: string },
): Inventory[keyof Inventory] {
  const entry = STARTUP_PREFERENCES_EXCEPTIONS[key];
  if (test.suite !== `integration-tests/tests/server/${entry.suite}.test.ts` || !entry.title.test(test.name)) {
    throw new Error(`Startup preferences exception ${key} is not listed for ${test.suite}: ${test.name}`);
  }
  return entry;
}
