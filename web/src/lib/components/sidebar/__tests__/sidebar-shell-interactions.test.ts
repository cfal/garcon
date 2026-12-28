import {
	normalizeSidebarGroupingFields,
	type SidebarGroupingField,
} from '$lib/sidebar/display/sidebar-preferences';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import SidebarHost from './SidebarHost.svelte';
import { chat, delegated } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';

import { getSavedSearches } from '$lib/api/settings';
import { createSidebarSearchStore } from '$lib/sidebar/search/sidebar-search-store.svelte.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '$lib/components/shared/__tests__/resize-observer-harness.js';

vi.mock('$lib/api/settings', async () => {
	const actual = await vi.importActual<typeof import('$lib/api/settings')>('$lib/api/settings');
	return {
		...actual,
		getSavedSearches: vi.fn(),
		createSavedSearch: vi.fn(),
		updateSavedSearch: vi.fn(),
		deleteSavedSearch: vi.fn(),
		reorderSavedSearches: vi.fn(),
	};
});

function createChat(
	id: string,
	title: string,
	overrides: Partial<ChatSessionRecord> = {},
): ChatSessionRecord {
	return {
		id,
		projectPath: '/tmp/project',
		orderGroup: 'normal',
		title,
		agentId: 'claude',
		model: 'sonnet',
		permissionMode: 'default',
		thinkingMode: 'low',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: '2025-01-01T00:00:00.000Z',
		lastActivityAt: '2025-01-01T00:00:00.000Z',
		lastReadAt: '2025-01-01T00:00:00.000Z',
		isPinned: false,
		isArchived: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'draft',
		lastMessage: `${title} preview`,
		tags: [],
		firstMessage: `${title} first`,
		...overrides,
		parentChatId: overrides.parentChatId ?? null,
		lineage: overrides.lineage ?? null,
		agentOwnershipEpoch: overrides.agentOwnershipEpoch ?? null,
	};
}

function createChatSessions(chats: readonly ChatSessionRecord[]): ChatSessionsStore {
	const sessions = new ChatSessionsStore();
	sessions.byId = Object.fromEntries(chats.map((chat) => [chat.id, chat]));
	sessions.order = chats.map((chat) => chat.id);
	return sessions;
}

