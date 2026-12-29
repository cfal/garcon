import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';

import SidebarChatItemHost from './SidebarChatItemHost.svelte';
import SidebarSearchDialogHost from '../search/__tests__/SidebarSearchDialogHost.svelte';

import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import { WORKSPACE_WINDOW_RESOURCE_CEILING } from '$lib/workspace/surface-types';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import {
	deniedWorkspaceSplits,
	workspaceSplitAdmissions,
} from '$lib/workspace/__tests__/workspace-geometry-test-fixtures.js';

function createChat(overrides: Partial<ChatSessionRecord> = {}): ChatSessionRecord {
	return {
		id: 'chat-1',
		projectPath: '/very/long/workspace/projects/feature-branch/app',
		orderGroup: 'normal',
		title: 'Shared row chat',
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
		activityStatus: null,
		isUnread: true,
		canReloadFromNativeHistory: false,
		status: 'draft',
		lastMessage: 'Latest preview text',
		tags: ['ops', 'prod', 'urgent'],
		firstMessage: 'First message',
		...overrides,
		parentChatId: overrides.parentChatId ?? null,
		lineage: overrides.lineage ?? null,
		agentOwnershipEpoch: overrides.agentOwnershipEpoch ?? null,
	};
}

async function openDesktopMenu(): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: 'Chat actions' }));
}

