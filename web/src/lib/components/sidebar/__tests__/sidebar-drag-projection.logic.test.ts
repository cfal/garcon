import { describe, expect, it } from 'vitest';
import {
	SINGLE_LINE_CHAT_ROW_HEIGHT,
	estimateSidebarVirtualRowSize,
	type SidebarVirtualChatRow,
	type SidebarVirtualProjectHeaderRow,
	type SidebarVirtualRow,
} from '$lib/sidebar/display/sidebar-virtual-chat-list';
import {
	applySidebarRelativeMove,
	SidebarOrderController,
} from '$lib/sidebar/display/sidebar-order-controller.svelte';
import { buildSidebarRowModel } from '$lib/sidebar/display/sidebar-row-model';
import { sidebarEntries } from '$lib/sidebar/display/sidebar-workflow-rows';
import { chat, delegated, projectionInput } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { workflowSidebarRun } from '$lib/workflows/__tests__/workflow-fixtures';
import { chatRow, countingScope, sectionHeaderRow, workflowRunRow } from './sidebar-drag-fixtures';
import {
	sortableRow,
	buildSidebarDragLayout,
	foldDraggedBranch,
	foldScrollCompensationPadding,
	projectSidebarDrag,
	sidebarDragRowDisplacement,
	type SidebarDragLayoutOptions,
	type SidebarDragProjection,
	type SidebarDragProjectionInput,
} from '../sidebar-drag-projection';

const ROW = SINGLE_LINE_CHAT_ROW_HEIGHT;
const SECTION = 28;
const PROJECT = 32;
const sizing = { chatItemLayout: 'single-line' as const, showProjectPath: false, chatFontScale: 1 };
const options: SidebarDragLayoutOptions = { ...sizing, includeWorkflowRuns: true };

function seededRandom(seed: number): () => number {
	let state = seed >>> 0;
	return () => {
		state = (state * 1664525 + 1013904223) >>> 0;
		return state / 4294967296;
	};
}

function scopeRows(ids: readonly string[], scopeKey = 'scope'): SidebarVirtualChatRow[] {
	return ids.map((id) => chatRow(id, { reorderScopeKey: scopeKey, reorderScopeIds: [...ids] }));
}

function contextRow(
	id: string,
	overrides: Partial<SidebarVirtualChatRow> = {},
): SidebarVirtualChatRow {
	return chatRow(id, { reorderScopeIds: [], contextOnly: true, ...overrides });
}

function projectHeader(key: string, depth: number): SidebarVirtualProjectHeaderRow {
	return {
		type: 'project-header',
		key,
		depth,
		projectKey: key,
		collapseKey: key,
		projectPath: `/tmp/${key}`,
		count: 1,
		containsChat: () => false,
		isCollapsed: false,
	};
}

function visibleScopeOrder(
	rows: readonly SidebarVirtualRow[],
	source: SidebarVirtualChatRow,
): string[] {
	return rows.flatMap((candidate) => {
		const sortable = sortableRow(candidate);
		return sortable?.reorderScopeKey === source.reorderScopeKey ? [sortable.chat.id] : [];
	});
}

function layout(rows: readonly SidebarVirtualRow[], sourceChatId: string, overrides = {}) {
	return buildSidebarDragLayout(rows, sourceChatId, { ...options, ...overrides })!;
}

function project(
	rows: readonly SidebarVirtualRow[],
	sourceChatId: string,
	input: Partial<SidebarDragProjectionInput> = {},
): SidebarDragProjection {
	return projectSidebarDrag(layout(rows, sourceChatId), {
		contentY: 0,
		grabY: ROW / 2,
		insideViewport: true,
		...input,
	});
}

describe('sortableRow', () => {
	it('resolves sortable chats and runs and ignores headers', () => {
		const row = chatRow('a'),
			run = workflowRunRow('b');
		expect(sortableRow(row)).toBe(row);
		expect(sortableRow(run)).toBe(run.sortable);
		expect(sortableRow(sectionHeaderRow('s', 0))).toBeNull();
	});
});
describe('foldDraggedBranch', () => {
	it('returns null when the source has no descendants or is absent', () => {
		const rows: SidebarVirtualRow[] = [chatRow('a'), chatRow('b'), chatRow('b1', { depth: 1 })];
		expect(foldDraggedBranch(rows, 'a')).toBeNull();
		expect(foldDraggedBranch(rows, 'missing')).toBeNull();
	});

	it('omits only the contiguous deeper rows after the source', () => {
		const rows: SidebarVirtualRow[] = [
			chatRow('a'),
			chatRow('a1', { depth: 1 }),
			chatRow('a2', { depth: 2 }),
			chatRow('b'),
			chatRow('b1', { depth: 1 }),
		];
		const folded = foldDraggedBranch(rows, 'a');
		expect(folded?.rows.map((row) => row.key)).toEqual(['chat:a', 'chat:b', 'chat:b1']);
		expect(folded).toMatchObject({ foldedCount: 2 });
		expect(rows).toHaveLength(5);
	});

	it('counts folded chats and runs but not nested group headers', () => {
		const rows: SidebarVirtualRow[] = [
			chatRow('a'),
			sectionHeaderRow('nested', 1),
			chatRow('a1', { depth: 2 }),
			workflowRunRow('r1', { depth: 2 }),
			chatRow('a2', { depth: 1 }),
			chatRow('b'),
		];
		const folded = foldDraggedBranch(rows, 'a');
		expect(folded?.rows.map((row) => row.key)).toEqual(['chat:a', 'chat:b']);
		expect(folded).toMatchObject({ foldedCount: 3 });
	});

	it('stops at the first row that is not deeper than the source', () => {
		const rows: SidebarVirtualRow[] = [
			projectHeader('p', 0),
			chatRow('a', { depth: 1 }),
			chatRow('b', { depth: 1 }),
			chatRow('b1', { depth: 2 }),
		];
		expect(foldDraggedBranch(rows, 'a')).toBeNull();
		expect(foldDraggedBranch(rows, 'b')).toEqual({
			rows: rows.slice(0, 3),
			foldedCount: 1,
		});
	});

	it('uses structural depth', () => {
		const tree = { parentDepth: 1, delegationDepth: 1, continuations: null, isLastChild: true };
		const rows: SidebarVirtualRow[] = [
			chatRow('a', { depth: 2, tree }),
			chatRow('a1', { depth: 3, tree }),
		];
		const folded = foldDraggedBranch(rows, 'a');
		expect(folded?.rows.map((row) => row.key)).toEqual(['chat:a']);
		expect(folded).toMatchObject({ foldedCount: 1 });
	});

	it('folds a workflow run branch', () => {
		const rows: SidebarVirtualRow[] = [workflowRunRow('r1'), chatRow('c1', { depth: 1 })];
		const folded = foldDraggedBranch(rows, 'r1');
		expect(folded?.rows.map((row) => row.key)).toEqual(['run:r1']);
		expect(folded).toMatchObject({ foldedCount: 1 });
	});
});

