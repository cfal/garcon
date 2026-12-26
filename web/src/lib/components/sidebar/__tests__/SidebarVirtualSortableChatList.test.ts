import { sortableRun } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { monitorForElements } from '@atlaskit/pragmatic-drag-and-drop/adapter/element-adapter';

import SidebarChatListHost from './SidebarChatListHost.svelte';
import SidebarVirtualSortableChatListHost from './SidebarVirtualSortableChatListHost.svelte';
import { SidebarVirtualChatListController } from '../SidebarVirtualChatListController.js';
import { VirtualListController } from '$lib/virt/virtual-list-controller.svelte.js';
import { AssistantMessage, UserMessage } from '$shared/chat-types';
import { applyChatMessageBatchActivity } from '$lib/chat/sessions/chat-message-batch-activity.js';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import {
	CHAT_ROW_SEPARATOR_SLOT_HEIGHT,
	COMPACT_CHAT_ROW_HEIGHT,
	DESKTOP_CHAT_ROW_HEIGHT,
	EXECUTOR_HEADER_ROW_HEIGHT,
	PROJECT_HEADER_ROW_HEIGHT,
	SINGLE_LINE_CHAT_ROW_HEIGHT,
	sidebarHeaderInset,
	type SidebarVirtualChatRow,
	type SidebarVirtualProjectHeaderRow,
	type SidebarVirtualRow,
	type SidebarVirtualWorkflowRunRow,
} from '../../../sidebar/display/sidebar-virtual-chat-list';
import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import {
	buildSidebarRowModel,
	sidebarGroupCollapseKey,
	sidebarProjectKey,
} from '$lib/sidebar/display/sidebar-row-model';
import { chat, delegated, projectionInput } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import {
	normalizeSidebarGroupingFields,
	SIDEBAR_GROUPING_FIELDS,
	type SidebarGroupingField,
} from '$lib/sidebar/display/sidebar-preferences';
import {
	buildSidebarWorkflowRows,
	sidebarEntries,
} from '$lib/sidebar/display/sidebar-workflow-rows';
import type { SidebarOrderController } from '$lib/sidebar/display/sidebar-order-controller.svelte';
import type { WorkspaceWindowDndController } from '$lib/workspace/window-dnd.svelte.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';

const rowHeight = SINGLE_LINE_CHAT_ROW_HEIGHT;
let originalElementsFromPoint: typeof document.elementsFromPoint | undefined;

function touchAt(identifier: number, clientX: number, clientY: number) {
	return {
		identifier,
		clientX,
		clientY,
		pageX: clientX,
		pageY: clientY,
		screenX: clientX,
		screenY: clientY,
	};
}

function rect(input: { left: number; top: number; width: number; height: number }): DOMRect {
	return {
		x: input.left,
		y: input.top,
		left: input.left,
		top: input.top,
		width: input.width,
		height: input.height,
		right: input.left + input.width,
		bottom: input.top + input.height,
		toJSON() {
			return this;
		},
	} as DOMRect;
}

function makeChat(index: number, overrides: Partial<ChatSessionRecord> = {}): ChatSessionRecord {
	return {
		id: `chat-${index}`,
		projectPath: '/tmp/project',
		orderGroup: 'normal',
		title: `Chat ${index}`,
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
		lastMessage: `Chat ${index} preview`,
		tags: [],
		firstMessage: `Chat ${index} first`,
		...overrides,
		parentChatId: overrides.parentChatId ?? null,
		lineage: overrides.lineage ?? null,
		agentOwnershipEpoch: overrides.agentOwnershipEpoch ?? null,
	};
}

function makeRows(count: number): (SidebarVirtualChatRow & { chat: ChatSessionRecord })[] {
	const reorderScopeIds = Array.from({ length: count }, (_, scopeIndex) => `chat-${scopeIndex}`);
	return Array.from({ length: count }, (_, index) => {
		const chat = makeChat(index);
		return {
			type: 'chat' as const,
			key: `normal:${chat.id}`,
			depth: 0,
			chat,
			list: 'normal' as const,
			isPinned: false,
			isArchived: false,
			reorderScopeKey: 'normal:all',
			reorderScopeIds,
		};
	});
}

function makeScopedRow(
	index: number,
	projectPath: string,
	scopeIds: string[],
): SidebarVirtualChatRow {
	const chat = makeChat(index, { projectPath });
	return {
		type: 'chat',
		key: `normal:${chat.id}`,
		depth: 1,
		chat,
		list: 'normal',
		isPinned: false,
		isArchived: false,
		reorderScopeKey: `normal:project:${projectPath}`,
		reorderScopeIds: scopeIds,
	};
}

function makeProjectHeader(
	projectPath: string,
	count: number,
	chatIds: string[] = [],
	isCollapsed = false,
): SidebarVirtualProjectHeaderRow {
	return {
		type: 'project-header',
		key: `project:${sidebarProjectKey(projectPath)}`,
		depth: 0,
		projectKey: sidebarProjectKey(projectPath),
		collapseKey: sidebarProjectKey(projectPath),
		projectPath,
		count,
		containsChat: (chatId) => chatIds.includes(chatId),
		isCollapsed,
	};
}

function makeSidebarRun(overrides: Partial<WorkflowSidebarRun> = {}): WorkflowSidebarRun {
	return {
		runId: 'run-1',
		name: 'Release check',
		status: 'running',
		origin: { kind: 'manual' },
		definitionId: 'definition-1',
		updatedAt: '2025-01-01T00:00:00.000Z',
		journalVersion: 1,
		attention: { running: 1, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: true,
		links: [],
		linksTruncated: false,
		projectPath: '/workspace',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
		...overrides,
	};
}

function makeWorkflowRunRow(
	run: WorkflowSidebarRun = makeSidebarRun(),
	overrides: Partial<SidebarVirtualWorkflowRunRow> = {},
): SidebarVirtualWorkflowRunRow {
	return {
		type: 'workflow-run',
		sortable: sortableRun(run),
		key: `run:${run.runId}`,
		depth: 0,
		run,
		isCollapsed: false,
		collapsible: true,
		containsChat: () => false,
		unread: 0,
		processing: 0,
		selected: false,
		jumpChatIds: [],
		...overrides,
	};
}

function makeWorkflowControls(
	overrides: Partial<SidebarWorkflowControls> = {},
): SidebarWorkflowControls {
	const noop = () => {};
	return {
		runs: [],
		runsAvailable: true,
		toggle: noop,
		openRun: noop,
		openChat: noop,
		chatTitle: () => '',
		refresh: noop,
		...overrides,
	};
}

function installTouchGeometry() {
	const viewport = screen.getByTestId('virtual-sidebar-viewport');
	const row0 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]');
	const row1 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-1"]');
	if (!row0 || !row1) throw new Error('expected test rows to be rendered');

	vi.spyOn(viewport, 'getBoundingClientRect').mockReturnValue(
		rect({
			left: 0,
			top: 0,
			width: 320,
			height: 640,
		}),
	);
	vi.spyOn(row0, 'getBoundingClientRect').mockReturnValue(
		rect({
			left: 0,
			top: 0,
			width: 320,
			height: rowHeight,
		}),
	);
	vi.spyOn(row1, 'getBoundingClientRect').mockReturnValue(
		rect({
			left: 0,
			top: rowHeight,
			width: 320,
			height: rowHeight,
		}),
	);
	vi.spyOn(document, 'elementFromPoint').mockImplementation((_, y) =>
		y >= rowHeight ? row1 : row0,
	);

	return { row0, row1, viewport };
}

function querySummaryProjectPath(projectPath: string): HTMLElement | null {
	return document.querySelector<HTMLElement>(
		`[data-slot="sidebar-chat-summary"] [title="${projectPath}"]`,
	);
}

function expectCompactGroupHeader(header: HTMLElement): void {
	const label = header.querySelector<HTMLElement>('[data-sidebar-group-header-label]');
	const disclosureIcon = header.firstElementChild;
	const count = header.querySelector('[data-sidebar-group-header-count]');

	expect(label).toBeTruthy();
	expect(disclosureIcon?.tagName.toLowerCase()).toBe('svg');
	expect(disclosureIcon?.getAttribute('aria-hidden')).toBe('true');
	expect(disclosureIcon?.compareDocumentPosition(label!)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
	if (header.getAttribute('aria-expanded') === 'true') {
		expect(count).toBeNull();
		return;
	}
	expect(header.lastElementChild).toBe(count);
	expect(label?.compareDocumentPosition(count!)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
}

function isSidebarViewport(element: HTMLElement): boolean {
	return (
		element.dataset.testid === 'virtual-sidebar-viewport' ||
		element.dataset.testid === 'sidebar-list-viewport'
	);
}

async function settleAutoScroll() {
	vi.advanceTimersByTime(32);
	await vi.dynamicImportSettled();
}

function nativeDrag(dataTransfer: DataTransfer, type: string, target: HTMLElement, y: number) {
	const event = new MouseEvent(type, {
		bubbles: true,
		cancelable: true,
		clientX: 100,
		clientY: y,
	});
	Object.defineProperty(event, 'dataTransfer', { value: dataTransfer });
	return fireEvent(target, event);
}

beforeEach(() => {
	originalElementsFromPoint = document.elementsFromPoint;
	if (!originalElementsFromPoint) {
		Object.defineProperty(document, 'elementsFromPoint', {
			configurable: true,
			value: () => [],
		});
	}
	vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(function (
		this: HTMLElement,
	) {
		return this.hasAttribute('data-sidebar-virtual-list') || isSidebarViewport(this) ? 320 : 0;
	});
	vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (
		this: HTMLElement,
	) {
		return isSidebarViewport(this) ? Number.parseFloat(this.style.height) : 0;
	});
	vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (
		this: HTMLElement,
	) {
		if (!isSidebarViewport(this)) return 0;
		const list = this.querySelector<HTMLElement>('[data-sidebar-virtual-list]');
		return Math.max(
			Number.parseFloat(this.style.height),
			Number.parseFloat(list?.style.height ?? '0') || 0,
		);
	});
	vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
		this: HTMLElement,
	) {
		if (isSidebarViewport(this))
			return rect({ left: 0, top: 0, width: 320, height: Number.parseFloat(this.style.height) });
		if (this.hasAttribute('data-sidebar-virtual-sizer')) {
			const viewport = this.closest<HTMLElement>('[data-testid$="sidebar-viewport"]');
			return rect({
				left: 0,
				top: -(viewport?.scrollTop ?? 0),
				width: 320,
				height: Number.parseFloat(this.style.height) || 0,
			});
		}
		return rect({ left: 0, top: 0, width: 320, height: rowHeight });
	});
});

it('resumes a touch drag after blocked context and outside hits', async () => {
	vi.useFakeTimers();
	const rows = buildSidebarRowModel(
		projectionInput(
			[chat('context'), delegated('match', 'context'), chat('source'), chat('target')],
			{ matchingChatIds: new Set(['match', 'source', 'target']) },
		),
	).rows;
	const registered = { reorder: null as SidebarOrderController | null };
	const persist = vi.fn();
	render(SidebarVirtualSortableChatListHost, {
		rows,
		isMobile: true,
		isFiltered: true,
		displayOptions: { nestDelegatedChats: true },
		onRegisterReorder: (value) => (registered.reorder = value),
		onPersistReorder: persist,
	});
	await tick();
	const viewport = screen.getByTestId('virtual-sidebar-viewport');
	vi.spyOn(viewport, 'getBoundingClientRect').mockReturnValue(
		rect({ left: 0, top: 0, width: 320, height: 640 }),
	);
	const element = (id: string) =>
		document.querySelector<HTMLElement>(`[data-sidebar-virtual-row="${id}"]`)!;
	const source = element('source');
	let hit = source;
	vi.spyOn(document, 'elementFromPoint').mockImplementation(() => hit);
	for (const id of ['source', 'target', 'context'])
		vi.spyOn(element(id), 'getBoundingClientRect').mockReturnValue(
			rect({ left: 0, top: 0, width: 320, height: 88 }),
		);
	await fireEvent.touchStart(source, {
		touches: [touchAt(1, 20, 44)],
		changedTouches: [touchAt(1, 20, 44)],
	});
	vi.advanceTimersByTime(370);
	await tick();
	expect(registered.reorder?.activeChatId).toBe('source');
	const move = async (id: string, x = 20) => {
		hit = element(id);
		await fireEvent.touchMove(window, {
			touches: [touchAt(1, x, 80)],
			changedTouches: [touchAt(1, x, 80)],
		});
		vi.advanceTimersByTime(17);
		await tick();
	};
	await move('target');
	expect(document.querySelector('[data-sidebar-branch-drop-indicator]')).not.toBeNull();
	await move('context');
	expect(registered.reorder?.activeChatId).toBe('source');
	expect(document.querySelector('[data-sidebar-branch-drop-indicator]')).toBeNull();
	await move('target');
	await move('target', 400);
	expect(registered.reorder?.activeChatId).toBe('source');
	expect(document.querySelector('[data-sidebar-branch-drop-indicator]')).toBeNull();
	await move('target');
	await fireEvent.touchEnd(window, { touches: [], changedTouches: [touchAt(1, 20, 80)] });
	vi.advanceTimersByTime(17);
	await tick();
	expect(persist).toHaveBeenCalledWith(
		expect.objectContaining({
			chatId: 'source',
			placement: { kind: 'relative', referenceChatId: 'target', position: 'after' },
		}),
	);
});

it.each([false, true])(
	'retains native workspace ownership after scope change until end or removal=%s',
	async (remove) => {
		vi.useFakeTimers();
		const input = projectionInput([chat('source'), chat('target')]);
		const registered = { windowDnd: null as WorkspaceWindowDndController | null };
		const ended = vi.fn();
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: buildSidebarRowModel(input).rows,
			displayOptions: { nestDelegatedChats: true },
			onRegisterWindowDnd: (value) => (registered.windowDnd = value),
			onWorkspaceDragEnd: ended,
		});
		await tick();
		const source = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="source"]')!;
		await fireEvent.dragStart(source, {
			clientX: 20,
			clientY: 44,
			dataTransfer: new DataTransfer(),
		});
		vi.advanceTimersByTime(17);
		await tick();
		expect(registered.windowDnd?.payload?.kind).toBe('chat');
		await view.rerender({
			rows: buildSidebarRowModel(
				projectionInput([chat('source', { isPinned: true }), chat('target')]),
			).rows,
		});
		expect(registered.windowDnd?.payload?.kind).toBe('chat');
		expect(ended).not.toHaveBeenCalled();
		if (remove) {
			await view.rerender({ rows: buildSidebarRowModel(projectionInput([chat('target')])).rows });
			expect(registered.windowDnd?.payload).toBeNull();
			expect(ended).toHaveBeenCalledWith('source');
		}
		await fireEvent.dragEnd(document.body, { dataTransfer: new DataTransfer() });
		vi.advanceTimersByTime(17);
		await tick();
		expect(registered.windowDnd?.payload).toBeNull();
		expect(ended).toHaveBeenCalledWith('source');
	},
);

afterEach(() => {
	vi.useRealTimers();
	vi.restoreAllMocks();
	if (originalElementsFromPoint) document.elementsFromPoint = originalElementsFromPoint;
	else Reflect.deleteProperty(document, 'elementsFromPoint');
});

