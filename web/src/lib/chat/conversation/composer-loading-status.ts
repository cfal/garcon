import * as m from '$lib/paraglide/messages.js';
import type { PendingPermissionRequest } from '$lib/types/chat';
import type { ConversationLifecycleState, LoadingStatus } from './conversation-lifecycle-state.svelte.js';

export function composerLoadingStatus(
	chatId: string,
	lifecycle: ConversationLifecycleState,
	requests: readonly PendingPermissionRequest[],
): LoadingStatus | null {
	const status = lifecycle.loadingStatus;
	if (lifecycle.turnStatus === 'stopping' || status?.can_interrupt === false || lifecycle.isReconnecting) {
		return status;
	}
	const waiting = requests.some(({ control, permissionOccurrenceId }) =>
		control?.chatId === chatId && control.permissionOccurrenceId === permissionOccurrenceId
	);
	if (!waiting) return status;
	return {
		text: m.chat_loading_waiting_for_permission(),
		tokens: status?.tokens ?? 0,
		can_interrupt: true,
	};
}
