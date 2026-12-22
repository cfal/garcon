import type { WsConnection } from '$lib/ws/connection.svelte.js';

type ScriptPolicyEventPort = Pick<WsConnection, 'onMessageType' | 'onConnectionChange'>;

export function subscribeScriptPolicyEvents(
	ws: ScriptPolicyEventPort,
	chatId: string,
	invalidate: () => void,
	onConnection: (connected: boolean) => void,
): () => void {
	const unsubscribe = ws.onMessageType('chat-script-permissions-invalidated', (event) => {
		if (event.chatId === chatId) invalidate();
	});
	const unsubscribeSettings = ws.onMessageType('settings-changed', invalidate);
	const unsubscribeExecutors = ws.onMessageType('executors-changed', invalidate);
	const unsubscribeConnection = ws.onConnectionChange(onConnection);
	return () => {
		unsubscribe();
		unsubscribeSettings();
		unsubscribeExecutors();
		unsubscribeConnection();
	};
}
