import { expect, test } from 'bun:test';
import { DomainError } from '../../../common/domain-error.js';
import { KeyedPromiseLock } from '../../../common/keyed-lock.js';
import type { ChatExecutionCoordinator } from '../../chat-execution/chat-execution-coordinator.js';
import { emptyStoredChatExecutionControl, type StoredQueueEntry } from '../../chat-execution/control-state.js';
import { normalizeChatRegistryEntry } from '../../chats/registry-entry-codec.js';
import type { AgentHandoffService } from '../agent-handoff-service.js';
import { QueuedAgentHandoffs } from '../queued-agent-handoff.js';

const CHAT_ID = '1783725900000600';
const AT = '2026-12-01T00:00:00.000Z';

test('a queued handoff onto an executor that is not ready waits for it instead of pausing', async () => {
  const entry = {
    id: 'entry-1', content: 'continue there', kind: 'turn', status: 'queued', images: [], revision: 1,
    createdAt: AT, updatedAt: AT, owner: { agentId: 'codex', executorId: 'worker', model: 'synthetic-model' },
  } satisfies StoredQueueEntry;
  const control = { ...emptyStoredChatExecutionControl('instance'), entries: [entry] };
  const chat = normalizeChatRegistryEntry({ agentId: 'claude', projectPath: '/project',
    parentChatId: null, lineage: null,
    agentSettingsById: {}, carryOverSegments: [], agentOwnershipEpoch: 'synthetic-epoch',
    nativeSeedReceipt: null, carryOverMigrationQuarantine: null, pendingPreambleBoundary: null,
    preambleSelection: { revision: 0, orderedPreambleIds: [] } }, CHAT_ID);
  let announceReady: (executorId: string) => void = () => undefined;
  const drained: string[] = [];
  const paused: string[] = [];
  const handoffs = new QueuedAgentHandoffs({
    chats: { getChat: () => chat },
    execution: {
      ownsExecution: () => false,
      reserveTranscriptSnapshot: (chatId) => ({ chatId, reservationId: 'reservation-1' }),
      releaseTranscriptSnapshot: async () => undefined,
      readChatExecutionControl: async () => control,
      withChatExecutionControl: async (_chatId, operation) => operation(control),
      triggerDrain: async (chatId) => { drained.push(chatId); },
    } satisfies Pick<ChatExecutionCoordinator,
      'ownsExecution' | 'reserveTranscriptSnapshot' | 'releaseTranscriptSnapshot'
      | 'readChatExecutionControl' | 'withChatExecutionControl' | 'triggerDrain'>,
    handoffs: {
      resolveTarget: async () => { throw new DomainError('EXECUTOR_UNAVAILABLE', 'Executor is unavailable', 503, true); },
      createPreparation: () => { throw new Error('Unexpected preparation'); },
      validateQueuedTarget: async () => { throw new Error('Unexpected validation'); },
    } satisfies Pick<AgentHandoffService, 'resolveTarget' | 'createPreparation' | 'validateQueuedTarget'>,
    chatMutationLock: new KeyedPromiseLock(),
    currentTranscriptViewId: async () => 'view-1',
    isExecutorReady: () => false,
    isExecutorConfigured: () => true,
    onExecutorReady: (listener) => { announceReady = listener; },
  });

  const outcome = await handoffs.commit({
    chatId: CHAT_ID,
    entryId: 'entry-1',
    pauseOnFailure: async (_error, failed) => { paused.push(failed.id); },
  });
  announceReady('worker');

  expect({ outcome, paused, drained }).toEqual({ outcome: 'deferred', paused: [], drained: [CHAT_ID] });
});
