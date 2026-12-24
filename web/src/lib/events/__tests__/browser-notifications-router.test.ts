import { afterEach, describe, expect, it, vi } from 'vitest';
import { BrowserNotificationsRouter } from '../browser-notifications-router.js';
import {
	AgentRunFinishedMessage,
	ChatTransientFeedMutationMessage,
	type AgentRunFinishedOutcome,
} from '$shared/ws-events';
import {
	AskUserQuestionToolUseMessage,
	BashToolUseMessage,
	PermissionRequestMessage,
} from '$shared/chat-types';
import { openPushFixture } from '$lib/ws/__tests__/push-fixture';
import type { BrowserNotificationDeliveryPort } from '$lib/notifications/browser-notifications.js';

function permission(
	kind: 'upsert' | 'remove' | 'clear-run' = 'upsert',
	requested: 'command' | 'question' = 'command',
) {
	return new ChatTransientFeedMutationMessage(
		'synthetic-instance',
		'background',
		'synthetic-view',
		1,
		kind === 'upsert'
			? {
					kind,
					row: {
						permissionOccurrenceId: 'occurrence',
						runId: 'run',
						transcript: { transcriptViewId: 'synthetic-view', afterOrdinal: 0 },
						displayOrder: 0,
						message: new PermissionRequestMessage(
							'2026-01-01T00:00:00Z',
							'occurrence',
							requested === 'command'
								? new BashToolUseMessage('2026-01-01T00:00:00Z', 'tool', 'synthetic-command')
								: new AskUserQuestionToolUseMessage('2026-01-01T00:00:00Z', 'tool', undefined, []),
						),
					},
				}
			: kind === 'remove'
				? { kind, permissionOccurrenceId: 'occurrence' }
				: { kind, runId: 'run' },
	);
}

function finished(
	options: {
		exitCode?: number;
		turnId?: string;
		outcome?: AgentRunFinishedOutcome;
	} = {},
) {
	return new AgentRunFinishedMessage(
		'background',
		options.exitCode,
		options.turnId,
		undefined,
		undefined,
		options.outcome,
	);
}

const completed = finished({ exitCode: 0, turnId: 'turn', outcome: 'finished' });

let dispose: (() => void) | undefined;

afterEach(() => {
	dispose?.();
	dispose = undefined;
});

async function fixture(
	messages: unknown[],
	enabled = true,
	focused = false,
	processing = false,
	allowsNotifications = true,
) {
	let currentProcessing = processing;
	const connection = openPushFixture();
	const delivery = { show: vi.fn(), close: vi.fn(), closeOwned: vi.fn() } satisfies Pick<
		BrowserNotificationDeliveryPort,
		'show' | 'close' | 'closeOwned'
	>;
	const turnFinished = vi.fn();
	const router = new BrowserNotificationsRouter(connection.ws, delivery, {
		enabled: () => enabled,
		isFocused: () => focused,
		isChatProcessing: () => currentProcessing,
		allowsNotifications: () => allowsNotifications,
		onTurnFinished: turnFinished,
	});
	dispose = () => {
		router.destroy();
		connection.close();
	};
	router.start();
	for (const message of messages) connection.send(message);
	await Promise.resolve();
	return {
		router,
		delivery,
		turnFinished,
		send: connection.send,
		setProcessing: (next: boolean) => {
			currentProcessing = next;
		},
	};
}

