import { CommandSupport, CommandValidationError } from '../../../../legacy/server/controller/commands/command-support.ts';
import { QueueCommands } from '../../../../legacy/server/controller/commands/queue-commands.ts';
import { KeyedPromiseLock } from '../../../../legacy/server/common/keyed-lock.ts';

type Deps = ConstructorParameters<typeof CommandSupport>[0];
type Input = Parameters<QueueCommands['submitScheduledExistingChat']>[0];
type Selection = NonNullable<Input['expectedSelection']>;
type Case = {
  input: Partial<Input>;
  policy?: 'conversation' | 'literal';
  selection?: Selection | null;
  blocked?: 'busy' | 'queued' | 'paused';
  replaceModelUnderLock?: string;
};

// Exercises the original scheduled path and captures the ordinary command admission it selects.
export async function runScheduledSend(test: Case) {
  const chatId = '1000000000000001';
  const view = 'view-1';
  const at = '2030-01-01T12:00:00.000Z';
  const input: Input = {
    chatId, command: '  scheduled input  \n', busyBehavior: 'queue',
    clientRequestId: 'scheduled-request', clientMessageId: 'scheduled-message', ...test.input,
  };
  const selection = test.selection === undefined
    ? { agentId: 'shell', agentOwnershipEpoch: 'epoch-1', model: 'notes' }
    : test.selection;
  const calls: unknown[] = [];
  const chatMutationLock = new KeyedPromiseLock();
  const control = {
    serverInstanceId: 'fixture', entries: test.blocked === 'queued' ? [{}] : [], controlEntries: [],
    recentlyDispatched: [], appliedCommands: [], pause: test.blocked === 'paused' ? { id: 'pause' } : null,
    reorderRevision: 0, version: 0, updatedAt: null,
  };
  const deps = {
    chatMutationLock,
    chats: { getChat: (id: string) => id === chatId ? selection : null },
    agents: {
      executionPolicy: () => test.policy ?? 'conversation',
      async currentTranscriptViewId() { calls.push('current-view'); return view; },
    },
    ledger: {
      async observe() { return null; },
      async accept(data) {
        return { kind: 'accepted', record: {
          ...data, key: `fixture:${data.clientRequestId}`, status: 'accepted',
          turnId: 'turn-1', entryId: 'entry-1', acceptedAt: at,
        } };
      },
    },
    queue: {
      ownsExecution: () => test.blocked === 'busy',
      async readChatExecutionControl() { return control; },
      async enqueueAccepted(request) {
        calls.push({ entry: request.command.entryId, content: request.content,
          message: request.clientMessageId, view: request.transcriptViewId });
        return { duplicate: false, entryId: 'entry-1', control: { ...control, entries: [] } };
      },
      async scheduleDirectInput(request) {
        calls.push({ command: request.content, request: request.options.clientRequestId,
          message: request.options.clientMessageId, view: request.options.transcriptViewId });
        return { type: 'scheduled' };
      },
    },
  } as Deps;
  const commands = new QueueCommands(new CommandSupport(deps));
  const run = async () => {
    try { return { outcome: await commands.submitScheduledExistingChat(input), calls }; }
    catch (error) {
      if (!(error instanceof CommandValidationError)) throw error;
      return { error: { code: error.code, message: error.message, status: error.status }, calls };
    }
  };
  if (test.replaceModelUnderLock && selection) {
    const entered = Promise.withResolvers<void>();
    const release = Promise.withResolvers<void>();
    const setting = chatMutationLock.runExclusive(`chat:${chatId}`, async () => {
      entered.resolve();
      await release.promise;
      selection.model = test.replaceModelUnderLock!;
    });
    await entered.promise;
    const result = run();
    release.resolve();
    await setting;
    return await result;
  }
  return await run();
}