describe('shared sidebar chat row', () => {
	it('focuses the first action on keyboard entry without a previous hover', async () => {
		render(SidebarChatItemHost, { session: createChat() });
		const trigger = screen.getByRole('button', { name: 'Chat actions' });
		trigger.focus();
		expect(screen.queryByRole('menu')).toBeNull();
		await fireEvent.keyDown(trigger, { key: 'ArrowDown' });
		await waitFor(() => expect(document.activeElement).toBe(screen.getAllByRole('menuitem')[0]));
		expect(screen.getByRole('button', { name: 'Chat actions' })).toBe(trigger);
		expect(trigger.matches('.sidebar-item-menu-anchor [data-state="open"]')).toBe(true);
	});
	it.each(['single-line', 'compact', 'detailed'] as const)(
		'shows an executor pill before the agent only with multiple executors in %s layout',
		async (chatItemLayout) => {
			const view = render(SidebarChatItemHost, {
				session: createChat(),
				displayOptions: { chatItemLayout },
				executors: [localExecutor],
			});
			const pill = () => view.container.querySelector('[data-slot="chat-executor-pill"]');
			expect(pill()).toBeNull();
			await view.rerender({ executors: [localExecutor, remoteExecutor] });
			if (chatItemLayout === 'single-line') {
				expect(pill()).toBeNull();
				return;
			}
			expect(pill()?.textContent?.trim()).toBe('Local');
			expect(pill()?.nextElementSibling?.getAttribute('data-slot')).toBe('chat-agent-tags');
			expect(pill()?.querySelector('svg')?.getAttribute('class')).toContain('size-2.5');
			await view.rerender({
				session: createChat({ executorId: remoteExecutor.id }),
				executors: [
					localExecutor,
					{ ...remoteExecutor, label: 'Long worker label', availability: 'offline' },
				],
			});
			expect(pill()?.getAttribute('title')).toBe('Long worker label');
			await view.rerender({ executors: [localExecutor] });
			expect(pill()).toBeNull();
		},
	);

	it.each([false, true])('exposes the current chat on %s mobile rows', (isMobile) => {
		render(SidebarChatItemHost, {
			session: createChat(),
			selectedChatId: 'chat-1',
			isMobile,
		});

		expect(
			screen.getByText('Shared row chat').closest('button')?.getAttribute('aria-current'),
		).toBe('page');
	});

	it('keeps standalone desktop rows natively draggable by default', () => {
		render(SidebarChatItemHost, {
			session: createChat(),
		});

		expect(screen.getByText('Shared row chat').closest('button')?.getAttribute('draggable')).toBe(
			'true',
		);
	});

	it('omits native row dragging for Pragmatic wrappers', () => {
		render(SidebarChatItemHost, {
			session: createChat(),
			enableNativeDrag: false,
		});

		expect(screen.getByText('Shared row chat').closest('button')?.hasAttribute('draggable')).toBe(
			false,
		);
	});

	it('renders the shared chat summary inside the sidebar item shell', async () => {
		const onTagClick = vi.fn();
		const onManageTags = vi.fn();

		render(SidebarChatItemHost, {
			session: createChat(),
			isPinned: true,
			displayOptions: { chatItemLayout: 'detailed', showProjectPath: true },
			onTagClick,
			onManageTags,
		});

		expect(document.querySelectorAll('[data-slot="sidebar-chat-summary"]')).toHaveLength(1);
		const pinnedBadges = document.querySelectorAll('.border-sidebar-badge-pinned-border');
		expect(pinnedBadges).toHaveLength(1);
		expect(screen.getByText('Pinned').className).toContain('sr-only');
		const title = screen.getByText('Shared row chat');
		expect(title.className).toContain('font-bold');
		const unreadStatus = screen.getByText('Unread');
		expect(unreadStatus.className).toContain('sr-only');
		expect(unreadStatus.getAttribute('data-slot')).toBe('sidebar-chat-unread-status');
		expect(document.querySelector('.bg-indicator-unread')).toBeNull();
		expect(screen.queryByTitle('Chat is processing')).toBeNull();
		const trailing = screen.getByText('3h ago').parentElement!;
		expect(title.parentElement?.className).toContain('leading-[1.3]');
		expect(trailing.className).toContain('ml-auto');
		expect(trailing.className).toContain('group-hover:opacity-0');
		expect(screen.queryByText('Jan 1')).toBeNull();
		expect(screen.queryByText('12:00 AM')).toBeNull();
		expect(screen.getByTitle('/very/long/workspace/projects/feature-branch/app')).toBeTruthy();
		const metadataProjectLabel = screen.getByText('\u2026/projects/feature-branch/app');
		expect(metadataProjectLabel.className).toContain('font-semibold');
		expect(metadataProjectLabel.parentElement?.className).toContain('text-[12px]');
		expect(metadataProjectLabel.parentElement?.className).toContain('gap-1');
		const sidebarPreview = screen.getByText('Latest preview text');
		expect(sidebarPreview.className).not.toContain('mt-');
		expect(sidebarPreview.className).not.toContain('mb-');
		expect(sidebarPreview.className).toContain('font-semibold');
		expect(screen.getByText('Claude')).toBeTruthy();
		expect(screen.getByText('ops')).toBeTruthy();
		expect(screen.getByText('prod')).toBeTruthy();
		expect(screen.getByRole('button', { name: '+1' })).toBeTruthy();
		expect(screen.queryByRole('menu')).toBeNull();
		const desktopMenuTrigger = document.querySelector<HTMLElement>(
			'[data-slot="dropdown-menu-trigger"][aria-label="Chat actions"]',
		);
		expect(desktopMenuTrigger?.className).not.toMatch(/border|bg-background/);
		expect(desktopMenuTrigger?.className).toContain('text-muted-foreground');
		expect(desktopMenuTrigger?.className).toContain('h-6 w-6');
		expect(desktopMenuTrigger?.className).toContain('any-pointer-coarse:after:-inset-y-1.5');
		expect(desktopMenuTrigger?.parentElement?.classList.contains('top-0.5')).toBe(true);
		for (const badge of pinnedBadges) {
			expect(badge.className).not.toContain('absolute');
			expect(badge.className).toContain('h-4');
			expect(badge.className).toContain('w-4');
			expect(badge.querySelector('svg')?.getAttribute('class')).toContain('size-2.5');
			expect(badge.closest('button')).not.toBe(desktopMenuTrigger);
			expect(badge.parentElement).toBe(title.parentElement);
			expect(badge.parentElement?.className).not.toContain('pr-8');
		}

		await fireEvent.click(screen.getByRole('button', { name: 'ops' }));
		expect(onTagClick).toHaveBeenCalledWith('ops');

		await fireEvent.click(screen.getByRole('button', { name: '+1' }));
		expect(onManageTags).toHaveBeenCalledWith(expect.objectContaining({ id: 'chat-1' }));
	});

	it('uses independent unread emphasis and activity treatments', async () => {
		const { rerender } = render(SidebarChatItemHost, {
			session: createChat({ isUnread: true, isProcessing: true }),
			displayOptions: { chatItemLayout: 'detailed' },
		});

		const title = screen.getByText('Shared row chat');
		const trailing = screen.getByTitle('Chat is processing').parentElement!;
		const preview = screen.getByText('Latest preview text');
		expect(title.className).toContain('font-bold');
		expect(preview.className).toContain('font-semibold');
		expect(title.className).not.toContain('flex-1');
		expect(title.parentElement?.className).toContain('gap-1.5');
		expect(screen.getByText('Unread').className).toContain('sr-only');
		expect(screen.getByText('Chat is processing').className).toContain('sr-only');
		expect(trailing.className).toContain('shrink-0');
		expect(title.parentElement?.lastElementChild).toBe(trailing);
		expect(title.closest('button')?.className).not.toContain('border-l-status-processing');

		await rerender({
			session: createChat({ isUnread: false, isProcessing: true }),
		});

		expect(title.className).toContain('font-normal');
		expect(title.className).not.toContain('font-bold');
		expect(preview.className).toContain('font-normal');
		expect(preview.className).not.toContain('font-semibold');
		expect(screen.queryByText('Unread')).toBeNull();
		expect(screen.getByTitle('Chat is processing')).toBeTruthy();

		await rerender({
			session: createChat({ isUnread: true, isProcessing: true }),
			selectedChatId: 'chat-1',
		});

		expect(title.className).toContain('font-normal');
		expect(title.className).not.toContain('font-bold');
		expect(preview.className).toContain('font-normal');
		expect(preview.className).not.toContain('font-semibold');
		expect(screen.queryByText('Unread')).toBeNull();
		expect(screen.getByTitle('Chat is processing')).toBeTruthy();

		await rerender({
			session: createChat({ isUnread: false, isProcessing: false }),
			selectedChatId: null,
		});

		expect(screen.queryByText('Chat is processing')).toBeNull();
		expect(document.querySelector('[data-slot="chat-activity-indicator"]')).toBeNull();
	});

	it('sizes archived badges to the same metadata pill height', () => {
		render(SidebarChatItemHost, {
			session: createChat(),
			isArchived: true,
		});

		const archivedBadge = document.querySelector('.border-sidebar-badge-archived-border');

		expect(archivedBadge?.className).not.toContain('absolute');
		expect(archivedBadge?.className).toContain('h-4');
		expect(archivedBadge?.className).toContain('w-4');
		expect(archivedBadge?.querySelector('svg')?.getAttribute('class')).toContain('size-2.5');
	});

	it('hides the last message preview row in compact mode', () => {
		render(SidebarChatItemHost, {
			session: createChat(),
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'compact',
				sortMode: 'manual',
			},
		});

		expect(screen.getByText('Shared row chat')).toBeTruthy();
		expect(screen.queryByText('Latest preview text')).toBeNull();
		expect(screen.getByText('Claude')).toBeTruthy();
		expect(screen.getByText('ops')).toBeTruthy();
		expect(screen.getByText('prod')).toBeTruthy();
	});

	it('renders single-line rows with an inline timestamp badge and no metadata rows', async () => {
		render(SidebarChatItemHost, {
			session: createChat({ isUnread: false }),
			isPinned: true,
			displayOptions: { chatItemLayout: 'single-line' },
		});

		const title = screen.getByText('Shared row chat');
		expect(title.className).toContain('truncate');
		expect(title.className).not.toContain('flex-1');
		expect(screen.queryByText('Latest preview text')).toBeNull();
		expect(screen.queryByText('Claude')).toBeNull();
		expect(screen.queryByText('ops')).toBeNull();
		expect(screen.queryByTitle('/very/long/workspace/projects/feature-branch/app')).toBeNull();
		expect(screen.queryByTitle('Chat is processing')).toBeNull();

		const timestampBadge = screen.getByText('3h ago');
		const trailing = timestampBadge.parentElement!;
		expect(timestampBadge.className).toContain('tabular-nums');
		expect(timestampBadge.title).toBeTruthy();
		expect(trailing.className).toContain('ml-auto');
		expect(trailing.className).toContain('group-hover:opacity-0');
		expect(trailing.className).toContain('group-focus-within:opacity-0');
		expect(trailing.className).toContain('mr-7');
		expect(trailing.classList).toContain(
			'[@media(hover:hover)_and_(pointer:fine)]:group-has-[.sidebar-item-menu-anchor_[data-state=open]]:opacity-0',
		);
		expect(trailing.classList).toContain(
			'[@media(hover:hover)_and_(pointer:fine)]:group-has-[.sidebar-item-menu-anchor_[data-state=open]]:pointer-events-none',
		);
		expect(trailing.className).toContain('[@media(hover:hover)_and_(pointer:fine)]:min-w-6');
		expect(trailing.className).toContain('[@media(hover:hover)_and_(pointer:fine)]:mr-0');

		const stateBadge = document.querySelector<HTMLElement>(
			'[data-slot="sidebar-chat-state-badge"]',
		);
		expect(stateBadge?.className).toContain('relative');
		expect(stateBadge?.className).not.toContain('bottom-0');
		expect(stateBadge?.getAttribute('aria-hidden')).toBeNull();
		expect(screen.getByText('Pinned').className).toContain('sr-only');
		expect(Array.from(title.parentElement!.children)).toEqual([title, stateBadge, trailing]);
		expect(
			document.querySelector<HTMLElement>('[data-slot="sidebar-chat-summary"]')?.className,
		).toContain('w-full');

		const rowButton = title.closest('button');
		expect(rowButton?.className).not.toContain('pr-9');
		expect(rowButton?.className).toContain('py-0.5');
		await fireEvent.focus(rowButton!);
		const menuAnchor = document.querySelector<HTMLElement>('.sidebar-item-menu-anchor');
		expect(menuAnchor?.className).toContain('top-1/2');
		expect(menuAnchor?.className).toContain('-translate-y-1/2');
	});

	it('does not reserve title space for an absent single-line state badge', () => {
		render(SidebarChatItemHost, {
			session: createChat({ isUnread: false }),
			displayOptions: { chatItemLayout: 'single-line' },
		});

		const title = screen.getByText('Shared row chat');
		const trailing = screen.getByText('3h ago').parentElement!;
		expect(document.querySelector('[data-slot="sidebar-chat-state-badge"]')).toBeNull();
		expect(Array.from(title.parentElement!.children)).toEqual([title, trailing]);
	});

	it('replaces the trailing timestamp with the processing indicator in single-line mode', () => {
		render(SidebarChatItemHost, {
			session: createChat({ isUnread: false, isProcessing: true }),
			displayOptions: { chatItemLayout: 'single-line' },
		});

		const trailing = screen.getByTitle('Chat is processing').parentElement!;
		expect(document.querySelector('[data-slot="sidebar-chat-timestamp-badge"]')).toBeNull();
		expect(screen.getByText('Shared row chat').nextElementSibling).toBe(trailing);
		expect(trailing.className).toContain('ml-auto');
		expect(trailing.className).toContain('group-hover:opacity-0');
		expect(trailing.className).toContain('group-focus-within:opacity-0');
		expect(screen.getByText('Chat is processing').classList.contains('sr-only')).toBe(true);
	});

	it('prefers the pinned badge over the archived badge in single-line mode', () => {
		render(SidebarChatItemHost, {
			session: createChat({ isUnread: false }),
			isPinned: true,
			isArchived: true,
			displayOptions: { chatItemLayout: 'single-line' },
		});

		expect(document.querySelectorAll('[data-slot="sidebar-chat-state-badge"]')).toHaveLength(1);
		expect(screen.getByText('Pinned')).toBeTruthy();
		expect(screen.queryByText('Archived')).toBeNull();
	});

	it('renders the single-line mobile row once with the inline badge', () => {
		render(SidebarChatItemHost, {
			session: createChat({ isUnread: false }),
			isPinned: true,
			isMobile: true,
			displayOptions: { chatItemLayout: 'single-line' },
		});

		expect(document.querySelectorAll('[data-slot="sidebar-chat-summary"]')).toHaveLength(1);
		const trailing = screen.getByText('3h ago').parentElement!;
		const stateBadge = document.querySelector<HTMLElement>(
			'[data-slot="sidebar-chat-state-badge"]',
		);
		expect(trailing.className).toContain('ml-auto');
		expect(trailing.className).not.toContain('group-hover:opacity-0');
		expect(trailing.className).not.toContain('mr-7');
		expect(stateBadge).toBeTruthy();
		expect(stateBadge?.parentElement).toBe(screen.getByText('Shared row chat').parentElement);
		expect(screen.getByRole('button', { name: 'Chat actions' })).toBeTruthy();
	});

	it('keeps the single-line status visible without a menu in desktop multi-select mode', () => {
		render(SidebarChatItemHost, {
			session: createChat({ isUnread: false }),
			isMultiSelectMode: true,
			displayOptions: { chatItemLayout: 'single-line' },
		});

		const trailing = screen.getByText('3h ago').parentElement!;
		expect(trailing.className).toContain('ml-auto');
		expect(trailing.className).not.toContain('mr-7');
		expect(trailing.className).not.toContain('group-hover:opacity-0');
		expect(screen.queryByRole('button', { name: 'Chat actions' })).toBeNull();
	});

	it('exposes the multi-select row as a keyboard-reachable checkbox', async () => {
		const onMultiSelectToggle = vi.fn();
		render(SidebarChatItemHost, {
			session: createChat({ isUnread: false }),
			isMultiSelectMode: true,
			isMultiSelected: true,
			onMultiSelectToggle,
		});

		const checkbox = screen.getByRole('checkbox', { name: 'Select Shared row chat' });
		expect(checkbox.tagName).toBe('BUTTON');
		expect(checkbox.tabIndex).toBe(0);
		expect(checkbox.getAttribute('aria-checked')).toBe('true');
		expect(checkbox.hasAttribute('aria-current')).toBe(false);
		expect(checkbox.querySelector('[role="checkbox"]')).toBeNull();

		await fireEvent.click(checkbox, { shiftKey: true });
		expect(onMultiSelectToggle).toHaveBeenCalledWith('chat-1', true);
	});

	it('hides the project path in grouped chat rows while keeping timestamps', () => {
		render(SidebarChatItemHost, {
			session: createChat(),
			displayOptions: {
				groupingFields: [{ field: 'project' as const, enabled: true }],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
		});

		expect(screen.getByText('3h ago')).toBeTruthy();
		expect(screen.queryByTitle('/very/long/workspace/projects/feature-branch/app')).toBeNull();
		expect(screen.queryByText('\u2026/projects/feature-branch/app')).toBeNull();
		expect(screen.getByText('Claude')).toBeTruthy();
	});

	it('opens selected desktop chat actions on secondary click', async () => {
		render(SidebarChatItemHost, { session: createChat(), selectedChatId: 'chat-1' });
		const trigger = screen.getByRole('button', { name: 'Chat actions' });
		expect(trigger.className).toContain('text-sidebar-chat-item-selected-foreground/75');
		expect(await fireEvent.contextMenu(trigger, { clientX: 40, clientY: 15 })).toBe(false);
		expect(await screen.findByRole('menu')).toBeTruthy();
		expect(trigger.getAttribute('data-state')).toBe('open');
		expect(trigger.closest('.sidebar-item-menu-anchor')).toBeNull();
	});

	it('opens mobile chat actions from the visible button without a desktop trigger', async () => {
		const onTogglePinned = vi.fn();
		render(SidebarChatItemHost, {
			session: createChat(),
			isMobile: true,
			onTogglePinned,
		});

		expect(document.querySelectorAll('[data-slot="sidebar-chat-summary"]')).toHaveLength(1);
		const trigger = screen.getByRole('button', { name: 'Chat actions' });
		expect(
			document.querySelector('[data-slot="sidebar-chat-summary"]')?.parentElement?.className,
		).not.toContain('pr-8');
		expect(
			document.querySelector('[data-slot="dropdown-menu-trigger"][aria-label="Chat actions"]'),
		).toBeNull();
		await fireEvent.click(trigger);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Pin' }));
		expect(onTogglePinned).toHaveBeenCalledWith('chat-1');
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		expect(screen.getByRole('button', { name: 'Chat actions' })).toBe(trigger);
	});

	it('opens mobile chat actions at the cursor on right-click without breaking ellipsis click', async () => {
		const onTogglePinned = vi.fn();
		const view = render(SidebarChatItemHost, {
			session: createChat(),
			isMobile: true,
			onTogglePinned,
		});
		const root = view.container.querySelector<HTMLElement>('.chat-item-root')!;
		vi.spyOn(root, 'getBoundingClientRect').mockReturnValue(new DOMRect(10, 20, 320, 60));
		const rowButton = screen.getByText('Shared row chat').closest('button')!;
		const ellipsisButton = screen.getByRole('button', { name: 'Chat actions' });
		const ellipsisClass = ellipsisButton.className;
		const rowButtonClass = rowButton.className;

		expect(await fireEvent.contextMenu(rowButton, { clientX: 130, clientY: 75 })).toBe(false);
		const menu = await screen.findByRole('menu');
		expect(within(menu).getByRole('menuitem', { name: 'Pin' })).toBeTruthy();
		const cursorTrigger = document.querySelector<HTMLElement>(
			'[data-slot="dropdown-menu-trigger"]',
		)!;
		expect(cursorTrigger.parentElement?.style.left).toBe('120px');
		expect(cursorTrigger.parentElement?.style.top).toBe('55px');
		expect(rowButton.className).toBe(rowButtonClass);
		expect(ellipsisButton.className).toBe(ellipsisClass);
		expect(ellipsisButton.querySelector('svg')).not.toBeNull();
		expect(ellipsisButton.parentElement?.classList.contains('flex')).toBe(true);

		await fireEvent.keyDown(menu, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		await waitFor(() =>
			expect(document.querySelector('[data-slot="dropdown-menu-trigger"]')).toBeNull(),
		);

		expect(await fireEvent.contextMenu(ellipsisButton, { clientX: 300, clientY: 40 })).toBe(false);
		const ellipsisRightClickMenu = await screen.findByRole('menu');
		expect(
			document.querySelector<HTMLElement>('[data-slot="dropdown-menu-trigger"]')?.parentElement
				?.style.left,
		).toBe('290px');
		expect(ellipsisButton.className).toBe(ellipsisClass);
		expect(ellipsisButton.querySelector('svg')).not.toBeNull();
		await fireEvent.keyDown(ellipsisRightClickMenu, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());

		const ellipsis = screen.getByRole('button', { name: 'Chat actions' });
		expect(ellipsis).toBe(ellipsisButton);
		expect(ellipsis.querySelector('svg')).not.toBeNull();
		await fireEvent.click(ellipsis);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Pin' }));
		expect(onTogglePinned).toHaveBeenCalledWith('chat-1');
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		expect(rowButton.className).toBe(rowButtonClass);
	});

	it('does not open a right-click menu on mobile multi-select rows', async () => {
		render(SidebarChatItemHost, {
			session: createChat(),
			isMobile: true,
			isMultiSelectMode: true,
		});

		const checkbox = screen.getByRole('checkbox', { name: 'Select Shared row chat' });
		expect(await fireEvent.contextMenu(checkbox, { clientX: 50, clientY: 30 })).toBe(true);
		expect(screen.queryByRole('menu')).toBeNull();
	});

	it('ignores contextmenu events already prevented during a touch long-press', async () => {
		render(SidebarChatItemHost, {
			session: createChat(),
			isMobile: true,
		});
		const rowButton = screen.getByText('Shared row chat').closest('button')!;
		const preventLongPressContextMenu = (event: Event) => event.preventDefault();
		window.addEventListener('contextmenu', preventLongPressContextMenu, true);

		try {
			expect(await fireEvent.contextMenu(rowButton, { clientX: 60, clientY: 30 })).toBe(false);
			expect(screen.queryByRole('menu')).toBeNull();
		} finally {
			window.removeEventListener('contextmenu', preventLongPressContextMenu, true);
		}
	});

	it('orders sidebar-only menu actions before row actions', async () => {
		const onEnterMultiSelect = vi.fn();
		const onMoveToTop = vi.fn();
		const onMoveToBottom = vi.fn();
		render(SidebarChatItemHost, {
			session: createChat(),
			selectedChatId: 'chat-1',
			onEnterMultiSelect,
			onMoveToTop,
			onMoveToBottom,
			onManageTags: vi.fn(),
		});

		await openDesktopMenu();

		const labels = (await screen.findAllByRole('menuitem')).map((item) => item.textContent?.trim());
		const menuParts = Array.from(
			document.querySelector<HTMLElement>('[data-slot="dropdown-menu-content"]')?.children ?? [],
		).map((item) =>
			item.getAttribute('data-slot') === 'dropdown-menu-separator'
				? 'separator'
				: item.textContent?.trim(),
		);
		expect(menuParts).toEqual([
			'Select',
			'Move to top',
			'Move to bottom',
			'separator',
			'Pin',
			'Archive',
			'separator',
			'Share',
			'Details',
			'Fork',
			'Rename',
			'Manage tags',
			'separator',
			'Delete',
		]);
		expect(labels).toEqual(menuParts.filter((part) => part !== 'separator'));
		const forkItem = screen.getByRole('menuitem', { name: 'Fork' });
		expect(forkItem.querySelector('.lucide-git-fork')).toBeTruthy();
		expect(forkItem.querySelector('.lucide-copy')).toBeNull();
		expect(forkItem.hasAttribute('data-disabled')).toBe(false);
		expect(screen.queryByRole('menuitem', { name: /reload from native history/i })).toBeNull();
		expect(screen.queryByRole('menuitem', { name: /change project path/i })).toBeNull();
	});

	it('closes the archive menu when its action immediately becomes pending', async () => {
		const onToggleArchive = vi.fn(() => {
			void view.rerender({ isArchiveMutationPending: true });
		});
		const view = render(SidebarChatItemHost, { session: createChat(), onToggleArchive });

		await openDesktopMenu();
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Archive' }));

		expect(onToggleArchive).toHaveBeenCalledExactlyOnceWith('chat-1');
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
	});

	it('disables pin and archive toggles while an archive mutation is pending', async () => {
		const onTogglePinned = vi.fn();
		const onToggleArchive = vi.fn();
		render(SidebarChatItemHost, {
			session: createChat(),
			isArchiveMutationPending: true,
			onTogglePinned,
			onToggleArchive,
		});

		await openDesktopMenu();
		const pin = await screen.findByRole('menuitem', { name: 'Pin' });
		const archive = screen.getByRole('menuitem', { name: 'Archive' });
		expect(pin.hasAttribute('data-disabled')).toBe(true);
		expect(archive.hasAttribute('data-disabled')).toBe(true);

		await fireEvent.click(pin);
		await fireEvent.click(archive);
		expect(onTogglePinned).not.toHaveBeenCalled();
		expect(onToggleArchive).not.toHaveBeenCalled();
	});

	it('opens a sidebar chat at an edge from the single new-window submenu', async () => {
		const onOpenInNewWindow = vi.fn();
		render(SidebarChatItemHost, {
			session: createChat(),
			onOpenInNewWindow,
		});

		await openDesktopMenu();
		const openSubmenu = screen.getByRole('menuitem', { name: 'Open in new window' });
		openSubmenu.focus();
		await fireEvent.keyDown(openSubmenu, { key: 'ArrowRight' });
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Open new window right' }));

		expect(onOpenInNewWindow).toHaveBeenCalledWith('chat-1', 'right');
		expect(screen.queryByRole('menuitem', { name: 'Open in new window at edge' })).toBeNull();
	});

	it('disables sidebar Chat window placement at the window cap', async () => {
		render(SidebarChatItemHost, {
			session: createChat(),
			onOpenInNewWindow: vi.fn(),
			newWindowEdges: deniedWorkspaceSplits('resource-ceiling'),
		});

		await openDesktopMenu();
		const openItem = screen.getByRole('menuitem', { name: 'Open in new window' });
		expect(openItem.getAttribute('aria-disabled')).toBe('true');
		expect(openItem.getAttribute('title')).toBe(
			`Window limit reached (maximum ${WORKSPACE_WINDOW_RESOURCE_CEILING})`,
		);
		expect(screen.queryByRole('menuitem', { name: 'Open in new window at edge' })).toBeNull();
	});

	it('shows an existing Chat instead of applying new-window admission', async () => {
		const onOpenInNewWindow = vi.fn();
		render(SidebarChatItemHost, {
			session: createChat(),
			onOpenInNewWindow,
			newWindowEdges: deniedWorkspaceSplits('resource-ceiling'),
			hasChatPlacement: true,
		});

		await openDesktopMenu();
		const showItem = screen.getByRole('menuitem', { name: 'Show existing chat' });
		expect(showItem.getAttribute('aria-disabled')).not.toBe('true');
		expect(screen.queryByRole('menuitem', { name: 'Open in new window' })).toBeNull();

		await fireEvent.click(showItem);
		expect(onOpenInNewWindow).toHaveBeenCalledWith('chat-1');
	});

	it('keeps the new-window submenu available when only one edge fits', async () => {
		const onOpenInNewWindow = vi.fn();
		render(SidebarChatItemHost, {
			session: createChat(),
			onOpenInNewWindow,
			newWindowEdges: {
				...workspaceSplitAdmissions({ allowed: false, reason: 'too-small' }),
				top: { allowed: true },
			},
		});

		await openDesktopMenu();
		const openSubmenu = screen.getByRole('menuitem', { name: 'Open in new window' });
		expect(openSubmenu.getAttribute('aria-disabled')).not.toBe('true');
		openSubmenu.focus();
		await fireEvent.keyDown(openSubmenu, { key: 'ArrowRight' });
		const left = await screen.findByRole('menuitem', { name: 'Open new window left' });
		const top = await screen.findByRole('menuitem', { name: 'Open new window above' });
		expect(left.getAttribute('aria-disabled')).toBe('true');
		expect(left.getAttribute('title')).toBe('Not enough space to split this window.');
		expect(top.getAttribute('aria-disabled')).not.toBe('true');

		await fireEvent.click(top);
		expect(onOpenInNewWindow).toHaveBeenCalledWith('chat-1', 'top');
	});

	it('disables sidebar fork while processing when running fork is unsupported', async () => {
		const onForkChat = vi.fn();
		render(SidebarChatItemHost, {
			session: createChat({ isProcessing: true }),
			onForkChat,
		});

		await openDesktopMenu();

		const forkItem = await screen.findByRole('menuitem', { name: 'Fork' });
		expect(forkItem.hasAttribute('data-disabled')).toBe(true);

		await fireEvent.click(forkItem);
		expect(onForkChat).not.toHaveBeenCalled();
	});

	it('renders the same chat summary content inside the search dialog rows', async () => {
		render(SidebarSearchDialogHost, {
			filteredChats: [createChat({ isPinned: true, isProcessing: true })],
			reduceMotion: true,
		});

		const option = await screen.findByRole('option');
		expect(option.className).toContain('bg-accent');
		expect(option.className).toContain('px-3');
		expect(option.className).not.toContain('border-l-status-processing');
		expect(option.parentElement?.className).toContain('divide-y');

		expect(option.querySelector('[data-slot="sidebar-chat-summary"]')).toBeTruthy();
		expect(option.querySelector('.border-sidebar-badge-pinned-border')).toBeNull();
		expect(screen.getByText('Unread').className).toContain('sr-only');
		expect(screen.getByText('Chat is processing').className).toContain('sr-only');
		const processingIndicator = within(option).getByTitle('Chat is processing');
		expect(processingIndicator.closest('.sidebar-reduce-motion')).toBeTruthy();
		const searchTitle = screen.getByText('Shared row chat');
		expect(searchTitle.className).toContain('font-bold');
		expect(searchTitle.parentElement?.firstElementChild).toBe(searchTitle);
		expect(searchTitle.parentElement?.lastElementChild).toBe(processingIndicator.parentElement);
		expect(screen.queryByText('Jan 1')).toBeNull();
		expect(screen.queryByText('12:00 AM')).toBeNull();
		expect(screen.getByTitle('/very/long/workspace/projects/feature-branch/app')).toBeTruthy();
		expect(screen.queryByText('3h ago')).toBeNull();
		const searchPreview = screen.getByText('Latest preview text');
		expect(searchPreview.className).not.toContain('mt-');
		expect(searchPreview.className).not.toContain('mb-');
		expect(searchPreview.className).toContain('font-semibold');
		expect(screen.getByText('Claude')).toBeTruthy();
		expect(screen.getByText('ops')).toBeTruthy();
		expect(screen.getByText('prod')).toBeTruthy();
		expect(screen.queryByRole('button', { name: '+1' })).toBeNull();
		expect(screen.getByText('+1')).toBeTruthy();
	});

	it('updates relative timestamps when currentTime changes', async () => {
		const session = createChat({
			createdAt: '2025-01-01T00:00:00.000Z',
			lastActivityAt: '2025-01-01T00:00:00.000Z',
		});

		const { rerender } = render(SidebarChatItemHost, {
			session,
			currentTime: new Date('2025-01-01T03:00:00.000Z'),
		});

		expect(screen.getByText('3h ago')).toBeTruthy();

		await rerender({
			session,
			currentTime: new Date('2025-01-01T04:00:00.000Z'),
		});

		expect(screen.getByText('4h ago')).toBeTruthy();
		expect(screen.queryByText('3h ago')).toBeNull();
	});
});

it('recenters a selected item in the plain scroll area viewport', async () => {
	let recenter!: () => void;
	const session = createChat();
	const { container } = render(SidebarChatItemHost, {
		session, selectedChatId: session.id, onRecenter: callback => { recenter = callback; },
	});
	container.dataset.slot = 'scroll-area-viewport';
	Object.defineProperty(container, 'clientHeight', { value: 100 });
	vi.spyOn(container, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 200, 100));
	vi.spyOn(container.querySelector('.chat-item-root')!, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 140, 200, 40));
	recenter();
	await waitFor(() => expect(container.scrollTop).toBe(120));
});
