import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ChatBoard, ChatBoardCatalog } from '$shared/chat-boards';
import type { ChatBoardApi } from '$lib/api/chat-boards';
import {
	createLocalSettingsStore,
	type LocalSettingsStore,
} from '$lib/stores/local-settings.svelte.js';
import { ChatBoardController } from '../catalog/chat-board-controller.svelte';
import { ChatBoardInvalidationHub } from '../catalog/chat-board-invalidation-hub';
import { LocalChatBoardPreferences } from '../catalog/local-chat-board-preferences';

const READY = '22222222-2222-4222-8222-222222222222';
const BLOCKED = '33333333-3333-4333-8333-333333333333';

const first: ChatBoard = {
	id: '11111111-1111-4111-8111-111111111111',
	name: 'First',
	columns: [
		{ id: READY, name: 'Ready', match: 'all', tags: ['ready'] },
		{ id: BLOCKED, name: 'Blocked', match: 'all', tags: ['blocked'] },
	],
};
const second: ChatBoard = {
	id: '44444444-4444-4444-8444-444444444444',
	name: 'Second',
	columns: [{ id: READY, name: 'Ready', match: 'all', tags: ['ready'] }],
};

const catalog: ChatBoardCatalog = { revision: 1, boards: [first, second] };

describe('LocalChatBoardPreferences', () => {
	const settings: LocalSettingsStore[] = [];

	afterEach(() => {
		for (const store of settings.splice(0)) store.destroy();
		localStorage.clear();
	});

	function localSettings() {
		const store = createLocalSettingsStore();
		settings.push(store);
		return store;
	}

	function board(preferences: LocalChatBoardPreferences, boards: ChatBoardCatalog = catalog) {
		const api = {
			load: vi.fn(async () => boards),
			create: vi.fn(),
			update: vi.fn(),
			remove: vi.fn(),
			reorder: vi.fn(),
		} satisfies ChatBoardApi;
		return new ChatBoardController({
			api,
			invalidations: new ChatBoardInvalidationHub(),
			preferences,
		});
	}

	it('starts without a board, a layout or a column', () => {
		const preferences = new LocalChatBoardPreferences(localSettings());

		expect(preferences.selectedBoardId).toBeNull();
		expect(preferences.itemLayout).toBeNull();
		expect(preferences.getActiveColumnId(first.id)).toBeNull();
	});

	it('stores the board, the layout and the column the controller selects', async () => {
		const settings = localSettings();
		const preferences = new LocalChatBoardPreferences(settings);
		const controller = board(preferences);
		await controller.refresh();

		controller.selectColumn(BLOCKED);
		controller.setItemLayout('compact');
		controller.selectBoard(second.id);

		expect(settings.selectedChatBoardId).toBe(second.id);
		expect(settings.chatBoardItemLayout).toBe('compact');
		expect(settings.chatBoardActiveColumnByBoardId).toEqual({ [first.id]: BLOCKED });
		expect(preferences.getActiveColumnId(first.id)).toBe(BLOCKED);
		controller.dispose();
	});

	it('restores the preferences of an earlier session', async () => {
		const earlier = localSettings();
		earlier.set('selectedChatBoardId', second.id);
		earlier.set('chatBoardItemLayout', 'single-line');
		earlier.set('chatBoardActiveColumnByBoardId', { [second.id]: READY });
		const preferences = new LocalChatBoardPreferences(localSettings());
		const controller = board(preferences);
		await controller.refresh();

		expect(preferences.selectedBoardId).toBe(second.id);
		expect(controller.itemLayout).toBe('single-line');
		expect(controller.activeColumnId).toBe(READY);
		controller.dispose();
	});

	it('reads settings that changed elsewhere', async () => {
		const settings = localSettings();
		const preferences = new LocalChatBoardPreferences(settings);
		const controller = board(preferences);
		await controller.refresh();
		expect(controller.selectedBoard?.id).toBe(first.id);

		settings.set('selectedChatBoardId', second.id);

		expect(preferences.selectedBoardId).toBe(second.id);
		expect(controller.selectedBoard?.id).toBe(second.id);
		controller.dispose();
	});

	it('keeps the columns of other boards when one board changes', async () => {
		const settings = localSettings();
		const preferences = new LocalChatBoardPreferences(settings);
		const controller = board(preferences);
		await controller.refresh();
		controller.selectBoard(first.id);
		controller.selectColumn(BLOCKED);
		controller.selectBoard(second.id);

		controller.selectColumn(READY);

		expect(settings.chatBoardActiveColumnByBoardId).toEqual({
			[first.id]: BLOCKED,
			[second.id]: READY,
		});
		controller.dispose();
	});

	it('forgets the columns that no longer exist once the catalog changes', async () => {
		const settings = localSettings();
		settings.set('chatBoardActiveColumnByBoardId', {
			[first.id]: BLOCKED,
			[second.id]: READY,
			'55555555-5555-4555-8555-555555555555': READY,
		});
		const preferences = new LocalChatBoardPreferences(settings);
		const controller = board(preferences, {
			revision: 2,
			boards: [{ ...first, columns: [first.columns[0]!] }, second],
		});
		await controller.refresh();

		expect(controller.activeColumnId).toBe(READY);
		expect(settings.chatBoardActiveColumnByBoardId).toEqual({ [second.id]: READY });
		controller.dispose();
	});
});
