import {
	ChatReloadedMessage,
	ChatReloadProgressMessage,
	parseServerWsMessage,
	type ChatReloadProgress,
} from '$shared/ws-events';
import { ChatReloadCancelRequest } from '$shared/ws-requests';
import type { PrimaryWsClientMessage } from '$shared/ws-protocol';
import type { ConversationPanelRegistry } from './conversation-panel-registry.svelte.js';
import type { WsProgressRequest, WsRequestProgress } from '$lib/ws/connection.svelte.js';
import { WsRequestError } from '$lib/ws/ws-request-error.js';

const RELOAD_IDLE_TIMEOUT_MS = 30_000;

export interface ChatReloadPort {
	sendProgressRequest(
		message: object,
		progress: WsRequestProgress,
	): WsProgressRequest<Record<string, unknown>>;
	sendMessage(message: PrimaryWsClientMessage): boolean;
}

export interface ChatReloadOptions {
	readonly signal: AbortSignal;
	readonly onProgress: (progress: ChatReloadProgress) => void;
}

export type ChatReloadOutcome = 'reloaded' | 'cancelled';

export async function reloadChatFromNative(
	ws: ChatReloadPort,
	panels: Pick<ConversationPanelRegistry, 'captureNativeReload'>,
	chatId: string,
	options: ChatReloadOptions,
): Promise<ChatReloadOutcome> {
	const applyReload = panels.captureNativeReload(chatId);
	const request = ws.sendProgressRequest(
		{ type: 'chat-reload', chatId },
		{
			type: 'chat-reload-progress',
			idleTimeoutMs: RELOAD_IDLE_TIMEOUT_MS,
			onProgress: (raw) => {
				const progress = parseServerWsMessage(raw);
				if (progress instanceof ChatReloadProgressMessage && progress.chatId === chatId) {
					options.onProgress({ phase: progress.phase, rows: progress.rows });
				}
			},
		},
	);
	const cancel = () => ws.sendMessage(new ChatReloadCancelRequest(chatId, request.clientRequestId));
	options.signal.addEventListener('abort', cancel, { once: true });
	let raw: Record<string, unknown>;
	try {
		raw = await request.response;
	} catch (error) {
		if (error instanceof WsRequestError && error.code === 'REQUEST_CANCELLED') return 'cancelled';
		throw error;
	} finally {
		options.signal.removeEventListener('abort', cancel);
	}

	const message = parseServerWsMessage(raw);
	if (!(message instanceof ChatReloadedMessage) || message.chatId !== chatId) {
		throw new Error('Unexpected chat reload response');
	}

	applyReload(message);
	return 'reloaded';
}
