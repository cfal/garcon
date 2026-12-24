import { ApiError } from '$lib/api/client.js';

export function refreshStaleChatOwnership(
	sessions: { quietRefreshChats(): Promise<void> },
	error: unknown,
): void {
	if (!(error instanceof ApiError) || error.errorCode !== 'STALE_CHAT_OWNERSHIP') return;
	void sessions.quietRefreshChats().catch(() => undefined);
}
