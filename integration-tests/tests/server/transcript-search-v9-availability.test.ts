import { Database } from 'bun:sqlite';
import { describe, expect, test } from 'bun:test';
import { mkdir, open, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { TranscriptSearchStatusResponse } from '../../../contract/chat-search.js';
import type { ClearChatRequest } from '../../../contract/chat-clear.js';
import { isRecord } from '../../../contract/json.js';
import type { SettingsChangedMessage, TranscriptSearchStatusMessage } from '../../../contract/ws-events.js';
import { TRANSCRIPT_SEARCH_SCHEMA_VERSION } from '../../../legacy/server-agents/common/src/search/schema.js';
import {
  SEARCH_CORPUS_TIER_S,
  bulkAppendCorpusRows,
  createSearchCorpusChats,
  readDerivedIndexSnapshot,
} from '../../support/search-corpus-fixture.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const INDEX_DIRECTORY = 'transcript-search';

function indexPath(fixture: IntegrationFixture): string {
  return join(fixture.dirs.workspace, INDEX_DIRECTORY, 'index.sqlite');
}

function readIndexedState(path: string) {
  const db = new Database(path, { readonly: true });
  try {
    return {
      states: db.query<{ chat_id: string }, []>('SELECT * FROM search_chat_state ORDER BY chat_id').all(),
      chunks: db.query<{ chat_id: string }, []>('SELECT * FROM search_chunks ORDER BY id').all(),
    };
  } finally {
    db.close();
  }
}

async function installStaleDerivedIndex(workspaceDir: string, version: 7 | 8): Promise<void> {
  const directory = join(workspaceDir, INDEX_DIRECTORY);
  const path = join(directory, 'index.sqlite');
  await rm(directory, { recursive: true, force: true });
  await mkdir(directory, { recursive: true });
  const db = new Database(path, { create: true });
  try {
    db.exec(`PRAGMA user_version = ${version}`);
    db.exec('CREATE TABLE stale_search_marker(value TEXT)');
  } finally {
    db.close();
  }
}

describe('transcript search v9 availability', () => {
  test('[TLV5-SEARCH.05-SERVER-01] a current view with no searchable rows is pending, failed, and indexed only at its own acknowledgement', async () => {
    await withIntegrationFixture('transcript-search-empty-view-health', async (fixture) => {
      const chatId = fixture.newChatId();
      const marker = 'syntheticemptyviewpredecessor';
      const query = { query: marker, chatIds: [chatId] };
      const { client } = fixture;
      const start = await client.startChat({
        chatId, agentId: 'shell', model: 'sh', projectPath: fixture.executionDirs.project,
        permissionMode: 'default', thinkingMode: 'none', origin: 'interactive',
        agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
        clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        command: `printf %s ${marker}`,
      });
      expect((await client.waitForTurnTerminal(chatId, start.turnId)).type).toBe('agent-run-finished');
      await client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
      await client.waitForChatSearch(query, ({ index, results }) => index.indexedChatCount === 1 && results.length === 1);
      const old = await client.getMessages(chatId);
      expect(old.lastOrdinal).toBeGreaterThan(0);

      const db = new Database(indexPath(fixture));
      const state = () => db.query<{
        view: string; status: string; indexed: number; target: number;
      }, [string]>(`
        SELECT transcript_view_id AS view, status, indexed_through AS indexed, target_through AS target
        FROM search_chat_state WHERE chat_id = ?
      `).get(chatId);
      const count = (view: string) => db.query<{ n: number }, [string, string]>(`
        SELECT COUNT(*) AS n FROM search_chunks WHERE chat_id = ? AND transcript_view_id = ?
      `).get(chatId, view)!.n;
      let current: Awaited<ReturnType<typeof client.getMessages>>;
      try {
        // The old acknowledgement stays readable while the new view's writer is held.
        db.exec('PRAGMA busy_timeout = 3000; BEGIN IMMEDIATE');
        expect(state()).toEqual({ view: old.transcriptViewId, status: 'indexed', indexed: old.lastOrdinal, target: old.lastOrdinal });
        expect(count(old.transcriptViewId)).toBeGreaterThan(0);
        await client.post('/api/v1/chats/clear', {
          chatId, transcriptViewId: old.transcriptViewId, lastOrdinal: old.lastOrdinal, target: { kind: 'all' },
        } satisfies ClearChatRequest);
        current = await client.getMessages(chatId);
        expect(current.transcriptViewId).not.toBe(old.transcriptViewId);
        expect(current.messages).toEqual([]);
        expect(current.lastOrdinal).toBe(1); // Clear retains the non-searchable session row.
        const pending = await client.searchChats(query);
        expect(pending.results).toEqual([]);
        expect(pending.index).toMatchObject({
          indexedChatCount: 0, pendingChatCount: 1, failedChatCount: 0, unindexedChatCount: 0, failedChats: [],
        });

        const quotedView = db.query<{ literal: string }, [string]>('SELECT quote(?) AS literal').get(current.transcriptViewId)!.literal;
        // Reject completion, but not the worker's durable failure write for that view.
        db.exec(`CREATE TRIGGER reject_empty_view_finish BEFORE UPDATE OF status ON search_chat_state
          WHEN NEW.transcript_view_id = ${quotedView} AND NEW.status = 'indexed'
          BEGIN SELECT RAISE(ABORT, 'synthetic empty view completion failure'); END;
          COMMIT`);
        const deadline = Date.now() + 10_000;
        while (state()?.status !== 'failed' && Date.now() < deadline) await Bun.sleep(25);
        expect(state()).toEqual({
          view: current.transcriptViewId, status: 'failed', indexed: current.lastOrdinal, target: current.lastOrdinal,
        });
        expect(count(current.transcriptViewId)).toBe(0);
        // Remove the fault before a search reader can reopen and reject the extra trigger.
        db.exec('DROP TRIGGER reject_empty_view_finish');
        const failed = await client.waitForChatSearch(query, ({ index }) => index.failedChatCount === 1);
        expect(failed.results).toEqual([]);
        expect(failed.index).toMatchObject({
          indexedChatCount: 0, pendingChatCount: 0, failedChatCount: 1, unindexedChatCount: 0,
          failedChats: [{
            chatId, transcriptViewId: current.transcriptViewId, stage: 'indexing',
            indexedThroughOrdinal: current.lastOrdinal, targetThroughOrdinal: current.lastOrdinal,
          }],
        });
      } finally {
        db.close();
      }

      await fixture.restartGarcon();
      const repaired = await fixture.client.waitForChatSearch(query, ({ index }) => index.indexedChatCount === 1);
      expect(repaired.results).toEqual([]);
      expect(repaired.index).toMatchObject({
        indexedChatCount: 1, pendingChatCount: 0, failedChatCount: 0, unindexedChatCount: 0, failedChats: [],
      });
      expect(await fixture.client.getMessages(chatId)).toMatchObject({
        transcriptViewId: current.transcriptViewId, lastOrdinal: current.lastOrdinal, messages: [],
      });
      expect(readIndexedState(indexPath(fixture))).toMatchObject({
        states: [{
          chat_id: chatId, transcript_view_id: current.transcriptViewId, status: 'indexed',
          indexed_through: current.lastOrdinal, target_through: current.lastOrdinal, last_error_code: null,
        }],
        chunks: [],
      });
    });
  }, 60_000);

  test('[TLV5-SEARCH.03-SERVER-02] rejects matches from the replaced view while old index rows still exist', async () => {
    await withIntegrationFixture('transcript-search-replacement-fence', async (fixture) => {
      const { client } = fixture;
      const oldTerm = 'syntheticoldviewmarker';
      const newTerm = 'syntheticnewviewmarker';
      const startShell = async (chatId: string) => {
        const start = await client.startChat({
          chatId, agentId: 'shell', model: 'sh', projectPath: fixture.executionDirs.project,
          permissionMode: 'default', thinkingMode: 'none', origin: 'interactive',
          agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
          clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
          command: `printf %s ${oldTerm}`,
        });
        expect((await client.waitForTurnTerminal(chatId, start.turnId)).type).toBe('agent-run-finished');
      };
      const chatId = fixture.newChatId();
      const peerId = fixture.newChatId();
      await client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
      await startShell(chatId);
      await startShell(peerId);
      const oldQuery = { query: oldTerm, chatIds: [chatId, peerId] };
      await client.waitForChatSearch(oldQuery, ({ results }) => results.length === 2);
      const before = await client.getMessages(chatId);
      const db = new Database(indexPath(fixture));
      const count = (view: string) => db.query<{ n: number }, [string, string]>(`
        SELECT COUNT(*) AS n FROM search_chunks WHERE chat_id = ? AND transcript_view_id = ?
      `).get(chatId, view)!.n;
      let currentView: string;
      try {
        // Holds the index writer, not the ledger writer or the read-only search worker.
        db.exec('PRAGMA busy_timeout = 3000; BEGIN IMMEDIATE');
        const oldChunks = count(before.transcriptViewId);
        expect(oldChunks).toBeGreaterThan(0);
        await client.post('/api/v1/chats/clear', {
          chatId, transcriptViewId: before.transcriptViewId, lastOrdinal: before.lastOrdinal, target: { kind: 'all' },
        } satisfies ClearChatRequest);
        currentView = (await client.getMessages(chatId)).transcriptViewId;
        expect(currentView).not.toBe(before.transcriptViewId);
        expect((await client.searchChats(oldQuery)).results.map(({ chatId }) => chatId)).toEqual([peerId]);
        const turn = await client.runChat({
          chatId, command: `printf %s ${newTerm}`,
          clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        });
        expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
        expect((await client.searchChats(oldQuery)).results.map((result) => result.chatId)).toEqual([peerId]);
        expect((await client.searchChats({ query: newTerm, chatIds: [chatId] })).results).toEqual([]);
        expect(count(before.transcriptViewId)).toBe(oldChunks);
        expect(count(currentView)).toBe(0);
      } finally {
        db.close();
      }
      const updated = await client.waitForChatSearch({ query: newTerm, chatIds: [chatId] }, ({ results }) => results.length === 1);
      expect(updated.results.map(({ chatId, transcriptViewId }) => ({ chatId, transcriptViewId })))
        .toEqual([{ chatId, transcriptViewId: currentView }]);
      const derived = new Database(indexPath(fixture), { readonly: true });
      try {
        expect(derived.query<{ viewId: string }, [string]>(`
          SELECT DISTINCT transcript_view_id AS viewId FROM search_chunks WHERE chat_id = ?
        `).all(chatId)).toEqual([{ viewId: currentView }]);
      } finally {
        derived.close();
      }
      expect((await client.searchChats(oldQuery)).results.map(({ chatId }) => chatId)).toEqual([peerId]);
    });
  }, 60_000);

  test('[TLV5-SEARCH.06-SERVER-01] startup prunes only absent registry chats without rewriting live frontiers', async () => {
    await withIntegrationFixture('transcript-search-startup-prune-scope', async (fixture) => {
      const corpus = await createSearchCorpusChats(fixture, {
        ...SEARCH_CORPUS_TIER_S, denseChats: 3, sparseChats: 0, oversizedChat: false,
      });
      const [survivorA, absent, survivorB] = corpus.denseChatIds;
      if (!survivorA || !absent || !survivorB) throw new Error('Expected three indexed fixture chats.');
      const survivors = [survivorA, survivorB].sort();
      const { client } = fixture;
      await client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
      const query = { query: corpus.markerTerm };
      await client.waitForChatSearch(query, ({ results, index }) => results.length === 3 && index.pendingChatCount === 0);
      const derivedPath = indexPath(fixture);
      const indexed = readIndexedState(derivedPath);
      expect(indexed.states.map(({ chat_id }) => chat_id)).toEqual([...corpus.denseChatIds].sort());
      expect(indexed.chunks.some(({ chat_id }) => chat_id === absent)).toBe(true);

      await fixture.restartGarcon({
        beforeStart: async () => {
          const path = join(fixture.dirs.workspace, 'chats.json');
          const registry: unknown = JSON.parse(await readFile(path, 'utf8'));
          if (!isRecord(registry) || !isRecord(registry.sessions) || !Object.hasOwn(registry.sessions, absent)) {
            throw new Error('The fixture registry does not contain the chat to remove.');
          }
          delete registry.sessions[absent];
          // Leaves a genuinely indexed orphan without using the live delete notification.
          await writeFile(path, `${JSON.stringify(registry)}\n`);
          expect(readIndexedState(derivedPath)).toEqual(indexed);
        },
        // The startup prune runs in the background. Attach the browser after
        // it finishes so the trace starts at the same search state on both stacks.
        beforeConnect: async (replacement) => {
          await replacement.waitForSearchPhase(['ready'], { timeoutMs: 10_000 });
        },
      });
      expect((await fixture.client.listChats()).sessions.map(({ id }) => id).sort()).toEqual(survivors);
      expect(readIndexedState(derivedPath)).toEqual({
        states: indexed.states.filter(({ chat_id }) => chat_id !== absent),
        chunks: indexed.chunks.filter(({ chat_id }) => chat_id !== absent),
      });
      const found = await fixture.client.searchChats(query);
      expect(found.results.map(({ chatId }) => chatId).sort()).toEqual(survivors);
    }, { executorReadiness: 'primary-and-bulk' });
  }, 60_000);

  test('[TLV5-SEARCH.03-SERVER-01] builds, searches, restarts idempotently, and prunes', async () => {
    await withIntegrationFixture('transcript-search-v9-availability', async (fixture) => {
      const corpus = await createSearchCorpusChats(fixture, SEARCH_CORPUS_TIER_S);
      const { client } = fixture;
      const afterIndex = client.markEvents();
      const { settings } = await client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
      // The settings snapshot broadcasts independently of the HTTP response.
      await client.waitForEvent((event): event is SettingsChangedMessage =>
        event.type === 'settings-changed' && event.settings.version === settings.version
          && event.settings.features.transcriptSearch.enabled,
      'transcript search enabled settings snapshot', { afterIndex });
      await fixture.restartGarcon({
        beforeStart: async () => {
          await bulkAppendCorpusRows(fixture.dirs.workspace, corpus, SEARCH_CORPUS_TIER_S);
          await rm(join(fixture.dirs.workspace, INDEX_DIRECTORY), { recursive: true, force: true });
        },
      });

      const ready = await fixture.client.waitForSearchPhase(['ready'], { timeoutMs: 60_000 });
      expect(ready.chats.failed).toBe(0);
      const result = await fixture.client.waitForChatSearch(
        { query: corpus.markerTerm, limit: 20 },
        (response) => response.index.pendingChatCount === 0
          && response.results.some((entry) => entry.chatId === corpus.denseChatIds[0]),
        { timeoutMs: 30_000 },
      );
      expect(result.results.length).toBeGreaterThan(0);
      expect(result.results.every((entry) => corpus.denseChatIds.includes(entry.chatId))).toBe(true);

      const before = readDerivedIndexSnapshot(fixture.dirs.workspace);
      expect(before.userVersion).toBe(TRANSCRIPT_SEARCH_SCHEMA_VERSION);
      await fixture.restartGarcon();
      await fixture.client.waitForSearchPhase(['ready'], { timeoutMs: 5_000 });
      const after = readDerivedIndexSnapshot(fixture.dirs.workspace);
      expect(after.stateStamps).toEqual(before.stateStamps);
      expect(after.maxChunkId).toBe(before.maxChunkId);
      expect(after.chunkCount).toBe(before.chunkCount);

      const deletedChatId = corpus.denseChatIds.at(-1)!;
      await fixture.client.deleteChat(deletedChatId);
      await fixture.client.waitForSearchPhase(['ready'], { timeoutMs: 30_000 });
      const pruned = await fixture.client.searchChats({ query: corpus.markerTerm, limit: 20 });
      expect(pruned.results.some((entry) => entry.chatId === deletedChatId)).toBe(false);
      const indexPath = join(fixture.dirs.workspace, INDEX_DIRECTORY, 'index.sqlite');
      const db = new Database(indexPath, { readonly: true });
      try {
        const count = db.query('SELECT COUNT(*) AS n FROM search_chunks WHERE chat_id = ?')
          .get(deletedChatId) as { n: number };
        expect(count.n).toBe(0);
      } finally {
        db.close();
      }
      expect(await rejectionOf(stat(join(
        fixture.dirs.workspace,
        'transcript-ledgers',
        deletedChatId,
      )))).toMatchObject({ code: 'ENOENT' });
    }, { executorReadiness: 'primary-and-bulk' });
  }, 120_000);

  test('[TLV5-SEARCH.10-SERVER-01] discards v7/v8 files and recreates corrupt current index files', async () => {
    await withIntegrationFixture('transcript-search-v9-recreation', async (fixture) => {
      const corpus = await createSearchCorpusChats(fixture, {
        ...SEARCH_CORPUS_TIER_S,
        denseChats: 1,
        denseRowsPerChat: 20,
        maxChatRows: 20,
        sparseChats: 0,
      });
      await fixture.client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
      const query = { query: corpus.markerTerm, chatIds: [...corpus.denseChatIds] };

      for (const version of [7, 8] as const) {
        await fixture.restartGarcon({
          beforeStart: async () => installStaleDerivedIndex(fixture.dirs.workspace, version),
        });
        await fixture.client.waitForSearchPhase(['ready'], { timeoutMs: 30_000 });
        const snapshot = readDerivedIndexSnapshot(fixture.dirs.workspace);
        expect(snapshot.userVersion).toBe(TRANSCRIPT_SEARCH_SCHEMA_VERSION);
        const found = await fixture.client.searchChats(query);
        expect(found.results.map((entry) => entry.chatId)).toEqual([...corpus.denseChatIds]);
      }

      // This covers public recovery, not the worker-only retirement schedule.
      const { client } = fixture;
      const pid = fixture.garcon.pid;
      expect(pid).not.toBeNull();
      const chatId = corpus.denseChatIds[0]!;
      const instanceId = async () => (await client.getChatSnapshot(chatId, 0)).transientFeed.serverInstanceId;
      const beforeInstance = await instanceId();
      const waitForLiveStatus = (phase: 'disabled' | 'ready', indexed: number, afterIndex: number) =>
        client.waitForEvent((event): event is TranscriptSearchStatusMessage => (
          event.type === 'transcript-search-status' && event.status.phase === phase
            && event.status.chats.indexed === indexed
        ), `live recreation status: ${phase}, ${indexed} indexed`, { afterIndex, timeoutMs: 30_000 });
      const beforeDisable = client.markEvents();
      await client.updateSettings({ features: { transcriptSearch: { enabled: false } } });
      await waitForLiveStatus('disabled', 0, beforeDisable);
      const disabled = await client.get<TranscriptSearchStatusResponse>('/api/v1/chats/search/status');
      expect(disabled).toMatchObject({ phase: 'disabled', chats: { indexed: 0 } });
      expect(await rejectionOf(stat(indexPath(fixture)))).toMatchObject({ code: 'ENOENT' });

      await installStaleDerivedIndex(fixture.dirs.workspace, 8);
      const beforeEnable = client.markEvents();
      await client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
      const ready = await waitForLiveStatus('ready', 1, beforeEnable);
      const liveStatus = await client.get<TranscriptSearchStatusResponse>('/api/v1/chats/search/status');
      expect(liveStatus).toMatchObject({ phase: ready.status.phase, chats: ready.status.chats });
      expect(readDerivedIndexSnapshot(fixture.dirs.workspace).userVersion).toBe(TRANSCRIPT_SEARCH_SCHEMA_VERSION);
      const liveFound = await client.searchChats(query);
      expect(liveFound.results.map((entry) => entry.chatId)).toEqual([chatId]);
      expect(await instanceId()).toBe(beforeInstance);
      expect(fixture.garcon.pid).toBe(pid);

      await fixture.restartGarcon({
        beforeStart: async () => {
          const file = await open(indexPath(fixture), 'r+');
          try {
            await file.write(Buffer.alloc(512), 0, 512, 0);
          } finally {
            await file.close();
          }
        },
      });
      await fixture.client.waitForSearchPhase(['ready'], { timeoutMs: 30_000 });
      expect(readDerivedIndexSnapshot(fixture.dirs.workspace).userVersion).toBe(TRANSCRIPT_SEARCH_SCHEMA_VERSION);
      const recovered = await fixture.client.searchChats(query);
      expect(recovered.results.map((entry) => entry.chatId)).toEqual([...corpus.denseChatIds]);
    });
  }, 120_000);

  test('[TLV5-SEARCH.09-SERVER-01] reports the disabled HTTP contract', async () => {
    await withIntegrationFixture('transcript-search-v9-disabled', async (fixture) => {
      const status = await fixture.client.get<TranscriptSearchStatusResponse>(
        '/api/v1/chats/search/status',
      );
      expect(status.phase).toBe('disabled');
      expect(status.chats).toEqual({
        total: 0,
        indexed: 0,
        pending: 0,
        failed: 0,
        unindexed: 0,
      });

      const search = await fixture.client.timedSearchChats({ query: 'syntheticmarker' });
      expect(search.status).toBe(409);
      expect(search.body.errorCode).toBe('TRANSCRIPT_SEARCH_DISABLED');
    });
  });
});
