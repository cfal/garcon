import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ComponentProps } from 'svelte';
import SidebarHost from './SidebarHost.svelte';
import { sortChatOrder } from '$lib/api/chats.js';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
import { createSidebarSearchStore } from '$lib/sidebar/search/sidebar-search-store.svelte.js';
import { chat } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import type { SortChatOrderResponse } from '$shared/chat-order-contracts';

vi.mock('$lib/api/chats.js', async () => {
	const actual = await vi.importActual<typeof import('$lib/api/chats.js')>('$lib/api/chats.js');
	return {
		...actual,
		sortChatOrder: vi.fn(),
	};
});

const mockSortChatOrder = vi.mocked(sortChatOrder);

function renderSidebar(props: ComponentProps<typeof SidebarHost> = {}): void {
	render(SidebarHost, { chats: [chat('chat-1')], autoLoadSavedSearches: false, ...props });
}

async function expectReorderUnavailable(): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
	await screen.findByRole('menuitemcheckbox', { name: 'Sort by activity', checked: false });
	expect(screen.queryByRole('menuitem', { name: 'Reorder chats' })).toBeNull();
}

async function selectSortPreset(label: 'By creation time' | 'By activity'): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
	const reorderSubmenu = screen.getByRole('menuitem', { name: 'Reorder chats' });
	reorderSubmenu.focus();
	await fireEvent.keyDown(reorderSubmenu, { key: 'ArrowRight' });
	await fireEvent.click(await screen.findByRole('menuitem', { name: label }));
}

describe('sidebar chat sort flow', () => {
	beforeEach(() => {
		mockSortChatOrder.mockReset();
	});

	afterEach(() => {
		cleanup();
		vi.restoreAllMocks();
	});

	it('offers one-time reordering only with manual sorting', async () => {
		renderSidebar({ sidebarSortMode: 'recent' });
		const more = screen.getByRole('button', { name: 'More actions' });
		await fireEvent.click(more);
		const recent = screen.getByRole('menuitemcheckbox', {
			name: 'Sort by activity',
			checked: true,
		});
		expect(screen.queryByRole('menuitem', { name: 'Reorder chats' })).toBeNull();
		await fireEvent.click(recent);
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		await fireEvent.click(more);
		expect(
			screen.getByRole('menuitemcheckbox', { name: 'Sort by activity', checked: false }),
		).toBeTruthy();
		expect(screen.getByRole('menuitem', { name: 'Reorder chats' })).toBeTruthy();
		expect(mockSortChatOrder).not.toHaveBeenCalled();
	});

	it('hides reordering when there are no chats', async () => {
		renderSidebar({ chats: [] });
		await expectReorderUnavailable();
	});

	it('hides reordering while loading even with chats already listed', async () => {
		const chatSessions = new ChatSessionsStore();
		vi.spyOn(chatSessions, 'orderedChats', 'get').mockReturnValue([chat('chat-1')]);
		renderSidebar({ chatSessions });
		await expectReorderUnavailable();
	});

	it('hides reordering during multi-select', async () => {
		renderSidebar();
		await fireEvent.click(screen.getByRole('button', { name: 'Chat actions' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Select' }));
		await screen.findByRole('button', { name: 'Done' });
		await expectReorderUnavailable();
	});

	it('hides reordering until the pending preset finishes', async () => {
		const pending = Promise.withResolvers<SortChatOrderResponse>();
		mockSortChatOrder.mockReturnValue(pending.promise);
		renderSidebar();
		await selectSortPreset('By activity');
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		await expectReorderUnavailable();
		pending.resolve({ success: true, sortKey: 'activity', changed: false });
		expect(await screen.findByRole('menuitem', { name: 'Reorder chats' })).toBeTruthy();
	});

	it('keeps global reordering available when a search matches no chats', async () => {
		const chats = [chat('chat-1')];
		const sidebarSearch = createSidebarSearchStore({
			getChats: () => chats,
			getSelectedChatId: () => null,
			getTranscriptSearchEnabled: () => false,
			getSearchResultSort: () => 'activity',
			notifyError: vi.fn(),
		});
		sidebarSearch.applyQuery('missing');
		renderSidebar({ chats, sidebarSearch });
		expect(sidebarSearch.filteredChats).toHaveLength(0);
		await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
		expect(screen.getByRole('menuitem', { name: 'Reorder chats' })).toBeTruthy();
	});

	it('refreshes, notifies, and recenters after a changed sort', async () => {
		const events: string[] = [];
		const notifications = {
			error: vi.fn(),
			info: vi.fn((message: string) => events.push(`info:${message}`)),
		};
		const onQuietRefresh = vi.fn(async () => {
			events.push('refresh');
		});
		const onRequestRecenter = vi.fn(() => {
			events.push('recenter');
		});
		mockSortChatOrder.mockImplementation(async (request) => {
			events.push(`api:${request.sortKey}`);
			return { success: true, sortKey: request.sortKey, changed: true };
		});

		renderSidebar({
			selectedChatId: 'chat-1',
			notifications,
			onQuietRefresh,
			onRequestRecenter,
		});

		await selectSortPreset('By creation time');

		await waitFor(() => {
			expect(events).toEqual(['api:created', 'refresh', 'info:Chats reordered.', 'recenter']);
		});
		expect(mockSortChatOrder).toHaveBeenCalledWith({ sortKey: 'created' });
		expect(onQuietRefresh).toHaveBeenCalledOnce();
		expect(notifications.error).not.toHaveBeenCalled();
		expect(onRequestRecenter).toHaveBeenCalledOnce();
	});

	it('refreshes silently without recentering after an unchanged sort', async () => {
		const notifications = { error: vi.fn(), info: vi.fn() };
		const onQuietRefresh = vi.fn<() => Promise<void>>().mockResolvedValue(undefined);
		const onRequestRecenter = vi.fn();
		mockSortChatOrder.mockResolvedValue({
			success: true,
			sortKey: 'activity',
			changed: false,
		});

		renderSidebar({ notifications, onQuietRefresh, onRequestRecenter });

		await selectSortPreset('By activity');

		await waitFor(() => expect(onQuietRefresh).toHaveBeenCalledOnce());
		expect(notifications.info).not.toHaveBeenCalled();
		expect(notifications.error).not.toHaveBeenCalled();
		expect(onRequestRecenter).not.toHaveBeenCalled();
	});

	it('reconciles an unknown API failure without reporting success', async () => {
		const notifications = { error: vi.fn(), info: vi.fn() };
		const onQuietRefresh = vi.fn<() => Promise<void>>().mockResolvedValue(undefined);
		const onRequestRecenter = vi.fn();
		mockSortChatOrder.mockRejectedValue(new Error('sort failed'));
		vi.spyOn(console, 'error').mockImplementation(() => {});

		renderSidebar({ notifications, onQuietRefresh, onRequestRecenter });

		await selectSortPreset('By creation time');

		await waitFor(() => {
			expect(notifications.error).toHaveBeenCalledWith(
				"Couldn't confirm the chat order change. Refresh to check the current order.",
			);
		});
		expect(onQuietRefresh).toHaveBeenCalledOnce();
		expect(notifications.info).not.toHaveBeenCalled();
		expect(onRequestRecenter).not.toHaveBeenCalled();
	});
});
