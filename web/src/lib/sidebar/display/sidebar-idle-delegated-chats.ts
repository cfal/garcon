import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';

export interface SidebarIdleDelegatedChatOptions {
	nestDelegatedChats: boolean;
	hideIdleDelegatedChats?: boolean;
}

export function hidesIdleDelegatedChats(options: SidebarIdleDelegatedChatOptions): boolean {
	return options.nestDelegatedChats && Boolean(options.hideIdleDelegatedChats);
}

export function sidebarCollapsesDelegatedChatsByDefault(
	options: SidebarIdleDelegatedChatOptions & { collapseDelegatedChatsByDefault?: boolean },
): boolean {
	return Boolean(options.collapseDelegatedChatsByDefault) && !hidesIdleDelegatedChats(options);
}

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
