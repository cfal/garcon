import type { ChatItemLayout } from '$lib/layout/chat-item-layout';
import { clamp } from '$lib/utils/clamp';
import {
	estimateSidebarVirtualRowSize,
	type SidebarVirtualChatRow,
	type SidebarVirtualRow,
} from '$lib/sidebar/display/sidebar-virtual-chat-list';

interface SidebarDropInstruction {
	readonly targetChatId: string;
	readonly closestEdge: 'top' | 'bottom';
}

export function sortableRow(row: SidebarVirtualRow): SidebarVirtualChatRow | null {
	if (row.type === 'chat') return row;
	return row.type === 'workflow-run' ? row.sortable : null;
}

const ENTRY_ROW_THRESHOLD = 0.3;

interface SidebarDragRowSizing {
	readonly chatItemLayout: ChatItemLayout;
	readonly showProjectPath: boolean;
	readonly chatFontScale: number;
	readonly uiScale?: number;
	readonly densityScale?: number;
}

export interface FoldedSidebarDragBranch {
	readonly rows: SidebarVirtualRow[];
	readonly foldedCount: number;
}

function rowSize(row: SidebarVirtualRow, sizing: SidebarDragRowSizing): number {
	return estimateSidebarVirtualRowSize(
		row,
		sizing.chatItemLayout,
		sizing.showProjectPath,
		sizing.chatFontScale,
		sizing.uiScale ?? 1,
		sizing.densityScale ?? 1,
	);
}

function branchEnd(rows: readonly SidebarVirtualRow[], index: number): number {
	const depth = rows[index].depth;
	let end = index + 1;
	while (end < rows.length && rows[end].depth > depth) end += 1;
	return end;
}

export function foldDraggedBranch(
	rows: readonly SidebarVirtualRow[],
	sourceChatId: string,
): FoldedSidebarDragBranch | null {
	const sourceIndex = rows.findIndex((row) => sortableRow(row)?.chat.id === sourceChatId);
	const foldEnd = sourceIndex < 0 ? -1 : branchEnd(rows, sourceIndex);
	if (foldEnd <= sourceIndex + 1) return null;
	let foldedCount = 0;
	for (let index = sourceIndex + 1; index < foldEnd; index += 1) {
		const row = rows[index];
		if (row.type === 'chat' || row.type === 'workflow-run') foldedCount += 1;
	}
	return {
		rows: [...rows.slice(0, sourceIndex + 1), ...rows.slice(foldEnd)],
		foldedCount,
	};
}

export function foldScrollCompensationPadding(input: {
	readonly scrollTop: number;
	readonly viewportHeight: number;
	readonly foldedSizerSize: number;
	readonly baseBottomPadding: number;
}): number {
	if (input.scrollTop <= 0) return 0;
	return Math.max(
		0,
		input.scrollTop + input.viewportHeight - (input.foldedSizerSize + input.baseBottomPadding),
	);
}

interface SidebarDragBlock {
	readonly chatId: string;
	readonly title: string;
	readonly startIndex: number;
	readonly endIndex: number;
	readonly top: number;
	readonly bottom: number;
	readonly height: number;
	readonly enterTop: number;
	readonly enterBottom: number;
	readonly eligible: boolean;
}

export interface SidebarDragLayout {
	readonly blocks: readonly SidebarDragBlock[];
	readonly source: SidebarDragBlock;
	readonly sourceBlockIndex: number;
	readonly reachesListEnd: boolean;
	readonly totalContentHeight: number;
}

export interface SidebarDragLayoutOptions extends SidebarDragRowSizing {
	readonly includeWorkflowRuns: boolean;
}

