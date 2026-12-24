import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';

export const IDLE_DELEGATE_VISIBILITY_OPTIONS = ['unread', 'unread-errors', 'never'] as const;
export type IdleDelegateVisibility = (typeof IDLE_DELEGATE_VISIBILITY_OPTIONS)[number];
export const DEFAULT_IDLE_DELEGATE_VISIBILITY: IdleDelegateVisibility = 'unread-errors';

export function parseIdleDelegateVisibility(value: unknown): IdleDelegateVisibility {
	return (
		IDLE_DELEGATE_VISIBILITY_OPTIONS.find((mode) => mode === value) ??
		DEFAULT_IDLE_DELEGATE_VISIBILITY
	);
}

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

type SidebarChatActivity = Pick<
	ChatSessionRecord,
	'id' | 'isProcessing' | 'isUnread' | 'activityStatus'
>;

function shouldShowIdleDelegate(
	chat: SidebarChatActivity,
	visibility: IdleDelegateVisibility,
): boolean {
	switch (visibility) {
		case 'never':
			return false;
		case 'unread-errors':
			return chat.isUnread && chat.activityStatus === 'error';
		case 'unread':
			return chat.isUnread;
	}
}

export function sidebarChatIdsWithoutIdleDelegates(
	chats: readonly SidebarChatActivity[],
	isTopLevel: (chatId: string) => boolean,
	selectedChatId: string | null | undefined,
	visibility: IdleDelegateVisibility = DEFAULT_IDLE_DELEGATE_VISIBILITY,
): Set<string> {
	const ids = new Set<string>();
	for (const chat of chats) {
		const alwaysListed =
			isTopLevel(chat.id) ||
			chat.isProcessing ||
			chat.activityStatus === 'pending-user-action' ||
			chat.id === selectedChatId;
		if (alwaysListed || shouldShowIdleDelegate(chat, visibility)) {
			ids.add(chat.id);
		}
	}
	return ids;
}