describe('SidebarVirtualSortableChatList', () => {
	it('keeps edge autoscroll attached across an equal-geometry roster update', async () => {
		vi.useFakeTimers();
		const rows = makeRows(40);
		const view = render(SidebarVirtualSortableChatListHost, { rows });
		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		await settleAutoScroll();
		expect(viewport.getAttribute('data-auto-scrollable')).toBe('true');
		const added = vi.spyOn(viewport, 'setAttribute');
		const removed = vi.spyOn(viewport, 'removeAttribute');
		const scrollHeight = vi.spyOn(viewport, 'scrollHeight', 'get').mockClear();
		const clientHeight = vi.spyOn(viewport, 'clientHeight', 'get').mockClear();

		await view.rerender({
			rows: rows.map((row, i) =>
				i === 1 ? { ...row, chat: { ...row.chat, title: 'Renamed recipient' } } : row,
			),
		});
		await settleAutoScroll();
		expect(screen.getByText('Renamed recipient')).toBeTruthy();
		expect(added.mock.calls.map(([name]) => name)).not.toContain('data-auto-scrollable');
		expect(removed).not.toHaveBeenCalledWith('data-auto-scrollable');
		expect(scrollHeight).not.toHaveBeenCalled();
		expect(clientHeight).not.toHaveBeenCalled();
	});

	it('edge-scrolls only while the live viewport overflows and reordering is allowed', async () => {
		vi.useFakeTimers();
		let reorder!: SidebarOrderController;
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(4),
			onRegisterReorder: (value) => (reorder = value),
		});
		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		const source = viewport.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]')!;
		await settleAutoScroll();
		vi.spyOn(document, 'elementsFromPoint').mockReturnValue([viewport]);
		const scroll = vi.spyOn(viewport, 'scrollBy');
		const dataTransfer = new DataTransfer();
		const drag = (type: string, target: HTMLElement, y: number) =>
			nativeDrag(dataTransfer, type, target, y);
		const dragAtBottom = async () => {
			scroll.mockClear();
			await drag('dragover', viewport, viewport.clientHeight - 1);
			vi.advanceTimersByTime(80);
			await tick();
		};
		await drag('dragstart', source, 40);
		try {
			expect(viewport.scrollHeight).toBe(viewport.clientHeight);
			await dragAtBottom();
			expect(scroll).not.toHaveBeenCalled();
			await view.rerender({ viewportHeight: 120 });
			await settleAutoScroll();
			await dragAtBottom();
			expect(scroll).toHaveBeenCalled();
			expect(viewport.scrollTop).toBeGreaterThan(0);

			await view.rerender({ displayOptions: { sortMode: 'recent' } });
			await dragAtBottom();
			expect(scroll).not.toHaveBeenCalled();
			await view.rerender({ displayOptions: { sortMode: 'manual' } });
			await dragAtBottom();
			expect(scroll).toHaveBeenCalled();
			const sorting = reorder.sort('created');
			expect(reorder.busy).toBe(true);
			scroll.mockClear();
			vi.advanceTimersByTime(64);
			expect(scroll).not.toHaveBeenCalled();
			await sorting;
			await dragAtBottom();
			expect(scroll).toHaveBeenCalled();

			await view.rerender({ viewportHeight: 640 });
			viewport.scrollTop = 0;
			await dragAtBottom();
			expect(scroll).not.toHaveBeenCalled();
			await view.rerender({ rows: makeRows(20) });
			await settleAutoScroll();
			await dragAtBottom();
			expect(scroll).toHaveBeenCalled();
		} finally {
			await drag('dragend', source, 40);
		}
	});

	it('transfers edge autoscroll to a replacement viewport and releases it on unmount', async () => {
		vi.useFakeTimers();
		const view = render(SidebarVirtualSortableChatListHost, { rows: [] });
		const first = screen.getByTestId('virtual-sidebar-viewport');
		const replacement = view.container;
		replacement.dataset.testid = 'sidebar-list-viewport';
		replacement.style.overflowY = 'auto';
		await settleAutoScroll();
		expect(first.hasAttribute('data-auto-scrollable')).toBe(false);
		await view.rerender({ rows: makeRows(40) });
		await settleAutoScroll();
		expect(first.hasAttribute('data-auto-scrollable')).toBe(true);
		replacement.style.height = '0px';
		await view.rerender({ viewportOverride: replacement, viewportHeight: 0 });
		await settleAutoScroll();
		expect(first.hasAttribute('data-auto-scrollable')).toBe(false);
		expect(replacement.hasAttribute('data-auto-scrollable')).toBe(false);
		replacement.style.height = '640px';
		await view.rerender({ viewportHeight: 640 });
		await settleAutoScroll();
		expect(replacement.hasAttribute('data-auto-scrollable')).toBe(true);
		view.unmount();
		expect(replacement.hasAttribute('data-auto-scrollable')).toBe(false);
	});

	it.each(['cancel', 'row', 'unmounted row', 'no target', 'header', 'incompatible row'] as const)(
		'only persists an accepted native sidebar release: %s',
		async (ending) => {
			vi.useFakeTimers();
			const persist = vi.fn();
			const ended = vi.fn();
			const rows = [
				makeProjectHeader('/tmp/other', 1),
				makeScopedRow(60, '/tmp/other', ['chat-60']),
				...makeRows(60),
			];
			const { container } = render(SidebarVirtualSortableChatListHost, {
				rows,
				onPersistReorder: persist,
				onWorkspaceDragEnd: ended,
			});
			const viewport = screen.getByTestId('virtual-sidebar-viewport');
			const row0 = viewport.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]')!;
			const row1 = viewport.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-1"]')!;
			const transfer = new DataTransfer();
			const hit = vi.spyOn(document, 'elementFromPoint');
			let stickyRowAtDrop = false;
			const stopMonitor = monitorForElements({
				onDrop: ({ location }) => {
					stickyRowAtDrop = location.current.dropTargets.some(
						(record) => record.element === row1 && record.isActiveDueToStickiness,
					);
				},
			});
			const drag = async (type: string, element: HTMLElement, y: number) => {
				await nativeDrag(transfer, type, element, y);
				vi.advanceTimersByTime(32);
				await tick();
			};
			const releaseOver = async (target: HTMLElement) => {
				hit.mockReturnValue(target);
				await drag('dragover', target, 150);
				await drag('drop', target, 150);
			};
			try {
				hit.mockReturnValue(row0);
				await drag('dragstart', row0, 44);
				hit.mockReturnValue(row1);
				await drag('dragover', row1, 150);
				expect(container.querySelector('[data-sidebar-branch-drop-indicator]')).not.toBeNull();

				if (ending === 'row') {
					await drag('drop', row1, 150);
				} else if (ending === 'cancel') {
					await drag('dragend', row0, 150);
				} else if (ending === 'no target') {
					await releaseOver(document.body);
				} else if (ending === 'unmounted row') {
					viewport.scrollTop = rowHeight * 45;
					await fireEvent.scroll(viewport);
					expect(row1.isConnected).toBe(false);
					await releaseOver(viewport);
				} else {
					const target =
						ending === 'header'
							? viewport.querySelector<HTMLElement>('[data-sidebar-virtual-item="project-header"]')!
							: viewport.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-60"]')!;
					await releaseOver(target);
					expect(stickyRowAtDrop).toBe(true);
				}
				if (ending === 'row' || ending === 'unmounted row') {
					expect(persist).toHaveBeenCalledExactlyOnceWith(
						expect.objectContaining({
							chatId: 'chat-0',
							placement: { kind: 'relative', referenceChatId: 'chat-1', position: 'after' },
						}),
					);
				} else {
					expect(persist).not.toHaveBeenCalled();
				}
				expect(ended).toHaveBeenCalledExactlyOnceWith('chat-0');
			} finally {
				stopMonitor();
				await drag('dragend', document.body, 150);
			}
		},
	);

	it.each([4, 50, 2_000])('only matches mounted rows for %i chats', async (count) => {
		const rows = makeRows(count);
		const sessions = new ChatSessionsStore();
		sessions.byId = Object.fromEntries(rows.map(({ chat }) => [chat.id, chat]));
		sessions.order = rows.map(({ chat }) => chat.id);
		sessions.selectedChatId = 'chat-0';
		const view = render(SidebarVirtualSortableChatListHost, {
			rows,
			selectedChatId: sessions.selectedChatId,
			displayOptions: { chatItemLayout: 'detailed' },
		});
		await tick();
		const mounted = view.container.querySelectorAll('[data-sidebar-virtual-row]').length;
		expect(mounted).toBeGreaterThan(1);
		expect(mounted).toBeLessThanOrEqual(Math.min(count, 40));
		const recipient = view.container.querySelector('[data-sidebar-virtual-row="chat-1"]')!;
		const neighbor = view.container.querySelector('[data-sidebar-virtual-row="chat-0"]')!;
		const neighborRecord = sessions.selectedChat;
		applyChatMessageBatchActivity(sessions, 'chat-1', [
			new UserMessage('2025-01-01T01:00:00Z', 'New question'),
			new AssistantMessage('2025-01-01T01:00:01Z', 'New preview\nMore text'),
		]);
		sessions.applyProcessingEvent('chat-1', 'running');
		expect(sessions.selectedChat).toBe(neighborRecord);

		let offscreenKeyReads = 0;
		const geometry = vi.spyOn(VirtualListController.prototype, 'apply');
		const next = rows.map((row, index) => ({
			...row,
			chat: sessions.byId[row.chat.id],
			get key() {
				if (index >= mounted) offscreenKeyReads++;
				return row.key;
			},
		}));
		await view.rerender({ rows: next });
		expect(view.container.querySelector('[data-sidebar-virtual-row="chat-1"]')).toBe(recipient);
		expect(view.container.querySelector('[data-sidebar-virtual-row="chat-0"]')).toBe(neighbor);
		expect(recipient.querySelector('[data-slot="chat-preview"]')?.textContent?.trim()).toBe(
			'New preview',
		);
		expect(recipient.querySelector('[data-slot="sidebar-chat-unread-status"]')).not.toBeNull();
		expect(recipient.querySelector('[data-slot="chat-activity-indicator"]')).not.toBeNull();
		expect(neighbor.querySelector('[data-slot="chat-activity-indicator"]')).toBeNull();
		expect(geometry).not.toHaveBeenCalled();
		expect(offscreenKeyReads).toBe(count - mounted);
	});

	it.each(['recent', 'manual'] as const)(
		'updates a renamed row without reordering or remounting it in %s mode',
		async (sortMode) => {
			const chats = [makeChat(1, { status: 'running' }), makeChat(2, { status: 'running' })];
			const view = render(SidebarChatListHost, {
				chats,
				displayOptions: { sortMode, groupingFields: [], nestDelegatedChats: false },
			});
			const row = view.container.querySelector('[data-sidebar-virtual-row="chat-1"]');
			expect(screen.getByText('Chat 1')).toBeTruthy();
			await tick();
			const applyGeometry = vi.spyOn(VirtualListController.prototype, 'apply');

			await view.rerender({ chats: [{ ...chats[0], title: 'Renamed chat' }, chats[1]] });

			expect(screen.getByText('Renamed chat')).toBeTruthy();
			expect(applyGeometry).not.toHaveBeenCalled();
			expect(screen.queryByText('Chat 1')).toBeNull();
			expect(view.container.querySelector('[data-sidebar-virtual-row="chat-1"]')).toBe(row);
			const visibleChatIds = Array.from(
				view.container.querySelectorAll('[data-sidebar-virtual-row]'),
				(element) => element.getAttribute('data-sidebar-virtual-row'),
			);
			expect(visibleChatIds).toEqual(['chat-1', 'chat-2']);
		},
	);

	it('keeps chat props coherent when regrouping inserts a header at the old index', async () => {
		const rowHeight = DESKTOP_CHAT_ROW_HEIGHT;
		const rows = makeRows(2);
		const view = render(SidebarVirtualSortableChatListHost, {
			rows,
			selectedChatId: 'chat-1',
			displayOptions: { chatItemLayout: 'detailed' },
		});
		await tick();
		const update = vi
			.spyOn(SidebarVirtualChatListController.prototype, 'update')
			.mockImplementation(() => {});
		await view.rerender({
			rows: [makeProjectHeader('/tmp/project', 2), ...rows],
			pendingChatIds: ['chat-0'],
		});
		await tick();
		expect(screen.getByText('Chat 0')).toBeTruthy();
		const selected = document.querySelector<HTMLElement>(
			'[data-sidebar-virtual-list-selected-background]',
		);
		expect(selected?.dataset.sidebarVirtualListSelectedBackground).toBe('normal:chat-1');
		expect(
			view.container.querySelector<HTMLElement>(
				'[data-sidebar-virtual-row].bg-sidebar-chat-item-selected-bg',
			)?.dataset.sidebarVirtualRow,
		).toBe('chat-1');
		expect(selected?.style.top).toBe(`${rowHeight - CHAT_ROW_SEPARATOR_SLOT_HEIGHT}px`);
		expect(selected?.style.height).toBe(`${rowHeight + CHAT_ROW_SEPARATOR_SLOT_HEIGHT}px`);
		expect(
			document.querySelector<HTMLElement>('[data-sidebar-virtual-list-separator="normal:chat-0"]')
				?.style.top,
		).toBe('75px');
		expect(
			document.querySelector<HTMLElement>('[data-sidebar-virtual-list-separator="normal:chat-1"]')
				?.style.top,
		).toBe('151px');
		await view.rerender({ rows: [rows[1]] });
		expect(screen.queryByText('Chat 0')).toBeNull();
		expect(screen.getByText('Chat 1')).toBeTruthy();
		expect(document.querySelectorAll('[data-sidebar-virtual-row]')).toHaveLength(1);
		update.mockRestore();
		await view.rerender({ rows });
		await tick();
		expect(screen.getByText('Chat 1')).toBeTruthy();
	});

	it('renders a bounded visible slice for large chat arrays', () => {
		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(500),
		});

		expect(screen.getByText('Chat 0')).toBeTruthy();
		expect(screen.queryByText('Chat 499')).toBeNull();
		expect(document.querySelectorAll('[data-sidebar-virtual-row]').length).toBeLessThan(40);
		expect(screen.getByText('Chat 0').closest('button')?.hasAttribute('draggable')).toBe(false);
	});

	it('keeps global reordering out of manual chat actions', async () => {
		render(SidebarVirtualSortableChatListHost, { rows: makeRows(1) });
		await fireEvent.click(screen.getByRole('button', { name: 'Chat actions' }));
		expect(await screen.findByRole('menuitem', { name: 'Pin' })).toBeTruthy();
		expect(screen.queryByRole('menuitem', { name: 'Reorder chats' })).toBeNull();
	});

	it('renders mixed project header rows inside the virtual list', () => {
		render(SidebarChatListHost, {
			chats: Array.from({ length: 120 }, (_, index) =>
				makeChat(index, { projectPath: `/tmp/project-${index % 20}` }),
			),
			displayOptions: {
				groupingFields: [{ field: 'project' as const, enabled: true }],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
		});

		expect(document.querySelector('[data-sidebar-virtual-list]')).toBeTruthy();
		expect(document.querySelector('[data-sidebar-project-header="/tmp/project-0"]')).toBeTruthy();
		expect(
			document.querySelectorAll('[data-sidebar-virtual-item="project-header"]').length,
		).toBeGreaterThan(0);
		expect(document.querySelectorAll('[data-sidebar-virtual-row]').length).toBeLessThan(40);
		expect(screen.queryByText('Chat 119')).toBeNull();
	});

	it('keeps removed executor history collapsible and identifies the executor', async () => {
		const onToggleProjectCollapsed = vi.fn();
		render(SidebarVirtualSortableChatListHost, {
			executors: [localExecutor],
			selectedChatId: 'hidden-chat',
			onToggleProjectCollapsed,
			rows: [
				{
					type: 'executor-header',
					key: 'executor:removed',
					depth: 0,
					executorId: remoteExecutor.id,
					collapseKey: 'executor:removed',
					count: 1,
					containsChat: (chatId) => chatId === 'hidden-chat',
					isCollapsed: true,
				},
			],
		});
		const button = screen.getByRole('button', {
			name: 'Executor unavailable (22222222) 1',
		});
		expect(button.getAttribute('aria-expanded')).toBe('false');
		expect(
			button
				.closest('[data-sidebar-group-header]')
				?.classList.contains('bg-sidebar-chat-item-selected-bg'),
		).toBe(true);
		expect(button.getAttribute('title')).toContain(remoteExecutor.id);
		await fireEvent.click(button);
		expect(onToggleProjectCollapsed).toHaveBeenCalledWith('executor:removed');
	});

	it('keeps the Local executor group when filtering history from a removed executor', () => {
		const localChat = makeChat(0, { id: 'local-chat', executorId: 'local' });
		const removedChat = makeChat(1, { id: 'removed-chat', executorId: remoteExecutor.id });
		render(SidebarChatListHost, {
			executors: [localExecutor],
			chats: [localChat, removedChat],
			filteredChats: [localChat],
			searchFilter: 'local',
			collapsedProjectKeys: new Set([sidebarGroupCollapseKey(null, [['executor', 'local']])]),
			displayOptions: {
				groupingFields: [
					{ field: 'executor', enabled: true },
					{ field: 'project', enabled: true },
				],
				nestDelegatedChats: false,
			},
		});

		expect(screen.getByRole('button', { name: 'Local' }).getAttribute('aria-expanded')).toBe(
			'true',
		);
		expect(screen.getByText('Chat 0')).toBeTruthy();
		expect(document.querySelector('[data-sidebar-executor-header="local"]')).toBeTruthy();
		expect(document.querySelectorAll('[data-sidebar-virtual-row]').length).toBe(1);
	});

	it('renders compact executor headers with executor-header geometry', () => {
		render(SidebarVirtualSortableChatListHost, {
			executors: [localExecutor, remoteExecutor],
			rows: [
				{
					type: 'executor-header',
					key: 'executor-header:executor:local',
					depth: 0,
					executorId: 'local',
					collapseKey: 'executor:local',
					count: 2,
					containsChat: (chatId) => ['chat-0', 'chat-1'].includes(chatId),
					isCollapsed: false,
				},
			],
		});

		expectCompactGroupHeader(screen.getByRole('button', { name: 'Local' }));
		expect(document.querySelector('[data-sidebar-executor-header="local"]')).toBeTruthy();
		const executorItem = document.querySelector<HTMLElement>(
			'[data-sidebar-virtual-item="executor-header"]',
		);
		expect(executorItem?.style.height).toBe(`${EXECUTOR_HEADER_ROW_HEIGHT}px`);
	});

	it('places disclosure arrows before group labels and keeps counts at the end', () => {
		const sectionHeader: SidebarVirtualRow = {
			type: 'section-header',
			key: 'section:inactive',
			depth: 0,
			section: 'inactive',
			count: 3,
			containsChat: (chatId) => ['chat-1', 'chat-2', 'chat-3'].includes(chatId),
			isCollapsed: true,
		};

		render(SidebarVirtualSortableChatListHost, {
			rows: [makeProjectHeader('/tmp/project-a', 2), sectionHeader],
		});

		const projectHeader = document.querySelector<HTMLElement>(
			'[data-sidebar-project-header="/tmp/project-a"]',
		);
		const activityHeader = document.querySelector<HTMLElement>(
			'[data-sidebar-section-header="inactive"]',
		);
		if (!projectHeader || !activityHeader) throw new Error('expected both group header types');

		expectCompactGroupHeader(projectHeader);
		expectCompactGroupHeader(activityHeader);
	});

	it.each(['single-line', 'compact', 'detailed'] as const)(
		'keeps the ungrouped left padding when grouping %s chats',
		async (chatItemLayout) => {
			const view = render(SidebarChatListHost, {
				chats: [chat('root')],
				displayOptions: { chatItemLayout },
			});
			const chatPadding = () =>
				view.container.querySelector<HTMLElement>('.chat-item-root button')!.style.paddingLeft;
			const ungrouped = chatPadding();
			expect(ungrouped).toBe('12px');
			for (const field of SIDEBAR_GROUPING_FIELDS) {
				await view.rerender({
					displayOptions: { chatItemLayout, groupingFields: [{ field, enabled: true }] },
				});
				const header = view.container.querySelector<HTMLElement>(
					'[data-sidebar-group-header] button',
				)!;
				expect(header.style.paddingLeft).toBe(ungrouped);
				expect(chatPadding()).toBe(ungrouped);
			}
		},
	);

	it('aligns nested chats and separators with the innermost header chevron', () => {
		const projectPath = '/workspace/clients/project-a';
		const chatRow: SidebarVirtualChatRow = {
			...makeScopedRow(0, projectPath, ['chat-0']),
			depth: 2,
			executorGrouped: true,
		};
		render(SidebarVirtualSortableChatListHost, {
			executors: [localExecutor, remoteExecutor],
			displayOptions: { chatItemLayout: 'compact' },
			rows: [
				{
					type: 'executor-header',
					key: 'executor:local',
					depth: 0,
					executorId: 'local',
					collapseKey: 'executor:local',
					count: 1,
					containsChat: (chatId) => chatId === 'chat-0',
					isCollapsed: false,
				},
				{ ...makeProjectHeader(projectPath, 1, ['chat-0']), depth: 1, executorGrouped: true },
				chatRow,
			],
		});

		const projectHeader = document.querySelector<HTMLElement>(
			`[data-sidebar-project-header="${projectPath}"]`,
		);
		expect(projectHeader?.style.paddingLeft).toBe(`${sidebarHeaderInset(1)}px`);
		expect(projectHeader?.querySelector('[data-sidebar-group-header-label]')?.textContent).toBe(
			'project-a',
		);
		expect(projectHeader?.querySelector('[data-sidebar-project-header-parent]')).toBeNull();
		expect(projectHeader?.querySelector('[data-sidebar-group-header-count]')).toBeNull();
		expect(projectHeader?.getAttribute('title')).toBe(projectPath);

		const chatButton = screen.getByText('Chat 0').closest('button');
		expect(chatButton?.style.paddingLeft).toBe(projectHeader?.style.paddingLeft);
		expect(
			document.querySelector<HTMLElement>('[data-sidebar-virtual-list-separator="normal:chat-0"]')
				?.style.left,
		).toBe(projectHeader?.style.paddingLeft);
		expect(document.querySelector('[data-slot="chat-executor-pill"]')).toBeNull();
	});

	it('omits the archived badge beneath an Archived section header', () => {
		const [ungrouped, sectioned] = makeRows(2).map((row): SidebarVirtualChatRow => ({
			...row,
			list: 'archived',
			isArchived: true,
		}));
		render(SidebarVirtualSortableChatListHost, {
			rows: [ungrouped!, { ...sectioned!, section: 'archived' }],
		});

		const badge = (chatId: string) =>
			document.querySelector(
				`[data-sidebar-virtual-row="${chatId}"] [data-slot="sidebar-chat-state-badge"]`,
			);
		expect(badge(ungrouped!.chat.id)).toBeTruthy();
		expect(badge(sectioned!.chat.id)).toBeNull();
		expect(screen.getByRole('button', { name: /Chat 1.*Archived/ })).toBeTruthy();
	});

	it("keeps a grouped chat's executor in its accessible name without the visual pill", () => {
		const chat = makeChat(0, { executorId: remoteExecutor.id });
		const [row] = makeRows(1);
		render(SidebarVirtualSortableChatListHost, {
			executors: [localExecutor, remoteExecutor],
			displayOptions: { chatItemLayout: 'compact' },
			rows: [{ ...row!, chat, depth: 1, executorGrouped: true }],
		});

		expect(document.querySelector('[data-slot="chat-executor-pill"]')).toBeNull();
		expect(
			screen.getByRole('button', { name: new RegExp(`Chat 0.*${remoteExecutor.label}`) }),
		).toBeTruthy();
	});

	it('shows a project parent directory only when the row model marks the name ambiguous', () => {
		const projectPath = '/workspace/clients/project-a';
		render(SidebarVirtualSortableChatListHost, {
			rows: [{ ...makeProjectHeader(projectPath, 2, [], true), showParentPath: true }],
		});

		const header = document.querySelector<HTMLElement>(
			`[data-sidebar-project-header="${projectPath}"]`,
		);
		expect(header?.querySelector('[data-sidebar-group-header-label]')?.textContent).toBe(
			'project-a',
		);
		expect(header?.querySelector('[data-sidebar-project-header-parent]')?.textContent).toBe(
			'/workspace/clients',
		);
		expect(header?.querySelector('[data-sidebar-group-header-count]')?.textContent?.trim()).toBe(
			'2',
		);
	});

	it('renders collapsed project groups as header-only virtual rows', () => {
		const chats = [
			makeChat(0, { projectPath: '/tmp/project-a' }),
			makeChat(1, { projectPath: '/tmp/project-a' }),
			makeChat(2, { projectPath: '/tmp/project-b' }),
		];

		render(SidebarChatListHost, {
			chats,
			displayOptions: {
				groupingFields: [{ field: 'project' as const, enabled: true }],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
			collapsedProjectKeys: new Set([
				sidebarGroupCollapseKey(null, [['project', sidebarProjectKey('/tmp/project-a')]]),
			]),
		});

		const collapsedHeader = document.querySelector<HTMLElement>(
			'[data-sidebar-project-header="/tmp/project-a"]',
		);

		expect(collapsedHeader?.dataset.sidebarProjectCollapsed).toBe('true');
		expect(screen.queryByText('Chat 0')).toBeNull();
		expect(screen.queryByText('Chat 1')).toBeNull();
		expect(screen.getByText('Chat 2')).toBeTruthy();
	});

	it('omits project path metadata for exact project groups with one distinct path', () => {
		const chats = [
			makeChat(0, { projectPath: '/tmp/project-a' }),
			makeChat(1, { projectPath: '/tmp/project-b' }),
		];

		render(SidebarChatListHost, {
			chats,
			displayOptions: {
				groupingFields: [{ field: 'project' as const, enabled: true }],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
		});

		expect(document.querySelector('[data-sidebar-project-header="/tmp/project-a"]')).toBeTruthy();
		expect(document.querySelector('[data-sidebar-project-header="/tmp/project-b"]')).toBeTruthy();
		expect(querySummaryProjectPath('/tmp/project-a')).toBeNull();
		expect(querySummaryProjectPath('/tmp/project-b')).toBeNull();
	});

	it('does not force project paths on for merged nested project groups', () => {
		const chats = [
			makeChat(0, { projectPath: '/tmp/project' }),
			makeChat(1, { projectPath: '/tmp/project/packages/app' }),
		];

		render(SidebarChatListHost, {
			chats,
			displayOptions: {
				groupingFields: [{ field: 'project' as const, enabled: true }],
				nestDelegatedChats: false,
				groupNestedProjectPaths: true,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
		});

		expect(document.querySelector('[data-sidebar-project-header="/tmp/project"]')).toBeTruthy();
		expect(
			document.querySelector('[data-sidebar-project-header="/tmp/project/packages/app"]'),
		).toBeNull();
		expect(querySummaryProjectPath('/tmp/project')).toBeNull();
		expect(querySummaryProjectPath('/tmp/project/packages/app')).toBeNull();
	});

	it('keeps sibling groups separate and omits project path metadata for each sibling group', () => {
		const chats = [
			makeChat(0, { projectPath: '/tmp/project/packages/a' }),
			makeChat(1, { projectPath: '/tmp/project/packages/b' }),
		];

		render(SidebarChatListHost, {
			chats,
			displayOptions: {
				groupingFields: [{ field: 'project' as const, enabled: true }],
				nestDelegatedChats: false,
				groupNestedProjectPaths: true,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
		});

		expect(
			document.querySelector('[data-sidebar-project-header="/tmp/project/packages/a"]'),
		).toBeTruthy();
		expect(
			document.querySelector('[data-sidebar-project-header="/tmp/project/packages/b"]'),
		).toBeTruthy();
		expect(querySummaryProjectPath('/tmp/project/packages/a')).toBeNull();
		expect(querySummaryProjectPath('/tmp/project/packages/b')).toBeNull();
	});

	function readVirtualRowOrder(): string[] {
		return Array.from(
			document.querySelectorAll<HTMLElement>(
				'[data-sidebar-project-header], [data-sidebar-section-header], [data-sidebar-virtual-row]',
			),
		).map(
			(element) =>
				element.getAttribute('data-sidebar-project-header') ??
				element.getAttribute('data-sidebar-section-header') ??
				element.getAttribute('data-sidebar-virtual-row') ??
				'',
		);
	}

	it('sorts chats newest-first within each project group while keeping groups alphabetical', () => {
		const chats = [
			makeChat(0, { projectPath: '/tmp/project-b', lastActivityAt: '2025-09-01T00:00:00.000Z' }),
			makeChat(1, { projectPath: '/tmp/project-a', lastActivityAt: '2025-03-01T00:00:00.000Z' }),
			makeChat(2, { projectPath: '/tmp/project-a', lastActivityAt: '2025-01-01T00:00:00.000Z' }),
			makeChat(3, { projectPath: '/tmp/project-b', lastActivityAt: '2025-05-01T00:00:00.000Z' }),
		];

		render(SidebarChatListHost, {
			chats,
			displayOptions: {
				groupingFields: [{ field: 'project' as const, enabled: true }],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'recent',
			},
		});

		expect(readVirtualRowOrder()).toEqual([
			'/tmp/project-a',
			'chat-1',
			'chat-2',
			'/tmp/project-b',
			'chat-0',
			'chat-3',
		]);
	});

	it('sorts the flat list newest-first across projects when grouping is off', () => {
		const chats = [
			makeChat(0, { projectPath: '/tmp/project-b', lastActivityAt: '2025-03-01T00:00:00.000Z' }),
			makeChat(1, { projectPath: '/tmp/project-a', lastActivityAt: '2025-09-01T00:00:00.000Z' }),
			makeChat(2, { projectPath: '/tmp/project-b', lastActivityAt: '2025-01-01T00:00:00.000Z' }),
			makeChat(3, { projectPath: '/tmp/project-a', lastActivityAt: '2025-05-01T00:00:00.000Z' }),
		];

		render(SidebarChatListHost, {
			chats,
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'recent',
			},
		});

		expect(readVirtualRowOrder()).toEqual(['chat-1', 'chat-3', 'chat-0', 'chat-2']);
	});

	it('sorts only pinned chats oldest-first when pins are added at the bottom', () => {
		const chats = [
			makeChat(0, {
				status: 'running',
				isPinned: true,
				lastActivityAt: '2025-04-01T00:00:00.000Z',
			}),
			makeChat(1, {
				status: 'running',
				lastActivityAt: '2025-01-01T00:00:00.000Z',
			}),
			makeChat(2, {
				status: 'running',
				isPinned: true,
				lastActivityAt: '2025-02-01T00:00:00.000Z',
			}),
			makeChat(3, {
				status: 'running',
				lastActivityAt: '2025-05-01T00:00:00.000Z',
			}),
			makeChat(4, {
				status: 'running',
				isArchived: true,
				lastActivityAt: '2025-06-01T00:00:00.000Z',
			}),
			makeChat(5, {
				status: 'running',
				isArchived: true,
				lastActivityAt: '2025-03-01T00:00:00.000Z',
			}),
		];

		render(SidebarChatListHost, {
			chats,
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				sortMode: 'recent',
				pinnedInsertPosition: 'bottom',
			},
		});

		expect(readVirtualRowOrder()).toEqual([
			'chat-2',
			'chat-0',
			'chat-3',
			'chat-1',
			'chat-4',
			'chat-5',
		]);
	});

	it('keeps collapsed activity sections expandable across the reconciled reorder pass', async () => {
		const chats = [
			makeChat(0, {
				status: 'running',
				projectPath: '/tmp/project-a',
				createdAt: '2024-12-20T00:00:00.000Z',
				lastActivityAt: '2024-12-20T00:00:00.000Z',
			}),
			makeChat(1, {
				status: 'running',
				projectPath: '/tmp/project-b',
				createdAt: '2024-12-21T00:00:00.000Z',
				lastActivityAt: '2024-12-21T00:00:00.000Z',
			}),
			makeChat(2, { status: 'running', projectPath: '/tmp/project-a', isArchived: true }),
		];
		const displayOptions = {
			groupingFields: [
				{ field: 'activity' as const, enabled: true },
				{ field: 'project' as const, enabled: true },
			],
			nestDelegatedChats: false,
			inactivityDuration: '3-days',
			groupNestedProjectPaths: false,
			chatItemLayout: 'detailed',
			sortMode: 'manual',
		} as const;
		let collapsedProjectKeys = new Set<string>();
		const toggleCollapsed = (key: string) => {
			const next = new Set(collapsedProjectKeys);
			if (next.has(key)) next.delete(key);
			else next.add(key);
			collapsedProjectKeys = next;
		};

		const view = render(SidebarChatListHost, {
			chats,
			displayOptions,
			collapsedProjectKeys,
			onToggleProjectCollapsed: toggleCollapsed,
		});

		const sectionHeader = (section: string): HTMLElement => {
			const element = document.querySelector<HTMLElement>(
				`[data-sidebar-section-header="${section}"]`,
			);
			if (!element) throw new Error(`missing section header: ${section}`);
			return element;
		};

		expect(readVirtualRowOrder()).toEqual([
			'inactive',
			'/tmp/project-a',
			'chat-0',
			'/tmp/project-b',
			'chat-1',
			'archived',
			'/tmp/project-a',
			'chat-2',
		]);

		await fireEvent.click(sectionHeader('inactive'));
		await view.rerender({
			chats,
			displayOptions,
			collapsedProjectKeys,
			onToggleProjectCollapsed: toggleCollapsed,
		});
		expect(readVirtualRowOrder()).toEqual(['inactive', 'archived', '/tmp/project-a', 'chat-2']);

		await fireEvent.click(sectionHeader('archived'));
		await view.rerender({
			chats,
			displayOptions,
			collapsedProjectKeys,
			onToggleProjectCollapsed: toggleCollapsed,
		});
		expect(readVirtualRowOrder()).toEqual(['inactive', 'archived']);

		await fireEvent.click(sectionHeader('inactive'));
		await fireEvent.click(sectionHeader('archived'));
		await view.rerender({
			chats,
			displayOptions,
			collapsedProjectKeys,
			onToggleProjectCollapsed: toggleCollapsed,
		});
		expect(readVirtualRowOrder()).toEqual([
			'inactive',
			'/tmp/project-a',
			'chat-0',
			'/tmp/project-b',
			'chat-1',
			'archived',
			'/tmp/project-a',
			'chat-2',
		]);
	});

	it('collapses and re-expands Active, Inactive, and Archived activity groups', async () => {
		const chats = [
			makeChat(0, {
				status: 'running',
				isPinned: true,
				projectPath: '/tmp/pinned-project',
				lastActivityAt: '2024-12-01T00:00:00.000Z',
			}),
			makeChat(1, {
				status: 'running',
				projectPath: '/tmp/active-project',
				lastActivityAt: '2025-01-01T02:00:00.000Z',
			}),
			makeChat(2, {
				status: 'running',
				projectPath: '/tmp/inactive-project',
				createdAt: '2024-12-20T00:00:00.000Z',
				lastActivityAt: '2024-12-20T00:00:00.000Z',
			}),
			makeChat(3, {
				status: 'running',
				isArchived: true,
				projectPath: '/tmp/archived-project',
			}),
		];
		const displayOptions = {
			groupingFields: [{ field: 'activity' as const, enabled: true }],
			nestDelegatedChats: false,
			inactivityDuration: '3-days',
			showProjectPath: true,
		} as const;
		let collapsedProjectKeys = new Set<string>();
		const toggleCollapsed = (key: string) => {
			const next = new Set(collapsedProjectKeys);
			if (next.has(key)) next.delete(key);
			else next.add(key);
			collapsedProjectKeys = next;
		};
		const view = render(SidebarChatListHost, {
			chats,
			displayOptions,
			collapsedProjectKeys,
			onToggleProjectCollapsed: toggleCollapsed,
		});
		const sectionHeader = (section: string): HTMLElement => {
			const element = document.querySelector<HTMLElement>(
				`[data-sidebar-section-header="${section}"]`,
			);
			if (!element) throw new Error(`missing section header: ${section}`);
			return element;
		};
		const rerender = async (): Promise<void> => {
			await view.rerender({
				chats,
				displayOptions,
				collapsedProjectKeys,
				onToggleProjectCollapsed: toggleCollapsed,
			});
		};

		expect(readVirtualRowOrder()).toEqual([
			'active',
			'chat-0',
			'chat-1',
			'inactive',
			'chat-2',
			'archived',
			'chat-3',
		]);
		for (const projectPath of [
			'/tmp/pinned-project',
			'/tmp/active-project',
			'/tmp/inactive-project',
			'/tmp/archived-project',
		]) {
			expect(querySummaryProjectPath(projectPath)).toBeTruthy();
		}

		for (const section of ['active', 'inactive', 'archived']) {
			await fireEvent.click(sectionHeader(section));
			await rerender();
		}
		expect(readVirtualRowOrder()).toEqual(['active', 'inactive', 'archived']);

		for (const section of ['active', 'inactive', 'archived']) {
			await fireEvent.click(sectionHeader(section));
			await rerender();
		}
		expect(readVirtualRowOrder()).toEqual([
			'active',
			'chat-0',
			'chat-1',
			'inactive',
			'chat-2',
			'archived',
			'chat-3',
		]);
	});

	it.each([
		['project-and-activity', ['executor', 'activity', 'project']],
		['activity', ['executor', 'activity']],
		['status', ['executor', 'status']],
	] as Array<[string, SidebarGroupingField[]]>)(
		'preserves the metadata-free single-line layout for %s grouping',
		(_name, enabledFields) => {
			const projectPath = '/tmp/inactive-project';
			render(SidebarChatListHost, {
				chats: [
					makeChat(0, {
						status: 'running',
						projectPath,
						lastActivityAt: '2024-12-20T00:00:00.000Z',
					}),
				],
				displayOptions: {
					groupingFields: normalizeSidebarGroupingFields(
						enabledFields.map((field) => ({ field, enabled: true })),
					),
					inactivityDuration: '3-days',
					chatItemLayout: 'single-line',
				},
			});

			expect(querySummaryProjectPath(projectPath)).toBeNull();
		},
	);

	it('renders a timestamp-less local draft first under recent sort', () => {
		const chats = [
			makeChat(0, {
				status: 'running',
				lastActivityAt: '2025-09-01T00:00:00.000Z',
			}),
			makeChat(1, { createdAt: null, lastActivityAt: null }),
			makeChat(2, {
				status: 'running',
				lastActivityAt: '2025-01-01T00:00:00.000Z',
			}),
		];

		render(SidebarChatListHost, {
			chats,
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'recent',
			},
		});

		expect(readVirtualRowOrder()).toEqual(['chat-1', 'chat-0', 'chat-2']);
	});

	it('preserves the given order within groups under manual sort', () => {
		const chats = [
			makeChat(0, { projectPath: '/tmp/project-a', lastActivityAt: '2025-01-01T00:00:00.000Z' }),
			makeChat(1, { projectPath: '/tmp/project-a', lastActivityAt: '2025-09-01T00:00:00.000Z' }),
			makeChat(2, { projectPath: '/tmp/project-b', lastActivityAt: '2025-05-01T00:00:00.000Z' }),
		];

		render(SidebarChatListHost, {
			chats,
			displayOptions: {
				groupingFields: [{ field: 'project' as const, enabled: true }],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
		});

		expect(readVirtualRowOrder()).toEqual([
			'/tmp/project-a',
			'chat-0',
			'chat-1',
			'/tmp/project-b',
			'chat-2',
		]);
	});

	it('collapses a grouped project when the list is shorter than the viewport', async () => {
		const chats = [
			makeChat(0, { projectPath: '/tmp/project-a' }),
			makeChat(1, { projectPath: '/tmp/project-a' }),
			makeChat(2, { projectPath: '/tmp/project-b' }),
		];

		render(SidebarChatListHost, {
			chats,
			displayOptions: {
				groupingFields: [{ field: 'project' as const, enabled: true }],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
		});

		const header = document.querySelector<HTMLElement>(
			'[data-sidebar-project-header="/tmp/project-a"]',
		);
		if (!header) throw new Error('expected project header');

		expect(screen.getByText('Chat 0')).toBeTruthy();
		expect(screen.getByText('Chat 1')).toBeTruthy();
		await fireEvent.click(header);
		await tick();

		expect(header.dataset.sidebarProjectCollapsed).toBe('true');
		expect(screen.queryByText('Chat 0')).toBeNull();
		expect(screen.queryByText('Chat 1')).toBeNull();
		expect(screen.getByText('Chat 2')).toBeTruthy();
	});

	it('toggles a project header collapse state', async () => {
		const onToggleProjectCollapsed = vi.fn();

		render(SidebarVirtualSortableChatListHost, {
			rows: [makeProjectHeader('/tmp/project-a', 2, ['chat-0', 'chat-1'], true)],
			onToggleProjectCollapsed,
		});

		const header = document.querySelector<HTMLElement>(
			'[data-sidebar-project-header="/tmp/project-a"]',
		);
		if (!header) throw new Error('expected project header');

		expect(header.getAttribute('aria-expanded')).toBe('false');
		await fireEvent.click(header);

		expect(onToggleProjectCollapsed).toHaveBeenCalledWith(sidebarProjectKey('/tmp/project-a'));
	});

	it('uses compact chat row estimates in compact mode', () => {
		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'compact',
				sortMode: 'manual',
			},
		});

		const firstVirtualItem = document.querySelector<HTMLElement>(
			'[data-sidebar-virtual-item="chat"]',
		);

		expect(firstVirtualItem?.style.height).toBe('62px');
	});

	it('uses single-line chat row estimates in single-line mode', () => {
		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'single-line',
				sortMode: 'manual',
			},
		});

		const firstVirtualItem = document.querySelector<HTMLElement>(
			'[data-sidebar-virtual-item="chat"]',
		);

		expect(firstVirtualItem?.style.height).toBe('40px');
	});

	it('drops separators and the separator slot in single-line mode', () => {
		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'single-line',
				sortMode: 'manual',
			},
		});

		expect(document.querySelectorAll('[data-sidebar-virtual-list-separator]')).toHaveLength(0);

		const row = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-1"]');
		const rowContent = row?.querySelector<HTMLElement>('[data-sidebar-virtual-row-content]');
		expect(rowContent?.style.height).toBe('100%');
	});

	it('re-estimates chat row sizes when the layout switches after mount', async () => {
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
		});

		const firstVirtualItem = () =>
			document.querySelector<HTMLElement>('[data-sidebar-virtual-item="chat"]');

		expect(firstVirtualItem()?.style.height).toBe('76px');

		await view.rerender({
			rows: makeRows(20),
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'single-line',
				sortMode: 'manual',
			},
		});

		await tick();

		expect(firstVirtualItem()?.style.height).toBe('40px');
	});

	it('keeps the anchored chat row visible when the layout switches while scrolled', async () => {
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(60),
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
		});

		const viewport = document.querySelector<HTMLElement>(
			'[data-testid="virtual-sidebar-viewport"]',
		);
		if (!viewport) throw new Error('expected viewport');

		viewport.scrollTop = 2000;
		viewport.dispatchEvent(new Event('scroll'));
		await tick();

		await view.rerender({
			rows: makeRows(60),
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'single-line',
				sortMode: 'manual',
			},
		});

		await waitFor(() => {
			expect(viewport.scrollTop).toBe(1053);
		});

		viewport.dispatchEvent(new Event('scroll'));
		await tick();

		const anchoredRow = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-26"]');
		if (!anchoredRow) throw new Error('expected anchored row to stay mounted');
		expect(anchoredRow.parentElement?.style.transform).toContain('translateY(1040px)');
	});

	it('preserves the normalized reading anchor when chat typography grows', async () => {
		const rows = makeRows(60);
		const displayOptions = {
			groupingFields: [],
			nestDelegatedChats: false,
			groupNestedProjectPaths: false,
			chatItemLayout: 'single-line' as const,
			sortMode: 'manual' as const,
			chatFontScale: 1,
		};
		const view = render(SidebarVirtualSortableChatListHost, { rows, displayOptions });
		const viewport = document.querySelector<HTMLElement>(
			'[data-testid="virtual-sidebar-viewport"]',
		)!;
		viewport.scrollTop = 810;
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		await view.rerender({ rows, displayOptions: { ...displayOptions, chatFontScale: 20 / 14 } });
		await waitFor(() => expect(viewport.scrollTop).toBe(1175));
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		const row = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-20"]')!;
		expect(row.parentElement?.style.height).toBe('58px');
		await view.rerender({ rows, displayOptions });
		await waitFor(() => expect(viewport.scrollTop).toBe(810));
	});

	it.each(['single-line', 'compact', 'detailed'] as const)(
		'adds path-line space and preserves the scroll anchor in %s mode',
		async (chatItemLayout) => {
			const rows = makeRows(60);
			const view = render(SidebarVirtualSortableChatListHost, {
				rows,
				displayOptions: { chatItemLayout, showProjectPath: false },
			});
			const firstItem = document.querySelector<HTMLElement>('[data-sidebar-virtual-item="chat"]')!;
			const initialHeight = Number.parseFloat(firstItem.style.height);
			const viewport = document.querySelector<HTMLElement>(
				'[data-testid="virtual-sidebar-viewport"]',
			)!;
			viewport.scrollTop = initialHeight * 20 + initialHeight / 2;
			await fireEvent.scroll(viewport);
			await tick();
			await view.rerender({ displayOptions: { chatItemLayout, showProjectPath: true } });
			const nextHeight = initialHeight + 18;
			await waitFor(() => expect(viewport.scrollTop).toBe(nextHeight * 20 + nextHeight / 2));
			await fireEvent.scroll(viewport);
			const anchor = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-20"]');
			expect(anchor?.parentElement?.style.height).toBe(`${nextHeight}px`);
			expect(anchor?.querySelector('[data-slot="chat-project-path"]')).toBeTruthy();
		},
	);

	it('does not reserve path space for chats without a path', () => {
		const rows = makeRows(2);
		rows[0].chat.projectPath = '';
		render(SidebarVirtualSortableChatListHost, {
			rows,
			displayOptions: { chatItemLayout: 'single-line', showProjectPath: true },
		});
		const items = document.querySelectorAll<HTMLElement>('[data-sidebar-virtual-item="chat"]');
		expect(Array.from(items, (item) => item.style.height)).toEqual(['40px', '58px']);
	});

	it('anchors through project headers with fractional scroll offsets', async () => {
		const groupedRows = (): SidebarVirtualRow[] => [
			makeProjectHeader('/tmp/project-a', 1, ['chat-0']),
			...makeRows(16).slice(0, 1),
			makeProjectHeader(
				'/tmp/project-b',
				15,
				makeRows(16)
					.slice(1)
					.map((row) => row.chat.id),
			),
			...makeRows(16).slice(1),
		];
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: groupedRows(),
			displayOptions: {
				groupingFields: [{ field: 'project' as const, enabled: true }],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
		});

		const viewport = document.querySelector<HTMLElement>(
			'[data-testid="virtual-sidebar-viewport"]',
		);
		if (!viewport) throw new Error('expected viewport');

		viewport.scrollTop = 160.5;
		viewport.dispatchEvent(new Event('scroll'));
		await tick();

		await view.rerender({
			rows: groupedRows(),
			displayOptions: {
				groupingFields: [{ field: 'project' as const, enabled: true }],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'single-line',
				sortMode: 'manual',
			},
		});

		await waitFor(() => {
			expect(viewport.scrollTop).toBe(80);
		});

		viewport.dispatchEvent(new Event('scroll'));
		await tick();

		const anchoredRow = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-1"]');
		if (!anchoredRow) throw new Error('expected anchored row to stay mounted');
		expect(anchoredRow.parentElement?.style.transform).toContain('translateY(104px)');
	});

	it('keeps the top visible row and its pixel offset when rows are pushed above it', async () => {
		const displayOptions = { chatItemLayout: 'detailed' as const, showProjectPath: false };
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(60),
			displayOptions,
		});
		const viewport = document.querySelector<HTMLElement>(
			'[data-testid="virtual-sidebar-viewport"]',
		)!;
		viewport.scrollTop = 10 * 76 + 30;
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		const pushed: SidebarVirtualRow[] = Array.from({ length: 3 }, (_, index) => {
			const chat = makeChat(100 + index);
			return {
				type: 'chat',
				key: `normal:${chat.id}`,
				depth: 0,
				chat,
				list: 'normal',
				isPinned: false,
				isArchived: false,
				reorderScopeKey: 'normal:all',
				reorderScopeIds: [],
			};
		});
		await view.rerender({ rows: [...pushed, ...makeRows(60)], displayOptions });
		await waitFor(() => expect(viewport.scrollTop).toBe(10 * 76 + 30 + 3 * 76));
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		const anchor = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-10"]');
		expect(anchor?.parentElement?.style.transform).toContain(`translateY(${13 * 76}px)`);
	});

	it('keeps the top visible row pixel offset when a sibling above is removed', async () => {
		const displayOptions = { chatItemLayout: 'detailed' as const, showProjectPath: false };
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(60),
			displayOptions,
		});
		const viewport = document.querySelector<HTMLElement>(
			'[data-testid="virtual-sidebar-viewport"]',
		)!;
		viewport.scrollTop = 10 * 76 + 30;
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		await view.rerender({
			rows: makeRows(60).filter((row) => row.chat.id !== 'chat-9'),
			displayOptions,
		});
		await waitFor(() => expect(viewport.scrollTop).toBe(10 * 76 + 30 - 76));
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		const anchor = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-10"]');
		expect(anchor?.parentElement?.style.transform).toContain(`translateY(${9 * 76}px)`);
	});

	it('anchors to a surviving sibling when the top visible row is removed', async () => {
		const displayOptions = { chatItemLayout: 'detailed' as const, showProjectPath: false };
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(60),
			displayOptions,
		});
		const viewport = document.querySelector<HTMLElement>(
			'[data-testid="virtual-sidebar-viewport"]',
		)!;
		viewport.scrollTop = 10 * 76 + 30;
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		await view.rerender({
			rows: makeRows(60).filter((row) => row.chat.id !== 'chat-10'),
			displayOptions,
		});
		await waitFor(() => expect(viewport.scrollTop).toBe(10 * 76 + 30 - 76));
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		const sibling = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-11"]');
		expect(sibling?.parentElement?.style.transform).toContain(`translateY(${10 * 76}px)`);
	});

	it('keeps the bottom-most chat row visible when the list shrinks', async () => {
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(60),
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
		});

		const viewport = document.querySelector<HTMLElement>(
			'[data-testid="virtual-sidebar-viewport"]',
		);
		if (!viewport) throw new Error('expected viewport');

		viewport.scrollTop = 3920;
		viewport.dispatchEvent(new Event('scroll'));
		await tick();

		await view.rerender({
			rows: makeRows(60),
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'single-line',
				sortMode: 'manual',
			},
		});

		await waitFor(() => {
			expect(viewport.scrollTop).toBe(1776);
		});

		viewport.dispatchEvent(new Event('scroll'));
		await tick();

		const anchoredRow = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-52"]');
		if (!anchoredRow) throw new Error('expected anchored row to stay mounted');
		expect(anchoredRow.parentElement?.style.transform).toContain('translateY(2080px)');
	});

	it('paints chat separators from the virtual list layer', () => {
		const rowHeight = DESKTOP_CHAT_ROW_HEIGHT;
		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			selectedChatId: 'chat-1',
			displayOptions: { chatItemLayout: 'detailed' },
		});

		const separator = document.querySelector<HTMLElement>('[data-sidebar-virtual-list-separator]');
		const selectedBackground = document.querySelector<HTMLElement>(
			'[data-sidebar-virtual-list-selected-background]',
		);
		const row = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-1"]');
		const rowContent = row?.querySelector<HTMLElement>('[data-sidebar-virtual-row-content]');

		expect(separator).toBeTruthy();
		expect(separator?.className).toContain('bg-border');
		expect(separator?.className).toContain('z-10');
		expect(separator?.style.top).toBe('75px');
		expect(separator?.style.height).toBe('1px');
		expect(selectedBackground?.className).toContain('bg-sidebar-chat-item-selected-bg');
		expect(selectedBackground?.style.top).toBe(`${rowHeight - CHAT_ROW_SEPARATOR_SLOT_HEIGHT}px`);
		expect(selectedBackground?.style.height).toBe(
			`${rowHeight + CHAT_ROW_SEPARATOR_SLOT_HEIGHT}px`,
		);
		expect(row?.className).toContain('bg-sidebar-chat-item-selected-bg');
		expect(rowContent?.className).toContain('bg-sidebar-chat-item-selected-bg');
		expect(rowContent?.className).not.toContain('bg-sidebar-chat-item-bg');
		expect(row?.className).not.toContain('border-b');
		expect(row?.className).not.toContain('border-border');
		expect(rowContent?.style.height).toBe(`calc(100% - ${CHAT_ROW_SEPARATOR_SLOT_HEIGHT}px)`);
	});

	it('updates visible rows when the shared viewport scrolls', async () => {
		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(500),
		});

		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		viewport.scrollTop = rowHeight * 120;
		await fireEvent.scroll(viewport);
		await tick();

		expect(screen.getByText('Chat 120')).toBeTruthy();
		expect(screen.queryByText('Chat 0')).toBeNull();
	});

	it('touches only mounted rows while the viewport scrolls', async () => {
		let farRowReads = 0;
		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(500).map((row, index) =>
				index < 160
					? row
					: new Proxy(row, {
							get(target, property, receiver) {
								farRowReads += 1;
								return Reflect.get(target, property, receiver);
							},
						}),
			),
		});
		await tick();
		const update = vi.spyOn(SidebarVirtualChatListController.prototype, 'update');
		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		farRowReads = 0;

		viewport.scrollTop = rowHeight * 120;
		await fireEvent.scroll(viewport);
		await tick();

		expect(screen.getByText('Chat 120')).toBeTruthy();
		expect(screen.queryByText('Chat 0')).toBeNull();
		expect(farRowReads).toBe(0);
		expect(update).not.toHaveBeenCalled();
	});

	it('scrolls an offscreen selected chat into view on recenter requests', async () => {
		const callbacks: Array<() => void> = [];

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(500),
			selectedChatId: 'chat-400',
			onRegisterRecenter: (callback: () => void) => callbacks.push(callback),
		});
		await tick();

		for (const callback of callbacks) callback();
		await tick();

		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		expect(viewport.scrollTop).toBeGreaterThan(rowHeight * 350);
	});

	it('applies a recenter request after the selected chat row hydrates', async () => {
		const callbacks: Array<() => void> = [];
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: [],
			selectedChatId: 'chat-400',
			onRegisterRecenter: (callback: () => void) => callbacks.push(callback),
		});
		await tick();

		for (const callback of callbacks) callback();
		await tick();
		expect(screen.getByTestId('virtual-sidebar-viewport').scrollTop).toBe(0);

		await view.rerender({
			rows: makeRows(500),
			selectedChatId: 'chat-400',
			onRegisterRecenter: (callback: () => void) => callbacks.push(callback),
		});
		await tick();

		expect(screen.getByTestId('virtual-sidebar-viewport').scrollTop).toBeGreaterThan(
			rowHeight * 350,
		);
	});

	it('retains a recenter request until the virtual viewport binds', async () => {
		const callbacks: Array<() => void> = [];
		const props = {
			rows: makeRows(500),
			selectedChatId: 'chat-400',
			rowHeight,
			viewportAttached: false,
			onRegisterRecenter: (callback: () => void) => callbacks.push(callback),
		};
		const view = render(SidebarVirtualSortableChatListHost, props);
		await tick();

		for (const callback of callbacks) callback();
		await tick();
		expect(screen.getByTestId('virtual-sidebar-viewport').scrollTop).toBe(0);

		await view.rerender({ ...props, viewportAttached: true });
		await waitFor(() =>
			expect(screen.getByTestId('virtual-sidebar-viewport').scrollTop).toBeGreaterThan(
				rowHeight * 350,
			),
		);
	});

	it('scrolls to a collapsed project header when the selected chat row is hidden', async () => {
		const callbacks: Array<() => void> = [];
		const rows: SidebarVirtualRow[] = [
			...makeRows(100),
			makeProjectHeader('/tmp/project-hidden', 1, ['hidden-chat'], true),
		];

		render(SidebarVirtualSortableChatListHost, {
			rows,
			selectedChatId: 'hidden-chat',
			onRegisterRecenter: (callback: () => void) => callbacks.push(callback),
		});
		await tick();

		for (const callback of callbacks) callback();
		await tick();

		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		expect(viewport.scrollTop).toBeGreaterThan(rowHeight * 80);
	});

	it('does not scroll when the selected chat is already visible on recenter requests', async () => {
		const callbacks: Array<() => void> = [];

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(500),
			selectedChatId: 'chat-2',
			onRegisterRecenter: (callback: () => void) => callbacks.push(callback),
		});
		await tick();

		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		viewport.scrollTop = 0;
		for (const callback of callbacks) callback();
		await tick();

		expect(viewport.scrollTop).toBe(0);
	});

	it.each([
		{ label: 'Move to top', chatIndex: 2, when: {}, reference: 'chat-0', position: 'before' },
		{ label: 'Move to bottom', chatIndex: 0, when: {}, reference: 'chat-2', position: 'after' },
		{
			label: 'First in this group',
			chatIndex: 2,
			when: { displayOptions: { groupingFields: [{ field: 'project' as const, enabled: true }] } },
			reference: 'chat-0',
			position: 'before',
		},
		{
			label: 'Last in filtered group',
			chatIndex: 0,
			when: { isFiltered: true },
			reference: 'chat-2',
			position: 'after',
		},
	])(
		'persists a boundary move from the "$label" menu item',
		async ({ label, chatIndex, when, reference, position }) => {
			const persist = vi.fn();
			render(SidebarVirtualSortableChatListHost, {
				rows: makeRows(3),
				onPersistReorder: persist,
				...when,
			});

			await fireEvent.click(screen.getAllByRole('button', { name: 'Chat actions' })[chatIndex]!);
			await fireEvent.click(await screen.findByRole('menuitem', { name: label }));

			expect(persist).toHaveBeenCalledExactlyOnceWith(
				expect.objectContaining({
					chatId: `chat-${chatIndex}`,
					placement: { kind: 'relative', referenceChatId: reference, position },
				}),
			);
		},
	);

	it('pads the list height below the sizer for the active layout', async () => {
		const view = render(SidebarVirtualSortableChatListHost, { rows: makeRows(20) });
		const list = () => document.querySelector<HTMLElement>('[data-sidebar-virtual-list]')!;
		const sizerHeight = () =>
			Number.parseFloat(
				list().querySelector<HTMLElement>('[data-sidebar-virtual-sizer]')!.style.height,
			);

		expect(list().style.height).toBe(`${sizerHeight() + 16}px`);
		await view.rerender({ isMobile: true });
		expect(list().style.height).toBe(`${sizerHeight() + 112}px`);
	});

	it('re-snaps separators to the device pixel ratio on resize and removes the listener on unmount', async () => {
		const descriptor = Object.getOwnPropertyDescriptor(window, 'devicePixelRatio');
		const added = vi.spyOn(window, 'addEventListener');
		const removed = vi.spyOn(window, 'removeEventListener');
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			displayOptions: { chatItemLayout: 'detailed' },
		});
		const separator = () =>
			document.querySelector<HTMLElement>('[data-sidebar-virtual-list-separator="normal:chat-1"]')!;
		try {
			Object.defineProperty(window, 'devicePixelRatio', { configurable: true, value: 2 });
			expect(separator().style.height).toBe('1px');

			await fireEvent(window, new Event('resize'));

			expect(separator().style.height).toBe('0.5px');
			expect(separator().style.top).toBe('151px');
		} finally {
			view.unmount();
			if (descriptor) Object.defineProperty(window, 'devicePixelRatio', descriptor);
			else Reflect.deleteProperty(window, 'devicePixelRatio');
		}
		const resizeListeners = (calls: unknown[][]) =>
			calls.filter(([type]) => type === 'resize').map(([, listener]) => listener);
		expect(resizeListeners(removed.mock.calls)).toEqual(resizeListeners(added.mock.calls));
	});

	it('reorders from the keyboard menu and returns focus after the row moves', async () => {
		const persist = vi.fn();
		const rows = makeRows(3);
		const view = render(SidebarVirtualSortableChatListHost, {
			rows,
			onPersistReorder: persist,
		});
		await tick();
		const row = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-1"]');
		if (!row) throw new Error('Expected the keyboard reorder row');
		const trigger = within(row).getByRole('button', { name: 'Chat actions' });
		trigger.focus();
		await fireEvent.keyDown(trigger, { key: 'Enter' });
		const moveUp = await screen.findByRole('menuitem', { name: 'Move up' });
		await fireEvent.keyDown(moveUp, { key: 'Enter' });

		await waitFor(() =>
			expect(persist).toHaveBeenCalledWith(
				expect.objectContaining({
					chatId: 'chat-1',
					placement: { kind: 'relative', referenceChatId: 'chat-0', position: 'before' },
				}),
			),
		);
		await view.rerender({ rows: [rows[1], rows[0], rows[2]], onPersistReorder: persist });
		await waitFor(() => expect(document.activeElement).toBe(trigger));
	});

	it('persists a touch drag between visual groups in one reorder scope', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();
		const reorderScopeIds = ['chat-0', 'chat-1'];
		const rows: SidebarVirtualRow[] = [
			{
				...makeScopedRow(0, '/tmp/project-a', reorderScopeIds),
				reorderScopeKey: 'normal:all',
			},
			makeProjectHeader('/tmp/project-b', 1, ['chat-1']),
			{
				...makeScopedRow(1, '/tmp/project-b', reorderScopeIds),
				reorderScopeKey: 'normal:all',
			},
		];
		render(SidebarVirtualSortableChatListHost, {
			rows,
			isMobile: true,
			onPersistReorder: persist,
		});
		await tick();
		const { row0 } = installTouchGeometry();

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, rowHeight / 2)],
			changedTouches: [touchAt(1, 20, rowHeight / 2)],
		});
		vi.advanceTimersByTime(370);
		await tick();
		await fireEvent.touchMove(window, {
			touches: [touchAt(1, 20, rowHeight * 1.75)],
			changedTouches: [touchAt(1, 20, rowHeight * 1.75)],
		});
		await tick();
		await fireEvent.touchEnd(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, rowHeight * 1.75)],
		});
		await tick();

		expect(persist).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-0',
				placement: { kind: 'relative', referenceChatId: 'chat-1', position: 'after' },
			}),
		);
	});

	it('persists a native drag between visual groups in one reorder scope', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();
		const reorderScopeIds = ['chat-0', 'chat-1'];
		const rows: SidebarVirtualRow[] = [
			{
				...makeScopedRow(0, '/tmp/project-a', reorderScopeIds),
				reorderScopeKey: 'normal:all',
			},
			makeProjectHeader('/tmp/project-b', 1, ['chat-1']),
			{
				...makeScopedRow(1, '/tmp/project-b', reorderScopeIds),
				reorderScopeKey: 'normal:all',
			},
		];
		const { container } = render(SidebarVirtualSortableChatListHost, {
			rows,
			onPersistReorder: persist,
		});
		const row0 = container.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]')!;
		const row1 = container.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-1"]')!;
		const hit = vi.spyOn(document, 'elementFromPoint').mockReturnValue(row0);
		const transfer = new DataTransfer();
		const drag = async (type: string, target: HTMLElement, y: number) => {
			await nativeDrag(transfer, type, target, y);
			vi.advanceTimersByTime(32);
			await tick();
		};
		try {
			await drag('dragstart', row0, 44);
			hit.mockReturnValue(row1);
			await drag('dragover', row1, 150);
			expect(container.querySelector('[data-sidebar-branch-drop-indicator]')).not.toBeNull();

			await drag('drop', row1, 150);
		} finally {
			await drag('dragend', document.body, 150);
		}

		expect(persist).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({
				chatId: 'chat-0',
				placement: { kind: 'relative', referenceChatId: 'chat-1', position: 'after' },
			}),
		);
	});

	it('draws the drop indicator below a branch when a chat is dropped after its parent', async () => {
		vi.useFakeTimers();
		const [parent, child, sibling] = makeRows(3);
		const rows: SidebarVirtualRow[] = [
			{
				...parent,
				branch: {
					collapseKey: 'chat-0',
					isCollapsed: false,
					collapsible: true,
					descendants: 1,
					unread: 0,
					processing: 0,
					activity: 0,
					containsChat: () => false,
				},
			},
			{ ...child, depth: 1 },
			sibling,
		];
		const { container } = render(SidebarVirtualSortableChatListHost, { rows });
		const source = container.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-2"]')!;
		const target = container.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]')!;
		const indicator = () =>
			container.querySelector<HTMLElement>('[data-sidebar-branch-drop-indicator]');
		const indicatorRow = () => {
			const element = indicator();
			if (!element) throw new Error('expected the drop indicator');
			return element.parentElement
				?.querySelector('[data-sidebar-virtual-row]')
				?.getAttribute('data-sidebar-virtual-row');
		};
		vi.spyOn(document, 'elementFromPoint').mockReturnValue(target);
		const transfer = new DataTransfer();
		const drag = async (type: string, y: number) => {
			await nativeDrag(transfer, type, type === 'dragstart' ? source : target, y);
			vi.advanceTimersByTime(32);
			await tick();
		};
		try {
			await drag('dragstart', 84);

			await drag('dragover', 10);
			expect(indicatorRow()).toBe('chat-0');
			expect(indicator()?.className).toContain('top-0');

			await drag('dragover', 150);
			expect(indicatorRow()).toBe('chat-1');
			expect(indicator()?.className).toContain('bottom-0');
		} finally {
			await nativeDrag(transfer, 'dragend', document.body, 150);
		}
	});

	it('persists adjacent reorder after a touch long press drag', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			isMobile: true,
			onPersistReorder: persist,
		});
		await tick();
		const { row0 } = installTouchGeometry();

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, rowHeight / 2)],
			changedTouches: [touchAt(1, 20, rowHeight / 2)],
		});
		vi.advanceTimersByTime(370);
		await tick();
		await fireEvent.touchMove(window, {
			touches: [touchAt(1, 20, rowHeight * 1.75)],
			changedTouches: [touchAt(1, 20, rowHeight * 1.75)],
		});
		await tick();
		await fireEvent.touchEnd(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, rowHeight * 1.75)],
		});
		await tick();

		expect(persist).toHaveBeenCalledWith(
			expect.objectContaining({
				list: 'normal',
				chatId: 'chat-0',
				placement: { kind: 'relative', referenceChatId: 'chat-1', position: 'after' },
			}),
		);
	});

	it('enters multi-select when a mobile long press is released in place', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();
		const onEnterMultiSelect = vi.fn();
		const onChatSelect = vi.fn();

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			isMobile: true,
			onPersistReorder: persist,
			onEnterMultiSelect,
			onChatSelect,
		});
		await tick();
		const { row0 } = installTouchGeometry();

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		vi.advanceTimersByTime(370);
		await tick();
		await fireEvent.touchEnd(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, 44)],
		});
		await fireEvent.click(row0.querySelector('button')!);
		await tick();

		expect(onEnterMultiSelect).toHaveBeenCalledExactlyOnceWith('chat-0');
		expect(onChatSelect).not.toHaveBeenCalled();
		expect(persist).not.toHaveBeenCalled();
		expect(row0.className).not.toContain('opacity-45');
	});

	it('enters multi-select on a mobile long press under a derived sort', async () => {
		vi.useFakeTimers();
		const onEnterMultiSelect = vi.fn();

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			isMobile: true,
			displayOptions: { sortMode: 'recent' },
			onEnterMultiSelect,
		});
		await tick();
		const { row0 } = installTouchGeometry();

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		vi.advanceTimersByTime(370);
		await tick();

		expect(onEnterMultiSelect).toHaveBeenCalledExactlyOnceWith('chat-0');
		await fireEvent.touchEnd(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, 44)],
		});
	});

	it('leaves long press selection to the menu outside the mobile layout', async () => {
		vi.useFakeTimers();
		const onEnterMultiSelect = vi.fn();

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			displayOptions: { sortMode: 'recent' },
			onEnterMultiSelect,
		});
		await tick();
		const { row0 } = installTouchGeometry();

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		vi.advanceTimersByTime(370);
		await fireEvent.touchEnd(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, 44)],
		});

		expect(onEnterMultiSelect).not.toHaveBeenCalled();
	});

	it('ignores a long press while multi-select is already active', async () => {
		vi.useFakeTimers();
		const onEnterMultiSelect = vi.fn();

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			isMobile: true,
			isMultiSelectMode: true,
			onEnterMultiSelect,
		});
		await tick();
		const { row0 } = installTouchGeometry();

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		vi.advanceTimersByTime(370);
		await fireEvent.touchEnd(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, 44)],
		});

		expect(onEnterMultiSelect).not.toHaveBeenCalled();
	});

	it('keeps the dragged row in place while previewing a touch move', async () => {
		vi.useFakeTimers();
		const chats = Array.from({ length: 20 }, (_, index) => makeChat(index));

		render(SidebarChatListHost, {
			chats,
			isMobile: true,
		});
		await tick();

		const viewport = screen.getByTestId('sidebar-list-viewport');
		const row0 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]');
		const row1 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-1"]');
		if (!row0 || !row1) throw new Error('expected source and target rows to be rendered');

		vi.spyOn(viewport, 'getBoundingClientRect').mockReturnValue(
			rect({ left: 0, top: 0, width: 320, height: 640 }),
		);
		vi.spyOn(row0, 'getBoundingClientRect').mockReturnValue(
			rect({ left: 0, top: 0, width: 320, height: rowHeight }),
		);
		vi.spyOn(row1, 'getBoundingClientRect').mockReturnValue(
			rect({ left: 0, top: rowHeight, width: 320, height: rowHeight }),
		);
		vi.spyOn(document, 'elementFromPoint').mockReturnValue(row1);

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		vi.advanceTimersByTime(370);
		await tick();
		await fireEvent.touchMove(window, {
			touches: [touchAt(1, 20, 150)],
			changedTouches: [touchAt(1, 20, 150)],
		});
		await tick();

		expect(
			[...document.querySelectorAll<HTMLElement>('[data-sidebar-virtual-row]')]
				.slice(0, 2)
				.map((row) => row.dataset.sidebarVirtualRow),
		).toEqual(['chat-0', 'chat-1']);
		expect(document.querySelector('[data-sidebar-virtual-row="chat-0"]')).toBe(row0);
		expect(row0.isConnected).toBe(true);

		await fireEvent.touchCancel(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, 150)],
		});
	});

	it('drags a chat toward workspace windows without reordering under recent sort', async () => {
		const rowHeight = DESKTOP_CHAT_ROW_HEIGHT;
		vi.useFakeTimers();
		const persist = vi.fn();
		const workspaceDragEnd = vi.fn();
		const registered = {
			reorder: null as SidebarOrderController | null,
			windowDnd: null as WorkspaceWindowDndController | null,
		};

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'recent',
			},
			onRegisterReorder: (value) => (registered.reorder = value),
			onRegisterWindowDnd: (value) => (registered.windowDnd = value),
			onPersistReorder: persist,
			onWorkspaceDragEnd: workspaceDragEnd,
		});
		await tick();

		const row0 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]');
		const row1 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-1"]');
		if (!row0 || !row1) throw new Error('expected source and target rows to be rendered');
		expect(row0.dataset.sidebarDragDisabled).toBeUndefined();
		const dataTransfer = new DataTransfer();

		await fireEvent.dragStart(row0, { clientX: 20, clientY: 44, dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();

		expect(row0.className).toContain('opacity-45');
		expect(registered.reorder?.activeList).toBeNull();
		expect(registered.windowDnd?.payload).toEqual({
			kind: 'chat',
			chatId: 'chat-0',
			source: 'chat-list',
		});

		await fireEvent.drop(row1, { clientX: 20, clientY: rowHeight + 44, dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();

		expect(persist).not.toHaveBeenCalled();
		expect(workspaceDragEnd).toHaveBeenCalledWith('chat-0');
		expect(registered.windowDnd?.payload).toBeNull();
	});

	it('keeps a recent-sort workspace drag alive when virtualization unmounts its source', async () => {
		const rowHeight = DESKTOP_CHAT_ROW_HEIGHT;
		vi.useFakeTimers();
		const persist = vi.fn();
		const workspaceDragEnd = vi.fn();
		const registered = {
			reorder: null as SidebarOrderController | null,
			windowDnd: null as WorkspaceWindowDndController | null,
		};

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(500),
			displayOptions: {
				groupingFields: [],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'recent',
			},
			onRegisterReorder: (value) => (registered.reorder = value),
			onRegisterWindowDnd: (value) => (registered.windowDnd = value),
			onPersistReorder: persist,
			onWorkspaceDragEnd: workspaceDragEnd,
		});
		await tick();

		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		const row0 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]');
		if (!row0) throw new Error('expected source row to be rendered');
		const dataTransfer = new DataTransfer();

		await fireEvent.dragStart(row0, { clientX: 20, clientY: 44, dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();
		expect(registered.windowDnd?.payload?.kind).toBe('chat');
		expect(
			registered.windowDnd?.payload?.kind === 'chat' && registered.windowDnd.payload.chatId,
		).toBe('chat-0');

		viewport.scrollTop = rowHeight * 120;
		await fireEvent.scroll(viewport);
		await tick();

		expect(row0.isConnected).toBe(false);
		expect(workspaceDragEnd).not.toHaveBeenCalled();
		expect(registered.windowDnd?.payload?.kind).toBe('chat');

		await fireEvent.drop(window, { dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();

		expect(workspaceDragEnd).toHaveBeenCalledWith('chat-0');
		expect(persist).not.toHaveBeenCalled();
	});

	it('keeps a native drag when virtualization unmounts its source', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();
		const workspaceDragEnd = vi.fn();
		const registered = { reorder: null as SidebarOrderController | null };

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(500),
			onRegisterReorder: (value) => (registered.reorder = value),
			onPersistReorder: persist,
			onWorkspaceDragEnd: workspaceDragEnd,
		});
		await tick();

		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		const row0 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]');
		if (!row0) throw new Error('expected source row to be rendered');
		const dataTransfer = new DataTransfer();

		await fireEvent.dragStart(row0, { clientX: 20, clientY: 44, dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();
		expect(row0.className).toContain('opacity-45');
		expect(registered.reorder?.activeList).toBe('normal');

		viewport.scrollTop = rowHeight * 120;
		await fireEvent.scroll(viewport);
		await tick();

		expect(row0.isConnected).toBe(false);
		expect(registered.reorder?.activeList).toBe('normal');
		expect(workspaceDragEnd).not.toHaveBeenCalled();
		expect(persist).not.toHaveBeenCalled();

		await fireEvent.drop(window, { dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();
		expect(registered.reorder?.activeList).toBeNull();
	});

	it('cancels an active native drag when the row presentation changes', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();
		const workspaceDragEnd = vi.fn();
		const registered = {
			reorder: null as SidebarOrderController | null,
			windowDnd: null as WorkspaceWindowDndController | null,
		};
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			onRegisterReorder: (value) => (registered.reorder = value),
			onRegisterWindowDnd: (value) => (registered.windowDnd = value),
			onPersistReorder: persist,
			onWorkspaceDragEnd: workspaceDragEnd,
		});
		await tick();
		const row2 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-2"]');
		if (!row2) throw new Error('expected source row to be rendered');
		const dataTransfer = new DataTransfer();
		await fireEvent.dragStart(row2, { clientX: 20, clientY: rowHeight * 2 + 44, dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();
		expect(registered.reorder?.activeChatId).toBe('chat-2');
		expect(row2.className).toContain('opacity-45');

		await view.rerender({
			rows: makeRows(20).filter((row) => row.chat.id !== 'chat-5'),
		});
		await tick();

		expect(registered.reorder?.activeChatId).toBeNull();
		await fireEvent.drop(window, { dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();
		expect(persist).not.toHaveBeenCalled();
		expect(workspaceDragEnd).toHaveBeenCalledWith('chat-2');
		expect(registered.windowDnd?.payload).toBeNull();
	});

	it('cancels a native reorder preview when the grouping presentation changes', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();
		const registered = { reorder: null as SidebarOrderController | null };
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			onRegisterReorder: (value) => (registered.reorder = value),
			onPersistReorder: persist,
		});
		await tick();
		const row2 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-2"]');
		if (!row2) throw new Error('expected source row to be rendered');
		const dataTransfer = new DataTransfer();
		await fireEvent.dragStart(row2, { clientX: 20, clientY: rowHeight * 2 + 44, dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();
		expect(registered.reorder?.activeChatId).toBe('chat-2');

		await view.rerender({ displayOptions: { nestDelegatedChats: true } });
		await tick();

		expect(registered.reorder?.activeChatId).toBeNull();
		expect(row2.className).toContain('opacity-45');
		await fireEvent.dragEnd(row2, { dataTransfer });
		vi.advanceTimersByTime(17);
		expect(persist).not.toHaveBeenCalled();
	});

	it.each(['multi-select', 'derived sort'] as const)(
		'ends a native reorder preview but keeps the workspace drag when %s starts',
		async (change) => {
			vi.useFakeTimers();
			const persist = vi.fn();
			const workspaceDragEnd = vi.fn();
			const registered = {
				reorder: null as SidebarOrderController | null,
				windowDnd: null as WorkspaceWindowDndController | null,
			};
			const view = render(SidebarVirtualSortableChatListHost, {
				rows: makeRows(20),
				onRegisterReorder: (value) => (registered.reorder = value),
				onRegisterWindowDnd: (value) => (registered.windowDnd = value),
				onPersistReorder: persist,
				onWorkspaceDragEnd: workspaceDragEnd,
			});
			await tick();
			const row2 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-2"]');
			if (!row2) throw new Error('expected source row to be rendered');
			const dataTransfer = new DataTransfer();
			await fireEvent.dragStart(row2, { clientX: 20, clientY: rowHeight * 2 + 44, dataTransfer });
			vi.advanceTimersByTime(17);
			await tick();
			expect(registered.reorder?.activeChatId).toBe('chat-2');

			await view.rerender(
				change === 'multi-select'
					? { isMultiSelectMode: true }
					: { displayOptions: { sortMode: 'recent' } },
			);
			await tick();

			expect(registered.reorder?.activeChatId).toBeNull();
			expect(row2.className).toContain('opacity-45');
			expect(registered.windowDnd?.payload?.kind).toBe('chat');
			await fireEvent.drop(window, { dataTransfer });
			vi.advanceTimersByTime(17);
			await tick();
			expect(persist).not.toHaveBeenCalled();
			expect(workspaceDragEnd).toHaveBeenCalledExactlyOnceWith('chat-2');
			expect(registered.windowDnd?.payload).toBeNull();
		},
	);

	it('cancels the reorder and releases workspace ownership when unmounted during a native drag', async () => {
		vi.useFakeTimers();
		const workspaceDragEnd = vi.fn();
		const registered = {
			reorder: null as SidebarOrderController | null,
			windowDnd: null as WorkspaceWindowDndController | null,
		};
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			onRegisterReorder: (value) => (registered.reorder = value),
			onRegisterWindowDnd: (value) => (registered.windowDnd = value),
			onWorkspaceDragEnd: workspaceDragEnd,
		});
		await tick();
		const row0 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]');
		if (!row0) throw new Error('expected source row to be rendered');
		const dataTransfer = new DataTransfer();
		await fireEvent.dragStart(row0, { clientX: 20, clientY: 44, dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();
		expect(registered.reorder?.activeChatId).toBe('chat-0');

		view.unmount();

		expect(registered.reorder?.activeChatId).toBeNull();
		expect(workspaceDragEnd).toHaveBeenCalledExactlyOnceWith('chat-0');
		await fireEvent.dragEnd(document.body, { dataTransfer });
	});

	it('cancels an active touch drag when the row presentation changes', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			isMobile: true,
			onPersistReorder: persist,
		});
		await tick();
		const row2 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-2"]');
		if (!row2) throw new Error('expected source row to be rendered');
		await fireEvent.touchStart(row2, {
			touches: [touchAt(1, 20, rowHeight * 2 + 44)],
			changedTouches: [touchAt(1, 20, rowHeight * 2 + 44)],
		});
		vi.advanceTimersByTime(370);
		await tick();
		expect(row2.className).toContain('opacity-45');
		expect(document.body.style.getPropertyValue('user-select')).toBe('none');

		await view.rerender({
			rows: makeRows(20).filter((row) => row.chat.id !== 'chat-5'),
		});
		await tick();

		expect(document.querySelector('.opacity-45')).toBeNull();
		expect(document.body.style.getPropertyValue('user-select')).toBe('');
		await fireEvent.touchEnd(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, rowHeight * 2 + 44)],
		});
		await tick();
		expect(persist).not.toHaveBeenCalled();
	});

	it('keeps a touch drop preview when an unrelated chat changes during the drag', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			isMobile: true,
			onPersistReorder: persist,
		});
		await tick();
		const { row0 } = installTouchGeometry();
		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, rowHeight / 2)],
			changedTouches: [touchAt(1, 20, rowHeight / 2)],
		});
		vi.advanceTimersByTime(370);
		await tick();
		const move = touchAt(1, 20, rowHeight * 1.75);
		await fireEvent.touchMove(window, { touches: [move], changedTouches: [move] });
		await tick();
		expect(document.querySelector('[data-sidebar-branch-drop-indicator]')).not.toBeNull();

		await view.rerender({
			rows: makeRows(20).map((row, index) =>
				index === 5 ? { ...row, chat: { ...row.chat, title: 'Renamed peer' } } : row,
			),
		});
		await tick();

		expect(document.querySelector('[data-sidebar-branch-drop-indicator]')).not.toBeNull();
		await fireEvent.touchEnd(window, { touches: [], changedTouches: [move] });
		await tick();
		expect(persist).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({
				chatId: 'chat-0',
				placement: { kind: 'relative', referenceChatId: 'chat-1', position: 'after' },
			}),
		);
	});

	it('ignores a touch start while another chat owns a native drag', async () => {
		vi.useFakeTimers();
		const workspaceDragEnd = vi.fn();
		const registered = { reorder: null as SidebarOrderController | null };

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(500),
			onRegisterReorder: (value) => (registered.reorder = value),
			onWorkspaceDragEnd: workspaceDragEnd,
		});
		await tick();

		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		const row0 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]');
		const row5 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-5"]');
		if (!row0 || !row5) throw new Error('expected native and touch source rows to be rendered');
		const dataTransfer = new DataTransfer();

		await fireEvent.dragStart(row5, { clientX: 20, clientY: rowHeight * 5 + 44, dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();
		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		expect(document.body.style.getPropertyValue('user-select')).toBe('');

		viewport.scrollTop = rowHeight * 10;
		await fireEvent.scroll(viewport);
		await tick();

		expect(row0.isConnected).toBe(false);
		expect(row5.isConnected).toBe(true);
		expect(row5.className).toContain('opacity-45');
		expect(registered.reorder?.activeList).toBe('normal');
		expect(workspaceDragEnd).not.toHaveBeenCalled();

		await fireEvent.dragEnd(row5, { dataTransfer });
	});

	it('cancels a pending touch gesture before starting a native drag', async () => {
		vi.useFakeTimers();
		const registered = { reorder: null as SidebarOrderController | null };

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			onRegisterReorder: (value) => (registered.reorder = value),
		});
		await tick();

		const row0 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]');
		const row5 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-5"]');
		if (!row0 || !row5) throw new Error('expected native and touch source rows to be rendered');

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		expect(document.body.style.getPropertyValue('user-select')).toBe('none');

		const dataTransfer = new DataTransfer();
		await fireEvent.dragStart(row5, { clientX: 20, clientY: rowHeight * 5 + 44, dataTransfer });
		vi.advanceTimersByTime(370);
		await tick();

		expect(document.body.style.getPropertyValue('user-select')).toBe('');
		expect(row5.className).toContain('opacity-45');
		expect(registered.reorder?.activeChatId).toBe('chat-5');

		await fireEvent.dragEnd(row5, { dataTransfer });
	});

	it('keeps an active touch drag when virtualization unmounts its source', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(500),
			isMobile: true,
			onPersistReorder: persist,
		});
		await tick();

		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		const row0 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]');
		if (!row0) throw new Error('expected source row to be rendered');

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		vi.advanceTimersByTime(370);
		await tick();

		expect(row0.className).toContain('opacity-45');
		expect(document.body.style.getPropertyValue('user-select')).toBe('none');

		viewport.scrollTop = rowHeight * 120;
		await fireEvent.scroll(viewport);
		await tick();

		expect(row0.isConnected).toBe(false);
		expect(document.querySelector('.opacity-45')).toBeNull();
		expect(document.body.style.getPropertyValue('user-select')).toBe('none');
		await fireEvent.touchCancel(window);
		expect(document.body.style.getPropertyValue('user-select')).toBe('');
		expect(document.documentElement.style.getPropertyValue('user-select')).toBe('');
		expect(persist).not.toHaveBeenCalled();
	});

	it('cancels a pending touch drag when virtualization unmounts its source', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(500),
			isMobile: true,
			onPersistReorder: persist,
		});
		await tick();

		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		const row0 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]');
		if (!row0) throw new Error('expected source row to be rendered');

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		expect(document.body.style.getPropertyValue('user-select')).toBe('none');

		viewport.scrollTop = rowHeight * 120;
		await fireEvent.scroll(viewport);
		await tick();

		expect(row0.isConnected).toBe(false);
		expect(document.body.style.getPropertyValue('user-select')).toBe('');
		vi.advanceTimersByTime(370);
		await tick();
		expect(document.querySelector('.opacity-45')).toBeNull();
		expect(persist).not.toHaveBeenCalled();
	});

	it('keeps an active touch drag when virtualization unmounts another row', async () => {
		vi.useFakeTimers();

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(500),
			isMobile: true,
		});
		await tick();

		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		const row0 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]');
		const row5 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-5"]');
		if (!row0 || !row5) throw new Error('expected source and unrelated rows to be rendered');

		await fireEvent.touchStart(row5, {
			touches: [touchAt(1, 20, rowHeight * 5 + 44)],
			changedTouches: [touchAt(1, 20, rowHeight * 5 + 44)],
		});
		vi.advanceTimersByTime(370);
		await tick();

		viewport.scrollTop = rowHeight * 10;
		await fireEvent.scroll(viewport);
		await tick();

		expect(row0.isConnected).toBe(false);
		expect(row5.isConnected).toBe(true);
		expect(row5.className).toContain('opacity-45');
		expect(document.body.style.getPropertyValue('user-select')).toBe('none');

		await fireEvent.touchCancel(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, rowHeight * 5 + 44)],
		});
		await tick();

		expect(document.body.style.getPropertyValue('user-select')).toBe('');
	});

	it('preserves the viewport when applying and rolling back a touch drop', async () => {
		vi.useFakeTimers();
		const onQuickMove = vi.fn();
		const chats = Array.from({ length: 20 }, (_, index) => makeChat(index));

		render(SidebarChatListHost, {
			chats,
			isMobile: true,
			onQuickMove,
		});
		await tick();

		const viewport = screen.getByTestId('sidebar-list-viewport');
		const row0 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]');
		const row2 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-2"]');
		if (!row0 || !row2) throw new Error('expected test rows to be rendered');

		vi.spyOn(viewport, 'getBoundingClientRect').mockReturnValue(
			rect({ left: 0, top: 0, width: 320, height: 640 }),
		);
		vi.spyOn(row2, 'getBoundingClientRect').mockReturnValue(
			rect({ left: 0, top: rowHeight * 2, width: 320, height: rowHeight }),
		);

		vi.spyOn(document, 'elementFromPoint').mockReturnValue(row2);

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		vi.advanceTimersByTime(370);
		await tick();

		const targetY = rowHeight * 2 + rowHeight * 0.75;
		await fireEvent.touchMove(window, {
			touches: [touchAt(1, 20, targetY)],
			changedTouches: [touchAt(1, 20, targetY)],
		});
		await tick();

		const firstRow = () => document.querySelector('[data-sidebar-virtual-row]');
		expect(firstRow()).toBe(row0);
		await fireEvent.touchEnd(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, targetY)],
		});
		await tick();

		expect(firstRow()?.getAttribute('data-sidebar-virtual-row')).toBe('chat-1');
		expect(viewport.scrollTop).toBe(0);
		expect(onQuickMove).toHaveBeenCalledTimes(1);
		const [list, chatId, placement, , reject] = onQuickMove.mock.calls[0];
		expect([list, chatId, placement]).toEqual([
			'normal',
			'chat-0',
			{ kind: 'relative', referenceChatId: 'chat-2', position: 'after' },
		]);
		reject({ errorCode: 'VALIDATION_FAILED' });
		await waitFor(() => expect(firstRow()).toBe(row0));
		expect(viewport.scrollTop).toBe(0);
	});

	it('does not persist touch drags across project scopes', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();
		const rows = [
			makeScopedRow(0, '/tmp/project-a', ['chat-0']),
			makeScopedRow(1, '/tmp/project-b', ['chat-1']),
		];

		render(SidebarVirtualSortableChatListHost, {
			rows,
			isMobile: true,
			displayOptions: {
				groupingFields: [{ field: 'project' as const, enabled: true }],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
			onPersistReorder: persist,
		});
		await tick();
		const { row0 } = installTouchGeometry();

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		vi.advanceTimersByTime(370);
		await tick();
		await fireEvent.touchMove(window, {
			touches: [touchAt(1, 20, 150)],
			changedTouches: [touchAt(1, 20, 150)],
		});
		await tick();
		await fireEvent.touchEnd(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, 150)],
		});
		await tick();

		expect(persist).not.toHaveBeenCalled();
	});

	it('does not reuse the last touch drop target over a mounted project header', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();
		const rows: SidebarVirtualRow[] = [
			makeScopedRow(0, '/tmp/project-a', ['chat-0', 'chat-1']),
			makeScopedRow(1, '/tmp/project-a', ['chat-0', 'chat-1']),
			makeProjectHeader('/tmp/project-b', 1),
			makeScopedRow(2, '/tmp/project-b', ['chat-2']),
		];

		render(SidebarVirtualSortableChatListHost, {
			rows,
			isMobile: true,
			displayOptions: {
				groupingFields: [{ field: 'project' as const, enabled: true }],
				nestDelegatedChats: false,
				groupNestedProjectPaths: false,
				chatItemLayout: 'detailed',
				sortMode: 'manual',
			},
			onPersistReorder: persist,
		});
		await tick();

		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		const row0 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-0"]');
		const row1 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-1"]');
		const header = document.querySelector<HTMLElement>(
			'[data-sidebar-project-header="/tmp/project-b"]',
		);
		if (!row0 || !row1 || !header) throw new Error('expected rows and project header');

		vi.spyOn(viewport, 'getBoundingClientRect').mockReturnValue(
			rect({ left: 0, top: 0, width: 320, height: 640 }),
		);
		vi.spyOn(row0, 'getBoundingClientRect').mockReturnValue(
			rect({ left: 0, top: 0, width: 320, height: rowHeight }),
		);
		vi.spyOn(row1, 'getBoundingClientRect').mockReturnValue(
			rect({ left: 0, top: rowHeight, width: 320, height: rowHeight }),
		);
		vi.spyOn(document, 'elementFromPoint').mockImplementation((_, y) => {
			if (y >= rowHeight * 2 && y < rowHeight * 2 + PROJECT_HEADER_ROW_HEIGHT) return header;
			return y >= rowHeight ? row1 : row0;
		});

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		vi.advanceTimersByTime(370);
		await tick();
		await fireEvent.touchMove(window, {
			touches: [touchAt(1, 20, 150)],
			changedTouches: [touchAt(1, 20, 150)],
		});
		await tick();
		await fireEvent.touchEnd(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, rowHeight * 2 + PROJECT_HEADER_ROW_HEIGHT / 2)],
		});
		await tick();

		expect(persist).not.toHaveBeenCalled();
	});

	it('does not persist when a touch drag returns to the original adjacent slot', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();
		let dnd!: WorkspaceWindowDndController;

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			isMobile: true,
			onPersistReorder: persist,
			onRegisterWindowDnd: (value) => (dnd = value),
		});
		await tick();
		const { row0 } = installTouchGeometry();

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, rowHeight / 2)],
			changedTouches: [touchAt(1, 20, rowHeight / 2)],
		});
		vi.advanceTimersByTime(370);
		await tick();
		await fireEvent.touchMove(window, {
			touches: [touchAt(1, 20, rowHeight * 1.75)],
			changedTouches: [touchAt(1, 20, rowHeight * 1.75)],
		});
		await tick();
		expect(dnd.payload).toBeNull();
		expect(document.querySelector('[data-sidebar-branch-drop-indicator]')).not.toBeNull();
		await fireEvent.touchMove(window, {
			touches: [touchAt(1, 20, rowHeight + 4)],
			changedTouches: [touchAt(1, 20, rowHeight + 4)],
		});
		await tick();
		expect(document.querySelector('[data-sidebar-branch-drop-indicator]')).toBeNull();
		await fireEvent.touchEnd(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, rowHeight + 4)],
		});
		await tick();

		expect(persist).not.toHaveBeenCalled();
	});

	it('does not reuse the last touch drop target when dropping over the dragged row', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			isMobile: true,
			onPersistReorder: persist,
		});
		await tick();
		const { row0 } = installTouchGeometry();

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		vi.advanceTimersByTime(370);
		await tick();
		await fireEvent.touchMove(window, {
			touches: [touchAt(1, 20, 150)],
			changedTouches: [touchAt(1, 20, 150)],
		});
		await tick();
		await fireEvent.touchMove(window, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		await tick();
		await fireEvent.touchEnd(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, 44)],
		});
		await tick();

		expect(persist).not.toHaveBeenCalled();
	});

	it('suppresses document text selection while a touch long press is pending', async () => {
		vi.useFakeTimers();
		const setBodyStyleProperty = vi.spyOn(document.body.style, 'setProperty');
		const removeBodyStyleProperty = vi.spyOn(document.body.style, 'removeProperty');

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			isMobile: true,
		});
		await tick();
		const { row0 } = installTouchGeometry();

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		expect(document.body.style.getPropertyValue('user-select')).toBe('none');
		expect(document.documentElement.style.getPropertyValue('user-select')).toBe('none');
		expect(setBodyStyleProperty).toHaveBeenCalledWith('-webkit-user-select', 'none');
		expect(setBodyStyleProperty).toHaveBeenCalledWith('-webkit-touch-callout', 'none');
		expect(row0.className).toContain('select-none');

		await fireEvent.touchMove(window, {
			touches: [touchAt(1, 20, 61)],
			changedTouches: [touchAt(1, 20, 61)],
		});
		await tick();

		expect(document.body.style.getPropertyValue('user-select')).toBe('');
		expect(document.documentElement.style.getPropertyValue('user-select')).toBe('');
		expect(removeBodyStyleProperty).toHaveBeenCalledWith('-webkit-user-select');
		expect(removeBodyStyleProperty).toHaveBeenCalledWith('-webkit-touch-callout');
	});

	it('releases the touch gesture when the active source leaves the projection', async () => {
		vi.useFakeTimers();
		const rows = makeRows(20);
		const view = render(SidebarVirtualSortableChatListHost, { rows, isMobile: true });
		await tick();
		const { row0 } = installTouchGeometry();
		const contacts = [touchAt(1, 20, 44)];
		await fireEvent.touchStart(row0, { touches: contacts, changedTouches: contacts });
		vi.advanceTimersByTime(370);
		await tick();
		expect(document.body.style.userSelect).toBe('none');
		await view.rerender({ rows: rows.slice(1) });
		expect(row0.isConnected).toBe(false);
		expect(document.body.style.userSelect).toBe('');
		expect(await fireEvent.touchMove(window, { touches: contacts, changedTouches: contacts })).toBe(
			true,
		);
	});

	it('clears existing text selection when a touch long press drag activates', async () => {
		vi.useFakeTimers();
		const selection = window.getSelection();
		if (!selection) throw new Error('expected selection API');
		const clearSelection = vi.spyOn(selection, 'removeAllRanges');

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			isMobile: true,
		});
		await tick();
		const { row0 } = installTouchGeometry();

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		vi.advanceTimersByTime(370);
		await tick();

		expect(clearSelection).toHaveBeenCalled();
		await fireEvent.touchCancel(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, 44)],
		});
	});

	it('allows normal scroll gestures before the touch long press threshold', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();

		render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			isMobile: true,
			onPersistReorder: persist,
		});
		await tick();
		const { row0 } = installTouchGeometry();

		await fireEvent.touchStart(row0, {
			touches: [touchAt(1, 20, 44)],
			changedTouches: [touchAt(1, 20, 44)],
		});
		await fireEvent.touchMove(window, {
			touches: [touchAt(1, 20, 61)],
			changedTouches: [touchAt(1, 20, 61)],
		});
		vi.advanceTimersByTime(400);
		await fireEvent.touchEnd(window, {
			touches: [],
			changedTouches: [touchAt(1, 20, 61)],
		});
		await tick();

		expect(persist).not.toHaveBeenCalled();
	});

	it('uses virtual rendering for large normal chat lists', () => {
		render(SidebarChatListHost, {
			chats: Array.from({ length: 120 }, (_, index) => makeChat(index)),
		});

		expect(document.querySelector('[data-sidebar-virtual-list]')).toBeTruthy();
		expect(document.querySelectorAll('[data-sidebar-virtual-row]').length).toBeLessThan(40);
		expect(screen.getByText('Chat 0')).toBeTruthy();
		expect(screen.queryByText('Chat 119')).toBeNull();
	});

	it.each(['plain', 'context', 'cycle'] as const)(
		'moves to the nearest reachable menu position across %s siblings',
		async (kind) => {
			for (const direction of ['up', 'down'] as const) {
				let chats = [chat('a'), chat('b')];
				let position: 'before' | 'after' = direction === 'up' ? 'before' : 'after';
				let expected = ['b', 'a'];
				if (kind !== 'plain') {
					chats = [
						chat('a'),
						kind === 'context' ? chat('x') : delegated('x', 'y'),
						delegated('y', 'x'),
						chat('b'),
					];
					position = direction === 'up' ? 'after' : 'before';
					expected = direction === 'up' ? ['a', 'b', 'x', 'y'] : ['x', 'y', 'a', 'b'];
				}
				const onQuickMove = vi.fn();
				const view = render(SidebarChatListHost, {
					chats,
					filteredChats: kind === 'context' ? chats.filter((chat) => chat.id !== 'x') : chats,
					searchFilter: kind === 'context' ? 'matching' : '',
					displayOptions: { nestDelegatedChats: true },
					onQuickMove,
				});
				const source = direction === 'up' ? 'b' : 'a';
				const target = direction === 'up' ? 'a' : 'b';
				const row = document.querySelector<HTMLElement>(`[data-sidebar-virtual-row="${source}"]`)!;
				await fireEvent.click(
					row.querySelector<HTMLButtonElement>('button[aria-label="Chat actions"]')!,
				);
				await fireEvent.click(await screen.findByRole('menuitem', { name: `Move ${direction}` }));
				expect(onQuickMove).toHaveBeenCalledExactlyOnceWith(
					'normal',
					source,
					{ kind: 'relative', referenceChatId: target, position },
					expect.any(Function),
					expect.any(Function),
				);
				await waitFor(() =>
					expect(
						[...document.querySelectorAll('[data-sidebar-virtual-row]')].map((row) =>
							row.getAttribute('data-sidebar-virtual-row'),
						),
					).toEqual(expected),
				);
				view.unmount();
			}
		},
	);

	it.each(['single-line', 'compact', 'detailed'] as const)(
		'decorates delegation without changing standalone markup or row sizes in %s layout',
		async (layout) => {
			const chats = [chat('plain'), chat('parent'), delegated('child', 'parent')];
			const view = render(SidebarChatListHost, {
				chats,
				displayOptions: { chatItemLayout: layout, nestDelegatedChats: false },
			});
			const plain = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="plain"]')!;
			const content = plain.querySelector('.chat-item-root')!;
			const markup = content.outerHTML;
			const height = plain.parentElement!.style.height;
			expect(document.querySelector('[data-sidebar-tree-guides]')).toBeNull();
			expect(document.querySelector('[data-sidebar-delegation-arrow]')).toBeNull();
			await view.rerender({
				chats,
				displayOptions: { chatItemLayout: layout, nestDelegatedChats: true },
			});
			expect(content.isConnected).toBe(true);
			expect(content.outerHTML).toBe(markup);
			expect(plain.parentElement!.style.height).toBe(height);
			expect(plain.parentElement!.querySelector('[data-sidebar-tree-guides]')).toBeNull();
			expect(plain.querySelector('[data-sidebar-delegation-arrow]')).toBeNull();
			const child = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="child"]')!;
			expect(child.parentElement!.style.height).toBe(height);
			expect(child.querySelector<HTMLElement>('.chat-item-root button')!.style.paddingLeft).toBe(
				layout === 'single-line' ? '24px' : '12px',
			);
			if (layout === 'single-line') {
				const overlay = child.parentElement!.querySelector('[data-sidebar-tree-guides]')!;
				expect(overlay.getAttribute('aria-hidden')).toBe('true');
				expect(overlay.classList.contains('pointer-events-none')).toBe(true);
				expect(
					overlay.querySelector<HTMLElement>('[data-sidebar-tree-incoming="end"]')!.style.height,
				).toBe('21px');
				expect(overlay.querySelector<HTMLElement>('[data-sidebar-tree-arm]')!.style.height).toBe(
					'21px',
				);
				expect(child.querySelector('[data-sidebar-delegation-arrow]')).toBeNull();
			} else {
				expect(document.querySelector('[data-sidebar-tree-guides]')).toBeNull();
				const arrow = child.querySelector('[data-sidebar-delegation-arrow]')!;
				expect(arrow.textContent).toBe('\u21b3');
				expect(arrow.getAttribute('aria-hidden')).toBe('true');
				expect(arrow.classList.contains('pointer-events-none')).toBe(true);
				expect(arrow.closest('[data-slot="chat-summary-header"]')).not.toBeNull();
				expect(arrow.parentElement!.firstElementChild).toBe(arrow);
			}
			await view.rerender({
				chats,
				displayOptions: { chatItemLayout: layout, nestDelegatedChats: false },
			});
			expect(document.querySelector('[data-sidebar-tree-guides]')).toBeNull();
			expect(document.querySelector('[data-sidebar-delegation-arrow]')).toBeNull();
			expect(content.isConnected).toBe(true);
			expect(content.outerHTML).toBe(markup);
		},
	);

	it.each(['compact', 'detailed'] as const)(
		'uses display depth for %s separators and structural depth for branch drops',
		async (layout) => {
			vi.useFakeTimers();
			render(SidebarChatListHost, {
				chats: [chat('parent'), delegated('child', 'parent'), chat('middle'), chat('peer')],
				isMobile: true,
				displayOptions: { chatItemLayout: layout, nestDelegatedChats: true },
			});
			const parent = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="parent"]')!;
			const child = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="child"]')!;
			const peer = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="peer"]')!;
			expect(
				document.querySelector<HTMLElement>('[data-sidebar-virtual-list-separator="chat:child"]')!
					.style.left,
			).toBe('12px');
			vi.spyOn(document, 'elementFromPoint').mockReturnValue(parent);
			await fireEvent.touchStart(peer, {
				touches: [touchAt(1, 20, 44)],
				changedTouches: [touchAt(1, 20, 44)],
			});
			vi.advanceTimersByTime(370);
			await tick();
			await fireEvent.touchMove(window, {
				touches: [touchAt(1, 20, 80)],
				changedTouches: [touchAt(1, 20, 80)],
			});
			vi.advanceTimersByTime(17);
			await tick();
			const indicator = document.querySelector('[data-sidebar-branch-drop-indicator]')!;
			expect(indicator).not.toBeNull();
			expect(indicator.parentElement).toBe(child.closest('[data-sidebar-virtual-item]'));
			expect(indicator.classList.contains('bottom-0')).toBe(true);
			await fireEvent.touchCancel(window, { touches: [], changedTouches: [touchAt(1, 20, 80)] });
		},
	);

	it.each(['compact', 'detailed'] as const)(
		'prefixes %s titles by delegation depth, not grouping depth',
		(layout) => {
			render(SidebarChatListHost, {
				chats: [
					chat('parent'),
					delegated('child', 'parent', { projectPath: '/other' }),
					delegated('grandchild', 'child', { projectPath: '/other' }),
				],
				displayOptions: {
					chatItemLayout: layout,
					nestDelegatedChats: true,
					groupingFields: [{ field: 'project', enabled: true }],
				},
			});
			for (const [id, prefix] of [
				['child', '\u21b3'],
				['grandchild', '\u21b3\u21b3'],
			]) {
				const row = document.querySelector(`[data-sidebar-virtual-row="${id}"]`)!;
				expect(row.querySelector('[data-sidebar-delegation-arrow]')!.textContent).toBe(prefix);
				expect(row.querySelector<HTMLElement>('.chat-item-root button')!.style.paddingLeft).toBe(
					'24px',
				);
			}
		},
	);

	it('switches delegation decoration without remounting chat content', async () => {
		const chats = [chat('parent'), delegated('child', 'parent')];
		const view = render(SidebarChatListHost, {
			chats,
			displayOptions: { nestDelegatedChats: true },
		});
		const child = document.querySelector('[data-sidebar-virtual-row="child"] .chat-item-root')!;
		for (const layout of ['compact', 'detailed', 'single-line'] as const) {
			await view.rerender({
				chats,
				displayOptions: { chatItemLayout: layout, nestDelegatedChats: true },
			});
			expect(child.isConnected).toBe(true);
			expect(document.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(
				layout === 'single-line' ? 1 : 0,
			);
			expect(document.querySelectorAll('[data-sidebar-delegation-arrow]')).toHaveLength(
				layout === 'single-line' ? 0 : 1,
			);
		}
	});

	it('retains tree continuations when parents are unmounted by virtualization', async () => {
		const chats = [
			chat('root'),
			delegated('parent', 'root'),
			...Array.from({ length: 500 }, (_, index) => delegated(`child-${index}`, 'parent')),
			delegated('tail', 'root'),
		];
		const rows = buildSidebarRowModel(projectionInput(chats)).rows;
		render(SidebarVirtualSortableChatListHost, { rows });
		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		viewport.scrollTop = rowHeight * 250;
		await fireEvent.scroll(viewport);
		await tick();
		expect(screen.queryByText('parent')).toBeNull();
		expect(screen.queryByText('root')).toBeNull();
		const child = screen.getByText('child-249').closest('[data-sidebar-virtual-item]')!;
		expect(child.querySelector('[data-sidebar-tree-incoming="tee"]')).not.toBeNull();
		expect(child.querySelector('[data-sidebar-tree-continuation="0"]')).not.toBeNull();
		expect(document.querySelectorAll('[data-sidebar-virtual-row]').length).toBeLessThan(40);
		expect(document.querySelectorAll('[data-sidebar-tree-guides]').length).toBeLessThan(40);
	});

	it('keeps inherited delegated rows virtualized', () => {
		const chats = [
			chat('parent'),
			...Array.from({ length: 500 }, (_, index) => delegated(`child-${index}`, 'parent')),
		];
		render(SidebarChatListHost, {
			chats,
			displayOptions: {
				nestDelegatedChats: true,
				groupingFields: (['executor', 'project', 'activity', 'status'] as const).map((field) => ({
					field,
					enabled: true,
				})),
			},
		});
		expect(document.querySelectorAll('[data-sidebar-virtual-row]').length).toBeLessThan(40);
		expect(screen.getByText('child-0')).toBeTruthy();
		expect(screen.queryByText('child-499')).toBeNull();
	});

	it('keeps every non-inherited group inset inside deeply nested chat buttons', () => {
		const chats = [
			chat('parent', { createdAt: '2024-01-01', lastActivityAt: '2024-01-01' }),
			delegated('child', 'parent', {
				executorId: 'remote',
				projectPath: '/other',
				isUnread: true,
				isPinned: true,
			}),
		];
		render(SidebarChatListHost, {
			chats,
			displayOptions: {
				nestDelegatedChats: true,
				groupingFields: (['executor', 'project', 'activity', 'status'] as const).map((field) => ({
					field,
					enabled: true,
				})),
			},
		});
		const parent = document.querySelector<HTMLElement>(
			'[data-sidebar-virtual-row="parent"] .chat-item-root button',
		);
		const child = document.querySelector<HTMLElement>(
			'[data-sidebar-virtual-row="child"] .chat-item-root button',
		);
		expect(parent?.style.paddingLeft).toBe('48px');
		expect(child?.style.paddingLeft).toBe('108px');
	});

	it('uses virtual rendering for filtered chat lists', () => {
		const chats = Array.from({ length: 160 }, (_, index) => makeChat(index));
		render(SidebarChatListHost, {
			chats,
			filteredChats: chats.slice(0, 120),
			searchFilter: 'Chat',
		});

		expect(document.querySelector('[data-sidebar-virtual-list]')).toBeTruthy();
		expect(
			document.querySelector('[data-sidebar-virtual-list]')?.getAttribute('data-sidebar-filtered'),
		).toBe('true');
		expect(document.querySelectorAll('[data-sidebar-virtual-row]').length).toBeLessThan(40);
		expect(screen.getByText('Chat 0')).toBeTruthy();
		expect(screen.queryByText('Chat 119')).toBeNull();
	});

	it('uses virtual rendering for small normal chat lists', () => {
		render(SidebarChatListHost, {
			chats: Array.from({ length: 20 }, (_, index) => makeChat(index)),
		});

		expect(document.querySelector('[data-sidebar-virtual-list]')).toBeTruthy();
		expect(screen.getByText('Chat 0')).toBeTruthy();
	});
});