export function buildSidebarDragLayout(
	rows: readonly SidebarVirtualRow[],
	sourceChatId: string,
	options: SidebarDragLayoutOptions,
): SidebarDragLayout | null {
	const sourceIndex = rows.findIndex((row) => sortableRow(row)?.chat.id === sourceChatId);
	const source = sourceIndex < 0 ? null : sortableRow(rows[sourceIndex]);
	if (!source) return null;
	const eligibleIds = new Set(source.reorderScopeIds);
	const offsets = [0];
	for (const row of rows) offsets.push(offsets[offsets.length - 1] + rowSize(row, options));
	let sourceBlockIndex = -1;
	const blocks: SidebarDragBlock[] = [];
	for (let index = 0; index < rows.length;) {
		const sortable = sortableRow(rows[index]);
		if (!sortable || sortable.reorderScopeKey !== source.reorderScopeKey) {
			index += 1;
			continue;
		}
		const endIndex = branchEnd(rows, index) - 1;
		const top = offsets[index];
		const bottom = offsets[endIndex + 1];
		if (index === sourceIndex) sourceBlockIndex = blocks.length;
		const inScope = eligibleIds.has(sortable.chat.id);
		blocks.push({
			chatId: sortable.chat.id,
			title: sortable.chat.title,
			startIndex: index,
			endIndex,
			top,
			bottom,
			height: bottom - top,
			enterTop: top + ENTRY_ROW_THRESHOLD * (offsets[index + 1] - top),
			enterBottom: bottom - ENTRY_ROW_THRESHOLD * (bottom - offsets[endIndex]),
			eligible: inScope && (rows[index].type === 'chat' || options.includeWorkflowRuns),
		});
		index = endIndex + 1;
	}
	const sourceBlock = blocks[sourceBlockIndex];
	if (!sourceBlock?.eligible) return null;
	return {
		blocks,
		sourceBlockIndex,
		source: sourceBlock,
		reachesListEnd: blocks[blocks.length - 1].endIndex === rows.length - 1,
		totalContentHeight: offsets[rows.length],
	};
}

interface SidebarDragSlot {
	readonly top: number;
	readonly height: number;
	readonly state: 'origin' | 'target';
}

export interface SidebarDragDisplacement {
	readonly startIndex: number;
	readonly endIndex: number;
	readonly deltaY: number;
}

export function sidebarDragRowDisplacement(
	displacement: SidebarDragDisplacement | null,
	rowIndex: number,
): number {
	if (!displacement || rowIndex < displacement.startIndex || rowIndex > displacement.endIndex)
		return 0;
	return displacement.deltaY;
}

interface SidebarDragOffscreenCue {
	readonly edge: 'top' | 'bottom';
	readonly position: 'before' | 'after';
	readonly targetTitle: string;
}

interface InactiveSidebarDragProjection {
	readonly kind: 'inactive';
	readonly instruction: null;
	readonly slot: null;
	readonly displacement: null;
	readonly offscreenCue: null;
}

interface HeldSidebarDragProjection {
	readonly kind: 'blocked' | 'origin';
	readonly instruction: null;
	readonly slot: SidebarDragSlot;
	readonly displacement: null;
	readonly offscreenCue: null;
}

interface TargetSidebarDragProjection {
	readonly kind: 'target';
	readonly instruction: SidebarDropInstruction;
	readonly slot: SidebarDragSlot;
	readonly displacement: SidebarDragDisplacement;
	readonly offscreenCue: SidebarDragOffscreenCue | null;
}

export type SidebarDragProjection =
	InactiveSidebarDragProjection | HeldSidebarDragProjection | TargetSidebarDragProjection;

export interface SidebarDragProjectionInput {
	readonly contentY: number;
	readonly grabY: number;
	readonly insideViewport: boolean;
	readonly viewportTop?: number;
	readonly viewportBottom?: number;
}

const INACTIVE: InactiveSidebarDragProjection = {
	kind: 'inactive',
	instruction: null,
	slot: null,
	displacement: null,
	offscreenCue: null,
};

function held(layout: SidebarDragLayout, kind: 'blocked' | 'origin'): HeldSidebarDragProjection {
	return {
		kind,
		instruction: null,
		slot: { top: layout.source.top, height: layout.source.height, state: 'origin' },
		displacement: null,
		offscreenCue: null,
	};
}

function projectTarget(
	layout: SidebarDragLayout,
	input: SidebarDragProjectionInput,
	anchorIndex: number,
	anchorEdge: SidebarDropInstruction['closestEdge'],
): SidebarDragProjection {
	const { blocks, source } = layout;
	const anchor = blocks[anchorIndex];
	const gapRow = anchorEdge === 'bottom' ? anchor.endIndex + 1 : anchor.startIndex;
	if (gapRow === source.startIndex || gapRow === source.endIndex + 1) return held(layout, 'origin');
	const downward = gapRow > source.endIndex;
	const displacement: SidebarDragDisplacement = downward
		? { startIndex: source.endIndex + 1, endIndex: gapRow - 1, deltaY: -layout.source.height }
		: { startIndex: gapRow, endIndex: source.startIndex - 1, deltaY: layout.source.height };
	const gapEdge = anchorEdge === 'bottom' ? anchor.bottom : anchor.top;
	const slot: SidebarDragSlot = {
		top: downward ? gapEdge - source.height : gapEdge,
		height: layout.source.height,
		state: 'target',
	};
	const instruction: SidebarDropInstruction = {
		targetChatId: anchor.chatId,
		closestEdge: anchorEdge,
	};
	const { viewportTop, viewportBottom } = input;
	return {
		kind: 'target',
		instruction,
		slot,
		displacement,
		offscreenCue:
			viewportTop === undefined || viewportBottom === undefined
				? null
				: offscreenCueFor(slot, anchor, anchorEdge, viewportTop, viewportBottom),
	};
}

