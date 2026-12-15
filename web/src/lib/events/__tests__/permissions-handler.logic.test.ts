import { describe, expect, it, vi } from 'vitest';
import {
	handlePermissionLifecycleFromBatch,
	type PermissionLifecycleContext,
} from '../handlers/permissions';
import {
	PermissionRequestMessage,
	PermissionResolvedMessage,
	PermissionCancelledMessage,
	PermissionExpiredMessage,
	AssistantMessage,
	BashToolUseMessage,
	ReadToolUseMessage,
	WriteToolUseMessage,
} from '$shared/chat-types';
import type { ChatMessage } from '$shared/chat-types';
import type { PendingPermissionRequest } from '$lib/types/chat';

const PERMISSION_OCCURRENCE = 'incarnation-1';

function makeContext(initial: PendingPermissionRequest[] = []): {
	ctx: PermissionLifecycleContext;
	read: () => PendingPermissionRequest[];
	markTurnRunning: ReturnType<typeof vi.fn>;
} {
	let pending = [...initial];
	const markTurnRunning = vi.fn();
	const ctx: PermissionLifecycleContext = {
		conversationUi: {
			updatePendingPermissionsForChat: (_chatId, updater) => {
				pending = typeof updater === 'function' ? updater(pending) : updater;
			},
		},
		markTurnRunning,
	};
	return { ctx, read: () => pending, markTurnRunning };
}

function makeBatch(
	chatId: string,
	messages: ChatMessage[],
): { chatId: string; messages: ChatMessage[] } {
	return { chatId, messages };
}

