import type { ChatReloadProgressMessage } from '$shared/ws-events';
import type { PrimaryWsClientMessage, PrimaryWsServerMessage } from '$shared/ws-protocol';
import type { ClientWsMessage } from '$shared/ws-requests';
import type { WsConnection } from './connection.svelte.js';

export interface WsMessage {
	data: PrimaryWsServerMessage;
	context: WsMessageContext;
	timestamp: number;
}

export type WsConnectionPhase =
	'idle' | 'connecting' | 'connected' | 'reconnecting' | 'offline' | 'failed' | 'destroyed';

export type WsConnectionIssue =
	| 'initial-connect'
	| 'socket-close'
	| 'socket-error'
	| 'heartbeat-timeout'
	| 'browser-offline'
	| 'browser-online'
	| 'visibility-visible'
	| 'connect-timeout'
	| 'connect-threw'
	| 'missing-auth'
	| 'workspace-inactive'
	| 'manual-disconnect';

export interface WsConnectionStatus {
	phase: WsConnectionPhase;
	reason: WsConnectionIssue | null;
	episodeId: number;
	reconnectAttempt: number;
	nextRetryAt: number | null;
	lastConnectedAt: number | null;
	lastDisconnectedAt: number | null;
}

export interface DrainCursor {
	current: number;
}

export type ChatProcessingSnapshotSource =
	'heartbeat' | 'visibility' | 'stop-probe' | 'admission' | 'reconnect';

export interface WsMessageContext {
	readonly processingSnapshotSource?: ChatProcessingSnapshotSource;
	readonly requestStartedAt?: number;
	readonly connectionStartedAt?: number;
}

export type WsMessageConsumer = (
	data: PrimaryWsServerMessage,
	context: WsMessageContext,
) => boolean;
export type WsConnectionListener = (connected: boolean) => void;
export type EventKey = PrimaryWsServerMessage['type'];
export type MessageOf<T extends EventKey> = Extract<PrimaryWsServerMessage, { type: T }>;
export type MessageListener = (message: PrimaryWsServerMessage, context: WsMessageContext) => void;

export type WsPushEvents = Pick<WsConnection, 'onMessageType'>;

export interface PrimaryWsConnectionPort {
	readonly isConnected: boolean;
	sendMessage(message: PrimaryWsClientMessage): boolean;
	addMessageConsumer(consumer: WsMessageConsumer): () => void;
	onConnectionChange(listener: WsConnectionListener): () => void;
}

export interface BrowserPreviewParent {
	isCurrent(): boolean;
	probeHeartbeat(): void;
	open(ticket: string): WebSocket;
}

export interface PairedConnectionPort extends PrimaryWsConnectionPort {
	readonly browserPreviewParent: BrowserPreviewParent | null;
}

export const replyTypes = {
	'ws-ping': 'ws-pong',
	'chat-subscribe': 'chat-subscribed',
	'chat-reload': 'chat-reloaded',
	'reconnect-state-query': 'reconnect-state',
} as const satisfies Record<Exclude<ClientWsMessage['type'], 'chat-reload-cancel'>, EventKey>;

export type RequestType = keyof typeof replyTypes;
type ReplyType = (typeof replyTypes)[RequestType];
export type ReplyFor<T extends RequestType> = MessageOf<(typeof replyTypes)[T]>;

export interface WsReply<T> {
	readonly message: T;
	readonly context: WsMessageContext;
}

export interface WsRequestProgress {
	readonly type: 'chat-reload-progress';
	readonly idleTimeoutMs: number;
	readonly onProgress: (data: ChatReloadProgressMessage, context: WsMessageContext) => void;
}

export interface WsProgressRequest<T> {
	readonly clientRequestId: string;
	readonly response: Promise<WsReply<T>>;
}

export interface PendingRequest {
	replyType: ReplyType;
	resolve: (message: PrimaryWsServerMessage, context: WsMessageContext) => void;
	reject: (error: Error) => void;
	timer: ReturnType<typeof setTimeout>;
	expire: () => void;
	context: WsMessageContext;
	progress: WsRequestProgress | null;
}
