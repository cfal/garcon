import type { PersistedChatOrderGroup } from '$shared/chat-order-contracts';

const sidebarChatDragKind = 'sidebar-chat';
const chatOrderLists: PersistedChatOrderGroup[] = ['pinned', 'normal', 'archived'];

export interface SidebarChatDragData extends Record<string | symbol, unknown> {
	kind: typeof sidebarChatDragKind;
	chatId: string;
	list: PersistedChatOrderGroup;
	instanceId: symbol;
}

export function getSidebarChatDragData(input: {
	chatId: string;
	list: PersistedChatOrderGroup;
	instanceId: symbol;
}): SidebarChatDragData {
	return {
		kind: sidebarChatDragKind,
		chatId: input.chatId,
		list: input.list,
		instanceId: input.instanceId,
	};
}

function asDataRecord(data: unknown): Record<string, unknown> | null {
	if (typeof data !== 'object' || data === null) return null;
	return data as Record<string, unknown>;
}

function isChatOrderList(value: unknown): value is PersistedChatOrderGroup {
	return typeof value === 'string' && chatOrderLists.includes(value as PersistedChatOrderGroup);
}

export function isSidebarChatDragData(data: unknown): data is SidebarChatDragData {
	const record = asDataRecord(data);
	return (
		record?.kind === sidebarChatDragKind &&
		typeof record.chatId === 'string' &&
		isChatOrderList(record.list) &&
		typeof record.instanceId === 'symbol'
	);
}
