import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ComposerSwitchBridge } from '../composer-switch-bridge.svelte.js';

describe('ComposerSwitchBridge', () => {
	beforeEach(() => {
		vi.useFakeTimers();
	});

	afterEach(() => {
		vi.useRealTimers();
	});

	it('does not inherit a stale expired lag flag when transitioning to a new lag key', () => {
		const bridge = new ComposerSwitchBridge();
		try {
			bridge.update({
				surface: { id: 'surface-a', chatId: 'chat-a' },
				selectedChatId: 'chat-a',
				bound: true,
				presentable: true,
			});
			expect(bridge.active).toBe(false);

			bridge.update({
				surface: { id: 'surface-b', chatId: 'chat-b' },
				selectedChatId: 'chat-a',
				bound: false,
				presentable: true,
			});
			expect(bridge.active).toBe(true);

			vi.advanceTimersByTime(0);

			bridge.update({
				surface: { id: 'surface-c', chatId: 'chat-c' },
				selectedChatId: 'chat-a',
				bound: false,
				presentable: true,
			});
			expect(bridge.active).toBe(true);

			vi.advanceTimersByTime(0);
			bridge.update({
				surface: { id: 'surface-c', chatId: 'chat-c' },
				selectedChatId: 'chat-a',
				bound: false,
				presentable: true,
			});
			expect(bridge.active).toBe(false);
		} finally {
			bridge.release();
		}
	});

	it('forgets the aligned anchor when unbound and inactive so a later mismatch does not activate it', () => {
		const bridge = new ComposerSwitchBridge();
		try {
			bridge.update({
				surface: { id: 'surface-a', chatId: 'chat-a' },
				selectedChatId: 'chat-a',
				bound: true,
				presentable: true,
			});

			bridge.update({
				surface: { id: 'surface-b', chatId: 'chat-b' },
				selectedChatId: 'chat-b',
				bound: false,
				presentable: false,
			});
			expect(bridge.active).toBe(false);

			bridge.update({
				surface: { id: 'surface-c', chatId: 'chat-a' },
				selectedChatId: 'chat-a',
				bound: false,
				presentable: true,
			});
			expect(bridge.active).toBe(false);

			bridge.update({
				surface: { id: 'surface-a', chatId: 'chat-a' },
				selectedChatId: 'chat-a',
				bound: true,
				presentable: true,
			});
			bridge.update({
				surface: { id: 'surface-c', chatId: 'chat-a' },
				selectedChatId: 'chat-a',
				bound: false,
				presentable: true,
			});
			expect(bridge.active).toBe(true);
		} finally {
			bridge.release();
		}
	});
});
