import { parseChatId, type ChatId } from '$shared/chat-id';

export function liveWorkflowChatId(value: unknown): ChatId | null {
	if (typeof value !== 'string' || !/^\d{16}$/.test(value)) return null;
	try {
		return parseChatId(value);
	} catch {
		return null;
	}
}