describe('workflow rows in the virtual sidebar list', () => {
	it.each([
		{ chatItemLayout: 'compact', selected: true },
		{ chatItemLayout: 'detailed', selected: true },
		{ chatItemLayout: 'detailed', selected: false },
	] as const)(
		'covers the separator above a highlighted workflow %o',
		({ chatItemLayout, selected }) => {
			const rowHeight = chatItemLayout === 'compact' ? COMPACT_CHAT_ROW_HEIGHT : DESKTOP_CHAT_ROW_HEIGHT;
			const run = makeWorkflowRunRow(makeSidebarRun(), {
				selected,
				isCollapsed: !selected,
				containsChat: (id) => id === 'child',
			});
			const { container } = render(SidebarVirtualSortableChatListHost, {
				rows: [...makeRows(1), run],
				selectedChatId: selected ? null : 'child',
				workflowControls: makeWorkflowControls(),
				displayOptions: { chatItemLayout },
			});
			const background = container.querySelector<HTMLElement>(
				'[data-sidebar-virtual-list-selected-background="run:run-1"]',
			);
			const item = container.querySelector<HTMLElement>(
				'[data-sidebar-virtual-item="workflow-run"]',
			)!;
			const action = item.querySelector('[data-sidebar-workflow-run="run-1"]')!;
			expect(action.getAttribute('aria-current')).toBe(selected ? 'page' : null);
			expect(background?.getAttribute('aria-hidden')).toBe('true');
			expect(background?.style.top).toBe(`${rowHeight - CHAT_ROW_SEPARATOR_SLOT_HEIGHT}px`);
			expect(background?.style.height).toBe(
				`${parseFloat(item.style.height) + CHAT_ROW_SEPARATOR_SLOT_HEIGHT}px`,
			);
		},
	);

	it('renders workflow rows only when workflow controls are provided', async () => {
		const controls = makeWorkflowControls();
		const rows: SidebarVirtualRow[] = [
			makeProjectHeader('/tmp/project', 1, ['chat-0']),
			makeWorkflowRunRow(),
			...makeRows(1),
		];
		const view = render(SidebarVirtualSortableChatListHost, {
			rows,
			workflowControls: controls,
			displayOptions: { chatItemLayout: 'single-line' },
		});
		expect(document.querySelector('[data-sidebar-project-collapse-key]')).toBeTruthy();
		expect(document.querySelector('[data-sidebar-workflow-key="run:run-1"]')).toBeTruthy();
		expect(document.querySelector('[data-sidebar-workflow-run="run-1"]')).toBeTruthy();
		expect(document.querySelector('[data-sidebar-virtual-row="chat-0"]')).toBeTruthy();
		expect(
			document.querySelector<HTMLElement>('[data-sidebar-virtual-item="workflow-run"]')?.style
				.height,
		).toBe('40px');

		await view.rerender({
			rows,
			workflowControls: controls,
			displayOptions: { chatItemLayout: 'detailed' },
		});
		expect(
			document.querySelector<HTMLElement>('[data-sidebar-virtual-item="workflow-run"]')?.style
				.height,
		).toBe('76px');

		await view.rerender({
			rows,
			workflowControls: undefined,
			displayOptions: { chatItemLayout: 'single-line' },
		});
		expect(document.querySelector('[data-sidebar-workflow-key]')).toBeNull();
		expect(document.querySelector('[data-sidebar-virtual-row="chat-0"]')).toBeTruthy();
	});

	it('does not expose chat drag, bulk or menu affordances on workflow rows', async () => {
		vi.useFakeTimers();
		const onEnterMultiSelect = vi.fn();
		const openRun = vi.fn();
		const toggle = vi.fn();
		const controls = makeWorkflowControls({ openRun, toggle });
		const registered = {
			reorder: null as SidebarOrderController | null,
			windowDnd: null as WorkspaceWindowDndController | null,
		};
		render(SidebarVirtualSortableChatListHost, {
			rows: [makeWorkflowRunRow(), ...makeRows(4)],
			workflowControls: controls,
			isMobile: true,
			isMultiSelectMode: true,
			onEnterMultiSelect,
			onRegisterReorder: (value) => (registered.reorder = value),
			onRegisterWindowDnd: (value) => (registered.windowDnd = value),
		});
		await tick();
		const runRow = document.querySelector<HTMLElement>('[data-sidebar-workflow-key="run:run-1"]');
		if (!runRow) throw new Error('expected workflow run row to be rendered');
		expect(
			runRow.closest('[data-sidebar-virtual-row]')?.getAttribute('data-sidebar-drag-disabled'),
		).toBe('true');
		expect(runRow.querySelector('[role="checkbox"]')).toBeNull();
		expect(runRow.querySelector('[data-sidebar-touch-drag-ignore]')).toBeNull();
		expect(
			document
				.querySelector('[data-sidebar-virtual-row="chat-0"]')
				?.querySelector('[role="checkbox"]'),
		).toBeTruthy();
		const runAction = runRow.querySelector<HTMLElement>('[data-sidebar-workflow-run="run-1"]');
		if (!runAction) throw new Error('expected workflow run action');
		await fireEvent.touchStart(runAction, {
			touches: [touchAt(1, 20, 20)],
			changedTouches: [touchAt(1, 20, 20)],
		});
		vi.advanceTimersByTime(370);
		await tick();
		expect(onEnterMultiSelect).not.toHaveBeenCalled();
		expect(document.querySelector('.opacity-45')).toBeNull();
		await fireEvent.touchCancel(window, { touches: [], changedTouches: [touchAt(1, 20, 20)] });
		const dataTransfer = new DataTransfer();
		await fireEvent.dragStart(runAction, { clientX: 20, clientY: 20, dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();
		expect(registered.reorder?.activeChatId).toBeNull();
		expect(registered.windowDnd?.payload).toBeNull();
		await fireEvent.click(runAction);
		expect(openRun).toHaveBeenCalledWith('run-1');
		expect(runRow.firstElementChild).toBe(runAction);
		await fireEvent.click(document.querySelector('[data-sidebar-run-menu="run-1"]')!);
		await tick();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Collapse delegated chats' }));
		expect(toggle).toHaveBeenCalledWith('run:run-1');
	});

	it.each([
		['single-line', false, 'completed', 208, 1, 1],
		['compact', false, 'running', 320, 3, 2],
		['detailed', false, 'completed', 320, 3, 2],
		['detailed', false, 'completed', 208, 3, 0],
		['single-line', true, 'completed', 272, 1, 0],
		['compact', true, 'running', 320, 3, 0],
	] as const)(
		'keeps %s linked chat actions separate from menu and badges (mobile %s, %s, %ipx)',
		async (chatItemLayout, isMobile, status, width, count, inlineCount) => {
			vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(function (
				this: HTMLElement,
			) {
				return this.hasAttribute('data-sidebar-virtual-list') || isSidebarViewport(this)
					? width
					: 0;
			});
			const run = makeSidebarRun({
				status,
				isPinned: true,
				name: 'Release checklist for a very long project name',
				attention: { ...makeSidebarRun().attention, running: Number(status === 'running') },
			});
			const openChat = vi.fn();
			const openRun = vi.fn();
			render(SidebarVirtualSortableChatListHost, {
				rows: [
					makeWorkflowRunRow(run, {
						jumpChatIds: Array.from({ length: count }, (_, i) => 'linked-' + i),
					}),
				],
				workflowControls: makeWorkflowControls({ openChat, openRun }),
				displayOptions: { chatItemLayout, showProjectPath: chatItemLayout !== 'single-line' },
				isMobile,
			});
			await tick();
			const row = document.querySelector<HTMLElement>('[data-sidebar-workflow-row]')!;
			const menu = document.querySelector<HTMLElement>('[data-sidebar-run-menu]')!;
			const jump = row.querySelector<HTMLElement>('[data-sidebar-workflow-jump-links]')!;
			const title = row.querySelector<HTMLElement>('[data-slot="sidebar-workflow-run-title"]')!;
			const time = title.querySelector<HTMLElement>('[data-slot="sidebar-chat-timestamp-badge"]');
			expect(jump.querySelectorAll('[data-sidebar-workflow-jump-chat]')).toHaveLength(inlineCount);
			expect(row.classList.contains('grid')).toBe(true);
			if (!isMobile) expect(row.className).toContain('minmax(2rem,max-content)');
			expect(jump.classList.contains('col-start-2')).toBe(true);
			expect(jump.className).not.toMatch(/hover:|focus-within:/);
			expect(title.querySelector('[data-slot="sidebar-chat-state-badge"]')).toBeTruthy();
			if (status === 'completed') {
				const slot = time?.parentElement;
				expect(slot?.getAttribute('data-slot')).toBe('sidebar-workflow-run-status-slot');
				expect(slot?.classList.contains('col-start-3')).toBe(true);
				if (!isMobile) expect(slot?.className).toContain('group-hover:opacity-0');
			} else expect(time).toBeNull();
			expect(menu.closest('.sidebar-item-menu-anchor') !== null).toBe(!isMobile);
			expect(row.querySelector('[data-sidebar-workflow-disclosure]')).toBeNull();
			expect(row.firstElementChild?.classList.contains('grid-cols-subgrid')).toBe(true);
			expect(title.classList.contains('grid-cols-subgrid')).toBe(true);
			if (inlineCount === 0)
				await fireEvent.click(jump.querySelector('[data-sidebar-workflow-jump-overflow]')!);
			await tick();
			await fireEvent.click(
				document.querySelector('[data-sidebar-workflow-jump-chat="linked-0"]')!,
			);
			expect(openChat).toHaveBeenCalledExactlyOnceWith('linked-0');
			expect(openRun).not.toHaveBeenCalled();
		},
	);
	it('shows the chat branch summary and expands from the run menu', async () => {
		const row = makeWorkflowRunRow(makeSidebarRun(), { isCollapsed: true });
		row.sortable.branch = {
			collapseKey: 'branch',
			isCollapsed: true,
			collapsible: true,
			descendants: 3,
			unread: 2,
			processing: 1,
			activity: 0,
			containsChat: () => false,
		};
		const toggle = vi.fn();
		render(SidebarVirtualSortableChatListHost, {
			rows: [row],
			workflowControls: makeWorkflowControls({ toggle }),
		});
		await tick();
		expect(document.querySelector('[data-sidebar-branch-summary]')?.getAttribute('title')).toBe(
			'3 delegated chats, 1 running, 2 unread',
		);
		await fireEvent.click(document.querySelector('[data-sidebar-run-menu="run-1"]')!);
		await tick();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Expand delegated chats' }));
		expect(toggle).toHaveBeenCalledWith(row.key);
	});
	it.each(['single-line', 'compact', 'detailed'] as const)(
		'aligns %s run titles with ordinary root chats',
		async (chatItemLayout) => {
			for (const isMobile of [false, true]) {
				const view = render(SidebarVirtualSortableChatListHost, {
					rows: [
						...makeRows(1),
						makeWorkflowRunRow(),
						makeWorkflowRunRow(makeSidebarRun({ runId: 'leaf' }), {
							key: 'run:leaf',
							collapsible: false,
						}),
					],
					workflowControls: makeWorkflowControls(),
					displayOptions: { chatItemLayout, showProjectPath: false },
					isMobile,
				});
				await tick();
				const chat = document.querySelector<HTMLElement>(
					'[data-sidebar-virtual-row="chat-0"] button[style*="padding-left"]',
				)!;
				expect(chat.style.paddingLeft).toBeTruthy();
				const trigger = document.querySelector('[data-sidebar-run-menu="run-1"]')!;
				const anchor = trigger.closest('.sidebar-item-menu-anchor');
				if (isMobile) expect(anchor).toBeNull();
				else {
					expect(anchor?.classList.contains('absolute')).toBe(true);
					expect(anchor?.className).toContain('group-hover:opacity-100');
					expect(anchor?.className).toContain('group-has-focus-visible:opacity-100');
					expect(anchor?.className).not.toContain('group-focus-within:opacity-100');
				}

				const runs = document.querySelectorAll<HTMLElement>('[data-sidebar-workflow-run]');
				expect(runs).toHaveLength(2);
				for (const run of runs) {
					expect(run.parentElement?.firstElementChild).toBe(run);
					expect(run.style.paddingLeft).toBe(chat.style.paddingLeft);
					expect(
						run.querySelector('[data-slot="sidebar-workflow-run-title"]')?.firstElementChild
							?.tagName,
					).toBe('SPAN');
				}
				view.unmount();
			}
		},
	);
	it('opens right-click menu at cursor from the run button and restores ellipsis anchor on Escape', async () => {
		const openRun = vi.fn();
		render(SidebarVirtualSortableChatListHost, {
			rows: [makeWorkflowRunRow(), ...makeRows(1)],
			workflowControls: makeWorkflowControls({ openRun }),
			displayOptions: { chatItemLayout: 'single-line' },
		});
		await tick();
		const action = document.querySelector<HTMLElement>('[data-sidebar-workflow-run="run-1"]')!;
		action.focus();
		expect(await fireEvent.contextMenu(action, { clientX: 120, clientY: 40 })).toBe(false);
		expect(openRun).not.toHaveBeenCalled();

		const menu = await screen.findByRole('menu');
		const trigger = document.querySelector<HTMLElement>('[data-sidebar-run-menu="run-1"]')!;
		const anchor = trigger.parentElement!;
		expect(anchor.style.left).toBe('120px');
		expect(anchor.style.top).toBe('40px');
		expect(anchor.classList.contains('sidebar-item-menu-anchor')).toBe(false);
		expect(trigger.getAttribute('tabindex')).toBe('-1');
		expect(within(menu).getByRole('menuitem', { name: 'Rename' })).toBeTruthy();
		expect(within(menu).queryByRole('menuitem', { name: 'Share' })).toBeNull();

		await fireEvent.keyDown(menu, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		expect(anchor.classList.contains('sidebar-item-menu-anchor')).toBe(true);
		expect(trigger.getAttribute('tabindex')).toBe('0');
		expect(trigger.querySelector('svg')).not.toBeNull();
		await waitFor(() => expect(document.activeElement).toBe(trigger));
	});

	it('gives right-click and ellipsis identical items and keeps right-click off links and mobile', async () => {
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: [
				makeWorkflowRunRow(makeSidebarRun(), { jumpChatIds: ['linked-0', 'linked-1', 'linked-2'] }),
			],
			workflowControls: makeWorkflowControls(),
			displayOptions: { chatItemLayout: 'single-line' },
		});
		await tick();
		const signature = (menu: HTMLElement) =>
			within(menu)
				.getAllByRole('menuitem')
				.map((item) => [
					item.textContent?.trim(),
					item.querySelector('svg')?.getAttribute('class') ?? null,
					item.getAttribute('data-variant'),
				]);

		await fireEvent.click(document.querySelector('[data-sidebar-run-menu="run-1"]')!);
		const fromEllipsis = signature(await screen.findByRole('menu'));
		expect(fromEllipsis.every(([, icon]) => icon !== null)).toBe(true);
		await fireEvent.keyDown(screen.getByRole('menu'), { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());

		const action = document.querySelector<HTMLElement>('[data-sidebar-workflow-run="run-1"]')!;
		await fireEvent.contextMenu(action, { clientX: 120, clientY: 40 });
		expect(signature(await screen.findByRole('menu'))).toEqual(fromEllipsis);
		await fireEvent.keyDown(screen.getByRole('menu'), { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());

		const inlineJump = document.querySelector<HTMLElement>(
			'[data-sidebar-workflow-jump-chat="linked-0"]',
		)!;
		const overflowJump = document.querySelector<HTMLElement>(
			'[data-sidebar-workflow-jump-overflow]',
		)!;
		expect(await fireEvent.contextMenu(inlineJump, { clientX: 60, clientY: 20 })).toBe(true);
		expect(await fireEvent.contextMenu(overflowJump, { clientX: 80, clientY: 20 })).toBe(true);
		expect(screen.queryByRole('menu')).toBeNull();

		await view.rerender({
			rows: [makeWorkflowRunRow()],
			workflowControls: makeWorkflowControls(),
			isMobile: true,
			displayOptions: { chatItemLayout: 'single-line' },
		});
		await tick();
		const mobileAction = document.querySelector<HTMLElement>(
			'[data-sidebar-workflow-run="run-1"]',
		)!;
		expect(await fireEvent.contextMenu(mobileAction, { clientX: 60, clientY: 20 })).toBe(true);
		expect(
			document
				.querySelector<HTMLElement>('[data-sidebar-run-menu="run-1"]')
				?.getAttribute('aria-expanded'),
		).toBe('false');
	});

	it('uses hover and focus-visible without focus-within for desktop ellipsis and timestamp', async () => {
		render(SidebarVirtualSortableChatListHost, {
			rows: [makeWorkflowRunRow(makeSidebarRun({ status: 'completed' }))],
			workflowControls: makeWorkflowControls(),
			displayOptions: { chatItemLayout: 'single-line' },
		});
		await tick();
		const anchor = document
			.querySelector<HTMLElement>('[data-sidebar-run-menu="run-1"]')!
			.closest('.sidebar-item-menu-anchor')!;
		expect(anchor.className).toContain('group-hover:opacity-100');
		expect(anchor.className).toContain('group-has-focus-visible:opacity-100');
		expect(anchor.className).not.toContain('group-focus-within:opacity-100');

		const timestamp = document.querySelector<HTMLElement>(
			'[data-sidebar-workflow-key="run:run-1"] [data-slot="sidebar-chat-timestamp-badge"]',
		)!;
		expect(timestamp).toBeTruthy();
		const slot = timestamp.parentElement!;
		expect(slot.getAttribute('data-slot')).toBe('sidebar-workflow-run-status-slot');
		expect(slot.className).toContain('group-hover:opacity-0');
		expect(slot.className).toContain('group-has-focus-visible:opacity-0');
		expect(slot.className).not.toContain('group-focus-within:opacity-0');
	});

	it('keeps the anchor row and pixel offset when a workflow row is pushed above', async () => {
		const controls = makeWorkflowControls();
		const displayOptions = { chatItemLayout: 'detailed' as const, showProjectPath: false };
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			workflowControls: controls,
			displayOptions,
		});
		const viewport = document.querySelector<HTMLElement>(
			'[data-testid="virtual-sidebar-viewport"]',
		)!;
		viewport.scrollTop = 5 * 76 + 20;
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		await view.rerender({
			rows: [makeWorkflowRunRow(), ...makeRows(20)],
			workflowControls: controls,
			displayOptions,
		});
		await waitFor(() => expect(viewport.scrollTop).toBe(5 * 76 + 20 + 76));
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		const anchor = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-5"]');
		expect(anchor?.parentElement?.style.transform).toContain(`translateY(${6 * 76}px)`);
	});

	it('anchors a removed workflow run row to a surviving sibling', async () => {
		const controls = makeWorkflowControls();
		const displayOptions = { chatItemLayout: 'detailed' as const, showProjectPath: false };
		const base = makeRows(20);
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: [...base.slice(0, 5), makeWorkflowRunRow(), ...base.slice(5)],
			workflowControls: controls,
			displayOptions,
		});
		const viewport = document.querySelector<HTMLElement>(
			'[data-testid="virtual-sidebar-viewport"]',
		)!;
		viewport.scrollTop = 5 * 76 + 20;
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		expect(document.querySelector('[data-sidebar-workflow-key="run:run-1"]')).toBeTruthy();
		await view.rerender({ rows: makeRows(20), workflowControls: controls, displayOptions });
		await waitFor(() => expect(viewport.scrollTop).toBe(5 * 76 + 20 - 76));
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		const sibling = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-5"]');
		expect(sibling?.parentElement?.style.transform).toContain(`translateY(${5 * 76}px)`);
	});

	it('keeps a workflow run anchor pixel offset when a sibling chat above is removed', async () => {
		const controls = makeWorkflowControls();
		const displayOptions = { chatItemLayout: 'detailed' as const, showProjectPath: false };
		const base = makeRows(20);
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: [...base.slice(0, 5), makeWorkflowRunRow(), ...base.slice(5)],
			workflowControls: controls,
			displayOptions,
		});
		const viewport = document.querySelector<HTMLElement>(
			'[data-testid="virtual-sidebar-viewport"]',
		)!;
		viewport.scrollTop = 5 * 76 + 20;
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		await view.rerender({
			rows: [...base.slice(0, 4), makeWorkflowRunRow(), ...base.slice(5)],
			workflowControls: controls,
			displayOptions,
		});
		await waitFor(() => expect(viewport.scrollTop).toBe(5 * 76 + 20 - 76));
		viewport.dispatchEvent(new Event('scroll'));
		await tick();
		const wrapper = document.querySelector<HTMLElement>(
			'[data-sidebar-virtual-item="workflow-run"]',
		);
		expect(wrapper?.style.transform).toContain(`translateY(${4 * 76}px)`);
	});

	it('keeps workflow and chat identities distinct when raw ids collide', async () => {
		const openRun = vi.fn();
		const controls = makeWorkflowControls({ openRun });
		const run = makeSidebarRun({ runId: 'shared' });
		const chatRow = makeRows(1)[0];
		const sharedChatRow: SidebarVirtualChatRow = {
			...chatRow,
			key: 'chat:shared',
			chat: { ...chatRow.chat, id: 'shared', title: 'Shared chat' },
			reorderScopeIds: ['shared'],
		};
		render(SidebarVirtualSortableChatListHost, {
			rows: [makeWorkflowRunRow(run, { key: 'run:shared' }), sharedChatRow],
			workflowControls: controls,
			selectedChatId: 'shared',
		});
		await tick();
		expect(document.querySelector('[data-sidebar-workflow-key="run:shared"]')).toBeTruthy();
		expect(document.querySelector('[data-sidebar-virtual-row="shared"]')).toBeTruthy();
		expect(
			document
				.querySelector('[data-sidebar-virtual-list-selected-background]')
				?.getAttribute('data-sidebar-virtual-list-selected-background'),
		).toBe('chat:shared');
		expect(document.querySelector('[data-sidebar-workflow-selected]')).toBeNull();
		const runAction = document.querySelector<HTMLElement>('[data-sidebar-workflow-run="shared"]');
		if (!runAction) throw new Error('expected workflow run action');
		await fireEvent.click(runAction);
		expect(openRun).toHaveBeenCalledWith('shared');
	});

	it('scrolls to a collapsed workflow run containing the selected chat on recenter', async () => {
		const callbacks: Array<() => void> = [];
		const controls = makeWorkflowControls();
		const rows: SidebarVirtualRow[] = [
			...makeRows(100),
			makeWorkflowRunRow(makeSidebarRun({ runId: 'run-1' }), {
				isCollapsed: true,
				containsChat: (chatId) => chatId === 'hidden-chat',
			}),
		];
		render(SidebarVirtualSortableChatListHost, {
			rows,
			workflowControls: controls,
			selectedChatId: 'hidden-chat',
			onRegisterRecenter: (callback: () => void) => callbacks.push(callback),
		});
		await tick();
		for (const callback of callbacks) callback();
		await tick();
		const viewport = screen.getByTestId('virtual-sidebar-viewport');
		expect(viewport.scrollTop).toBeGreaterThan(rowHeight * 80);
	});

	it('cancels an active drag when a workflow row changes the presentation', async () => {
		vi.useFakeTimers();
		const persist = vi.fn();
		const workspaceDragEnd = vi.fn();
		const registered = {
			reorder: null as SidebarOrderController | null,
			windowDnd: null as WorkspaceWindowDndController | null,
		};
		const controls = makeWorkflowControls();
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: makeRows(20),
			workflowControls: controls,
			onRegisterReorder: (value) => (registered.reorder = value),
			onRegisterWindowDnd: (value) => (registered.windowDnd = value),
			onPersistReorder: persist,
			onWorkspaceDragEnd: workspaceDragEnd,
		});
		await tick();
		const row2 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-2"]');
		if (!row2) throw new Error('expected source row to be rendered');
		const dataTransfer = new DataTransfer();
		await fireEvent.dragStart(row2, { clientX: 20, clientY: rowHeight * 2 + 44, dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();
		expect(registered.reorder?.activeChatId).toBe('chat-2');
		await view.rerender({
			rows: [makeWorkflowRunRow(), ...makeRows(20)],
			workflowControls: controls,
		});
		await tick();
		expect(registered.reorder?.activeChatId).toBeNull();
		await fireEvent.drop(window, { dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();
		expect(persist).not.toHaveBeenCalled();
		expect(workspaceDragEnd).toHaveBeenCalledWith('chat-2');
	});

	it('keeps an active drag when workflow run state changes without changing the row structure', async () => {
		vi.useFakeTimers();
		const controls = makeWorkflowControls();
		const registered = { reorder: null as SidebarOrderController | null };
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: [makeWorkflowRunRow(makeSidebarRun({ status: 'running' })), ...makeRows(20)],
			workflowControls: controls,
			onRegisterReorder: (value) => (registered.reorder = value),
		});
		await tick();
		const row2 = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-2"]');
		if (!row2) throw new Error('expected source row to be rendered');
		const dataTransfer = new DataTransfer();
		await fireEvent.dragStart(row2, { clientX: 20, clientY: rowHeight * 2 + 44, dataTransfer });
		vi.advanceTimersByTime(17);
		await tick();
		expect(registered.reorder?.activeChatId).toBe('chat-2');
		await view.rerender({
			rows: [
				makeWorkflowRunRow(makeSidebarRun({ status: 'completed', name: 'Release check complete' })),
				...makeRows(20),
			],
			workflowControls: controls,
		});
		await tick();
		expect(registered.reorder?.activeChatId).toBe('chat-2');
		expect(
			document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-2"]')?.className,
		).toContain('opacity-45');
		await fireEvent.dragEnd(document.body, { dataTransfer });
	});
});

