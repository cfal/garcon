import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';

export interface SidebarIdleDelegatedChatOptions {
	nestDelegatedChats: boolean;
	hideIdleDelegatedChats?: boolean;
}

/** Delegated chats are only distinguishable from top-level chats in the nested layout. */
export function hidesIdleDelegatedChats(options: SidebarIdleDelegatedChatOptions): boolean {
	return options.nestDelegatedChats && Boolean(options.hideIdleDelegatedChats);
}

/**
 * Untouched delegated branches stay expanded while idle delegated chats are hidden,
 * so the collapse default cannot conceal a working child.
 */
export function sidebarCollapsesDelegatedChatsByDefault(
	options: SidebarIdleDelegatedChatOptions & { collapseDelegatedChatsByDefault?: boolean },
): boolean {
	return Boolean(options.collapseDelegatedChatsByDefault) && !hidesIdleDelegatedChats(options);
}

/**
 * Returns the chats listed while idle delegated chats are hidden: every top-level
 * chat, and delegated chats that are working, unread so a finished turn stays
 * visible until it is read, or selected so the open conversation keeps its row and
 * keyboard navigation anchor.
 */
export function sidebarChatIdsWithoutIdleDelegates(
	chats: readonly Pick<ChatSessionRecord, 'id' | 'isProcessing' | 'isUnread'>[],
	isTopLevel: (chatId: string) => boolean,
	selectedChatId: string | null | undefined,
): Set<string> {
	const ids = new Set<string>();
	for (const chat of chats) {
		if (isTopLevel(chat.id) || chat.isProcessing || chat.isUnread || chat.id === selectedChatId)
			ids.add(chat.id);
	}
	return ids;
}
