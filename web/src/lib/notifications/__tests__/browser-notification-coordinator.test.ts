import * as ids from '$lib/utils/random-id.js';
import { BroadcastChannel } from 'node:worker_threads';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
	BROWSER_NOTIFICATION_CHANNEL,
	BrowserNotificationCoordinator,
	COMPLETION_SOUND_CHANNEL,
} from '../browser-notification-coordinator.js';

type CoordinatorOptions = ConstructorParameters<typeof BrowserNotificationCoordinator>[1];

const coordinators: BrowserNotificationCoordinator[] = [];

function createCoordinator(
	channel: string,
	options: CoordinatorOptions,
): BrowserNotificationCoordinator {
	const coordinator = new BrowserNotificationCoordinator(channel, options);
	coordinators.push(coordinator);
	return coordinator;
}

function useBroadcastChannel(): void {
	vi.stubGlobal('BroadcastChannel', BroadcastChannel);
	vi.stubGlobal('navigator', {});
}

afterEach(() => {
	for (const coordinator of coordinators) coordinator.destroy();
	coordinators.length = 0;
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

describe('cross-tab coordinated delivery', () => {
	it('reports eligibility to a public navigation probe without a peer id', async () => {
		useBroadcastChannel();
		createCoordinator(BROWSER_NOTIFICATION_CHANNEL, {
			isFocused: () => false,
			eligible: () => true,
		});
		const channel = new globalThis.BroadcastChannel(BROWSER_NOTIFICATION_CHANNEL);
		try {
			const reply = new Promise<unknown>((resolve) => {
				channel.onmessage = (event) => resolve(event.data);
			});
			channel.postMessage({ type: 'probe', requestId: 'check', tag: 'synthetic-eligibility' });
			expect(await reply).toMatchObject({
				type: 'reply',
				requestId: 'check',
				eligible: true,
				contending: false,
			});
		} finally {
			channel.close();
		}
	});

	it('elects the later lower id when receipts arrive after both probes', async () => {
		const peers = new Set<Channel>();
		const receipts: Array<() => void> = [];
		class Channel {
			onmessage: ((event: MessageEvent) => void) | null = null;
			constructor() {
				peers.add(this);
			}
			close() {
				peers.delete(this);
			}
			postMessage(data: { type: string }) {
				for (const peer of peers) {
					if (peer === this) continue;
					const send = () => peer.onmessage?.(new MessageEvent('message', { data }));
					if (data.type === 'seen') receipts.push(send);
					else send();
				}
			}
		}
		vi.stubGlobal(
			'BroadcastChannel',
			Channel satisfies new () => Pick<
				globalThis.BroadcastChannel,
				'close' | 'postMessage' | 'onmessage'
			>,
		);
		vi.stubGlobal('navigator', {});
		vi.spyOn(ids, 'createRandomId').mockReturnValueOnce('b').mockReturnValueOnce('a');
		const options = { isFocused: () => false, eligible: () => true } satisfies CoordinatorOptions;
		const first = createCoordinator(COMPLETION_SOUND_CHANNEL, options);
		const second = createCoordinator(COMPLETION_SOUND_CHANNEL, options);
		const play = vi.fn();
		const early = first.run('turn', () => play('b'));
		await Promise.all([early, second.run('turn', () => play('a'))]);
		for (const send of receipts) send();
		expect(play).toHaveBeenCalledExactlyOnceWith('a');
	});

	it('suppresses delivery from an unfocused tab when another Garcon tab has focus', async () => {
		useBroadcastChannel();
		createCoordinator(BROWSER_NOTIFICATION_CHANNEL, {
			isFocused: () => true,
			eligible: () => true,
		});
		const background = createCoordinator(BROWSER_NOTIFICATION_CHANNEL, {
			isFocused: () => false,
			eligible: () => true,
		});
		const deliver = vi.fn(async () => {});

		await background.run('focused-event', deliver);

		expect(deliver).not.toHaveBeenCalled();
	});

	it('coordinates notifications and completion sounds on separate channels', async () => {
		vi.stubGlobal('BroadcastChannel', BroadcastChannel);
		const request = vi.fn(async (_name: string, callback: () => Promise<void>) => callback());
		vi.stubGlobal('navigator', { locks: { request } });
		const notifications = createCoordinator(BROWSER_NOTIFICATION_CHANNEL, {
			isFocused: () => false,
			eligible: () => true,
		});
		const sound = createCoordinator(COMPLETION_SOUND_CHANNEL, {
			isFocused: () => false,
			eligible: () => true,
		});
		const notify = vi.fn(async () => {});
		const play = vi.fn(async () => {});

		await Promise.all([
			notifications.run('finished-turn', notify),
			sound.run('finished-turn', play),
		]);

		expect(notify).toHaveBeenCalledOnce();
		expect(play).toHaveBeenCalledOnce();
		expect(request).toHaveBeenCalledWith(BROWSER_NOTIFICATION_CHANNEL, expect.any(Function));
		expect(request).toHaveBeenCalledWith(COMPLETION_SOUND_CHANNEL, expect.any(Function));
	});

	it('delivers without BroadcastChannel', async () => {
		vi.stubGlobal('BroadcastChannel', undefined);
		vi.stubGlobal('navigator', {});
		const sound = createCoordinator(COMPLETION_SOUND_CHANNEL, {
			isFocused: () => false,
			eligible: () => true,
		});
		const play = vi.fn(async () => {});

		await sound.run('finished-turn', play);

		expect(play).toHaveBeenCalledOnce();
	});

	it('remembers a win even after the winner closes', async () => {
		useBroadcastChannel();
		const options = { isFocused: () => false, eligible: () => true } satisfies CoordinatorOptions;
		const winner = createCoordinator(COMPLETION_SOUND_CHANNEL, options);
		const other = createCoordinator(COMPLETION_SOUND_CHANNEL, options);
		const play = vi.fn();
		await winner.run('turn', () => {
			play();
			winner.destroy();
		});
		await other.run('turn', play);
		expect(play).toHaveBeenCalledOnce();
	});

	it('ignores a lower id bystander without locks', async () => {
		useBroadcastChannel();
		vi.spyOn(ids, 'createRandomId').mockReturnValueOnce('a').mockReturnValueOnce('b');
		const options = { isFocused: () => false, eligible: () => true } satisfies CoordinatorOptions;
		createCoordinator(COMPLETION_SOUND_CHANNEL, options);
		const active = createCoordinator(COMPLETION_SOUND_CHANNEL, options);
		const play = vi.fn();
		await active.run('turn', play);
		expect(play).toHaveBeenCalledOnce();
	});

	it('delivers without navigator locks', async () => {
		useBroadcastChannel();
		const sound = createCoordinator(COMPLETION_SOUND_CHANNEL, {
			isFocused: () => false,
			eligible: () => true,
		});
		const play = vi.fn(async () => {});

		await sound.run('finished-turn', play);

		expect(play).toHaveBeenCalledOnce();
	});

	it('elects one tab for a completion sound and remembers its receipt without randomUUID', async () => {
		vi.stubGlobal('crypto', { getRandomValues: crypto.getRandomValues.bind(crypto) });
		useBroadcastChannel();
		const first = createCoordinator(COMPLETION_SOUND_CHANNEL, {
			isFocused: () => false,
			eligible: () => true,
		});
		const second = createCoordinator(COMPLETION_SOUND_CHANNEL, {
			isFocused: () => false,
			eligible: () => true,
		});
		const play = vi.fn(async () => {});

		await Promise.all([first.run('shared-event', play), second.run('shared-event', play)]);
		expect(play).toHaveBeenCalledOnce();
		await Promise.all([first.run('shared-event', play), second.run('shared-event', play)]);

		expect(play).toHaveBeenCalledOnce();
	});

	it('elects a tab with unlocked audio over a tab with locked audio', async () => {
		useBroadcastChannel();
		const locked = createCoordinator(COMPLETION_SOUND_CHANNEL, {
			isFocused: () => false,
			eligible: () => false,
		});
		const unlocked = createCoordinator(COMPLETION_SOUND_CHANNEL, {
			isFocused: () => false,
			eligible: () => true,
		});
		const lockedPlayback = vi.fn(async () => {});
		const unlockedPlayback = vi.fn(async () => {});

		await Promise.all([
			locked.run('shared-event', lockedPlayback),
			unlocked.run('shared-event', unlockedPlayback),
		]);

		expect(lockedPlayback).not.toHaveBeenCalled();
		expect(unlockedPlayback).toHaveBeenCalledOnce();
	});
});
