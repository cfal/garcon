import { expect, test } from 'bun:test';
import { mkdir, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { UnavailableChatHistoryError } from '../../support/garcon-client.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { LedgerFixture } from '../../support/ledger-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const SEGMENT = '44444444-4444-4444-8444-444444444444';
const SEGMENT_INDEX = '{"synthetic":"carryover segment index"}\n';

async function completedShellChat(fixture: IntegrationFixture, marker: string): Promise<string> {
  const chatId = fixture.newChatId();
  const started = await fixture.client.startChat({
    chatId, agentId: 'shell', model: 'sh', projectPath: fixture.executionDirs.project,
    permissionMode: 'default', thinkingMode: 'none',
    agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} }, origin: 'interactive',
    clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
    command: `printf '%s' ${marker}`,
  });
  expect((await fixture.client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
  await fixture.client.waitForProcessing(chatId, false);
  expect(JSON.stringify((await fixture.client.getMessages(chatId)).messages)).toContain(marker);
  return chatId;
}

async function updateRegistryChat(
  fixture: IntegrationFixture,
  chatId: string,
  update: (chat: Record<string, unknown>) => void,
): Promise<void> {
  const registryPath = join(fixture.dirs.workspace, 'chats.json');
  const registry = JSON.parse(await readFile(registryPath, 'utf8')) as {
    sessions?: Record<string, Record<string, unknown>>;
  };
  const chat = registry.sessions?.[chatId];
  if (!chat) throw new Error(`Chat ${chatId} is missing from the registry.`);
  update(chat);
  await writeFile(registryPath, JSON.stringify(registry));
}

function currentRows(fixture: IntegrationFixture, chatId: string) {
  const store = new LedgerFixture(join(fixture.dirs.workspace, 'transcript-ledgers'));
  try {
    const view = store.currentView(chatId);
    return view ? store.tailRows(chatId, view.viewId, 100) : null;
  } finally {
    store.close();
  }
}

test('[TLV5-ADOPT.01-SERVER-SEED-01] seeds a never-opened chat without carryover with a reload notice and imports it on Reload', async () => {
  await withIntegrationFixture('unimported-chat-seed', async (fixture) => {
    const marker = `unimported${crypto.randomUUID().replaceAll('-', '')}`;
    const chatId = await completedShellChat(fixture, marker);
    await fixture.restartGarcon({ beforeStart: async () => {
      await rm(join(fixture.dirs.workspace, 'transcript-ledgers', chatId), { recursive: true, force: true });
    } });

    const seeded = await fixture.client.getMessages(chatId);
    expect(seeded.messages.map((entry) => entry.message)).toEqual([
      expect.objectContaining({ type: 'transcript-notice', detail: { type: 'history-not-imported' } }),
    ]);
    expect(JSON.stringify(seeded.messages)).not.toContain(marker);
    expect(currentRows(fixture, chatId)?.map((row) => row.kind)).toEqual(['session', 'notice']);

    await fixture.client.reloadChat(chatId);
    const reloaded = await fixture.client.getMessages(chatId);
    expect(reloaded.transcriptViewId).not.toBe(seeded.transcriptViewId);
    expect(JSON.stringify(reloaded.messages)).toContain(marker);
    expect(reloaded.messages.some((entry) => entry.message.type === 'transcript-notice'
      && (entry.message as { detail?: { type?: string } }).detail?.type === 'history-not-imported')).toBe(false);
  });
}, 60_000);

test('[TLV5-ADOPT.02-SERVER-REFUSAL-01] refuses a never-opened chat that still holds carryover and leaves its segment files untouched', async () => {
  await withIntegrationFixture('unimported-chat-carryover', async (fixture) => {
    const chatId = await completedShellChat(fixture, `carryover${crypto.randomUUID().replaceAll('-', '')}`);
    const segment = join(fixture.dirs.workspace, 'carryover-transcripts', 'segments', SEGMENT);
    await fixture.restartGarcon({ beforeStart: async () => {
      await rm(join(fixture.dirs.workspace, 'transcript-ledgers', chatId), { recursive: true, force: true });
      await mkdir(segment, { recursive: true });
      await writeFile(join(segment, 'index.json'), SEGMENT_INDEX);
      await updateRegistryChat(fixture, chatId, (chat) => {
        chat.carryOverSegments = [{
          id: SEGMENT, agentId: 'shell', model: 'sh', capturedAt: '2026-01-01T00:00:00.000Z',
          storedMessageCount: 1, visibleMessageCount: 1, trailingHandoff: null,
        }];
      });
    } });

    const refusedHistory = {
      kind: 'degraded' as const, errorCode: 'CARRYOVER_NOT_IMPORTED', retryable: false,
      message: expect.stringContaining('Open it once with Garcon 0.4.2'),
    };
    const refused = await rejectionOf(fixture.client.getMessages(chatId));
    expect(refused).toBeInstanceOf(UnavailableChatHistoryError);
    expect((refused as UnavailableChatHistoryError).historyState).toEqual(refusedHistory);
    expect(await fixture.client.post<unknown>('/api/v1/chats/combined-messages', {
      chatId, direction: 'backward', anchorsRemaining: 10,
    })).toEqual({ historyState: refusedHistory, chatId, messages: [] });
    expect(currentRows(fixture, chatId)).toBeNull();
    await fixture.client.reloadChat(chatId).then(
      () => { throw new Error('Reload must not adopt a chat that holds carryover.'); },
      () => undefined,
    );
    expect(currentRows(fixture, chatId)).toBeNull();
    expect(await readFile(join(segment, 'index.json'), 'utf8')).toBe(SEGMENT_INDEX);
    expect((await stat(segment)).isDirectory()).toBe(true);
  });
}, 60_000);
