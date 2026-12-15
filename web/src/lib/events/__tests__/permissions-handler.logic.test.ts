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

const TS = '2026-08-15T00:00:00.000Z';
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
		const { ctx, read, markTurnRunning } = makeContext();

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [
				new PermissionRequestMessage(
					TS,
					PERMISSION_OCCURRENCE,
					new BashToolUseMessage(TS, 'tool-1', 'ls'),
				),
			]),
			ctx,
		);

		expect(markTurnRunning).toHaveBeenCalledWith('chat-1');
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
					TS,
					PERMISSION_OCCURRENCE,
					new BashToolUseMessage(TS, 'tool-1', 'rm -rf $D/*'),
					reason,
				),
			]),
			ctx,
		);

		expect(read()[0].reason).toBe(reason);
	});

	it('keeps concurrent permission requests', () => {
		const { ctx, read } = makeContext();

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [
				new PermissionRequestMessage(
					TS,
					'incarnation-a',
					new BashToolUseMessage(TS, 'tool-1', 'ls'),
				),
				new PermissionRequestMessage(
					TS,
					'incarnation-b',
					new ReadToolUseMessage(TS, 'tool-2', 'foo.txt'),
				),
			]),
			ctx,
		);

		expect(read()).toHaveLength(2);
	});

	it.each([
		['resolution', new PermissionResolvedMessage(TS, PERMISSION_OCCURRENCE, true)],
		['cancellation', new PermissionCancelledMessage(TS, PERMISSION_OCCURRENCE, 'cancelled')],
		['expiry', new PermissionExpiredMessage(TS, PERMISSION_OCCURRENCE)],
	])('removes only the matching occurrence on %s and ignores repeats', (_label, terminal) => {
		const current = {
			permissionOccurrenceId: 'incarnation-current',
			requestedTool: new BashToolUseMessage(TS, 'tool-current', 'pwd'),
			chatId: 'chat-1',
		};
		const previous = { ...current, permissionOccurrenceId: PERMISSION_OCCURRENCE };
		const { ctx, read } = makeContext([previous, current]);
		const batch = makeBatch('chat-1', [terminal]);

		handlePermissionLifecycleFromBatch(batch, ctx);
		expect(read()).toEqual([current]);

		handlePermissionLifecycleFromBatch(batch, ctx);
		expect(read()).toEqual([current]);
	});

	it('handles request then resolved in same batch', () => {
		const { ctx, read } = makeContext();

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [
				new PermissionRequestMessage(
					TS,
					PERMISSION_OCCURRENCE,
					new WriteToolUseMessage(TS, 'tool-1', 'test.txt'),
				),
				new PermissionResolvedMessage(TS, PERMISSION_OCCURRENCE, true),
			]),
			ctx,
		);

		expect(read()).toHaveLength(0);
	});

	it('does not add duplicate permission requests', () => {
		const { ctx, read, markTurnRunning } = makeContext([
			{
				permissionOccurrenceId: PERMISSION_OCCURRENCE,
				requestedTool: new BashToolUseMessage(TS, 'tool-1', 'ls'),
				chatId: 'chat-1',
			},
		]);

		handlePermissionLifecycleFromBatch(
			makeBatch('chat-1', [
				new PermissionRequestMessage(
					TS,
					PERMISSION_OCCURRENCE,
					new BashToolUseMessage(TS, 'tool-1', 'ls'),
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
			makeBatch('chat-1', [new AssistantMessage(TS, 'Hello')]),
			ctx,
		);

		expect(read()).toHaveLength(0);
	});
});