describe('foldScrollCompensationPadding', () => {
	it('pads only the deficit left by folding at the current scroll offset', () => {
		const input = { viewportHeight: 600, foldedSizerSize: 1000, baseBottomPadding: 16 };
		expect(foldScrollCompensationPadding({ ...input, scrollTop: 500 })).toBe(84);
		expect(foldScrollCompensationPadding({ ...input, scrollTop: 416 })).toBe(0);
		expect(foldScrollCompensationPadding({ ...input, scrollTop: 100 })).toBe(0);
	});

	it('needs no padding at the top of a short list', () => {
		expect(
			foldScrollCompensationPadding({
				scrollTop: 0,
				viewportHeight: 600,
				foldedSizerSize: 80,
				baseBottomPadding: 16,
			}),
		).toBe(0);
	});
});

describe('buildSidebarDragLayout', () => {
	it('derives contiguous row geometry', () => {
		const rows: SidebarVirtualRow[] = [projectHeader('p', 0), ...scopeRows(['a', 'b'])];
		expect(layout(rows, 'a').blocks.map(({ top, bottom }) => [top, bottom])).toEqual([
			[PROJECT, PROJECT + ROW],
			[PROJECT + ROW, PROJECT + 2 * ROW],
		]);
	});

	it('groups every same-scope root and its branch into one block', () => {
		const ids = ['a', 'b', 'c'];
		const rows: SidebarVirtualRow[] = [
			sectionHeaderRow('s', 0),
			chatRow('a', { depth: 1, reorderScopeIds: ids }),
			chatRow('a1', { depth: 2, reorderScopeKey: 'a' }),
			chatRow('b', { depth: 1, reorderScopeIds: ids }),
			projectHeader('nested', 2),
			chatRow('b1', { depth: 3, reorderScopeKey: 'b' }),
			chatRow('pin', { depth: 1, list: 'pinned', isPinned: true, reorderScopeKey: 'pinned' }),
			chatRow('c', { depth: 1, reorderScopeIds: ids }),
		];
		const drag = layout(rows, 'a');
		expect(
			drag.blocks.map((block) => [
				block.chatId,
				block.startIndex,
				block.endIndex,
				block.top,
				block.bottom,
				block.height,
			]),
		).toEqual([
			['a', 1, 2, SECTION, SECTION + 2 * ROW, 2 * ROW],
			['b', 3, 5, SECTION + 2 * ROW, SECTION + 4 * ROW + PROJECT, 2 * ROW + PROJECT],
			['c', 7, 7, SECTION + 5 * ROW + PROJECT, SECTION + 6 * ROW + PROJECT, ROW],
		]);
		expect(drag.blocks[1]).toMatchObject({
			title: 'b',
			enterTop: SECTION + 2 * ROW + 12,
			enterBottom: SECTION + 4 * ROW + PROJECT - 12,
			eligible: true,
		});
		expect(drag.source).toBe(drag.blocks[0]);
		expect(drag).toMatchObject({
			sourceBlockIndex: 0,
			source: { startIndex: 1, top: SECTION, height: 2 * ROW },
			reachesListEnd: true,
			totalContentHeight: SECTION + 6 * ROW + PROJECT,
		});
	});

	it('marks context rows ineligible and workflow runs only when included', () => {
		const ids = ['a', 'r1', 'c'];
		const rows: SidebarVirtualRow[] = [
			chatRow('a', { reorderScopeIds: ids }),
			workflowRunRow('r1', { reorderScopeIds: ids }),
			contextRow('ctx'),
			chatRow('c', { reorderScopeIds: ids }),
		];
		const eligibility = (includeWorkflowRuns: boolean) =>
			layout(rows, 'a', { includeWorkflowRuns }).blocks.map((block) => [
				block.chatId,
				block.eligible,
			]);
		expect(eligibility(true)).toEqual([
			['a', true],
			['r1', true],
			['ctx', false],
			['c', true],
		]);
		expect(eligibility(false)).toEqual([
			['a', true],
			['r1', false],
			['ctx', false],
			['c', true],
		]);
	});

	it('returns null when the source is missing or cannot be reordered', () => {
		const rows: SidebarVirtualRow[] = [contextRow('ctx'), ...scopeRows(['a', 'b'])];
		expect(buildSidebarDragLayout(rows, 'missing', options)).toBeNull();
		expect(buildSidebarDragLayout(rows, 'ctx', options)).toBeNull();
		const runs: SidebarVirtualRow[] = [
			workflowRunRow('r1', { reorderScopeIds: ['r1', 'a'] }),
			chatRow('a', { reorderScopeIds: ['r1', 'a'] }),
		];
		expect(
			buildSidebarDragLayout(runs, 'r1', { ...options, includeWorkflowRuns: false }),
		).toBeNull();
		expect(buildSidebarDragLayout(runs, 'r1', options)).toMatchObject({
			sourceBlockIndex: 0,
			source: { top: 0, height: ROW },
		});
	});

	it('reads a shared scope only once for two thousand roots', () => {
		const scope = countingScope(Array.from({ length: 2000 }, (_, i) => String(i)));
		const rows = Array.from({ length: 2000 }, (_, i) =>
			chatRow(String(i), { reorderScopeIds: scope.ids }),
		);
		expect(layout(rows, '0').blocks).toHaveLength(2000);
		expect(scope.reads).toBeLessThanOrEqual(2005);
	});

	it('scales cumulative block bounds and cursor drop thresholds by uiScale and densityScale', () => {
		const ids = ['a', 'b', 'c'];
		const scaledSizing = {
			chatItemLayout: 'compact' as const,
			showProjectPath: true,
			chatFontScale: 1,
			uiScale: 1.3,
			densityScale: 1.25,
		};
		const rows: SidebarVirtualRow[] = [
			sectionHeaderRow('s', 0),
			...ids.map((id) =>
				chatRow(id, {
					reorderScopeIds: ids,
					chat: chat(id, { projectPath: `/tmp/project-${id}` }),
				}),
			),
		];
		const sizeAt = (row: SidebarVirtualRow, uiScale: number, densityScale: number) =>
			estimateSidebarVirtualRowSize(
				row,
				scaledSizing.chatItemLayout,
				scaledSizing.showProjectPath,
				scaledSizing.chatFontScale,
				uiScale,
				densityScale,
			);
		const headerSize = sizeAt(rows[0], scaledSizing.uiScale, scaledSizing.densityScale);
		const [sizeA, sizeB, sizeC] = rows
			.slice(1)
			.map((row) => sizeAt(row, scaledSizing.uiScale, scaledSizing.densityScale));
		const [unscaledHeader, unscaledA, unscaledB] = [
			sizeAt(rows[0], 1, 1),
			sizeAt(rows[1], 1, 1),
			sizeAt(rows[2], 1, 1),
		];
		expect(headerSize).not.toBe(unscaledHeader);
		expect(sizeA).not.toBe(unscaledA);
		expect(sizeB).not.toBe(unscaledB);

		const drag = buildSidebarDragLayout(rows, 'a', {
			...scaledSizing,
			includeWorkflowRuns: true,
		})!;
		const blockA = {
			top: headerSize,
			bottom: headerSize + sizeA,
			height: sizeA,
		};
		const blockB = {
			top: blockA.bottom,
			bottom: blockA.bottom + sizeB,
			height: sizeB,
		};
		expect(drag.blocks.map(({ top, bottom, height }) => ({ top, bottom, height }))).toEqual([
			blockA,
			blockB,
			{ top: blockB.bottom, bottom: blockB.bottom + sizeC, height: sizeC },
		]);
		expect(drag.totalContentHeight).toBe(blockB.bottom + sizeC);
		expect(drag.blocks[1]).toMatchObject({
			enterTop: blockB.top + 0.3 * sizeB,
			enterBottom: blockB.bottom - 0.3 * sizeB,
		});

		const grabY = sizeA / 2;
		const shift = blockB.top + 0.3 * sizeB;
		const unscaledShift = unscaledHeader + unscaledA + 0.3 * unscaledB;
		expect(shift).not.toBe(unscaledShift);
		const at = (contentY: number) =>
			projectSidebarDrag(drag, { contentY, grabY, insideViewport: true });
		expect(at(shift)).toMatchObject({
			kind: 'origin',
			instruction: null,
			slot: { top: blockA.top, height: sizeA, state: 'origin' },
		});
		expect(at(shift + 0.01)).toMatchObject({
			kind: 'target',
			instruction: { targetChatId: 'b', closestEdge: 'bottom' },
			displacement: { startIndex: 2, endIndex: 2, deltaY: -sizeA },
			slot: { top: blockB.bottom - sizeA, height: sizeA, state: 'target' },
		});
	});
});