describe('permissions handler (message-batch lifecycle)', () => {
	it('stores incoming permission request from message batch', () => {
		const { ctx, read } = makeContext();

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [
				new PermissionRequestMessage(
					new Date().toISOString(),
					PERMISSION_OCCURRENCE,
					new BashToolUseMessage(new Date().toISOString(), 'tool-1', 'ls'),
				),
			]),
			ctx,
		);

		const pending = read();
		expect(pending).toHaveLength(1);
		expect(pending[0].permissionOccurrenceId).toBe(PERMISSION_OCCURRENCE);
		expect(pending[0].requestedTool).toBeInstanceOf(BashToolUseMessage);
		expect((pending[0].requestedTool as BashToolUseMessage).command).toBe('ls');
	});

	it("keeps the agent's reason on the pending request", () => {
		const { ctx, read } = makeContext();
		const reason = 'Dangerous rm operation on possibly-empty variable path: $D/*';

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [
				new PermissionRequestMessage(
					new Date().toISOString(),
					PERMISSION_OCCURRENCE,
					new BashToolUseMessage(new Date().toISOString(), 'tool-1', 'rm -rf $D/*'),
					reason,
				),
			]),
			ctx,
		);

		expect(read()[0].reason).toBe(reason);
	});

	it('marks the turn running on permission request', () => {
		const { ctx, markTurnRunning } = makeContext();

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [
				new PermissionRequestMessage(
					new Date().toISOString(),
					PERMISSION_OCCURRENCE,
					new BashToolUseMessage(new Date().toISOString(), 'tool-1', 'ls'),
				),
			]),
			ctx,
		);

		expect(markTurnRunning).toHaveBeenCalledWith('chat-1');
	});

	it('keeps concurrent permission requests', () => {
		const { ctx, read } = makeContext();

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [
				new PermissionRequestMessage(
					new Date().toISOString(),
					'incarnation-a',
					new BashToolUseMessage(new Date().toISOString(), 'tool-1', 'ls'),
				),
				new PermissionRequestMessage(
					new Date().toISOString(),
					'incarnation-b',
					new ReadToolUseMessage(new Date().toISOString(), 'tool-2', 'foo.txt'),
				),
			]),
			ctx,
		);

		expect(read()).toHaveLength(2);
	});

	it('removes pending request on cancellation', () => {
		const { ctx, read } = makeContext([
			{
				permissionOccurrenceId: PERMISSION_OCCURRENCE,
				requestedTool: new ReadToolUseMessage(new Date().toISOString(), 'tool-1', '/tmp/test'),
				chatId: 'chat-1',
			},
		]);

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [
				new PermissionCancelledMessage(
					new Date().toISOString(),
					PERMISSION_OCCURRENCE,
					'cancelled',
				),
			]),
			ctx,
		);

		expect(read()).toHaveLength(0);
	});

	it('removes the resolved request', () => {
		const { ctx, read } = makeContext([
			{
				permissionOccurrenceId: PERMISSION_OCCURRENCE,
				requestedTool: new BashToolUseMessage(new Date().toISOString(), 'tool-1', 'ls'),
				chatId: 'chat-1',
			},
		]);

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [
				new PermissionResolvedMessage(
					new Date().toISOString(),
					PERMISSION_OCCURRENCE,
					true,
				),
			]),
			ctx,
		);

		expect(read()).toHaveLength(0);
	});

	it('removes only the expired permission occurrence', () => {
		const current = {
			permissionOccurrenceId: 'incarnation-current',
			requestedTool: new BashToolUseMessage(new Date().toISOString(), 'tool-current', 'pwd'),
			chatId: 'chat-1',
		};
		const expired = {
			...current,
			permissionOccurrenceId: 'incarnation-expired',
		};
		const { ctx, read } = makeContext([expired, current]);

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [new PermissionExpiredMessage(
				new Date().toISOString(),
				'incarnation-expired',
			)]),
			ctx,
		);

		expect(read()).toEqual([current]);
	});

	it.each([
		[
			'resolution',
			new PermissionResolvedMessage(
				'2026-08-15T00:00:00.000Z',
				'incarnation-old',
				true,
			),
		],
		[
			'cancellation',
			new PermissionCancelledMessage(
				'2026-08-15T00:00:00.000Z',
				'incarnation-old',
				'cancelled',
			),
		],
		[
			'expiry',
			new PermissionExpiredMessage(
				'2026-08-15T00:00:00.000Z',
				'incarnation-old',
			),
		],
	])('keeps the current request for a stale %s', (_label, terminal) => {
		const current = {
			permissionOccurrenceId: 'incarnation-current',
			requestedTool: new BashToolUseMessage(
				'2026-08-15T00:00:00.000Z',
				'tool-current',
				'pwd',
			),
			chatId: 'chat-1',
		};
		const { ctx, read } = makeContext([current]);

		handlePermissionLifecycleFromBatch(makeBatch('chat-1', [terminal]), ctx);

		expect(read()).toEqual([current]);
	});

	it('handles request then resolved in same batch', () => {
		const { ctx, read } = makeContext();

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [
				new PermissionRequestMessage(
					new Date().toISOString(),
					PERMISSION_OCCURRENCE,
					new WriteToolUseMessage(new Date().toISOString(), 'tool-1', 'test.txt'),
				),
				new PermissionResolvedMessage(
					new Date().toISOString(),
					PERMISSION_OCCURRENCE,
					true,
				),
			]),
			ctx,
		);

		expect(read()).toHaveLength(0);
	});

	it('does not add duplicate permission requests', () => {
		const { ctx, read, markTurnRunning } = makeContext([
			{
				permissionOccurrenceId: PERMISSION_OCCURRENCE,
				requestedTool: new BashToolUseMessage(new Date().toISOString(), 'tool-1', 'ls'),
				chatId: 'chat-1',
			},
		]);

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [
				new PermissionRequestMessage(
					new Date().toISOString(),
					PERMISSION_OCCURRENCE,
					new BashToolUseMessage(new Date().toISOString(), 'tool-1', 'ls'),
				),
			]),
			ctx,
		);

		expect(read()).toHaveLength(1);
		expect(markTurnRunning).not.toHaveBeenCalled();
	});

	it('ignores batches with no permission messages', () => {
		const { ctx, read } = makeContext();

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [new AssistantMessage(new Date().toISOString(), 'Hello')]),
			ctx,
		);

		expect(read()).toHaveLength(0);
	});
});
