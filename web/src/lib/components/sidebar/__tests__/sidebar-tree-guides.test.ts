import { render } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import SidebarTreeGuides from '../SidebarTreeGuides.svelte';
import SidebarDisplayPreview from '../SidebarDisplayPreview.svelte';
import SidebarDelegationArrow from '../SidebarDelegationArrow.svelte';
import { DEFAULT_SIDEBAR_DISPLAY_OPTIONS } from '$lib/sidebar/display/sidebar-display-options';
import { buildSidebarRowModel } from '$lib/sidebar/display/sidebar-row-model';
import { chat, delegated, projectionInput } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import {
	SIDEBAR_WORKFLOW_BAND_KEY,
	WORKFLOW_BAND_ROW_HEIGHT,
	WORKFLOW_GROUP_ROW_HEIGHT,
	estimateSidebarVirtualRowSize,
	showsSidebarTreeGuides,
	sidebarWorkflowGroupKey,
	sidebarWorkflowRunKey,
	type SidebarTreeContinuation,
	type SidebarVirtualRow,
	type SidebarVirtualWorkflowBandRow,
	type SidebarVirtualWorkflowGroupRow,
	type SidebarVirtualWorkflowRunRow,
} from '$lib/sidebar/display/sidebar-virtual-chat-list';
import type { WorkflowSidebarRun } from '$shared/workflow-types';

const row = buildSidebarRowModel(
	projectionInput([chat('root'), delegated('child', 'root')]),
).rows.find((item) => item.key === 'chat:child')!;

function workflowRun(id = 'run-1'): WorkflowSidebarRun {
	return {
		runId: id,
		name: id,
		status: 'running',
		origin: { kind: 'manual' },
		updatedAt: '2026-02-01T11:00:00.000Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
	};
}