describe('projectSidebarDrag', () => {
	const inactive = {
		kind: 'inactive',
		instruction: null,
		slot: null,
		displacement: null,
		offscreenCue: null,
	};
	const held = (kind: 'blocked' | 'origin', top = 0, height = ROW) => ({
		kind,
		instruction: null,
		slot: { top, height, state: 'origin' },
		displacement: null,
		offscreenCue: null,
	});

	it('is inactive without a reorderable layout, outside the viewport, or in a lone scope', () => {
		const pointer = { contentY: 10, grabY: 20, insideViewport: true };
		expect(projectSidebarDrag(null, pointer)).toEqual(inactive);
		expect(project(scopeRows(['a', 'b']), 'a', { contentY: 10, insideViewport: false })).toEqual(
			inactive,
		);
		expect(project(scopeRows(['a']), 'a', { contentY: 10 })).toEqual(inactive);
		expect(project(scopeRows(['a', 'b']), 'a', { contentY: 10 })).toEqual(held('origin'));
	});

	it('blocks above the scope and below it when another scope follows', () => {
		const rows: SidebarVirtualRow[] = [
			...scopeRows(['x'], 'before'),
			sectionHeaderRow('s', 0),
			...scopeRows(['a', 'b']),
			projectHeader('p', 0),
			...scopeRows(['y'], 'after'),
		];
		expect(project(rows, 'a', { contentY: 20 })).toEqual(held('blocked', ROW + SECTION));
		expect(project(rows, 'a', { contentY: 3 * ROW + SECTION + PROJECT / 2 })).toEqual(
			held('blocked', ROW + SECTION),
		);
		expect(project(rows, 'a', { contentY: ROW + SECTION })).toEqual(held('origin', ROW + SECTION));
	});

	it('places after the last eligible peer in trailing space only when the scope ends the list', () => {
		const trailing = { contentY: 400 };
		expect(project(scopeRows(['a', 'b', 'c']), 'a', trailing)).toMatchObject({
			kind: 'target',
			instruction: {
				targetChatId: 'c',
				closestEdge: 'bottom',
			},
			displacement: { startIndex: 1, endIndex: 2, deltaY: -ROW },
			slot: { top: 2 * ROW, height: ROW, state: 'target' },
			offscreenCue: null,
		});
		expect(project(scopeRows(['b', 'a']), 'a', trailing)).toEqual(held('origin', ROW));
	});

	it.each([0, 5, ROW / 2, 35, 40])(
		'crosses a neighbour at 80% travel or its far strip from grab point %i',
		(grabY) => {
			const rows = scopeRows(['p', 'a', 'b']);
			expect(project(rows, 'a', { contentY: Math.min(107.99, 72 + grabY), grabY })).toEqual(
				held('origin', ROW),
			);
			expect(project(rows, 'a', { contentY: Math.min(108, 72.01 + grabY), grabY })).toMatchObject({
				kind: 'target',
				instruction: { targetChatId: 'b', closestEdge: 'bottom' },
				displacement: { startIndex: 2, endIndex: 2, deltaY: -ROW },
				slot: { top: 2 * ROW, height: ROW, state: 'target' },
			});
			expect(project(rows, 'a', { contentY: Math.max(12.01, 8 + grabY), grabY })).toEqual(
				held('origin', ROW),
			);
			expect(project(rows, 'a', { contentY: Math.max(12, 7.99 + grabY), grabY })).toMatchObject({
				kind: 'target',
				instruction: { targetChatId: 'p', closestEdge: 'top' },
				displacement: { startIndex: 0, endIndex: 0, deltaY: ROW },
				slot: { top: 0, height: ROW, state: 'target' },
			});
		},
	);

	it('crosses a tall expanded peer on entry by its first row', () => {
		const rows = scopeRows(['a', 'b', 'c']);
		rows.splice(
			2,
			0,
			...['b1', 'b2', 'b3', 'b4', 'b5'].map((id) =>
				chatRow(id, { depth: 1, reorderScopeKey: 'b' }),
			),
		);
		expect(project(rows, 'a', { contentY: 52 })).toEqual(held('origin'));
		expect(project(rows, 'a', { contentY: 52.01 })).toMatchObject({
			instruction: { targetChatId: 'b', closestEdge: 'bottom' },
			displacement: { startIndex: 1, endIndex: 6, deltaY: -ROW },
			slot: { top: 6 * ROW },
		});
		expect(project(rows, 'a', { contentY: 292 })).toMatchObject({
			instruction: { targetChatId: 'b', closestEdge: 'bottom' },
			displacement: { startIndex: 1, endIndex: 6, deltaY: -ROW },
			slot: { top: 6 * ROW },
		});
		expect(project(rows, 'a', { contentY: 292.01 })).toMatchObject({
			instruction: { targetChatId: 'c', closestEdge: 'bottom' },
			displacement: { startIndex: 1, endIndex: 7, deltaY: -ROW },
			slot: { top: 7 * ROW },
		});
	});

	it('treats a nested header inside a peer branch as part of that peer', () => {
		const ids = ['a', 'b', 'c'];
		const rows: SidebarVirtualRow[] = [
			chatRow('a', { reorderScopeIds: ids }),
			chatRow('b', { reorderScopeIds: ids }),
			projectHeader('nested', 1),
			chatRow('b1', { depth: 2, reorderScopeKey: 'b' }),
			chatRow('c', { reorderScopeIds: ids }),
		];
		for (const contentY of [ROW + PROJECT / 2, 2 * ROW + PROJECT / 2]) {
			expect(project(rows, 'a', { contentY })).toMatchObject({
				kind: 'target',
				instruction: { targetChatId: 'b', closestEdge: 'bottom' },
				displacement: { startIndex: 1, endIndex: 3, deltaY: -ROW },
				slot: { top: 2 * ROW + PROJECT, height: ROW, state: 'target' },
			});
		}
		expect(project(rows, 'a', { contentY: ROW - 0.01 })).toEqual(held('origin'));
	});

	it('blocks a direct hover over an ineligible block and its subtree', () => {
		const rows: SidebarVirtualRow[] = [
			chatRow('a', { reorderScopeIds: ['a', 'c'] }),
			contextRow('ctx'),
			chatRow('ctx1', { depth: 1, contextOnly: true }),
			chatRow('c', { reorderScopeIds: ['a', 'c'] }),
		];
		expect(project(rows, 'a', { contentY: ROW + 20 })).toEqual(held('blocked'));
		expect(project(rows, 'a', { contentY: 2 * ROW + 20 })).toEqual(held('blocked'));
	});

	it('maps a gap beside an ineligible block onto the eligible peer beyond it', () => {
		const gap = [
			chatRow('a', { reorderScopeIds: ['a', 'c'] }),
			contextRow('ctx'),
			chatRow('c', { reorderScopeIds: ['a', 'c'] }),
		];
		const before = project(gap, 'a', { contentY: 2 * ROW + 1 });
		expect(before).toMatchObject({
			kind: 'target',
			instruction: {
				targetChatId: 'c',
				closestEdge: 'top',
			},
			displacement: { startIndex: 1, endIndex: 1, deltaY: -ROW },
			slot: { top: ROW, height: ROW, state: 'target' },
		});
		expect(project(gap, 'a', { contentY: 92 })).toMatchObject({
			instruction: { targetChatId: 'c', closestEdge: 'top' },
			displacement: before.displacement,
			slot: before.slot,
		});
		expect(project(gap, 'a', { contentY: 92.01 })).toMatchObject({
			instruction: { targetChatId: 'c', closestEdge: 'bottom' },
			displacement: { startIndex: 1, endIndex: 2, deltaY: -ROW },
			slot: { top: 2 * ROW },
		});
	});

	it('maps the same gap symmetrically when dragging the lower peer upward', () => {
		const gap = [
			chatRow('a', { reorderScopeIds: ['a', 'c'] }),
			contextRow('ctx'),
			chatRow('c', { reorderScopeIds: ['a', 'c'] }),
		];
		const after = project(gap, 'c', { contentY: ROW - 1 });
		expect(after).toMatchObject({
			kind: 'target',
			instruction: {
				targetChatId: 'a',
				closestEdge: 'bottom',
			},
			displacement: { startIndex: 1, endIndex: 1, deltaY: ROW },
			slot: { top: ROW, height: ROW, state: 'target' },
		});
		expect(project(gap, 'c', { contentY: 28 })).toMatchObject({
			instruction: { targetChatId: 'a', closestEdge: 'bottom' },
			displacement: after.displacement,
			slot: after.slot,
		});
		expect(project(gap, 'c', { contentY: 27.99 })).toMatchObject({
			instruction: { targetChatId: 'a', closestEdge: 'top' },
			displacement: { startIndex: 0, endIndex: 1, deltaY: ROW },
			slot: { top: 0, height: ROW, state: 'target' },
		});
	});

	it('jumps several consecutive ineligible blocks', () => {
		const [a, c] = scopeRows(['a', 'c']);
		const rows: SidebarVirtualRow[] = [a, contextRow('x1'), contextRow('x2'), c];
		expect(project(rows, 'a', { contentY: 3 * ROW + 1 })).toMatchObject({
			instruction: { targetChatId: 'c', closestEdge: 'top' },
			displacement: { startIndex: 1, endIndex: 2, deltaY: -ROW },
			slot: { top: 2 * ROW, height: ROW, state: 'target' },
		});
		expect(project(rows, 'c', { contentY: ROW - 1 })).toMatchObject({
			instruction: { targetChatId: 'a', closestEdge: 'bottom' },
			displacement: { startIndex: 1, endIndex: 2, deltaY: ROW },
			slot: { top: ROW, height: ROW, state: 'target' },
		});
	});

	it('falls back to the last eligible peer before trailing blockers', () => {
		const [a, c] = scopeRows(['a', 'c']);
		const rows: SidebarVirtualRow[] = [a, c, contextRow('x')];
		expect(project(rows, 'a', { contentY: ROW + 39, grabY: 0 }).instruction).toMatchObject({
			targetChatId: 'c',
			closestEdge: 'bottom',
		});
		expect(project(rows, 'a', { contentY: 400 })).toMatchObject({
			instruction: { targetChatId: 'c', closestEdge: 'bottom' },
			displacement: { startIndex: 1, endIndex: 1, deltaY: -ROW },
			slot: { top: ROW },
		});
		expect(
			project([chatRow('a', { reorderScopeIds: ['a'] }), contextRow('x')], 'a', { contentY: 400 }),
		).toEqual(held('origin'));
	});

	it('moves an unfolded source branch as one unit', () => {
		const rows: SidebarVirtualRow[] = [
			chatRow('a', { reorderScopeIds: ['a', 'b'] }),
			chatRow('a1', { depth: 1, reorderScopeKey: 'a' }),
			chatRow('b', { reorderScopeIds: ['a', 'b'] }),
		];
		expect(project(rows, 'a', { contentY: 112.01 })).toMatchObject({
			instruction: { targetChatId: 'b', closestEdge: 'bottom' },
			displacement: { startIndex: 2, endIndex: 2, deltaY: -2 * ROW },
			slot: { top: ROW, height: 2 * ROW, state: 'target' },
		});
		expect(project(rows, 'a', { contentY: 20 })).toEqual(held('origin', 0, 2 * ROW));
	});

	it('cues an off-screen landing slot with the peer title and edge', () => {
		const ids = Array.from({ length: 10 }, (_, index) => `c${index}`);
		const rows = scopeRows(ids);
		const viewport = { viewportTop: 100, viewportBottom: 300 };
		expect(project(rows, 'c0', { contentY: 1000, ...viewport }).offscreenCue).toEqual({
			edge: 'bottom',
			position: 'after',
			targetTitle: 'c9',
		});
		expect(project(rows, 'c9', { contentY: 20, ...viewport }).offscreenCue).toEqual({
			edge: 'top',
			position: 'before',
			targetTitle: 'c0',
		});
		expect(project(rows, 'c0', { contentY: 1000, viewportTop: 100 }).offscreenCue).toBeNull();
		expect(
			project(rows, 'c0', { contentY: 1000, viewportTop: 100, viewportBottom: 380 }).offscreenCue,
		).toBeNull();
	});

	it('reports the displacement of rows inside the moved range only', () => {
		const displacement = { startIndex: 2, endIndex: 5, deltaY: -ROW };
		expect([1, 2, 4, 5, 6].map((index) => sidebarDragRowDisplacement(displacement, index))).toEqual(
			[0, -ROW, -ROW, -ROW, 0],
		);
		expect(sidebarDragRowDisplacement(null, 3)).toBe(0);
	});

	it('lands immediately beyond the crossed peer, in both directions', () => {
		const ids = Array.from({ length: 12 }, (_, index) => `c${index}`);
		const rows = scopeRows(ids);
		for (let source = 0; source < ids.length; source += 1) {
			for (let peer = 0; peer < ids.length; peer += 1) {
				if (peer === source) continue;
				const below = peer > source;
				const target = layout(rows, ids[source]!).blocks[peer]!;
				const contentY = below ? target.top + 0.3 * ROW + 1 : target.bottom - 0.3 * ROW - 1;
				const expected = ids.filter((_, index) => index !== source);
				expected.splice(peer, 0, ids[source]!);
				expect(
					applySidebarRelativeMove(ids, ids[source]!, {
						kind: 'relative',
						referenceChatId: ids[peer]!,
						position: below ? 'after' : 'before',
					}),
					`${source}->${peer}`,
				).toEqual(expected);
				expect(project(rows, ids[source]!, { contentY }), `${source}->${peer}`).toMatchObject({
					kind: 'target',
					instruction: {
						targetChatId: ids[peer],
						closestEdge: below ? 'bottom' : 'top',
					},
					displacement: {
						startIndex: below ? source + 1 : peer,
						endIndex: below ? peer : source - 1,
						deltaY: below ? -ROW : ROW,
					},
					slot: { top: peer * ROW, height: ROW, state: 'target' },
				});
			}
		}
	});

	it('projects rows produced by the row model', () => {
		const filtered = buildSidebarRowModel(
			projectionInput(
				[chat('context'), delegated('match', 'context'), chat('source'), chat('target')],
				{ matchingChatIds: new Set(['match', 'source', 'target']) },
			),
		).rows;
		const source = filtered.find((row) => row.type === 'chat' && row.chat.id === 'source');
		if (source?.type !== 'chat') throw new Error('expected the filtered source row');
		expect(
			layout(filtered, 'source').blocks.map((block) => [block.chatId, block.eligible]),
		).toEqual([
			['context', false],
			['source', true],
			['target', true],
		]);
		expect(project(filtered, 'source', { contentY: 20 })).toEqual(held('blocked', 2 * ROW));
		expect(project(filtered, 'source', { contentY: 3 * ROW + 12 })).toEqual(
			held('origin', 2 * ROW),
		);
		expect(project(filtered, 'source', { contentY: 3 * ROW + 12.01 })).toMatchObject({
			instruction: {
				targetChatId: 'target',
				closestEdge: 'bottom',
			},
			displacement: { startIndex: 3, endIndex: 3, deltaY: -ROW },
			slot: { top: 3 * ROW },
		});

		const grouped = buildSidebarRowModel(
			projectionInput(
				[
					chat('a', { projectPath: '/tmp/a' }),
					chat('b', { projectPath: '/tmp/b' }),
					chat('c', { projectPath: '/tmp/b' }),
				],
				{ groupingFields: [{ field: 'project', enabled: true }] },
			),
		).rows;
		expect(grouped.map((row) => row.key)).toEqual([
			expect.stringContaining('/tmp/a'),
			'chat:a',
			expect.stringContaining('/tmp/b'),
			'chat:b',
			'chat:c',
		]);
		expect(project(grouped, 'a', { contentY: PROJECT + 20 })).toEqual(inactive);
		expect(project(grouped, 'b', { contentY: PROJECT / 2 })).toEqual(
			held('blocked', 2 * PROJECT + ROW),
		);
		expect(project(grouped, 'b', { contentY: 400 })).toMatchObject({
			instruction: { targetChatId: 'c', closestEdge: 'bottom' },
			displacement: { startIndex: 4, endIndex: 4, deltaY: -ROW },
			slot: { top: 2 * ROW + 2 * PROJECT },
		});
	});

	it('reaches exactly the placements the order controller accepts', () => {
		const random = seededRandom(20261225);
		const pick = <T>(items: readonly T[]): T => items[Math.floor(random() * items.length)]!;
		let placements = 0;
		for (let scenario = 0; scenario < 150; scenario += 1) {
			const chats = Array.from({ length: 2 + Math.floor(random() * 14) }, (_, index) =>
				chat(`c${index}`, {
					parentChatId: index > 0 && random() < 0.35 ? `c${Math.floor(random() * index)}` : null,
					projectPath: pick(['/tmp/a', '/tmp/b', '/tmp/c']),
					isPinned: random() < 0.2,
					isArchived: random() < 0.15,
					lastActivityAt: random() < 0.3 ? '2025-06-01T00:00:00.000Z' : '2026-02-01T00:00:00.000Z',
				}),
			);
			const runs = random() < 0.5 ? [workflowSidebarRun(`r${scenario}`)] : [];
			const allChats = sidebarEntries(
				chats,
				runs,
				[...chats.map((entry) => entry.id), ...runs.map((run) => run.runId)],
				'',
			).allChats;
			const input = projectionInput(allChats, {
				nestDelegatedChats: random() < 0.7,
				separateArchivedBranches: random() < 0.5,
				groupingFields: [
					{ field: 'project', enabled: random() < 0.5 },
					{ field: 'activity', enabled: random() < 0.5 },
					{ field: 'status', enabled: random() < 0.3 },
				],
				matchingChatIds:
					random() < 0.5
						? new Set(allChats.filter(() => random() < 0.7).map((entry) => entry.id))
						: undefined,
				hideIdleDelegatedChats: random() < 0.3,
			});
			const controller = new SidebarOrderController({
				get input() {
					return input;
				},
				write: async () => ({ success: true, chatId: '', orderGroup: 'normal', changed: true }),
				refresh: async () => true,
				sort: async () => ({ changed: false }),
				onError: () => {},
			});
			const rows = controller.projection.rowModel.rows;
			for (const row of rows) {
				const source = sortableRow(row);
				if (!source) continue;
				const id = source.chat.id;
				const folded = foldDraggedBranch(rows, id)?.rows ?? rows;
				const drag = buildSidebarDragLayout(folded, id, options);
				const scope = visibleScopeOrder(folded, source);
				const orderFor = (referenceChatId: string, position: 'before' | 'after') =>
					applySidebarRelativeMove(scope, id, { kind: 'relative', referenceChatId, position }).join(
						' ',
					);
				controller.begin(source.list, id, { ids: source.reorderScopeIds });
				const armed = controller.activeChatId === id;
				controller.cancel();
				const accepted = new Set<string>();
				for (const peer of source.reorderScopeIds) {
					for (const closestEdge of ['top', 'bottom'] as const) {
						controller.begin(source.list, id, { ids: source.reorderScopeIds });
						if (controller.finish({ targetChatId: peer, closestEdge }))
							accepted.add(orderFor(peer, closestEdge === 'top' ? 'before' : 'after'));
					}
				}
				controller.cancel();
				for (const grabY of [0, ROW / 2, ROW]) {
					const reached = new Set<string>();
					for (
						let contentY = -ROW;
						drag && contentY <= drag.totalContentHeight + 4 * ROW;
						contentY += 1
					) {
						const result = projectSidebarDrag(drag, { contentY, grabY, insideViewport: true });
						if (result.kind !== 'target') continue;
						reached.add(
							orderFor(
								result.instruction.targetChatId,
								result.instruction.closestEdge === 'top' ? 'before' : 'after',
							),
						);
					}
					const label = `scenario ${scenario}, source ${id}, grab ${grabY}`;
					expect(drag !== null, label).toBe(armed);
					expect([...reached].sort(), label).toEqual([...accepted].sort());
				}
				placements += accepted.size;
			}
		}
		expect(placements).toBeGreaterThan(500);
	});
});

