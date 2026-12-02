import {
  TranscriptSearchSettingsCoordinator,
  TranscriptSearchSettingsError,
} from '../../../../legacy/server/controller/chats/search/settings-coordinator.ts';

type Step = {
  operation: 'enable';
  enabled: boolean;
  patch?: boolean;
} | { operation: 'rebuild' } | { operation: 'toggleTogether' };

export async function runSettingsScript(input: {
  enabled: boolean;
  steps: Step[];
  fail?: { stage: 'confirm' | 'start' | 'persist' | 'delete'; message: string };
}) {
  let enabled = input.enabled;
  let failed = false;
  const events: unknown[] = [];
  const fail = (stage: string) => {
    if (input.fail?.stage === stage && !failed) {
      failed = true;
      throw new Error(input.fail.message);
    }
  };
  const coordinator = new TranscriptSearchSettingsCoordinator(
    {
      getFeatureSettings: () => ({ transcriptSearch: { enabled } }),
      async confirmDurability() { events.push('confirm'); fail('confirm'); },
      async setFeatureSettings(patch) {
        events.push({ persist: patch.transcriptSearch.enabled, agentCommands: patch.agentCommands?.enabled ?? null });
        fail('persist');
        enabled = patch.transcriptSearch.enabled;
      },
    } as ConstructorParameters<typeof TranscriptSearchSettingsCoordinator>[0],
    {
      async start() { events.push('start'); fail('start'); },
      async disableAndDelete() { events.push('delete'); fail('delete'); },
    } as ConstructorParameters<typeof TranscriptSearchSettingsCoordinator>[1],
  );
  const results = [];
  for (const step of input.steps) {
    try {
      if (step.operation === 'rebuild') await coordinator.rebuild();
      else if (step.operation === 'toggleTogether') {
        await Promise.all([coordinator.setEnabled(true), coordinator.setEnabled(false)]);
      } else {
        await coordinator.setEnabled(step.enabled, step.patch ? {
          agentCommands: {
            enabled: false, chatIdDiscovery: false, sendMessage: true, startAgent: true, resumeAgent: true, schedule: true, tickets: true,
          },
        } : {});
      }
      results.push(null);
    } catch (error) {
      results.push({
        code: error instanceof TranscriptSearchSettingsError ? error.code : null,
        message: (error as Error).message,
      });
    }
  }
  return { enabled, events, results };
}
