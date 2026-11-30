import { Database } from 'bun:sqlite';
import { describe, expect, test } from 'bun:test';
import { mkdir, open, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { TranscriptSearchStatusResponse } from '../../../common/chat-search.js';
import type { ClearChatRequest } from '../../../common/chat-clear.js';
import { isRecord } from '../../../common/json.js';
import { TRANSCRIPT_SEARCH_SCHEMA_VERSION } from '../../../server-agents/common/src/search/schema.js';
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

      await fixture.restartGarcon({ beforeStart: async () => {
        const path = join(fixture.dirs.workspace, 'chats.json');
        const registry: unknown = JSON.parse(await readFile(path, 'utf8'));
        if (!isRecord(registry) || !isRecord(registry.sessions) || !Object.hasOwn(registry.sessions, absent)) {
          throw new Error('The fixture registry does not contain the chat to remove.');
        }
        delete registry.sessions[absent];
        // Leaves a genuinely indexed orphan without using the live delete notification.
        await writeFile(path, `${JSON.stringify(registry)}\n`);
        expect(readIndexedState(derivedPath)).toEqual(indexed);
      } });

      await fixture.client.waitForSearchPhase(['ready'], { timeoutMs: 10_000 });
      expect((await fixture.client.listChats()).sessions.map(({ id }) => id).sort()).toEqual(survivors);
      expect(readIndexedState(derivedPath)).toEqual({
        states: indexed.states.filter(({ chat_id }) => chat_id !== absent),
        chunks: indexed.chunks.filter(({ chat_id }) => chat_id !== absent),
      });
      const found = await fixture.client.searchChats(query);
      expect(found.results.map(({ chatId }) => chatId).sort()).toEqual(survivors);
    });
  }, 60_000);

  test('[TLV5-SEARCH.03-SERVER-01] builds, searches, restarts idempotently, and prunes', async () => {
    await withIntegrationFixture('transcript-search-v9-availability', async (fixture) => {
      const corpus = await createSearchCorpusChats(fixture, SEARCH_CORPUS_TIER_S);
      await fixture.client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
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
    });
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

      for (const version of [7, 8] as const) {
        await fixture.restartGarcon({
          beforeStart: async () => installStaleDerivedIndex(fixture.dirs.workspace, version),
        });
        await fixture.client.waitForSearchPhase(['ready'], { timeoutMs: 30_000 });
        const snapshot = readDerivedIndexSnapshot(fixture.dirs.workspace);
        expect(snapshot.userVersion).toBe(TRANSCRIPT_SEARCH_SCHEMA_VERSION);
        const found = await fixture.client.searchChats({
          query: corpus.markerTerm,
          chatIds: [...corpus.denseChatIds],
        });
        expect(found.results.map((entry) => entry.chatId)).toEqual([...corpus.denseChatIds]);
      }

      const indexPath = join(fixture.dirs.workspace, INDEX_DIRECTORY, 'index.sqlite');
      await fixture.restartGarcon({
        beforeStart: async () => {
          const file = await open(indexPath, 'r+');
          try {
            await file.write(Buffer.alloc(512), 0, 512, 0);
          } finally {
            await file.close();
          }
        },
      });
      await fixture.client.waitForSearchPhase(['ready'], { timeoutMs: 30_000 });
      expect(readDerivedIndexSnapshot(fixture.dirs.workspace).userVersion).toBe(TRANSCRIPT_SEARCH_SCHEMA_VERSION);
      const recovered = await fixture.client.searchChats({
        query: corpus.markerTerm,
        chatIds: [...corpus.denseChatIds],
      });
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
