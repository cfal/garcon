import type { WsConnection } from './connection.svelte';
import type { DrainCursor, WsMessage } from './connection-types.js';

export type WsMessageLog = Pick<
	WsConnection,
	'messages' | 'trimOffset' | 'registerCursor' | 'trimConsumedMessages'
>;

export interface DrainHandle {
	drain: () => WsMessage[];
	cleanup: () => void;
}

export function createDrainCursor(connection: WsMessageLog): DrainHandle {
	const cursor: DrainCursor = { current: 0 };
	const cleanup = connection.registerCursor(cursor);

	function drain(): WsMessage[] {
		const log = connection.messages;
		const offset = connection.trimOffset;
		const localIndex = cursor.current - offset;

		if (localIndex >= log.length) return [];

		const start = Math.max(0, localIndex);
		const messages = log.slice(start);
		cursor.current = offset + log.length;
		connection.trimConsumedMessages();
		return messages;
	}

	return { drain, cleanup };
}
