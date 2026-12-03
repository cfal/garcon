import crypto from 'node:crypto';
import {
  parseQueueEntryCreateCommandRequest, parseQueueEntryDeleteCommandRequest,
  parseQueueEntryMoveCommandRequest, parseQueueEntryReplaceCommandRequest,
  parseQueueEntrySteerCommandRequest,
  parseSteerCommandRequest,
} from '../../../../../common/chat-command-contracts.ts';
import { parseChatId } from '../../../../../common/chat-id.ts';
import { KeyedPromiseLock } from '../../../../legacy/server/common/keyed-lock.ts';
import { ChatExecutionCoordinator } from '../../../../legacy/server/controller/chat-execution/chat-execution-coordinator.ts';
import { InMemoryChatExecutionControlRepository } from '../../../../legacy/server/controller/chat-execution/chat-execution-control-repository.ts';
import { toClientChatExecutionControlState, type StoredChatExecutionControlState } from '../../../../legacy/server/controller/chat-execution/control-state.ts';
import { CommandLedger } from '../../../../legacy/server/controller/commands/command-ledger.ts';
import { CommandSupport } from '../../../../legacy/server/controller/commands/command-support.ts';
import { QueueCommands } from '../../../../legacy/server/controller/commands/queue-commands.ts';
import { SteerCommands } from '../../../../legacy/server/controller/commands/steer-commands.ts';

const CHAT = parseChatId('1783725900000000');

export async function queueCommandsTrace(steps: [string, Record<string, unknown>][]) {
  const RealDate = globalThis.Date;
  const realUuid = crypto.randomUUID;
  let nextId = 0;
  globalThis.Date = class extends RealDate {
    constructor() { super(60_123); }
    static now() { return 60_123; }
  } as typeof RealDate;
  crypto.randomUUID = (() => `id-${++nextId}`) as typeof realUuid;
  try {
    const ledger = new CommandLedger();
    const chat = { agentId: 'test', model: 'test-model', agentOwnershipEpoch: 'owner' };
    const queue = new ChatExecutionCoordinator({
      runAgentTurn: async () => { throw new Error('dispatch is disabled'); },
      captureSteerTarget: async () => null,
      steerInput: async () => { throw new Error('dispatch is disabled'); },
      abortSession: async () => false,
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
    const deps = {
      ledger, queue, chatMutationLock: new KeyedPromiseLock(),
      chats: { getChat: (id: string) => id === CHAT ? { ...chat, projectPath: '/project' } : undefined },
      agents: {
        currentTranscriptViewId: async () => 'view-1', executionPolicy: () => 'literal',
        steeringSupport: () => 'unknown',
      },
      fileMentions: { resolve: async (content: string) => `resolved: ${content}` },
    };
    const support = new CommandSupport(deps as ConstructorParameters<typeof CommandSupport>[0]);
    const commands = new QueueCommands(support);
    const steer = new SteerCommands(support);
    const values: unknown[] = [];
    for (const [op, fields] of steps) {
      const input = { chatId: CHAT, clientMessageId: 'message', transcriptViewId: 'view-1', ...fields };
      try {
        switch (op) {
          case 'create': values.push(await commands.submitQueueEntryCreate(parseQueueEntryCreateCommandRequest(input))); break;
          case 'replace': values.push(await commands.submitQueueEntryReplace(parseQueueEntryReplaceCommandRequest(input))); break;
          case 'delete': values.push(await commands.submitQueueEntryDelete(parseQueueEntryDeleteCommandRequest(input))); break;
          case 'move': values.push(await commands.submitQueueEntryMove(parseQueueEntryMoveCommandRequest(input))); break;
          case 'steer': values.push(await steer.submit(parseSteerCommandRequest(input))); break;
          case 'steer-entry': values.push(await steer.submitQueueEntry(parseQueueEntrySteerCommandRequest(input))); break;
          case 'clear':
          case 'pause':
          case 'resume':
            values.push(await commands.mutateQueue({
              chatId: CHAT, action: op, pauseId: typeof fields.pauseId === 'string' ? fields.pauseId : undefined,
            })); break;
          case 'owner': chat.agentOwnershipEpoch = fields.epoch as string; values.push(null); break;
          case 'seed':
            await ledger.accept({
              commandType: 'queue-entry-create', chatId: CHAT, clientRequestId: fields.clientRequestId as string,
              entryId: fields.entryId as string,
              payload: { chatId: CHAT, transcriptViewId: 'view-1', clientMessageId: 'message', content: fields.content },
            });
            values.push(null);
            break;
          default: throw new Error(`Unknown operation: ${op}`);
        }
      } catch (error) {
        const failure = error as Error & { code?: string; status?: number; deliveryOutcome?: string; control?: StoredChatExecutionControlState };
        const control = failure.control && toClientChatExecutionControlState(failure.control);
        values.push({ error: { name: failure.name, code: failure.code, status: failure.status, message: failure.message, deliveryOutcome: failure.deliveryOutcome, control } });
      }
    }
    await queue.waitForExecutionOwners();
    return { values, wire: JSON.stringify(values) };
  } finally {
    globalThis.Date = RealDate;
    crypto.randomUUID = realUuid;
  }
}