describe('projectSidebarDrag', () => {
	it('rejects an empty displacement if the last eligible block ends directly before the source', () => {
		const current = layout(scopeRows(['a', 'b']), 'b');
		const blocks = current.blocks.map((block) => ({
			...block,
			eligible: block !== current.source,
		}));
		expect(
			projectSidebarDrag(
				{ ...current, blocks },
				{ contentY: current.blocks.at(-1)!.bottom, grabY: 0, insideViewport: true },
			),
		).toMatchObject({ kind: 'origin', displacement: null, instruction: null });
	});

	it.each([0, 5, 20, 35, 40])(
		'reaches both sides of each peer across two filtered branches with grab %i',
		(grabY) => {
			const [a, c] = scopeRows(['a', 'c']);
			const rows = [
				a,
				contextRow('b'),
				chatRow('b1', { depth: 1 }),
				contextRow('d'),
				chatRow('d1', { depth: 1 }),
				c,
			];
			for (const [source, targetChatId, contentY, closestEdge] of [
				['a', 'c', 201, 'top'],
				['a', 'c', 239, 'bottom'],
				['c', 'a', 39, 'bottom'],
				['c', 'a', 1, 'top'],
			] as const) {
				expect(project(rows, source, { contentY, grabY }).instruction).toMatchObject({
					targetChatId,
					closestEdge,
				});
			}
		},
	);
	it('anchors beyond consecutive short blockers when a tall source is grabbed low', () => {
		const [a, c] = scopeRows(['a', 'c']);
		const rows = [a, contextRow('b'), contextRow('d'), c];
		const drag = layout(rows, 'a');
		const blocks = drag.blocks.map((block, index) =>
			index === 0
				? { ...block, height: 76, enterTop: 22.8, enterBottom: 53.2, bottom: 76 }
				: {
						...block,
						top: block.top + 36,
						bottom: block.bottom + 36,
						enterTop: block.enterTop + 36,
						enterBottom: block.enterBottom + 36,
					},
		);
		expect(
			projectSidebarDrag(
				{ ...drag, blocks, source: blocks[0], totalContentHeight: 196 },
				{ insideViewport: true, contentY: 157, grabY: 70 },
			).instruction,
		).toMatchObject({ targetChatId: 'c', closestEdge: 'top' });
	});

	it.each([
		{ hasFollowingPeer: true, targetChatId: 'c', closestEdge: 'top' },
		{ hasFollowingPeer: false, targetChatId: 'a', closestEdge: 'bottom' },
	] as const)(
		'searches both ways past two blockers from a tall zero-grab source: $hasFollowingPeer',
		({ hasFollowingPeer, targetChatId, closestEdge }) => {
			const ids = ['s', 'a', 'c'];
			const short = (id: string) =>
				chatRow(id, { chat: chat(id, { projectPath: '' }), reorderScopeIds: ids });
			const blocker = (id: string) => contextRow(id, { chat: chat(id, { projectPath: '' }) });
			const rows = [
				chatRow('s', { reorderScopeIds: ids }),
				short('a'),
				blocker('x1'),
				blocker('x2'),
				...(hasFollowingPeer ? [short('c')] : []),
			];
			const drag = layout(rows, 's', { showProjectPath: true });
			expect(drag.source.height).toBe(58);
			expect(
				projectSidebarDrag(drag, { contentY: 90, grabY: 0, insideViewport: true }).instruction,
			).toMatchObject({ targetChatId, closestEdge });
		},
	);
	it.each([0, 1, 29, 57, 58])(
		'reaches the far side of shorter workflow peers with grab %i',
		(grabY) => {
			const ids = ['a', 'run'];
			const source = chatRow('a', { reorderScopeIds: ids });
			const run = workflowRunRow('run', { reorderScopeIds: ids });
			const peer = { ...run, run: { ...run.run, projectPath: '' } };
			for (const gap of [[], [contextRow('blocked')]]) {
				for (const down of [true, false]) {
					const rows = down ? [source, ...gap, peer] : [peer, ...gap, source];
					const drag = layout([...rows, sectionHeaderRow('end', 0)], 'a', {
						showProjectPath: true,
					});
					const target = drag.blocks[down ? drag.blocks.length - 1 : 0];
					expect(drag.source.height).toBe(58);
					expect(target.height).toBe(40);
					const at = (contentY: number) =>
						projectSidebarDrag(drag, { contentY, grabY, insideViewport: true }).instruction;
					expect(at(down ? target.bottom - 1 : target.top)).toMatchObject({
						targetChatId: 'run',
						closestEdge: down ? 'bottom' : 'top',
					});
					if (gap.length)
						expect(at(down ? target.top : target.bottom - 1)).toMatchObject({
							targetChatId: 'run',
							closestEdge: down ? 'top' : 'bottom',
						});
				}
			}
		},
	);
});