describe('manual reorder with workflow runs', () => {
	it('keeps manual menu reorder available with workflow controls', async () => {
		const persist = vi.fn();
		const rows = [
			makeScopedRow(0, '/tmp/project', ['chat-0', 'chat-1']),
			makeScopedRow(1, '/tmp/project', ['chat-0', 'chat-1']),
		];
		render(SidebarVirtualSortableChatListHost, {
			rows,
			workflowControls: makeWorkflowControls(),
			onPersistReorder: persist,
		});
		const row = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-1"]');
		if (!row) throw new Error('expected second chat row');
		await fireEvent.click(
			row.querySelector<HTMLButtonElement>('button[aria-label="Chat actions"]')!,
		);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Move up' }));
		expect(persist).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				placement: { kind: 'relative', referenceChatId: 'chat-0', position: 'before' },
			}),
		);
	});
});

describe('workflow run window drag', () => {
	async function startRunDrag(row: HTMLElement, dataTransfer: DataTransfer, clientY: number) {
		await fireEvent.dragStart(row, { clientX: 20, clientY, dataTransfer });
		vi.advanceTimersByTime(17);
	}

	it.each(['manual', 'recent'] as const)(
		'drags a lone run row under %s sort and clears workspace ownership when removed',
		async (sortMode) => {
			vi.useFakeTimers();
			const registered = { windowDnd: null as WorkspaceWindowDndController | null };
			const runRow = makeWorkflowRunRow();
			const view = render(SidebarVirtualSortableChatListHost, {
				rows: [runRow],
				reorderChats: [runRow.sortable.chat],
				workflowControls: makeWorkflowControls(),
				displayOptions: { sortMode },
				onRegisterWindowDnd: (value) => (registered.windowDnd = value),
			});
			await tick();
			const dnd = registered.windowDnd!;
			const rowEl = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="run-1"]')!;
			const dataTransfer = new DataTransfer();
			expect(rowEl.dataset.sidebarDragDisabled).toBeUndefined();

			await startRunDrag(rowEl, dataTransfer, 20);
			await tick();
			expect(dnd.payload).toEqual({ kind: 'workflow-run', runId: 'run-1', source: 'chat-list' });

			await view.rerender({ rows: [] });
			await tick();
			expect(dnd.payload).toBeNull();

			await fireEvent.dragEnd(document.body, { dataTransfer });
			vi.advanceTimersByTime(17);
		},
	);

	it('disables run window drags in multi-select and clears run ownership on list unmount', async () => {
		vi.useFakeTimers();
		const registered = { windowDnd: null as WorkspaceWindowDndController | null };
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: [makeWorkflowRunRow()],
			workflowControls: makeWorkflowControls(),
			isMultiSelectMode: true,
			displayOptions: { sortMode: 'recent' },
			onRegisterWindowDnd: (value) => (registered.windowDnd = value),
		});
		await tick();
		const dnd = registered.windowDnd!;
		const rowEl = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="run-1"]')!;
		const dataTransfer = new DataTransfer();
		await startRunDrag(rowEl, dataTransfer, 20);
		expect(dnd.payload).toBeNull();

		await view.rerender({ isMultiSelectMode: false });
		await tick();
		await startRunDrag(rowEl, dataTransfer, 20);
		await tick();
		expect(dnd.payload?.kind).toBe('workflow-run');
		view.unmount();
		expect(dnd.payload).toBeNull();
		await fireEvent.dragEnd(document.body, { dataTransfer });
		vi.advanceTimersByTime(17);
	});

	it('keeps manual reorder and run controls working alongside run window drags', async () => {
		vi.useFakeTimers();
		const run = makeSidebarRun();
		const { allChats } = sidebarEntries([chat('chat-a')], [run], [run.runId, 'chat-a'], '');
		const model = buildSidebarRowModel(
			projectionInput(allChats, { groupingFields: [], nestDelegatedChats: false }),
		);
		const rows = buildSidebarWorkflowRows(model, null).rows.map((row) =>
			row.type === 'workflow-run'
				? { ...row, jumpChatIds: ['linked-0', 'linked-1', 'linked-2'] }
				: row,
		);
		const openChat = vi.fn();
		const persist = vi.fn();
		const registered = {
			reorder: null as SidebarOrderController | null,
			windowDnd: null as WorkspaceWindowDndController | null,
		};
		render(SidebarVirtualSortableChatListHost, {
			rows,
			reorderChats: allChats,
			workflowControls: makeWorkflowControls({ openChat }),
			displayOptions: { sortMode: 'manual', groupingFields: [], nestDelegatedChats: false },
			onPersistReorder: persist,
			onRegisterReorder: (value) => (registered.reorder = value),
			onRegisterWindowDnd: (value) => (registered.windowDnd = value),
		});
		await tick();
		const rowEl = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="run-1"]')!;
		const chatRowEl = document.querySelector<HTMLElement>('[data-sidebar-virtual-row="chat-a"]')!;
		const jump = rowEl.querySelector<HTMLElement>('[data-sidebar-workflow-jump-chat="linked-0"]')!;
		const dataTransfer = new DataTransfer();
		const overflow = rowEl.querySelector<HTMLElement>('[data-sidebar-workflow-jump-overflow]')!;
		expect(jump.hasAttribute('data-sidebar-touch-drag-ignore')).toBe(true);
		expect(overflow?.hasAttribute('data-sidebar-touch-drag-ignore')).toBe(true);

		let hit: Element | null = jump;
		vi.spyOn(document, 'elementFromPoint').mockImplementation(() => hit);
		await startRunDrag(rowEl, dataTransfer, 20);
		expect(registered.windowDnd?.payload).toBeNull();
		expect(registered.reorder?.activeChatId).toBeNull();
		await fireEvent.click(jump);
		expect(openChat).toHaveBeenCalledWith('linked-0');

		hit = chatRowEl;
		await startRunDrag(rowEl, dataTransfer, 40);
		await tick();
		expect(registered.reorder?.activeChatId).toBe('run-1');
		expect(registered.windowDnd?.payload?.kind).toBe('workflow-run');

		await nativeDrag(dataTransfer, 'dragover', chatRowEl, 70);
		vi.advanceTimersByTime(17);
		await tick();
		await nativeDrag(dataTransfer, 'drop', chatRowEl, 70);
		vi.advanceTimersByTime(17);
		await tick();
		expect(persist).toHaveBeenCalledTimes(1);
		expect(persist).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'run-1',
				placement: { kind: 'relative', referenceChatId: 'chat-a', position: 'after' },
			}),
		);
		expect(registered.windowDnd?.payload).toBeNull();
		expect(registered.reorder?.activeList).toBeNull();
	});
});

