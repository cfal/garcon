import { buildChatCatalogResult, formatChatCatalogResult } from '../../../../legacy/cli/chat-catalog.ts';
import { chat, chatList, CHAT_ID, OTHER_CHAT_ID, TS } from '../../../../legacy/cli/__tests__/chat-research-fixtures.ts';

export function chatCatalogFixture() {
  const older = chat({ id: CHAT_ID, title: 'Older', activity: {
    createdAt: '2026-09-01T00:00:00.000Z', lastActivityAt: '2026-09-02T00:00:00.000Z', lastReadAt: null,
  } });
  return chatList([older, chat({ id: '1785337200123458', projectPath: '/other', tags: [] }), chat({
    id: OTHER_CHAT_ID, title: 'Newer', executorId: '11111111-1111-4111-8111-111111111111',
    parentChatId: CHAT_ID, activity: { ...older.activity, lastActivityAt: TS },
  })]);
}

export function catalogPage(filter: string, limit: number, offset: number, json: boolean) {
  return formatChatCatalogResult(buildChatCatalogResult({ filter, limit, offset }, chatCatalogFixture()), json);
}
