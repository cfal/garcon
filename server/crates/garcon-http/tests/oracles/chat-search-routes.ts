import { chatIdCreatedAt } from '../../../../../common/chat-id.ts';
import { TranscriptSearchUnavailableError } from '../../../../legacy/server/controller/chats/search/errors.ts';
import { TranscriptSearchSettingsError } from '../../../../legacy/server/controller/chats/search/settings-coordinator.ts';
import { createChatSearchRoutes } from '../../../../legacy/server/controller/routes/chat-search-routes.ts';

type Deps = Parameters<typeof createChatSearchRoutes>[0];
const ids = ['1000000000001000', '1000000000002000'];

// Drives the production handlers with the cases from chats-search.test.js.
export async function searchRoute(
  operation: 'search' | 'navigate' | 'status' | 'rebuild',
  body: unknown,
  state = 'ready',
) {
  const calls: unknown[] = [];
  const registry = {
    getChat: (id: string) => ids.includes(id) ? {} : undefined,
    listAllChats: () => Object.fromEntries(ids.map((id) => [id, {}])),
  } as Deps['registry'];
  const chatListProjector = {
    buildMany(entries: [string, unknown][]) {
      return new Map(entries.map(([id]) => [id, {
        id, activity: { createdAt: chatIdCreatedAt(id).toISOString(), lastActivityAt: null },
      }]));
    },
  } as unknown as Deps['chatListProjector'];
  const routes = createChatSearchRoutes({
    registry, chatListProjector,
    searchIndex: state === 'absent' ? undefined : {
      catalogMayHaveChanged() {},
      validateResultView(id, view) { calls.push({ id, view }); return view === 'live-view'; },
      status() { throw new Error('unexpected status call'); },
      queryStats() { throw new Error('unexpected query stats call'); },
      async search({ signal, ...options }) {
        calls.push(options);
        if (state === 'timeout') throw new TranscriptSearchUnavailableError('SEARCH_TIMEOUT', 'Transcript search timed out', true);
        return {
          mode: options.mode, snippetLimit: options.snippetLimit, results: [],
          page: { offset: options.offset, limit: options.limit ?? 20, total: 0, hasMore: false, nextOffset: null },
          index: {
            indexedChatCount: 0, pendingChatCount: 0, failedChatCount: 0, unindexedChatCount: 0,
            unsupportedChatCount: 0, resultsTruncated: false, failedChats: [], failedChatsOmittedCount: 0,
          },
          removedStaleResultCount: 0,
        };
      },
    },
    searchMaintenance: {
      async rebuild() {
        calls.push('rebuild');
        throw new TranscriptSearchSettingsError('TRANSCRIPT_SEARCH_DISABLED', 'Transcript search must be enabled before rebuilding the index');
      },
    },
  });
  const url = new URL('http://localhost/api/v1/chats/search');
  const request = new Request(url, { method: 'POST', signal: state === 'aborted' ? AbortSignal.abort() : undefined });
  const response = operation === 'search' ? await routes.postSearchChats(body, request)
    : operation === 'navigate' ? await routes.postSearchNavigate(body)
      : operation === 'rebuild' ? await routes.postSearchRebuild(request, url)
        : routes.getSearchStatus();
  return { status: response.status, body: response.body === null ? null : await response.json(), calls };
}
