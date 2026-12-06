import { expect, test } from 'bun:test';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { KeyedPromiseLock } from '../../../common/keyed-lock.ts';
import { ChatRegistry } from '../../chats/store.ts';
import { TranscriptLedgerService } from '../../ledger/service.ts';
import { TranscriptLedgerStore } from '../../ledger/store.ts';
import { CommandLedger } from '../command-ledger.ts';
import { CommandSupport, type ChatCommandServiceDeps } from '../command-support.ts';
import { StartCommands } from '../start-commands.ts';

test('a failed registered plain start deletes its ledger before same-ID reuse', async () => {
  const root = await mkdtemp(join(tmpdir(), 'start-compensation-'));
  const chatId = '1700000000000001';
  const chats = new ChatRegistry(root);
  const store = new TranscriptLedgerStore(join(root, 'ledgers'));
  const transcripts = new TranscriptLedgerService(store);
  const failed = new Error('Synthetic launch failure');
  let failedView: string | undefined;
  const queue = {
    async runInitialInput(input) {
      const preparation = input.preparation;
      if (!preparation) throw new Error('Expected start preparation');
      const signal = new AbortController().signal;
      await preparation.prepare({ signal, assertAdmissionActive() {} });
      failedView = store.initializeCurrentView(chatId, { contentStartOrdinal: 1 }).viewId;
      await preparation.compensate();
      throw failed;
    },
  } satisfies Pick<ChatCommandServiceDeps['queue'], 'runInitialInput'>;
  const agents = {
    assertExecutorReady() {},
    hasAgent: () => true,
    executionPolicy: () => 'literal',
    assertExecutionModeSelectionSupported() {},
    async validateConfiguration() {},
  } satisfies Pick<ChatCommandServiceDeps['agents'], 'assertExecutorReady' | 'hasAgent'
    | 'executionPolicy' | 'assertExecutionModeSelectionSupported' | 'validateConfiguration'>;
  const settings = {
    async ensureInNormal() {},
    async removeFromAllOrderLists() {},
  } satisfies Pick<ChatCommandServiceDeps['settings'], 'ensureInNormal' | 'removeFromAllOrderLists'>;
  const inspectProject: ChatCommandServiceDeps['inspectProject'] =
    async projectPath => ({ kind: 'available', effectiveProjectKey: projectPath });
  const start = new StartCommands(new CommandSupport({
    chats, queue, agents, settings, transcripts, inspectProject,
    ledger: new CommandLedger(),
    chatMutationLock: new KeyedPromiseLock(),
  } as unknown as ChatCommandServiceDeps));

  try {
    await chats.init();
    await expect(start.submitStart({
      origin: 'interactive', chatId, agentId: 'shell', projectPath: root,
      model: 'shell', command: 'synthetic', clientRequestId: 'start', clientMessageId: 'input',
      permissionMode: 'default', thinkingMode: 'none',
      agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
    })).rejects.toThrow(failed);
    expect(chats.hasChat(chatId)).toBe(false);
    expect(store.existingCurrentView(chatId)).toBeNull();
    expect(store.initializeCurrentView(chatId, { contentStartOrdinal: 1 }).viewId).not.toBe(failedView);
  } finally {
    await transcripts.closeForShutdown();
    await rm(root, { recursive: true, force: true });
  }
});