describe('sidebar selection in multi-select mode', () => {
	it('keeps the selected chat read and uses checkbox semantics without an active background', () => {
		const { rows } = buildSidebarRowModel(
			projectionInput([chat('selected', { isUnread: true }), chat('other', { isUnread: true })], {
				groupingFields: [],
			}),
		);
		const view = render(SidebarVirtualSortableChatListHost, {
			rows,
			selectedChatId: 'selected',
			isMultiSelectMode: true,
		});
		const selected = screen.getByRole('checkbox', { name: 'Select selected' });
		const other = screen.getByRole('checkbox', { name: 'Select other' });
		const unread = '[data-slot="sidebar-chat-unread-status"]';
		expect(other.querySelector(unread)).toBeTruthy();
		expect(selected.querySelector(unread)).toBeNull();
		expect(selected.querySelector('[data-slot="chat-summary-header"]')?.classList).toContain(
			'text-sidebar-chat-item-selected-foreground',
		);
		expect(selected.getAttribute('aria-checked')).toBe('false');
		expect(selected.hasAttribute('aria-current')).toBe(false);
		expect(view.container.querySelector('.bg-sidebar-chat-item-selected-bg')).toBeNull();
		expect(
			view.container.querySelector('[data-sidebar-virtual-list-selected-background]'),
		).toBeNull();
	});

	it('keeps context rows navigable and only marks an exact current chat', async () => {
		const { rows } = buildSidebarRowModel(
			projectionInput(
				[chat('parent'), delegated('match', 'parent'), delegated('hidden', 'parent')],
				{
					groupingFields: [],
					matchingChatIds: new Set(['match']),
				},
			),
		);
		const view = render(SidebarVirtualSortableChatListHost, {
			rows,
			selectedChatId: 'parent',
			isFiltered: true,
			isMultiSelectMode: true,
		});
		const parent = screen.getByText('parent').closest('button')!;
		expect(parent.getAttribute('aria-current')).toBe('page');
		expect(parent.closest('[data-sidebar-virtual-row]')?.classList).toContain(
			'bg-sidebar-chat-item-selected-bg',
		);
		expect(screen.getAllByRole('checkbox')).toHaveLength(1);
		await view.rerender({ selectedChatId: 'hidden' });
		expect(parent.hasAttribute('aria-current')).toBe(false);
		expect(view.container.querySelector('.bg-sidebar-chat-item-selected-bg')).toBeNull();
	});
});

