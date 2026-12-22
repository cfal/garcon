import type { ChatListEntry, ChatListResponse } from '../../contract/chat-list.js';

export function chatOnlyList(
  snapshot: ChatListResponse,
  sessions: ChatListEntry[],
): ChatListResponse {
  return {
    ...snapshot,
    sessions,
    total: sessions.length,
    workflowRuns: [],
    sidebarOrder: sessions.map(chat => chat.id),
  };
}
