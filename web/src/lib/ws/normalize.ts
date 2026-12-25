import type { ServerWsMessage, EventKey } from '$shared/ws-events';
import type { BrowserStreamServerMessage } from '$shared/browser';
import type { TerminalStreamServerMessage } from '$shared/terminal';
import { isBrowserPreviewControlType, type BrowserPreviewReply, type PrimaryWsServerMessage } from '$shared/ws-protocol';

export function isTerminalMessage(message: PrimaryWsServerMessage): message is TerminalStreamServerMessage {
	return message.type.startsWith('terminal-');
}

export function isPreviewReply(message: PrimaryWsServerMessage): message is BrowserPreviewReply {
	return isBrowserPreviewControlType(message.type);
}

export function isBrowserMessage(message: PrimaryWsServerMessage): message is BrowserStreamServerMessage {
	return message.type.startsWith('browser-') && !isPreviewReply(message);
}

export interface NormalizedEvent {
	key: EventKey;
	message: ServerWsMessage;
}

export function normalizeEvent(message: PrimaryWsServerMessage): NormalizedEvent | null {
	if (isTerminalMessage(message) || isPreviewReply(message) || isBrowserMessage(message)) return null;
	return { key: message.type, message };
}