describe('projectSidebarDrag boundary monotonicity sweeps', () => {
	const tallChat = (id: string, ids: readonly string[]) =>
		chatRow(id, { reorderScopeIds: [...ids] });
	const shortChat = (id: string, ids: readonly string[]) =>
		chatRow(id, { chat: chat(id, { projectPath: '' }), reorderScopeIds: [...ids] });
	const shortRun = (id: string, ids: readonly string[]) => {
		const base = workflowRunRow(id, { reorderScopeIds: [...ids] });
		return { ...base, run: { ...base.run, projectPath: '' } };
	};
	const contextBlock = (id: string) => contextRow(id, { chat: chat(id, { projectPath: '' }) });

	const topologies = [
		{
			downName: 'keeps slot position monotonic across short run and tall peer downward',
			upName: 'keeps slot position monotonic across short run and tall peer upward',
			sourceId: 'B',
			heights: [58, 40, 58],
			eligibility: [true, true, true],
			rows: () => {
				const ids = ['B', 'run', 'D'];
				return [tallChat('B', ids), shortRun('run', ids), tallChat('D', ids)];
			},
		},
		{
			downName: 'keeps slot position monotonic across three short peers downward',
			upName: 'keeps slot position monotonic across three short peers upward',
			sourceId: 's',
			heights: [58, 40, 40, 40],
			eligibility: [true, true, true, true],
			rows: () => {
				const ids = ['s', 'b', 'c', 'd'];
				return [tallChat('s', ids), shortChat('b', ids), shortChat('c', ids), shortChat('d', ids)];
			},
		},
		{
			downName: 'keeps slot position monotonic across a filtered branch gap downward',
			upName: 'keeps slot position monotonic across a mirrored filtered branch gap upward',
			sourceId: 'B',
			heights: [58, 40, 40, 40, 58],
			eligibility: [true, false, false, true, true],
			rows: () => {
				const ids = ['B', 'run', 'D'];
				return [
					tallChat('B', ids),
					contextBlock('ctx'),
					contextBlock('ctxChild'),
					shortRun('run', ids),
					tallChat('D', ids),
				];
			},
		},
		{
			downName: 'keeps slot position monotonic past one filtered gap between short peers downward',
			upName: 'keeps slot position monotonic past one filtered gap between short peers upward',
			sourceId: 's',
			heights: [58, 40, 40, 40],
			eligibility: [true, true, false, true],
			rows: () => {
				const ids = ['s', 'b', 'c'];
				return [tallChat('s', ids), shortChat('b', ids), contextBlock('x'), shortChat('c', ids)];
			},
		},
	];
	const reverseRows = (rows: SidebarVirtualRow[]): SidebarVirtualRow[] =>
		[...rows].reverse().map((row) => {
			const sortable = sortableRow(row);
			if (!sortable) return row;
			const reversed = { ...sortable, reorderScopeIds: [...sortable.reorderScopeIds].reverse() };
			return row.type === 'chat' ? reversed : { ...row, sortable: reversed };
		});
	const scenarios: Array<{
		name: string;
		sourceId: string;
		direction: 'down' | 'up';
		heights: readonly number[];
		eligibility: readonly boolean[];
		rows: () => SidebarVirtualRow[];
	}> = topologies.flatMap((topology) => [
		{
			name: topology.downName,
			sourceId: topology.sourceId,
			direction: 'down',
			heights: topology.heights,
			eligibility: topology.eligibility,
			rows: topology.rows,
		},
		{
			name: topology.upName,
			sourceId: topology.sourceId,
			direction: 'up',
			heights: [...topology.heights].reverse(),
			eligibility: [...topology.eligibility].reverse(),
			rows: () => reverseRows(topology.rows()),
		},
	]);

	it.each(scenarios)('$name', ({ sourceId, direction, heights, eligibility, rows: makeRows }) => {
		const rows = makeRows();
		const drag = layout(rows, sourceId, { showProjectPath: true });
		expect(drag.blocks.map((block) => block.height)).toEqual(heights);
		expect(drag.blocks.map((block) => block.eligible)).toEqual(eligibility);
		const sourceRow = sortableRow(rows[drag.blocks[drag.sourceBlockIndex]!.startIndex]);
		if (!sourceRow) throw new Error('expected a sortable source row');
		const orderScope = visibleScopeOrder(rows, sourceRow);
		const originOrder = orderScope.join(' ');
		const expectedOrders = new Set<string>();
		for (const ref of drag.blocks.flatMap((block) => (block.eligible ? [block.chatId] : []))) {
			if (ref === sourceId) continue;
			for (const position of ['before', 'after'] as const) {
				const order = applySidebarRelativeMove(orderScope, sourceId, {
					kind: 'relative',
					referenceChatId: ref,
					position,
				}).join(' ');
				if (order !== originOrder) expectedOrders.add(order);
			}
		}

		const down = direction === 'down';
		const startY = down ? drag.blocks[0].top : drag.blocks.at(-1)!.bottom;
		const endY = down ? drag.blocks.at(-1)!.bottom : drag.blocks[0].top;
		const steps = Math.round(Math.abs(endY - startY) * 2);

		for (const grabY of [0, 1, 29, 57, 58]) {
			let previousTop = down ? Number.NEGATIVE_INFINITY : Number.POSITIVE_INFINITY;
			let leftOrigin = false;
			let sawOrigin = false;
			const reachedOrders = new Set<string>();
			for (let step = 0; step <= steps; step += 1) {
				const contentY = startY + (down ? 1 : -1) * step * 0.5;
				const result = projectSidebarDrag(drag, { contentY, grabY, insideViewport: true });
				if (result.kind === 'origin') sawOrigin = true;
				if (result.kind === 'target') {
					const position = result.instruction.closestEdge === 'top' ? 'before' : 'after';
					const order = applySidebarRelativeMove(orderScope, sourceId, {
						kind: 'relative',
						referenceChatId: result.instruction.targetChatId,
						position,
					}).join(' ');
					if (order !== originOrder) reachedOrders.add(order);
				}
				const hit = drag.blocks.find((block) => block.bottom > contentY);
				if (!hit?.eligible || !result.slot) continue;
				if (down) expect(result.slot.top).toBeGreaterThanOrEqual(previousTop);
				else expect(result.slot.top).toBeLessThanOrEqual(previousTop);
				if (result.slot.state === 'target') leftOrigin = true;
				if (leftOrigin) expect(result.slot.state).toBe('target');
				previousTop = result.slot.top;
			}
			expect(sawOrigin, `grabY=${grabY} reaches origin`).toBe(true);
			expect([...reachedOrders].sort(), `grabY=${grabY} legal placements`).toEqual(
				[...expectedOrders].sort(),
			);
		}
	});
});
