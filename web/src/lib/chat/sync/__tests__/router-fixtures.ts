import { vi } from 'vitest';
import { WsConnection } from '$lib/ws/connection.svelte';
import type { ChatSnapshotResponse } from '$shared/chat-snapshot';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';

export const TS = '2026-05-14T00:00:01.000Z';

export class RouterTestSocket {
	static readonly OPEN = 1;
	static readonly CONNECTING = 0;
	readyState = RouterTestSocket.CONNECTING;
	onopen: (() => void) | null = null;
	onclose: ((event: CloseEvent) => void) | null = null;
	onerror: (() => void) | null = null;
	onmessage: ((event: Pick<MessageEvent, 'data'>) => void) | null = null;
	send = vi.fn<(data: string) => void>();
	close() { this.readyState = 3; }
	open() { this.readyState = RouterTestSocket.OPEN; this.onopen?.(); }
	message(data: Record<string, unknown>) { this.onmessage?.({ data: JSON.stringify(data) }); }
}

export async function confirmHeartbeat(connection: WsConnection, socket: RouterTestSocket, serverInstanceId: string): Promise<void> {
	const pong = connection.requestProcessingSnapshot('heartbeat');
	const ping = JSON.parse(socket.send.mock.calls.at(-1)![0]) as { clientRequestId: string; sentAt: number };
	socket.message({ ...ping, type: 'ws-pong', serverTime: TS, serverInstanceId,
		processing: { outcome: 'snapshot', chats: [] } });
	await pong;
}

export function executionControl(serverInstanceId: string, version: number, content: string): ChatExecutionControlState {
	return {
		serverInstanceId,
		queue: {
			entries: [
				{
					id: `entry-${serverInstanceId}`,
					content,
					kind: 'turn' as const,
					attachments: [],
					revision: 1,
					createdAt: TS,
					updatedAt: TS,
				},
			],
			steeringEntryId: null,
			recentlyDispatched: [],
			pause: null,
			reorderRevision: 0,
		},
		version,
		updatedAt: TS,
	};
}

export function rawMessage(ordinal: number, message: Record<string, unknown>) {
	return { ordinal, message };
}

export function transientFeed(transcriptViewId: string, transientRevision = 0) {
	return {
		serverInstanceId: 'server-instance-1',
		chatId: 'chat-a',
		transcriptViewId,
		transientRevision,
		rows: [],
	};
}

export function chatSnapshot(transcriptViewId: string): ChatSnapshotResponse {
	return {
		observedAt: TS,
		messageLimit: 1,
		chat: {
			id: 'chat-a',
			title: 'Chat A',
			agentId: 'claude',
			agentOwnershipEpoch: 'epoch-1',
			carryOverRevision: 'carryover-1',
			model: 'opus',
			apiProviderId: null,
			modelEndpointId: null,
			modelProtocol: null,
			permissionMode: 'default',
			thinkingMode: 'none',
			projectPath: '/repo',
			tags: [],
			activityStatus: null,
			canReloadFromNativeHistory: false,
			activity: { createdAt: TS, lastActivityAt: TS },
		},
		processingPhase: null,
		control: executionControl('server-instance-1', 1, 'queued'),
		transientFeed: transientFeed(transcriptViewId),
		transcript: { availability: 'not-requested' },
	};
}