describe('sidebar search dialog flow', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		vi.mocked(getSavedSearches).mockResolvedValue({ savedSearches: [] });
	});

	afterEach(() => {
		cleanup();
	});

	it('tiles the full roster despite a sidebar filter and reports the outcome', async () => {
		const chats = [
			createChat('busy', 'Working', { isProcessing: true, processingPhase: 'running' }),
			createChat('idle', 'Idle'),
			createChat('waiting', 'Waiting', {
				isProcessing: true,
				processingPhase: 'running',
				activityStatus: 'pending-user-action',
			}),
		];
		const sidebarSearch = createSidebarSearchStore({
			getChats: () => chats,
			getSelectedChatId: () => null,
			getTranscriptSearchEnabled: () => false,
			getSearchResultSort: () => 'activity',
			notifyError: vi.fn(),
		});
		sidebarSearch.applyQuery('Idle');
		const onTileWorkingChats = vi
			.fn<(ids: readonly string[]) => Promise<number>>()
			.mockResolvedValueOnce(1)
			.mockResolvedValueOnce(2)
			.mockRejectedValueOnce(new Error('Workspace busy'));
		const notifications = { info: vi.fn(), error: vi.fn(), dismissKey: vi.fn() };
		render(SidebarHost, {
			chats,
			sidebarSearch,
			onTileWorkingChats,
			notifications,
			autoLoadSavedSearches: false,
		});
		expect(sidebarSearch.filteredChats.map((chat) => chat.id)).toEqual(['idle']);
		async function tile(): Promise<void> {
			await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
			await fireEvent.click(await screen.findByRole('menuitem', { name: 'Tile working chats' }));
			await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		}
		await tile();
		expect(onTileWorkingChats).toHaveBeenCalledWith(['waiting', 'busy']);
		expect(notifications.info).toHaveBeenCalledWith(
			'Tiled 1 of 2 working chats. The rest could not fit.',
			{ key: 'tile-working-chats' },
		);
		await tile();
		expect(notifications.dismissKey).toHaveBeenCalledWith('tile-working-chats');
		await tile();
		expect(notifications.error).toHaveBeenCalledWith('Workspace busy');
	});

	it('starts a project chat without toggling its collapsed group', async () => {
		const onNewProjectChat = vi.fn();
		const { container } = render(SidebarHost, {
			onNewProjectChat,
			autoLoadSavedSearches: false,
			chats: [createChat('chat-1', 'First chat')],
		});
		const header = container.querySelector<HTMLElement>('[data-sidebar-project-collapsed]');
		if (!header) throw new Error('Expected the project header');
		await fireEvent.click(header);
		await fireEvent.click(await screen.findByRole('button', { name: 'New chat in /tmp/project' }));
		expect(onNewProjectChat).toHaveBeenCalledExactlyOnceWith({
			executorId: 'local',
			projectPath: '/tmp/project',
		});
		expect(
			container.querySelector('[data-sidebar-project-collapsed]')?.getAttribute('aria-expanded'),
		).toBe('false');
		expect(screen.getByRole('heading', { name: 'project 1' })).toBeTruthy();
	});

	it('keeps identical project paths on different executors distinct', async () => {
		const onNewProjectChat = vi.fn();
		render(SidebarHost, {
			onNewProjectChat,
			autoLoadSavedSearches: false,
			executors: [localExecutor, remoteExecutor],
			chats: [
				createChat('local-chat', 'Local chat'),
				createChat('remote-chat', 'Remote chat', { executorId: remoteExecutor.id }),
			],
		});
		await fireEvent.click(
			await screen.findByRole('button', { name: 'New chat in Worker: /tmp/project' }),
		);
		expect(onNewProjectChat).toHaveBeenLastCalledWith({
			executorId: remoteExecutor.id,
			projectPath: '/tmp/project',
		});
		await fireEvent.click(screen.getByRole('button', { name: 'New chat in /tmp/project' }));
		expect(onNewProjectChat).toHaveBeenLastCalledWith({
			executorId: 'local',
			projectPath: '/tmp/project',
		});
	});

	it.each([
		['none', []],
		['activity', ['executor', 'activity']],
		['status', ['executor', 'status']],
	] as Array<[string, SidebarGroupingField[]]>)(
		'omits project actions in %s grouping',
		(_name, enabledFields) => {
			render(SidebarHost, {
				chats: [createChat('chat-1', 'First chat')],
				sidebarGroupingFields: normalizeSidebarGroupingFields(
					enabledFields.map((field) => ({ field, enabled: true })),
				),
				autoLoadSavedSearches: false,
			});
			expect(screen.queryByRole('button', { name: /^New chat in / })).toBeNull();
		},
	);

	it('uses the displayed parent folder when nested projects are combined', async () => {
		const onNewProjectChat = vi.fn();
		render(SidebarHost, {
			onNewProjectChat,
			autoLoadSavedSearches: false,
			sidebarGroupNestedProjectPaths: true,
			chats: [
				createChat('parent', 'Parent'),
				createChat('child', 'Child', { projectPath: '/tmp/project/child' }),
			],
		});
		await fireEvent.click(await screen.findByRole('button', { name: 'New chat in /tmp/project' }));
		expect(onNewProjectChat).toHaveBeenCalledWith({
			executorId: 'local',
			projectPath: '/tmp/project',
		});
		expect(screen.getAllByRole('button', { name: /^New chat in / })).toHaveLength(1);
	});

	it('registers the chat list viewport as the primary scroll region', async () => {
		const { container } = render(SidebarHost, {
			chats: [createChat('chat-1', 'First chat')],
		});

		await waitFor(() => {
			expect(
				container.querySelector<HTMLElement>('[data-slot="scroll-area-viewport"]')?.dataset
					.workspaceScrollRegion,
			).toBe('primary');
		});
	});

	it('revalidates an activity-only mutation without restarting page zero', async () => {
		let chats = [createChat('chat-1', 'Transcript result')];
		const refreshTranscriptSearch = vi.fn(async () => {});
		const scheduleTranscriptSearchRevalidation = vi.fn();
		const sidebarSearch = createSidebarSearchStore({
			getTranscriptSearchEnabled: () => true,
			getSearchResultSort: () => 'activity',
			getChats: () => chats,
			getSelectedChatId: () => null,
			notifyError: vi.fn(),
		});
		sidebarSearch.searchDialogOpen = true;
		sidebarSearch.draftQuery = 'needle';
		sidebarSearch.transcript.transcriptSearchQuery = 'needle';
		sidebarSearch.transcript.transcriptSearchPage = {
			offset: 400,
			limit: 100,
			total: 600,
			hasMore: true,
			nextOffset: 500,
		};
		sidebarSearch.transcript.refreshTranscriptSearch = refreshTranscriptSearch;
		sidebarSearch.transcript.scheduleTranscriptSearchRevalidation =
			scheduleTranscriptSearchRevalidation;
		const chatSessions = createChatSessions(chats);
		const view = render(SidebarHost, {
			chats,
			chatSessions,
			sidebarSearch,
			sidebarSearchResultSort: 'activity',
			autoLoadSavedSearches: false,
		});
		await waitFor(() => expect(refreshTranscriptSearch).toHaveBeenCalledTimes(1));
		refreshTranscriptSearch.mockClear();
		scheduleTranscriptSearchRevalidation.mockClear();

		chats = [{ ...chats[0], lastActivityAt: '2025-02-01T00:00:00.000Z' }];
		chatSessions.byId = Object.fromEntries(chats.map((chat) => [chat.id, chat]));
		await view.rerender({
			chats,
			chatSessions,
			sidebarSearch,
			sidebarSearchResultSort: 'activity',
			autoLoadSavedSearches: false,
		});

		await waitFor(() => expect(scheduleTranscriptSearchRevalidation).toHaveBeenCalledTimes(1));
		await new Promise((resolve) => setTimeout(resolve, 200));
		expect(refreshTranscriptSearch).not.toHaveBeenCalled();
	});

	it('restores the search dialog draft after cancelling add saved search', async () => {
		const chats = [createChat('chat-1', 'First chat')];
		render(SidebarHost, {
			chats,
			chatSessions: createChatSessions(chats),
		});

		await waitFor(() => {
			expect(getSavedSearches).toHaveBeenCalledTimes(1);
		});

		await fireEvent.click(await screen.findByRole('button', { name: 'Search chats...' }));

		const searchInput = await screen.findByRole('textbox');
		await fireEvent.input(searchInput, { target: { value: 'tag:ops' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add saved search' }));

		const editorQueryInput = await screen.findByLabelText('Query');
		expect((editorQueryInput as HTMLInputElement).value).toBe('tag:ops');

		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

		const resumedInput = await screen.findByRole('textbox');
		expect((resumedInput as HTMLInputElement).value).toBe('tag:ops');
		expect(screen.getByRole('button', { name: 'Manage searches' })).toBeTruthy();
	});

	it('notifies when saved searches fail to load', async () => {
		const notifications = { error: vi.fn(), info: vi.fn() };
		vi.mocked(getSavedSearches).mockRejectedValue(new Error('network'));

		render(SidebarHost, {
			chats: [createChat('chat-1', 'First chat')],
			notifications,
		});

		await waitFor(() => {
			expect(notifications.error).toHaveBeenCalledWith('Failed to load saved searches.');
		});
	});

	it('applies grouping changes only when the display dialog is accepted', async () => {
		render(SidebarHost, {
			chats: [
				createChat('chat-a', 'Project B chat', { projectPath: '/tmp/project-b' }),
				createChat('chat-b', 'Project A chat', { projectPath: '/tmp/project-a' }),
			],
			autoLoadSavedSearches: false,
		});
		await openGrouping();
		await fireEvent.click(screen.getByRole('button', { name: 'Remove Project path grouping' }));
		expect(document.querySelector('[data-sidebar-project-header="/tmp/project-a"]')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
		await waitFor(() =>
			expect(document.querySelector('[data-sidebar-project-header="/tmp/project-a"]')).toBeNull(),
		);
	});

	it.each([false, true])('restores display dialog focus (mobile=%s)', async (isMobile) => {
		render(SidebarHost, { isMobile, autoLoadSavedSearches: false });
		const trigger = screen.getAllByRole('button', { name: 'More actions' })[0];
		for (const action of ['Apply', 'Cancel', 'Close', 'Escape']) {
			trigger.focus();
			await openDisplay();
			const layout = screen.getByRole('combobox', { name: 'Chat layout' });
			layout.focus();
			if (action === 'Escape') await fireEvent.keyDown(layout, { key: 'Escape' });
			else await fireEvent.click(screen.getByRole('button', { name: action }));
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
			await waitFor(() => expect(document.activeElement).toBe(trigger));
		}
	});

	it('composes activity and project fields without the retired preset', async () => {
		render(SidebarHost, {
			chats: [
				createChat('active', 'Active chat', { status: 'running' }),
				createChat('inactive', 'Inactive chat', {
					status: 'running',
					createdAt: '2024-12-20T00:00:00Z',
					lastActivityAt: '2024-12-20T00:00:00Z',
				}),
				createChat('archived', 'Archived chat', { status: 'running', isArchived: true }),
			],
			autoLoadSavedSearches: false,
		});
		await openGrouping();
		await fireEvent.click(screen.getByRole('button', { name: 'Add Activity grouping' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
		await waitFor(() =>
			expect(document.querySelector('[data-sidebar-section-header="inactive"]')).toBeTruthy(),
		);
		expect(document.querySelector('[data-sidebar-section-header="archived"]')).toBeTruthy();
		expect(document.querySelector('[data-sidebar-project-header]')).toBeTruthy();
	});

	it('groups chats by their own processing and unread state', async () => {
		render(SidebarHost, {
			chats: [
				createChat('processing', 'Processing chat', {
					isProcessing: true,
					processingPhase: 'running',
				}),
				createChat('unread', 'Unread chat', { isUnread: true }),
				createChat('caught-up', 'Caught up chat'),
			],
			autoLoadSavedSearches: false,
		});
		await openGrouping();
		await fireEvent.click(screen.getByRole('button', { name: 'Remove Project path grouping' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Add Status grouping' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
		await waitFor(() =>
			expect(
				Array.from(document.querySelectorAll('[data-sidebar-section-header]')).map((header) =>
					header.getAttribute('data-sidebar-section-header'),
				),
			).toEqual(['in-progress', 'ready-for-review', 'caught-up']),
		);
		expect(document.querySelector('[data-sidebar-project-header]')).toBeNull();
	});

	it('uses the configured inactivity duration for project activity grouping', async () => {
		const chats = [
			createChat('chat-recent', 'Recently active chat', {
				status: 'running',
				projectPath: '/tmp/project-a',
				createdAt: '2024-12-27T00:00:00.000Z',
				lastActivityAt: '2024-12-27T00:00:00.000Z',
			}),
		];
		const projectAndActivityFields = normalizeSidebarGroupingFields([
			{ field: 'executor', enabled: true },
			{ field: 'project', enabled: true },
			{ field: 'activity', enabled: true },
		]);
		const view = render(SidebarHost, {
			chats,
			autoLoadSavedSearches: false,
			sidebarGroupingFields: projectAndActivityFields,
			sidebarInactivityDuration: '2-weeks',
		});

		expect(document.querySelector('[data-sidebar-project-header="/tmp/project-a"]')).toBeTruthy();
		expect(document.querySelector('[data-sidebar-section-header="inactive"]')).toBeNull();

		await view.rerender({
			chats,
			autoLoadSavedSearches: false,
			sidebarGroupingFields: projectAndActivityFields,
			sidebarInactivityDuration: '2-days',
		});

		await waitFor(() => {
			expect(document.querySelector('[data-sidebar-section-header="inactive"]')).toBeTruthy();
		});
		expect(document.querySelector('[data-sidebar-project-header="/tmp/project-a"]')).toBeTruthy();
	});

	it('toggles delegation nesting without changing project combination', async () => {
		render(SidebarHost, {
			chats: [delegated('child', 'parent'), chat('parent')],
			autoLoadSavedSearches: false,
		});
		const order = () =>
			Array.from(document.querySelectorAll('[data-sidebar-virtual-row]'), (row) =>
				row.getAttribute('data-sidebar-virtual-row'),
			);
		expect(order()).toEqual(['child', 'parent']);
		await openDisplay();
		await fireEvent.click(screen.getByRole('switch', { name: 'Nest delegated chats' }));
		expect(order()).toEqual(['child', 'parent']);
		await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
		await waitFor(() => expect(order()).toEqual(['parent', 'child']));
		expect(document.querySelector('[data-sidebar-virtual-row-content] > button')).toBeNull();
		await openGrouping();
		expect(
			screen.getByRole('switch', { name: 'Combine nested paths' }).getAttribute('aria-checked'),
		).toBe('false');
		await fireEvent.click(screen.getByRole('tab', { name: 'Layout' }));
		expect(
			screen.getByRole('switch', { name: 'Nest delegated chats' }).getAttribute('aria-checked'),
		).toBe('true');
		await fireEvent.click(screen.getByRole('switch', { name: 'Nest delegated chats' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
		await waitFor(() => expect(order()).toEqual(['child', 'parent']));
	});

	it('combines known project ancestors through the display dialog', async () => {
		render(SidebarHost, {
			chats: [
				createChat('root', 'Root chat', { projectPath: '/tmp/project' }),
				createChat('nested', 'Nested chat', { projectPath: '/tmp/project/packages/app' }),
			],
			autoLoadSavedSearches: false,
		});
		await openGrouping();
		await fireEvent.click(screen.getByRole('switch', { name: 'Combine nested paths' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
		await waitFor(() =>
			expect(
				document.querySelector('[data-sidebar-project-header="/tmp/project/packages/app"]'),
			).toBeNull(),
		);
		expect(document.querySelector('[data-sidebar-project-header="/tmp/project"]')).toBeTruthy();
	});

	it('applies compact row appearance from the display dialog', async () => {
		render(SidebarHost, {
			chats: [createChat('chat-1', 'First chat')],
			autoLoadSavedSearches: false,
		});
		expect(screen.getByText('First chat preview')).toBeTruthy();
		await openDisplay();
		await fireEvent.change(screen.getByRole('combobox', { name: 'Chat layout' }), {
			target: { value: 'compact' },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
		await waitFor(() => expect(screen.queryByText('First chat preview')).toBeNull());
		expect(screen.getByText('First chat')).toBeTruthy();
	});

	it('applies single-line row appearance from the display dialog', async () => {
		render(SidebarHost, {
			chats: [createChat('chat-1', 'First chat')],
			autoLoadSavedSearches: false,
		});
		await openDisplay();
		await fireEvent.change(screen.getByRole('combobox', { name: 'Chat layout' }), {
			target: { value: 'single-line' },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
		await waitFor(() =>
			expect(document.querySelector('[data-slot="sidebar-chat-timestamp-badge"]')).toBeTruthy(),
		);
		expect(screen.queryByText('First chat preview')).toBeNull();
	});

	it.each([
		['none', []],
		['project', ['executor', 'project']],
		['project-and-activity', ['executor', 'activity', 'project']],
		['activity', ['executor', 'activity']],
		['status', ['executor', 'status']],
	] as Array<[string, SidebarGroupingField[]]>)(
		'toggles the project line without changing layout or %s grouping',
		async (_name, enabledFields) => {
			render(SidebarHost, {
				chats: [createChat('chat-1', 'First chat')],
				sidebarGroupingFields: normalizeSidebarGroupingFields(
					enabledFields.map((field) => ({ field, enabled: true })),
				),
				sidebarChatItemLayout: 'single-line',
				autoLoadSavedSearches: false,
			});

			const summary = document.querySelector('[data-slot="sidebar-chat-summary"]');
			expect(summary?.querySelector('[data-slot="chat-project-path"]')).toBeNull();
			for (const enabled of [true, false]) {
				await openDisplay();
				await fireEvent.click(screen.getByRole('switch', { name: 'Show project path' }));
				await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
				await waitFor(() => {
					expect(Boolean(summary?.querySelector('[data-slot="chat-project-path"]'))).toBe(enabled);
				});
				expect(summary?.getAttribute('data-layout')).toBe('single-line');
			}
		},
	);

	it('marks the sidebar to suppress activity animation when motion is reduced', () => {
		render(SidebarHost, {
			chats: [createChat('chat-a', 'Chat A', { isProcessing: true })],
			reduceMotion: true,
		});

		expect(document.querySelector('[data-slot="sidebar"]')?.className).toContain(
			'sidebar-reduce-motion',
		);
		const processingIndicator = screen.getByTitle('Chat is processing');
		expect(processingIndicator.closest('.sidebar-reduce-motion')).toBeTruthy();
	});
});

describe('sidebar back-to-top control', () => {
	let restoreResizeObserver: () => void;

	beforeEach(() => {
		vi.clearAllMocks();
		vi.mocked(getSavedSearches).mockResolvedValue({ savedSearches: [] });
		restoreResizeObserver = installResizeObserverHarness();
	});

	afterEach(() => {
		cleanup();
		restoreResizeObserver();
	});

	it('enables edge autoscroll when only the sidebar bottom padding begins to overflow', async () => {
		const { container } = render(SidebarHost, {
			chats: [chat('one'), chat('two')],
			autoLoadSavedSearches: false,
		});
		const viewport = container.querySelector<HTMLElement>('[data-slot="scroll-area-viewport"]')!;
		const list = viewport.querySelector<HTMLElement>('[data-sidebar-virtual-list]')!;
		const sizer = list.querySelector<HTMLElement>('[data-sidebar-virtual-sizer]')!;
		const height = Number.parseFloat(list.style.height.replace('calc(', ''));
		expect(height).toBeGreaterThan(Number.parseFloat(sizer.style.height) + 1);
		vi.useFakeTimers();
		const source = list.querySelector<HTMLElement>('[data-sidebar-virtual-row]')!;
		const transfer = new DataTransfer();
		transfer.setDragImage = vi.fn();
		const drag = async (type: string, y: number) => {
			const event = new MouseEvent(type, {
				bubbles: true,
				cancelable: true,
				clientX: 20,
				clientY: y,
			});
			Object.defineProperty(event, 'dataTransfer', { value: transfer });
			await fireEvent(source, event);
			vi.advanceTimersByTime(80);
			await tick();
		};
		const bounds = vi.spyOn(viewport, 'getBoundingClientRect');
		async function resize(viewportHeight: number) {
			viewport.scrollTop = 0;
			bounds.mockReturnValue(new DOMRect(0, 0, 320, viewportHeight));
			Object.defineProperties(viewport, {
				clientHeight: { configurable: true, value: viewportHeight },
				scrollHeight: { configurable: true, value: Math.max(height, viewportHeight) },
			});
			ResizeObserverHarness.emit(viewport, 320, viewportHeight);
			await tick();
			if (!source.dataset.sidebarDragMode) await drag('dragstart', 20);
			await drag('dragover', Math.max(0, viewportHeight - 1));
			return viewport.scrollTop;
		}
		try {
			expect(await resize(height)).toBe(0);
			expect(source.dataset.sidebarDragMode).toBe('reorder');
			expect(await resize(height - 1)).toBe(1);
			expect(await resize(0)).toBe(0);
			expect(await resize(height - 1)).toBe(1);
			expect(await resize(height)).toBe(0);
		} finally {
			await drag('dragend', 20);
			bounds.mockRestore();
			vi.useRealTimers();
		}
	});

	it('returns the scroll viewport to the top without losing keyboard focus', async () => {
		const chats = Array.from({ length: 20 }, (_, index) =>
			createChat(`chat-${index}`, `Chat ${index}`),
		);
		const { container } = render(SidebarHost, {
			chats,
			isMobile: true,
			autoLoadSavedSearches: false,
		});
		const viewport = container.querySelector<HTMLElement>('[data-slot="scroll-area-viewport"]');
		if (!viewport) throw new Error('Expected the sidebar scroll viewport');

		Object.defineProperty(viewport, 'clientHeight', { configurable: true, value: 400 });
		const scrollTo = vi.fn((options: ScrollToOptions) => {
			viewport.scrollTop = options.top ?? viewport.scrollTop;
			viewport.dispatchEvent(new Event('scroll'));
		});
		Object.defineProperty(viewport, 'scrollTo', { configurable: true, value: scrollTo });

		viewport.scrollTop = 401;
		await fireEvent.scroll(viewport);
		const button = await screen.findByRole('button', { name: 'Back to top' });
		expect(button.className).toContain('min-h-11');
		expect(button.className).toContain('dark:bg-card');
		expect(button.className).not.toContain('bg-input');
		expect(viewport.getAttribute('role')).toBe('region');
		expect(viewport.getAttribute('aria-label')).toBe('Chat list');
		expect(viewport.tabIndex).toBe(-1);

		await fireEvent.click(button);

		expect(scrollTo).toHaveBeenCalledWith({ top: 0, behavior: 'auto' });
		expect(document.activeElement).toBe(viewport);
		await waitFor(() => expect(screen.queryByRole('button', { name: 'Back to top' })).toBeNull());
	});

	it('updates for pane resizes and preserves focus when a resize hides the control', async () => {
		const chats = Array.from({ length: 20 }, (_, index) =>
			createChat(`chat-${index}`, `Chat ${index}`),
		);
		const { container } = render(SidebarHost, {
			chats,
			autoLoadSavedSearches: false,
		});
		const viewport = container.querySelector<HTMLElement>('[data-slot="scroll-area-viewport"]');
		if (!viewport) throw new Error('Expected the sidebar scroll viewport');

		Object.defineProperty(viewport, 'clientHeight', { configurable: true, value: 400 });
		viewport.scrollTop = 401;
		await fireEvent.scroll(viewport);
		const button = await screen.findByRole('button', { name: 'Back to top' });
		button.focus();

		Object.defineProperty(viewport, 'clientHeight', { configurable: true, value: 1_000 });
		for (const observer of ResizeObserverHarness.instances) {
			if (observer.observed.has(viewport)) {
				ResizeObserverHarness.emitFrom(observer, viewport, 300, 1_000);
			}
		}

		await waitFor(() => expect(screen.queryByRole('button', { name: 'Back to top' })).toBeNull());
		expect(document.activeElement).toBe(viewport);
	});
});

async function openDisplay() {
	await fireEvent.click(screen.getAllByRole('button', { name: 'More actions' })[0]);
	await fireEvent.click(await screen.findByRole('menuitem', { name: 'Configure sidebar' }));
	return screen.findByRole('dialog');
}

async function openGrouping() {
	const dialog = await openDisplay();
	await fireEvent.click(within(dialog).getByRole('tab', { name: 'Grouping' }));
}
