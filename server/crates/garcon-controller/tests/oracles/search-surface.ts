import { deepStrictEqual, equal } from 'node:assert/strict';
import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { AssistantMessage } from '../../../../../common/chat-types.ts';
import { parseChatSearchResponse } from '../../../../../common/chat-search.ts';
import { GarconProcess } from '../../../../../integration-tests/support/garcon-process.ts';
import { readDerivedIndexSnapshot } from '../../../../../integration-tests/support/search-corpus-fixture.ts';
import { transcriptViewId } from '../../../../legacy/server/controller/ledger/contracts.ts';
import { TranscriptLedgerStore } from '../../../../legacy/server/controller/ledger/store.ts';

const chatId = '1000000000001000';
const view = transcriptViewId('search-surface-view');
const at = '2030-01-01T12:00:00.000Z';
const search = { query: '  syntheticmarker  ', mode: 'prefix', snippetLimit: 1, limit: 5 } as const;

async function probe() {
  const repoRoot = resolve(import.meta.dir, '../../../../..');
  const root = await mkdtemp(join(tmpdir(), 'search-surface-'));
  const workspaceDir = join(root, 'workspace');
  const projectDir = join(root, 'project');
  const configDir = join(root, 'config');
  const homeDir = join(root, 'home');
  try {
    await mkdir(workspaceDir);
    await mkdir(projectDir);
    for (const [name, data] of Object.entries({
      'workspace-version': { version: 10 },
      'api-provider-assignments': { version: 1, revision: 0, assignments: {} },
      'project-settings': { features: { transcriptSearch: { enabled: true } } },
      chats: { version: 6, sessions: { [chatId]: {
        agentId: 'direct-openai-compatible', agentOwnershipEpoch: 'search-epoch',
        agentSettingsById: {}, projectPath: projectDir, carryOverSegments: [],
        nativeSeedReceipt: null, carryOverMigrationQuarantine: null, parentChatId: null, lineage: null,
      } } },
    })) {
      await writeFile(join(workspaceDir, `${name}.json`), JSON.stringify(data), { mode: 0o600 });
    }
    const ledger = new TranscriptLedgerStore(join(workspaceDir, 'transcript-ledgers'), { now: () => at });
    try {
      ledger.initializeCurrentView(chatId, {
        viewId: view, contentStartOrdinal: 1,
        rows: [{ kind: 'provider-row', at, providerMeta: null, message: new AssistantMessage(at, 'syntheticmarker indexed text') }],
      });
    } finally {
      ledger.close();
    }
    const run = async (controller: 'original' | 'rust', rebuild: boolean) => {
      process.env.GARCON_TEST_CONTROLLER = controller;
      const server = await GarconProcess.start({
        repoRoot, workspaceDir, projectDir, configDir, homeDir,
        environment: { GARCON_WEB_BUILD_DIR: join(repoRoot, 'server/parity/fixtures/web-build') },
      });
      try {
        const request = async (suffix: string, body?: unknown) => {
          const response = await fetch(`${server.baseUrl}/api/v1/chats/search${suffix}`, {
            headers: { authorization: `Bearer ${server.authToken}`, 'content-type': 'application/json' },
            ...(body === undefined ? {} : { method: 'POST', body: JSON.stringify(body) }),
            signal: AbortSignal.timeout(5_000),
          });
          const data = await response.json();
          equal(response.status, 200, `${controller} ${suffix}: ${JSON.stringify(data)}`);
          return data;
        };
        if (rebuild) equal((await request('/rebuild', {})).success, true);
        const deadline = performance.now() + 10_000;
        while ((await request('/status')).phase !== 'ready') {
          if (performance.now() >= deadline) throw new Error(`${controller} search did not reach ready\n${server.describeLogs()}`);
          await Bun.sleep(10);
        }
        const result = parseChatSearchResponse(search, await request('', search));
        equal(result.results.length, 1);
        equal(result.results[0]?.snippets[0]?.text, 'syntheticmarker indexed text');
        equal(result.index.indexedChatCount, 1);
        const match = result.results[0]!;
        const navigation = await request('/navigate', {
          chatId: match.chatId, transcriptViewId: match.transcriptViewId, ordinal: match.snippets[0]?.ordinal,
        });
        deepStrictEqual(navigation, { chatId, ordinal: 1 });
        return result;
      } finally {
        await server.stop();
      }
    };
    const indexState = () => {
      const { stateStamps, chunkCount, maxChunkId } = readDerivedIndexSnapshot(workspaceDir);
      return { stateStamps, chunkCount, maxChunkId };
    };
    const original = await run('original', false);
    const originalIndex = indexState();
    deepStrictEqual(await run('rust', false), original);
    deepStrictEqual(indexState(), originalIndex);
    deepStrictEqual(await run('rust', true), original);
    const rebuiltIndex = indexState();
    deepStrictEqual(await run('original', false), original);
    deepStrictEqual(indexState(), rebuiltIndex);
    console.log('Search query and navigation match; both controllers reopen the other controller\'s index.');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

await probe();
