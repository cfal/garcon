import { parsePrimaryWsServerMessage } from '$shared/ws-protocol';
import type { WsMessageConsumer, WsMessageContext } from '../connection-types.js';

export function deliverFrame(consumer: WsMessageConsumer) {
	return (raw: Record<string, unknown>, context: WsMessageContext = {}) => {
		const message = parsePrimaryWsServerMessage(raw);
		return message ? consumer(message, context) : false;
	};
}

export function reloadReply(clientRequestId: string) {
	return {
		type: 'chat-reloaded', clientRequestId, chatId: 'chat-1', transcriptViewId: 'view',
		lastOrdinal: 0, pageOldestOrdinal: 0, pageNewestOrdinal: 0,
		nextBeforeOrdinal: null, hasMore: false, messages: [],
	};
}

export function loggedFrames(frames: Record<string, unknown>[]) {
	return frames.flatMap((raw) => {
		const data = parsePrimaryWsServerMessage(raw);
		return data ? [{ data, context: {}, timestamp: Date.now() }] : [];
	});
}
