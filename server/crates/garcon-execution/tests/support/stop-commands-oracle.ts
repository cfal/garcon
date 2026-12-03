import { parseAgentStopCommandRequest } from '../../../../../common/chat-command-contracts.ts';
import { KeyedPromiseLock } from '../../../../legacy/server/common/keyed-lock.ts';
import { ChatExecutionCoordinator } from '../../../../legacy/server/controller/chat-execution/chat-execution-coordinator.ts';
import { InMemoryChatExecutionControlRepository } from '../../../../legacy/server/controller/chat-execution/chat-execution-control-repository.ts';
import { CommandLedger } from '../../../../legacy/server/controller/commands/command-ledger.ts';
import { CommandSupport } from '../../../../legacy/server/controller/commands/command-support.ts';
import { SessionCommands } from '../../../../legacy/server/controller/commands/session-commands.ts';

const CHAT = '1783725900000000';

export async function stopCommandsTrace(steps: ['stop' | 'interrupt', string, string?][]) {
  const RealDate = globalThis.Date;
  globalThis.Date = class extends RealDate {
    constructor() { super(60_123); }
    static now() { return 60_123; }
  } as typeof RealDate;
  try {
    const effects: string[] = [];
    const ledger = new CommandLedger();
    const queue = new ChatExecutionCoordinator({
      runAgentTurn: async () => { throw new Error('unexpected dispatch'); },
      captureSteerTarget: async () => null,
      steerInput: async () => { throw new Error('unexpected steer'); },
      abortSession: async () => { effects.push('abort'); return false; },
      isChatRunning: () => false,
    }, {
      hasMatchingInput: () => false,
      admitInput: async () => ({ inserted: true }),
      admitQueuedInput: () => ({ inserted: true }),
      discardPreparedInput: () => {},
    }, () => ({}), (id) => id === CHAT,
    new InMemoryChatExecutionControlRepository('server'), {
      canDispatch: () => false,
      isControlInputViewCurrent: () => true,
      projectAdmission: { assertAvailable: async () => {} },
      attachmentAdmission: { assertSupported: () => {} },
      selectionAdmissionLock: new KeyedPromiseLock(),
    });
    queue.onSessionStopped(() => { effects.push('stopped'); });
    const dependencies = {
      ledger, queue, chatMutationLock: new KeyedPromiseLock(),
      chats: { getChat: (id: string) => id === CHAT ? {} : null },
      handoffs: { cancelPreparation: () => { effects.push('cancel-handoff'); } },
    };
    const commands = new SessionCommands(new CommandSupport(
      dependencies as ConstructorParameters<typeof CommandSupport>[0],
    ));
    const replies = [];
    for (const [kind, request, agentId] of steps) {
      const input = parseAgentStopCommandRequest({
        chatId: CHAT, clientRequestId: request, ...(agentId === undefined ? {} : { agentId }),
      });
      try {
        replies.push(await (kind === 'stop'
          ? commands.submitStop(input)
          : commands.submitInterruptAndSend(input)));
      } catch (error) {
        const failure = error as Error & { code: string; status: number; retryable: boolean };
        replies.push({ error: { code: failure.code, message: failure.message, status: failure.status, retryable: failure.retryable } });
      }
    }
    await queue.waitForExecutionOwners();
    return { replies, effects };
  } finally {
    globalThis.Date = RealDate;
  }
}