function offscreenCueFor(
	slot: SidebarDragSlot,
	anchor: SidebarDragBlock,
	anchorEdge: SidebarDropInstruction['closestEdge'],
	viewportTop: number,
	viewportBottom: number,
): SidebarDragOffscreenCue | null {
	const edge =
		slot.top + slot.height <= viewportTop ? 'top' : slot.top >= viewportBottom ? 'bottom' : null;
	if (edge === null) return null;
	return {
		edge,
		position: anchorEdge === 'top' ? 'before' : 'after',
		targetTitle: anchor.title,
	};
}

function firstBlock(
	blocks: readonly SidebarDragBlock[],
	predicate: (block: SidebarDragBlock) => boolean,
) {
	let low = 0,
		high = blocks.length;
	while (low < high) {
		const mid = Math.floor((low + high) / 2);
		if (predicate(blocks[mid])) high = mid;
		else low = mid + 1;
	}
	return low;
}
export function projectSidebarDrag(
	layout: SidebarDragLayout | null,
	input: SidebarDragProjectionInput,
): SidebarDragProjection {
	if (!layout || !input.insideViewport || layout.blocks.length < 2) return INACTIVE;
	const { blocks } = layout;
	const { contentY } = input;
	if (contentY < blocks[0].top) return held(layout, 'blocked');
	if (contentY >= blocks[blocks.length - 1].bottom) {
		if (!layout.reachesListEnd) return held(layout, 'blocked');
		let lastEligible = blocks.length - 1;
		while (lastEligible >= 0 && !blocks[lastEligible].eligible) lastEligible -= 1;
		return lastEligible < 0
			? held(layout, 'origin')
			: projectTarget(layout, input, lastEligible, 'bottom');
	}
	const hit = firstBlock(blocks, (block) => block.bottom > contentY);
	const peer = blocks[hit];
	if (!peer?.eligible || contentY < peer.top) return held(layout, 'blocked');
	const source = layout.sourceBlockIndex;
	const virtualY =
		contentY + layout.source.height / 2 - clamp(input.grabY, 0, layout.source.height);
	let crossed = source;
	if (virtualY > blocks[source].bottom)
		crossed = firstBlock(blocks, (block) => block.enterTop >= virtualY) - 1;
	else if (virtualY < blocks[source].top)
		crossed = firstBlock(blocks, (block) => block.enterBottom > virtualY);
	if (hit > source) {
		if (!blocks[hit - 1].eligible && contentY < peer.enterTop)
			return projectTarget(layout, input, hit, 'top');
		crossed = Math.max(crossed, contentY >= peer.enterBottom ? hit : hit - 1);
	} else if (hit < source) {
		if (!blocks[hit + 1].eligible && contentY > peer.enterBottom)
			return projectTarget(layout, input, hit, 'bottom');
		crossed = Math.min(crossed, contentY <= peer.enterTop ? hit : hit + 1);
	}
	return projectCrossedBlock(layout, input, crossed);
}
function projectCrossedBlock(
	layout: SidebarDragLayout,
	input: SidebarDragProjectionInput,
	crossed: number,
): SidebarDragProjection {
	const { blocks, sourceBlockIndex: source } = layout;
	if (crossed === source) return held(layout, 'origin');
	const direction = crossed > source ? 1 : -1;
	if (blocks[crossed].eligible)
		return projectTarget(layout, input, crossed, direction === 1 ? 'bottom' : 'top');
	for (let index = crossed + direction; blocks[index]; index += direction) {
		if (blocks[index].eligible)
			return projectTarget(layout, input, index, direction === 1 ? 'top' : 'bottom');
	}
	for (let index = crossed - direction; index !== source; index -= direction) {
		if (blocks[index].eligible)
			return projectTarget(layout, input, index, direction === 1 ? 'bottom' : 'top');
	}
	return held(layout, 'origin');
}
