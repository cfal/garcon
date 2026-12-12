import type { WsConnection } from '$lib/ws/connection.svelte.js';

type ScriptPolicyEventPort = Pick<WsConnection, 'onMessageType' | 'onConnectionChange'>;

export function subscribeScriptPolicyEvents(
	ws: ScriptPolicyEventPort,
	chatId: string,
	invalidate: () => void,
): () => void {
	const unsubscribe = ws.onMessageType('chat-script-permissions-invalidated', (event) => {
		if (event.chatId === chatId) invalidate();
	});
	const unsubscribeConnection = ws.onConnectionChange((connected) => {
		if (connected) invalidate();
	});
	return () => {
		unsubscribe();
		unsubscribeConnection();
	};
}
