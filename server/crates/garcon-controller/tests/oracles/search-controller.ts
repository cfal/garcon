import { mkdtempSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { AssistantMessage } from '../../../../../common/chat-types.ts';
import { parseChatSearchResponse } from '../../../../../common/chat-search.ts';
import { TranscriptSearchService } from '../../../../legacy/server-agents/common/src/search/transcript-search-service.ts';
import { TranscriptSearchController } from '../../../../legacy/server/controller/chats/search/controller.ts';
import { TranscriptSearchUnavailableError } from '../../../../legacy/server/controller/chats/search/errors.ts';
import { transcriptViewId } from '../../../../legacy/server/controller/ledger/contracts.ts';

type Deps = ConstructorParameters<typeof TranscriptSearchController>[0];
type Search = Parameters<TranscriptSearchController['search']>[0];

const at = '2030-01-01T12:00:00.000Z';
const logger = { debug() {}, info() {}, warn() {}, error() {} };
const messages = {
  first: ['syntheticmarker alpha', 'syntheticmarker bravo', 'unrelated text'],
  second: ['syntheticmarker charlie'],
};

// Uses the actual search workers and the ledger input shape from controller-service.test.js.
export async function searchCatalog(options: Search, state: 'ready' | 'disabled' | 'aborted' | 'closed' = 'ready') {
  const workspace = mkdtempSync(join(tmpdir(), 'search-controller-parity-'));
  const views = new Map(Object.entries(messages).map(([chatId, bodies]) => {
    const viewId = transcriptViewId(`view-${chatId}`);
    return [chatId, {
      view: { viewId, status: 'current' as const, createdAt: at, contentStartOrdinal: 1 },
      rows: bodies.map((content, index) => ({
        kind: 'provider-row' as const, viewId, ordinal: index + 1, at, providerMeta: null,
        message: new AssistantMessage(at, content),
      })),
    }];
  }));
  const ledger: Deps['ledger'] = {
    existingCurrentView: (id) => views.get(id)?.view ?? null,
    highWatermark(id) {
      const data = views.get(id)!;
      return { viewId: data.view.viewId, ordinal: data.rows.length };
    },
    replayRows(id, viewId, after, through, limit) {
      const data = views.get(id);
      return viewId === data?.view.viewId
        ? data.rows.filter((row) => row.ordinal > after && row.ordinal <= through).slice(0, limit)
        : [];
    },
    subscribe: () => () => {},
  };
  const service = new TranscriptSearchService({ workspaceDirectory: workspace, logger });
  const controller = new TranscriptSearchController({
    service, ledger, logger,
    listChatIds: () => [...views.keys()],
    hasChat: (id) => views.has(id),
    adoption: { async ensure() { throw new Error('unexpected adoption'); } },
  });
  try {
    if (state === 'closed') await controller.close();
    else if (state !== 'disabled') {
      await controller.start();
      const deadline = performance.now() + 5_000;
      while (controller.status().phase !== 'ready') {
        if (performance.now() >= deadline) throw new Error('search did not reach ready');
        await Bun.sleep(5);
      }
    }
    const signal = state === 'aborted' ? AbortSignal.abort() : undefined;
    try {
      const response = { query: options.query, ...await controller.search({ ...options, signal }) };
      return parseChatSearchResponse({
        query: options.query, mode: response.mode, snippetLimit: response.snippetLimit,
        offset: response.page.offset, limit: response.page.limit,
      }, response);
    } catch (error) {
      if (error instanceof TranscriptSearchUnavailableError) {
        return { code: error.code, message: error.message, status: error.status, retryable: error.retryable };
      }
      if (signal?.aborted && error instanceof Error && error.name === 'AbortError') return { aborted: true };
      throw error;
    }
  } finally {
    await controller.close();
    rmSync(workspace, { recursive: true, force: true });
  }
}