describe('root browser notifications routing', () => {
	it.each([
		['a finished turn in an unselected chat', completed, true],
		[
			'a finished turn without an exit code',
			finished({ turnId: 'turn', outcome: 'finished' }),
			true,
		],
		['a turn without an outcome', finished({ exitCode: 0, turnId: 'turn' }), false],
		[
			'an interrupted turn',
			finished({ exitCode: 0, turnId: 'turn', outcome: 'interrupted' }),
			false,
		],
		['a failed turn', finished({ exitCode: 1, turnId: 'turn', outcome: 'finished' }), false],
		['a turn without a turn id', finished({ exitCode: 0, outcome: 'finished' }), false],
	])(
		'raises the notification and the completion sound together for %s',
		async (_case, message, counts) => {
			const f = await fixture([message]);
			expect(f.turnFinished).toHaveBeenCalledTimes(counts ? 1 : 0);
			expect(f.delivery.show).toHaveBeenCalledTimes(counts ? 1 : 0);
			if (!counts) return;
			expect(f.turnFinished).toHaveBeenCalledExactlyOnceWith('completion:background:turn');
			expect(f.delivery.show).toHaveBeenCalledExactlyOnceWith(
				'Garcon: chat completed',
				'background',
				'completion:background:turn',
			);
		},
	);
	it('offers a repeated completion to the sound once', async () => {
		const f = await fixture([completed, completed]);
		expect(f.turnFinished).toHaveBeenCalledOnce();
		expect(f.delivery.show).toHaveBeenCalledOnce();
	});
	it('offers a counted completion to the sound while the app is focused', async () => {
		const f = await fixture([completed], true, true);
		expect(f.turnFinished).toHaveBeenCalledExactlyOnceWith('completion:background:turn');
		expect(f.delivery.show).not.toHaveBeenCalled();
	});
	it('offers a counted completion to the sound while notifications are off', async () => {
		const f = await fixture([completed], false);
		expect(f.turnFinished).toHaveBeenCalledExactlyOnceWith('completion:background:turn');
		expect(f.delivery.show).not.toHaveBeenCalled();
	});
	it.each(['command', 'question'] as const)(
		'never offers a permission request for a %s to the sound',
		async (requested) => {
			const f = await fixture([permission('upsert', requested)]);
			expect(f.delivery.show).toHaveBeenCalledOnce();
			await Promise.resolve();
			expect(f.turnFinished).not.toHaveBeenCalled();
		},
	);
	it('closes the permission on remove even when this tab never saw its upsert', async () => {
		const f = await fixture([]);
		f.send(permission('remove'));
		expect(f.delivery.close).toHaveBeenCalledExactlyOnceWith(
			'permission:synthetic-instance:background:occurrence',
		);
	});
	it.each(['remove', 'clear-run'] as const)('leaves peer notifications alone on disconnect until authoritative %s', async (kind) => {
		const f = await fixture([permission()], true, true);
		expect(f.delivery.show).not.toHaveBeenCalled();
		f.router.releasePermissions();
		expect(f.delivery.closeOwned).toHaveBeenCalledExactlyOnceWith('permission:synthetic-instance:background:occurrence');
		expect(f.delivery.close).not.toHaveBeenCalled();
		f.send(permission(kind));
		expect(f.delivery.close).toHaveBeenCalledExactlyOnceWith('permission:synthetic-instance:background:occurrence');
	});
	it('offers a completion to the sound only once the follow-up turn has ended', async () => {
		const busy = await fixture([completed], true, false, true);
		expect(busy.delivery.show).not.toHaveBeenCalled();
		expect(busy.turnFinished).not.toHaveBeenCalled();
		busy.setProcessing(false);
		busy.send(
			new AgentRunFinishedMessage('background', 0, 'next-turn', undefined, undefined, 'finished'),
		);
		expect(busy.delivery.show).toHaveBeenCalledWith(
			'Garcon: chat completed',
			'background',
			'completion:background:next-turn',
		);
		expect(busy.delivery.show).toHaveBeenCalledOnce();
		expect(busy.turnFinished).toHaveBeenCalledExactlyOnceWith('completion:background:next-turn');

	});
	it('offers no completion or permission to either output without conversational policy', async () => {
		const f = await fixture([completed, permission()], true, false, false, false);
		expect(f.delivery.show).not.toHaveBeenCalled();
		expect(f.turnFinished).not.toHaveBeenCalled();

	});
	it.each(['remove', 'clear-run'] as const)(
		'closes permission notifications resolved by %s in a later tick',
		async (kind) => {
			const f = await fixture([permission()]);
			expect(f.delivery.show).toHaveBeenCalledOnce();
			f.send(permission(kind));
			expect(f.delivery.close).toHaveBeenCalledWith(
				'permission:synthetic-instance:background:occurrence',
			);
			expect(f.delivery.show).toHaveBeenCalledOnce();

		},
	);
	it('notifies background completions and live permissions once without private text', async () => {
		const f = await fixture([completed, completed, permission(), permission()]);
		expect(f.delivery.show.mock.calls.map((call) => call[0])).toEqual([
			'Garcon: chat completed',
			'Garcon: permission needed',
		]);
		expect(JSON.stringify(f.delivery.show.mock.calls)).not.toContain('synthetic-command');
		await Promise.resolve();
		expect(f.delivery.show).toHaveBeenCalledTimes(2);
		expect(f.turnFinished).toHaveBeenCalledOnce();

	});
	it.each(['remove', 'clear-run'] as const)(
		'suppresses a permission resolved by %s in the same burst',
		async (kind) => {
			const f = await fixture([permission(), permission(kind)]);
			expect(f.delivery.show).not.toHaveBeenCalled();

		},
	);
	it('ignores snapshots, durable permission history, failed/interrupted completions', async () => {
		const f = await fixture([
			{ type: 'chat-transient-feed-snapshot', rows: [permission()] },
			{ type: 'chat-messages', messages: [permission()] },
			new AgentRunFinishedMessage('background', 0, 'turn', undefined, undefined, 'interrupted'),
			new AgentRunFinishedMessage('background', 1, 'turn', undefined, undefined, 'finished'),
		]);
		expect(f.delivery.show).not.toHaveBeenCalled();
		expect(f.turnFinished).not.toHaveBeenCalled();

	});
	it.each([
		[false, false],
		[true, true],
	])('suppresses delivery with enabled=%s and focused=%s', async (enabled, focused) => {
		const f = await fixture([permission()], enabled, focused);
		expect(f.delivery.show).not.toHaveBeenCalled();

	});
});
