import { ScheduledPromptDispatcher } from '../../../../legacy/server/controller/scheduled-prompts/dispatcher.ts';
import type { ScheduledPrompt } from '../../../../../common/scheduled-prompts.ts';

interface DispatchScript {
  prompt: ScheduledPrompt;
  scheduledFor: string[];
  instants: string[];
  ids: string[];
  existingOutcome?: 'sent' | 'queued' | 'skipped-busy';
  startId?: string;
}

export async function runDispatchScript(input: DispatchScript) {
  const previousZone = process.env.TZ;
  process.env.TZ = 'America/Los_Angeles';
  try {
    if (new Date('2030-01-02T00:30:00Z').getDate() !== 1) {
      throw new Error('The dispatch oracle requires the pinned local zone');
    }
    return await runInLocalZone(input);
  } finally {
    if (previousZone === undefined) delete process.env.TZ;
    else process.env.TZ = previousZone;
  }
}

async function runInLocalZone(input: DispatchScript) {
  const calls: unknown[] = [];
  let allocations = 0;
  let clockReads = 0;
  const dispatcher = new ScheduledPromptDispatcher({
    now: () => new Date(input.instants[clockReads++]!),
    chatIds: { allocate: () => input.ids[allocations++]! },
    commands: {
      async submitScheduledExistingChat(command) {
        calls.push(command);
        if (input.existingOutcome === 'queued') return { type: 'queued', chatId: '123', entryId: 'synthetic' };
        return { type: input.existingOutcome ?? 'sent', chatId: '123' };
      },
      async submitScheduledStart(command) {
        calls.push(command);
        return {
          success: true, commandType: 'start', clientRequestId: command.clientRequestId,
          chatId: input.startId ?? command.chatId, turnId: 'synthetic-turn', chat: null,
          status: 'accepted', acceptedAt: input.instants[clockReads - 1]!,
        };
      },
    },
  });
  const results = [];
  for (const occurrence of input.scheduledFor) {
    try {
      results.push({ outcome: await dispatcher.dispatch(input.prompt, occurrence) });
    } catch (error) {
      results.push({ error: (error as Error).message });
    }
  }
  return { results, calls, allocations, clockReads };
}
