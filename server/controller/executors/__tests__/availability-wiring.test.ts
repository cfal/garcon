import { expect, test } from 'bun:test';
import type { AgentRegistry } from '../../agents/registry.js';
import type { ChatExecutionCoordinator } from '../../chat-execution/chat-execution-coordinator.js';
import { emptyStoredChatExecutionControl, type StoredQueueEntry } from '../../chat-execution/control-state.js';
import type { AgentOwnershipJournal } from '../../chats/agent-ownership-journal.js';
import { normalizeChatRegistryEntry } from '../../chats/registry-entry-codec.js';
import type { ChatRegistry } from '../../chats/store.js';
import { wireExecutorAvailability } from '../availability-wiring.js';
import type { ExecutorManager } from '../manager.js';

type AvailabilityListener = Parameters<ExecutorManager['onAvailabilityChanged']>[0];

test('a ready executor drains a chat whose next queued turn hands off onto it', async () => {
  let announce: AvailabilityListener = () => undefined;
  const drained = Promise.withResolvers<string>();
  const at = '2026-12-01T00:00:00.000Z';
  const entry = {
    id: 'entry-1', content: 'continue there', kind: 'turn', status: 'queued', images: [], revision: 1,
    createdAt: at, updatedAt: at, owner: { agentId: 'codex', executorId: 'worker', model: 'synthetic-model' },
  } satisfies StoredQueueEntry;
  const chat = normalizeChatRegistryEntry({ agentId: 'claude', projectPath: '/project',
    parentChatId: null, lineage: null,
    agentSettingsById: {}, carryOverSegments: [], agentOwnershipEpoch: 'synthetic-epoch',
    nativeSeedReceipt: null, carryOverMigrationQuarantine: null, pendingPreambleBoundary: null,
    preambleSelection: { revision: 0, orderedPreambleIds: [] } }, '1783725900000500');

  wireExecutorAvailability({
    executors: {
      onAvailabilityChanged: (listener) => { announce = listener; return () => undefined; },
      list: () => [],
    } satisfies Pick<ExecutorManager, 'onAvailabilityChanged' | 'list'>,
    agentRegistry: {
      executionSessionLost: () => undefined,
      executionSessionResumed: () => undefined,
    } satisfies Pick<AgentRegistry, 'executionSessionLost' | 'executionSessionResumed'>,
    chatRegistry: {
      listChatIds: () => ['chat-1'],
      getChat: () => chat,
    } satisfies Pick<ChatRegistry, 'listChatIds' | 'getChat'>,
    ownershipJournal: {
      retryProviderCleanup: async () => undefined,
    } satisfies Pick<AgentOwnershipJournal, 'retryProviderCleanup'>,
    queue: {
      readChatExecutionControl: async () => ({ ...emptyStoredChatExecutionControl('instance'), entries: [entry] }),
      retryQueuedSteers: () => undefined,
      triggerDrain: async (chatId) => { drained.resolve(chatId); },
    } satisfies Pick<ChatExecutionCoordinator, 'readChatExecutionControl' | 'retryQueuedSteers' | 'triggerDrain'>,
    publishProcessing: () => undefined,
  });

  announce('worker', 'ready');

  expect(await drained.promise).toBe('chat-1');
});
