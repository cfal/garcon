import { describe, expect, it, vi } from 'vitest';
import { BashToolUseMessage } from '$shared/chat-types';
import type { PendingPermissionRequest } from '$lib/types/chat';
import { composerLoadingStatus } from '../composer-loading-status.js';
import { ConversationLifecycleState } from '../conversation-lifecycle-state.svelte.js';

const chatId = 'chat-1';
const permission = {
	chatId,
	permissionOccurrenceId: 'late',
	requestedTool: new BashToolUseMessage('', 'late', 'true'),
	control: { serverInstanceId: 'server', chatId, runId: 'run', permissionOccurrenceId: 'late' },
} satisfies PendingPermissionRequest;

const phases = ['idle', 'running', 'reconnecting', 'stopping'] as const;
const labels = {
	idle: null,
	running: { text: 'Processing', canInterrupt: true },
	reconnecting: { text: 'Reconnecting to executor', canInterrupt: true },
	stopping: { text: 'Stopping', canInterrupt: false },
};

describe('ConversationLifecycleState', () => {
	it.each([
		['begin', 'running', 'running', 'running', 'running'],
		['reply', 'running', 'running', 'reconnecting', 'stopping'],
		['permission', 'idle', 'running', 'reconnecting', 'stopping'],
		['clear', 'idle', 'idle', 'idle', 'idle'],
		['running push', 'running', 'running', 'running', 'running'],
		['fresh snapshot', 'running', 'running', 'running', 'running'],
		['old snapshot', 'running', 'running', 'running', 'stopping'],
		['reconnect', 'reconnecting', 'reconnecting', 'reconnecting', 'reconnecting'],
		['stopping push', 'stopping', 'stopping', 'stopping', 'stopping'],
		['stop', 'stopping', 'stopping', 'stopping', 'stopping'],
		['failed stop', 'idle', 'running', 'reconnecting', 'running'],
		['stale failure', 'idle', 'running', 'reconnecting', 'stopping'],
		['background clear', 'idle', 'running', 'reconnecting', 'stopping'],
	] as const)('%s from idle, running, reconnecting and stopping', (event, ...expected) => {
		for (const [index, initial] of phases.entries()) {
			const store = new ConversationLifecycleState();
			store.beginTurn(chatId);
			const snapshot = store.beginStopping(chatId, 'stop');
			if (initial !== 'stopping') store.applyProcessingPhase(chatId, initial === 'idle' ? null : initial);
			switch (event) {
				case 'begin': store.beginTurn(chatId); break;
				case 'reply': store.beginTurnFromReply(chatId); break;
				case 'permission': {
					const status = composerLoadingStatus(chatId, store, [permission]);
					expect(status).toEqual(initial === 'idle' || initial === 'running'
						? { text: 'Waiting for permission', canInterrupt: true }
						: labels[initial]);
					break;
				}
				case 'clear': store.clearTurnStatus(chatId); break;
				case 'running push': store.applyProcessingPhase(chatId, 'running'); break;
				case 'fresh snapshot': store.applyProcessingSnapshotPhase(chatId, 'running', Date.now() + 1); break;
				case 'old snapshot': store.applyProcessingSnapshotPhase(chatId, 'running', 0); break;
				case 'reconnect': store.applyProcessingPhase(chatId, 'reconnecting'); break;
				case 'stopping push': store.applyProcessingPhase(chatId, 'stopping'); break;
				case 'stop': store.beginStopping(chatId, 'stop-2'); break;
				case 'failed stop': store.restoreStopping(chatId, 'stop', snapshot); break;
				case 'stale failure': store.restoreStopping(chatId, 'old', snapshot); break;
				case 'background clear': store.clearTurnStatus('other'); break;
			}
			expect(store.phase, initial).toBe(expected[index]);
			expect(composerLoadingStatus(chatId, store, [])).toEqual(labels[store.phase]);
		}
	});

	it.each([
		[null, 'running'],
		[1000, 'stopping'],
	] as const)('handles a running snapshot with sentAt %s after Stop at 1000', (sentAt, expected) => {
		const store = new ConversationLifecycleState();
		store.beginTurn(chatId);
		const now = vi.spyOn(Date, 'now').mockReturnValue(1000);
		try {
			store.beginStopping(chatId, 'stop');
		} finally {
			now.mockRestore();
		}
		store.applyProcessingSnapshotPhase(chatId, 'running', sentAt);
		expect(store.phase).toBe(expected);
	});

	it('restores reconnecting after failed Stop and reveals permission on resume', () => {
		const store = new ConversationLifecycleState();
		store.beginTurn(chatId);
		store.applyProcessingPhase(chatId, 'reconnecting');
		const snapshot = store.beginStopping(chatId, 'stop');
		store.applyProcessingPhase(chatId, 'stopping');
		store.restoreStopping(chatId, 'stop', snapshot);
		expect(composerLoadingStatus(chatId, store, [permission])).toEqual(labels.reconnecting);
		store.applyProcessingPhase(chatId, 'running');
		expect(composerLoadingStatus(chatId, store, [permission])?.text).toBe('Waiting for permission');
	});

	it('does not restore reconnecting over a newer turn', () => {
		const store = new ConversationLifecycleState();
		store.beginTurn(chatId);
		store.applyProcessingPhase(chatId, 'reconnecting');
		const snapshot = store.beginStopping(chatId, 'stop');
		store.beginTurn(chatId);
		store.restoreStopping(chatId, 'stop', snapshot);
		expect(store.loadingStatus).toEqual(labels.running);
	});
});