function workflowRunRow(
	overrides: Partial<SidebarVirtualWorkflowRunRow> = {},
): SidebarVirtualWorkflowRunRow {
	return {
		type: 'workflow-run',
		key: sidebarWorkflowRunKey('run-1'),
		depth: 1,
		run: workflowRun(),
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

function workflowGroupRow(
	overrides: Partial<SidebarVirtualWorkflowGroupRow> = {},
): SidebarVirtualWorkflowGroupRow {
	return {
		type: 'workflow-group',
		key: sidebarWorkflowGroupKey('stable-group'),
		depth: 1,
		name: 'Routine runs',
		count: 2,
		isCollapsed: false,
		containsChat: () => false,
		unread: 0,
		processing: 0,
		selected: false,
		...overrides,
	};
}

function workflowBandRow(
	overrides: Partial<SidebarVirtualWorkflowBandRow> = {},
): SidebarVirtualWorkflowBandRow {
	return {
		type: 'workflow-band',
		key: SIDEBAR_WORKFLOW_BAND_KEY,
		depth: 1,
		count: 2,
		isCollapsed: false,
		containsChat: () => false,
		...overrides,
	};
}

function renderGuides(row: SidebarVirtualRow, contentHeight: number): HTMLElement {
	if (!showsSidebarTreeGuides(row, 'single-line'))
		throw new Error(`Expected a tree guide for ${row.key}`);
	return render(SidebarTreeGuides, { row, contentHeight, width: 320 }).container;
}

describe('sidebar tree guide geometry', () => {
	it('renders one prefix character per level without growing the element count', async () => {
		const view = render(SidebarDelegationArrow, { depth: 1 });
		const arrow = view.container.querySelector('[data-sidebar-delegation-arrow]')!;
		expect(arrow.textContent).toBe('\u21b3');
		for (const depth of [2, 3, 2000]) {
			await view.rerender({ depth });
			expect(arrow.isConnected).toBe(true);
			expect(arrow.textContent).toBe('\u21b3'.repeat(depth));
			expect(arrow.childElementCount).toBe(0);
		}
	});

	it.each([
		[40, '21px'],
		[43, '22px'],
	] as const)(
		'centers a terminal elbow on single-line content of height %s',
		(contentHeight, armHeight) => {
			const container = renderGuides(row, contentHeight);
			const incoming = container.querySelector<HTMLElement>('[data-sidebar-tree-incoming]')!;
			const arm = container.querySelector<HTMLElement>('[data-sidebar-tree-arm]')!;
			expect(incoming.style.height).toBe(armHeight);
			expect(incoming.style.left).toBe('12px');
			expect(arm.style.height).toBe(armHeight);
			expect(arm.style.width).toBe('8px');
			expect(arm.classList.contains('rounded-bl-[5px]')).toBe(true);
		},
	);

	it.each([
		[1, '20px'],
		[15 / 14, '22px'],
	] as const)(
		'centers single-line preview strokes inside the bottom border at scale %s',
		(chatFontScale, armHeight) => {
			const { container } = render(SidebarDisplayPreview, {
				options: {
					...DEFAULT_SIDEBAR_DISPLAY_OPTIONS,
					chatItemLayout: 'single-line',
					chatFontScale,
				},
			});
			const arm = container.querySelector<HTMLElement>('[data-sidebar-tree-arm]')!;
			expect(arm.style.height).toBe(armHeight);
		},
	);

	it.each(['single-line', 'compact', 'detailed'] as const)(
		'aligns %s preview chats with the innermost group chevron',
		(chatItemLayout) => {
			const { container } = render(SidebarDisplayPreview, {
				options: {
					...DEFAULT_SIDEBAR_DISPLAY_OPTIONS,
					groupingFields: [
						{ field: 'executor', enabled: true },
						{ field: 'project', enabled: true },
					],
					chatItemLayout,
				},
			});
			const header = container.querySelector<HTMLElement>(
				'[data-sidebar-project-header="/workspace/app"]',
			)!;
			const chat = container.querySelector<HTMLElement>('[data-typography-chat-list]')!;
			expect(header.style.paddingLeft).toBe('18px');
			expect(chat.style.paddingLeft).toBe(header.style.paddingLeft);
		},
	);

	it.each(['compact', 'detailed'] as const)(
		'uses title arrows instead of rails in the %s preview',
		(chatItemLayout) => {
			const { container } = render(SidebarDisplayPreview, {
				options: {
					...DEFAULT_SIDEBAR_DISPLAY_OPTIONS,
					hideIdleDelegatedChats: false,
					chatItemLayout,
				},
			});
			expect(container.querySelector('[data-sidebar-tree-guides]')).toBeNull();
			const arrows = container.querySelectorAll('[data-sidebar-delegation-arrow]');
			expect(arrows).toHaveLength(3);
			expect(arrows[0].closest('[data-slot="chat-summary-header"]')).not.toBeNull();
			expect(arrows[0].parentElement!.firstElementChild).toBe(arrows[0]);
			expect(arrows[0].getAttribute('aria-hidden')).toBe('true');
			expect(arrows[0].textContent).toBe('\u21b3');
			expect(
				arrows[0].closest<HTMLElement>('[data-typography-chat-list]')!.style.paddingLeft,
			).toBe('12px');
		},
	);

	it('connects the nested project header to its aligned chat in the preview', () => {
		const { container } = render(SidebarDisplayPreview, {
			options: {
				...DEFAULT_SIDEBAR_DISPLAY_OPTIONS,
				groupingFields: [{ field: 'project', enabled: true }],
				groupNestedProjectPaths: false,
				chatItemLayout: 'single-line',
			},
		});
		const outgoing = container.querySelector<HTMLElement>('[data-sidebar-tree-outgoing]')!;
		const header = outgoing.closest('[data-sidebar-tree-guides]')!;
		const arm = header.querySelector<HTMLElement>('[data-sidebar-tree-arm]')!;
		const chat = header.parentElement!.nextElementSibling!;
		const incoming = chat.querySelector<HTMLElement>('[data-sidebar-tree-incoming]')!;
		expect(outgoing.style.top).toBe(arm.style.height);
		expect(incoming.style.left).toBe(outgoing.style.left);
	});

	it('continues the parent rail past a sibling group and ends at collapsed headers', () => {
		const model = buildSidebarRowModel(
			projectionInput(
				[
					chat('root'),
					delegated('a', 'root', { projectPath: '/a' }),
					delegated('b', 'root', { projectPath: '/b' }),
				],
				{ groupingFields: [{ field: 'project', enabled: true }] },
			),
		);
		const header = model.rows.find(
			(item) => item.type === 'project-header' && item.projectPath === '/a',
		);
		if (header?.type !== 'project-header') throw new Error('Expected a nested project header');
		const child = model.rows.find((item) => item.key === 'chat:a')!;
		const expanded = renderGuides(header, 32);
		const nested = renderGuides(child, 40);
		const parentRail = expanded.querySelector<HTMLElement>('[data-sidebar-tree-incoming]')!;
		const outgoing = expanded.querySelector<HTMLElement>('[data-sidebar-tree-outgoing]')!;
		const continuation = nested.querySelector<HTMLElement>('[data-sidebar-tree-continuation]')!;
		const incoming = nested.querySelector<HTMLElement>('[data-sidebar-tree-incoming]')!;
		expect(continuation.style.left).toBe(parentRail.style.left);
		expect(incoming.style.left).toBe(outgoing.style.left);

		const collapsed = renderGuides({ ...header, isCollapsed: true }, 32);
		expect(collapsed.querySelector('[data-sidebar-tree-outgoing]')).toBeNull();
	});

	it.each(['executor', 'project', 'activity', 'status'] as const)(
		'centers %s header elbows without subtracting a chat separator',
		(field) => {
			const chats = [
				chat('root'),
				delegated('child', 'root', {
					executorId: 'remote',
					projectPath: '/other',
					isArchived: true,
					isProcessing: true,
				}),
			];
			const header = buildSidebarRowModel(
				projectionInput(chats, { groupingFields: [{ field, enabled: true }] }),
			).rows.find((item) => item.type !== 'chat' && item.tree)!;
			const height = estimateSidebarVirtualRowSize(header, 'detailed', false, 1);
			const container = renderGuides(header, height);
			const incoming = container.querySelector<HTMLElement>('[data-sidebar-tree-incoming]')!;
			const arm = container.querySelector<HTMLElement>('[data-sidebar-tree-arm]')!;
			expect(incoming.style.height).toBe(`${Math.round(height / 2) + 1}px`);
			expect(arm.style.height).toBe(incoming.style.height);
			expect(incoming.style.left).toBe('6px');
			expect(arm.style.width).toBe('22px');
		},
	);

	it('spans the entire wrapper with nonterminal and ancestor rails, including the separator', () => {
		const container = renderGuides(
			{
				...row,
				depth: 2,
				tree: {
					parentDepth: 1,
					delegationDepth: 2,
					isLastChild: false,
					continuations: { depth: 0, outer: null },
				},
			},
			74,
		);
		const incoming = container.querySelector<HTMLElement>('[data-sidebar-tree-incoming]')!;
		const continuation = container.querySelector<HTMLElement>('[data-sidebar-tree-continuation]')!;
		expect(continuation.style.left).toBe('12px');
		expect(incoming.style.left).toBe('24px');
		expect(incoming.style.height).toBe('100%');
		const arm = incoming.querySelector<HTMLElement>('[data-sidebar-tree-arm]')!;
		expect(arm.classList.contains('rounded-bl-[5px]')).toBe(false);
		expect(continuation.classList.contains('top-0')).toBe(true);
		expect(continuation.classList.contains('bottom-0')).toBe(true);
	});

	it('keeps continuation markup bounded by the current width, including after resizing', async () => {
		let continuations: SidebarTreeContinuation | null = null;
		for (let depth = 0; depth < 2000; depth++) continuations = { depth, outer: continuations };
		const guide = { parentDepth: 2000, delegationDepth: 2001, isLastChild: false, continuations };
		const props = { row: { ...row, depth: 2001, tree: guide }, contentHeight: 74, width: 320 };
		const view = render(SidebarTreeGuides, props);
		expect(view.container.querySelectorAll('[data-sidebar-tree-continuation]')).toHaveLength(26);
		expect(view.container.querySelector('[data-sidebar-tree-incoming]')).toBeNull();
		await view.rerender({ ...props, width: 152 });
		expect(view.container.querySelectorAll('[data-sidebar-tree-continuation]')).toHaveLength(12);
		expect(view.container.querySelector('[data-sidebar-tree-continuation="12"]')).toBeNull();
	});

	it('aligns workflow run arms to the disclosure inset and centers on the estimated row height', () => {
		const workflowRow = workflowRunRow({
			tree: { parentDepth: 0, delegationDepth: 1, isLastChild: true, continuations: null },
		});
		const height = estimateSidebarVirtualRowSize(workflowRow, 'single-line', false, 1);
		const container = renderGuides(workflowRow, height);
		const incoming = container.querySelector<HTMLElement>('[data-sidebar-tree-incoming]')!;
		const arm = container.querySelector<HTMLElement>('[data-sidebar-tree-arm]')!;
		const outgoing = container.querySelector<HTMLElement>('[data-sidebar-tree-outgoing]')!;
		expect(height).toBe(40);
		expect(incoming.style.left).toBe('12px');
		expect(incoming.style.height).toBe('21px');
		expect(arm.parentElement).toBe(incoming);
		expect(arm.classList.contains('left-0')).toBe(true);
		expect(arm.classList.contains('rounded-bl-[5px]')).toBe(true);
		expect(arm.style.height).toBe('21px');
		expect(arm.style.width).toBe('10px');
		expect(outgoing.style.left).toBe('24px');
		expect(outgoing.style.top).toBe('21px');
	});

	it('draws workflow outgoing rails only for expanded parents with visible children', () => {
		const tree = { parentDepth: 0, delegationDepth: 1, isLastChild: true, continuations: null };
		for (const overrides of [
			{ collapsible: false },
			{ collapsible: true, isCollapsed: true },
			{ collapsible: false, isCollapsed: true },
		]) {
			const container = renderGuides(workflowRunRow({ tree, ...overrides }), 40);
			expect(container.querySelector('[data-sidebar-tree-outgoing]')).toBeNull();
		}
		for (const workflowRow of [
			workflowGroupRow({ tree, count: 0 }),
			workflowGroupRow({ tree, count: 2, isCollapsed: true }),
			workflowBandRow({ tree, count: 0 }),
			workflowBandRow({ tree, count: 2, isCollapsed: true }),
		]) {
			const height =
				workflowRow.type === 'workflow-group'
					? WORKFLOW_GROUP_ROW_HEIGHT
					: WORKFLOW_BAND_ROW_HEIGHT;
			const container = renderGuides(workflowRow, height);
			expect(container.querySelector('[data-sidebar-tree-outgoing]')).toBeNull();
		}
	});

	it('aligns workflow group and band arms and outgoing rails to their disclosure inset', () => {
		const tree = { parentDepth: 0, delegationDepth: 1, isLastChild: true, continuations: null };
		const group = workflowGroupRow({ tree, count: 2 });
		const groupContainer = renderGuides(group, WORKFLOW_GROUP_ROW_HEIGHT);
		expect(groupContainer.querySelector<HTMLElement>('[data-sidebar-tree-incoming]')!.style.height).toBe(
			'17px',
		);
		expect(groupContainer.querySelector<HTMLElement>('[data-sidebar-tree-arm]')!.style.height).toBe(
			'17px',
		);
		expect(groupContainer.querySelector<HTMLElement>('[data-sidebar-tree-arm]')!.style.width).toBe(
			'10px',
		);
		expect(groupContainer.querySelector<HTMLElement>('[data-sidebar-tree-outgoing]')!.style.left).toBe(
			'24px',
		);
		expect(groupContainer.querySelector<HTMLElement>('[data-sidebar-tree-outgoing]')!.style.top).toBe(
			'17px',
		);
		const band = workflowBandRow({ tree, count: 2 });
		const bandContainer = renderGuides(band, WORKFLOW_BAND_ROW_HEIGHT);
		expect(bandContainer.querySelector<HTMLElement>('[data-sidebar-tree-incoming]')!.style.height).toBe(
			'15px',
		);
		expect(bandContainer.querySelector<HTMLElement>('[data-sidebar-tree-arm]')!.style.height).toBe(
			'15px',
		);
		expect(bandContainer.querySelector<HTMLElement>('[data-sidebar-tree-arm]')!.style.width).toBe(
			'10px',
		);
		expect(bandContainer.querySelector<HTMLElement>('[data-sidebar-tree-outgoing]')!.style.top).toBe(
			'15px',
		);
	});

	it('aligns workflow arms at each delegated depth and preserves clipped continuations', async () => {
		const nested = workflowRunRow({
			depth: 2,
			tree: {
				parentDepth: 1,
				delegationDepth: 1,
				isLastChild: true,
				continuations: { depth: 0, outer: null },
			},
		});
		const nestedContainer = renderGuides(nested, 40);
		expect(nestedContainer.querySelector<HTMLElement>('[data-sidebar-tree-continuation]')!.style.left).toBe(
			'12px',
		);
		const incoming = nestedContainer.querySelector<HTMLElement>('[data-sidebar-tree-incoming]')!;
		const arm = nestedContainer.querySelector<HTMLElement>('[data-sidebar-tree-arm]')!;
		expect(incoming.style.left).toBe('6px');
		expect(arm.parentElement).toBe(incoming);
		expect(arm.classList.contains('left-0')).toBe(true);
		expect(arm.classList.contains('rounded-bl-[5px]')).toBe(true);
		expect(arm.style.width).toBe('10px');
		expect(nestedContainer.querySelector<HTMLElement>('[data-sidebar-tree-outgoing]')!.style.left).toBe(
			'18px',
		);

		let continuations: SidebarTreeContinuation | null = null;
		for (let depth = 0; depth < 2000; depth++) continuations = { depth, outer: continuations };
		const deep = {
			...workflowRunRow({ depth: 2001 }),
			tree: { parentDepth: 2000, delegationDepth: 2001, isLastChild: false, continuations },
		};
		const props = { row: deep, contentHeight: 40, width: 320 };
		const view = render(SidebarTreeGuides, props);
		expect(view.container.querySelectorAll('[data-sidebar-tree-continuation]')).toHaveLength(26);
		expect(view.container.querySelector('[data-sidebar-tree-incoming]')).toBeNull();
		expect(view.container.querySelector('[data-sidebar-tree-outgoing]')).toBeNull();
		await view.rerender({ ...props, width: 152 });
		expect(view.container.querySelectorAll('[data-sidebar-tree-continuation]')).toHaveLength(12);
		expect(view.container.querySelector('[data-sidebar-tree-continuation="12"]')).toBeNull();
	});
});