describe('hidden delegate selection', () => {
	it('prefers a listed parent over a collapsed subgroup and suppresses both in multi-select', async () => {
		const input = projectionInput(
			[chat('parent'), delegated('child', 'parent', { executorId: 'other' })],
			{ groupingFields: [{ field: 'executor', enabled: true }] },
		);
		const { rows } = buildSidebarRowModel({
			...input,
			collapsedProjectKeys: new Set([sidebarGroupCollapseKey('parent', [['executor', 'other']])]),
		});
		const onChatSelect = vi.fn();
		const view = render(SidebarVirtualSortableChatListHost, {
			rows,
			selectedChatId: 'child',
			onChatSelect,
		});
		const selectedHeader = '[data-sidebar-group-header].bg-sidebar-chat-item-selected-bg';
		const selectedParent = '[data-sidebar-virtual-row="parent"].bg-sidebar-chat-item-selected-bg';
		expect(view.container.querySelector(selectedHeader)).toBeNull();
		expect(view.container.querySelector(selectedParent)).toBeTruthy();
		expect(view.container.querySelector('[aria-current]')).toBeNull();
		expect(onChatSelect).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByText('parent'));
		expect(onChatSelect).toHaveBeenCalledWith('parent');
		await view.rerender({ isMultiSelectMode: true });
		expect(view.container.querySelector(selectedParent)).toBeNull();
		expect(
			view.container.querySelector('[data-sidebar-virtual-list-selected-background]'),
		).toBeNull();
		expect(view.container.querySelector(selectedHeader)).toBeNull();
		const collapsed = buildSidebarRowModel({
			...input,
			collapsedProjectKeys: new Set([rows[0].key]),
		});
		await view.rerender({ rows: collapsed.rows, isMultiSelectMode: false });
		expect(view.container.querySelectorAll(selectedHeader)).toHaveLength(1);
		await view.rerender({ isMultiSelectMode: true });
		expect(view.container.querySelector(selectedHeader)).toBeNull();
	});

	it.each([false, true])(
		'recenters on the nearest listed chat, child listed=%s',
		async (listed) => {
			const chats = [
				chat('root'),
				...Array.from({ length: 120 }, (_, i) => delegated(`peer-${i}`, 'root')),
				delegated('parent', 'root'),
				delegated('child', 'parent'),
			];
			const { rows } = buildSidebarRowModel(
				projectionInput(chats, {
					groupingFields: [],
					matchingChatIds: new Set(
						chats.filter((chat) => listed || chat.id !== 'child').map((chat) => chat.id),
					),
				}),
			);
			const callbacks: Array<() => void> = [];
			const scroll = vi.spyOn(SidebarVirtualChatListController.prototype, 'scrollToIndex');
			const view = render(SidebarVirtualSortableChatListHost, {
				rows,
				selectedChatId: 'child',
				isFiltered: true,
				onRegisterRecenter: (callback: () => void) => callbacks.push(callback),
			});
			await tick();
			expect(view.container.querySelector('[data-sidebar-virtual-row="root"]')).toBeTruthy();
			expect(
				view.container.querySelector('[data-sidebar-virtual-list-selected-background]'),
			).toBeNull();
			for (const callback of callbacks) callback();
			await tick();
			expect(scroll).toHaveBeenCalledWith(rows.length - 1);
			const target = listed ? 'child' : 'parent';
			await waitFor(() =>
				expect(
					view.container.querySelector(
						`[data-sidebar-virtual-list-selected-background="chat:${target}"]`,
					),
				).toBeTruthy(),
			);
		},
	);
});
