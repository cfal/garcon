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
): void {
  const entry = STARTUP_PREFERENCES_EXCEPTIONS[key];
  if (test.suite !== `integration-tests/tests/server/${entry.suite}.test.ts` || !entry.title.test(test.name)) {
    throw new Error(`Startup preferences exception ${key} is not listed for ${test.suite}: ${test.name}`);
  }
}
