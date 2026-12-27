import { clamp } from '$lib/utils/clamp';
import type { VirtualItem } from '$lib/virt/virtual-list-types.js';
import type { PersistedChatOrderGroup } from '$shared/chat-order-contracts';
import type { ChatItemLayout } from '$lib/layout/chat-item-layout.js';
import type { SidebarEntry } from './sidebar-workflow-rows';
import type { SidebarRowSizing } from './sidebar-display-options.js';
import type { WorkflowSidebarRun } from '$shared/workflow-types';

export const SINGLE_LINE_CHAT_ROW_HEIGHT = 40;
export const COMPACT_CHAT_ROW_HEIGHT = 62;
export const DESKTOP_CHAT_ROW_HEIGHT = 76;
const PROJECT_PATH_LINE_HEIGHT = 18;
const PROJECT_HEADER_ROW_HEIGHT = 32;
const SECTION_HEADER_ROW_HEIGHT = 28;
export const EXECUTOR_HEADER_ROW_HEIGHT = 36;
export const DEFAULT_CHAT_ROW_OVERSCAN = 8;
export const CHAT_ROW_SEPARATOR_SLOT_HEIGHT = 2;

export const SIDEBAR_WORKFLOW_RUN_KEY_PREFIX = 'run:';

const SIDEBAR_BASE_INSET = 12;
const SIDEBAR_NESTING_STEP = 12;

export function sidebarHeaderInset(depth: number): number {
	return SIDEBAR_BASE_INSET + depth * SIDEBAR_NESTING_STEP;
}

function groupContentInset(depth: number): number {
	return depth === 0 ? SIDEBAR_BASE_INSET : sidebarHeaderInset(depth - 1);
}

export function sidebarTreeInset(row: SidebarVirtualRow, depth = row.depth): number {
	const hasGroupHeader = row.depth > (row.tree?.delegationDepth ?? 0);
	if (hasGroupHeader) return groupContentInset(depth);
	return SIDEBAR_BASE_INSET + depth * SIDEBAR_NESTING_STEP;
}

export function sidebarChatInset(
	row: SidebarVirtualChatRow | SidebarVirtualWorkflowRunRow,
	layout: ChatItemLayout,
): number {
	if (layout === 'single-line') return sidebarTreeInset(row);
	return groupContentInset(row.depth);
}

export interface SidebarTreeContinuation {
	readonly depth: number;
	readonly outer: SidebarTreeContinuation | null;
}

export interface SidebarTreeScope {
	parentDepth: number;
	delegationDepth: number;
	continuations: SidebarTreeContinuation | null;
}

export interface SidebarTreeGuide extends SidebarTreeScope {
	isLastChild: boolean;
}

export interface SidebarVirtualProjectHeaderRow {
	executorId?: string;
	type: 'project-header';
	key: string;
	depth: number;
	tree?: SidebarTreeGuide;
	projectKey: string;
	collapseKey: string;
	projectPath: string;
	count: number;
	containsChat: (chatId: string) => boolean;
	isCollapsed: boolean;
	executorGrouped?: boolean;
	showParentPath?: boolean;
}

export interface SidebarVirtualExecutorHeaderRow {
	type: 'executor-header';
	key: string;
	depth: number;
	tree?: SidebarTreeGuide;
	executorId: string;
	collapseKey: string;
	count: number;
	containsChat: (chatId: string) => boolean;
	isCollapsed: boolean;
}

export type SidebarChatSection =
	'active' | 'inactive' | 'archived' | 'in-progress' | 'ready-for-review' | 'caught-up';

export interface SidebarVirtualSectionHeaderRow {
	type: 'section-header';
	key: string;
	depth: number;
	tree?: SidebarTreeGuide;
	section: SidebarChatSection;
	count: number;
	containsChat: (chatId: string) => boolean;
	isCollapsed: boolean;
}

export interface SidebarVirtualChatRow {
	type: 'chat';
	key: string;
	depth: number;
	tree?: SidebarTreeGuide;
	chat: SidebarEntry;
	list: PersistedChatOrderGroup;
	isPinned: boolean;
	isArchived: boolean;
	reorderScopeKey: string;
	reorderScopeIds: string[];
	contextOnly?: boolean;
	branch?: {
		collapseKey: string;
		isCollapsed: boolean;
		collapsible: boolean;
		descendants: number;
		unread: number;
		processing: number;
		activity: number;
		containsChat: (chatId: string) => boolean;
	};
	executorGrouped?: boolean;
	section?: SidebarChatSection;
}

export interface SidebarVirtualWorkflowRunRow {
	type: 'workflow-run';
	sortable: SidebarVirtualChatRow;
	key: string;
	depth: number;
	tree?: SidebarTreeGuide;
	run: WorkflowSidebarRun;
	isCollapsed: boolean;
	collapsible: boolean;
	containsChat: (chatId: string) => boolean;
	unread: number;
	processing: number;
	selected: boolean;
	jumpChatIds: string[];
}

export type SidebarVirtualHeaderRow =
	SidebarVirtualExecutorHeaderRow | SidebarVirtualProjectHeaderRow | SidebarVirtualSectionHeaderRow;

export type SidebarVirtualRow =
	SidebarVirtualHeaderRow | SidebarVirtualChatRow | SidebarVirtualWorkflowRunRow;

export type SidebarTreeRow = SidebarVirtualRow & { tree: SidebarTreeGuide };

export function showsSidebarTreeGuides(
	row: SidebarVirtualRow,
	layout: ChatItemLayout,
): row is SidebarTreeRow {
	return layout === 'single-line' && Boolean(row.tree);
}

export type SidebarChatOrderMap = Record<PersistedChatOrderGroup, string[]>;

export interface SidebarRowModel {
	rows: SidebarVirtualRow[];
	visibleChatIds: string[];
	matchingChatIds: string[];
	actionableChatIds: string[];
}

export function sidebarDisplayRows(
	rows: SidebarVirtualRow[],
	layout: ChatItemLayout,
): SidebarVirtualRow[] {
	if (layout === 'single-line') return rows;
	return rows.map((row) =>
		row.tree ? { ...row, depth: row.depth - row.tree.delegationDepth } : row,
	);
}

type ResolvedRowSizing = {
	chatItemLayout: ChatItemLayout;
	showProjectPath: boolean;
	chatFontScale: number;
	uiScale: number;
	densityScale: number;
};

function resolveRowSizing(
	sizingOrLayout: SidebarRowSizing | ChatItemLayout,
	showProjectPath: boolean,
	chatFontScale: number,
	uiScale: number,
	densityScale: number,
): ResolvedRowSizing {
	if (typeof sizingOrLayout === 'string') {
		return {
			chatItemLayout: sizingOrLayout,
			showProjectPath,
			chatFontScale,
			uiScale,
			densityScale,
		};
	}
	return {
		chatItemLayout: sizingOrLayout.chatItemLayout,
		showProjectPath: sizingOrLayout.showProjectPath,
		chatFontScale: sizingOrLayout.chatFontScale,
		uiScale: sizingOrLayout.uiScale ?? 1,
		densityScale: sizingOrLayout.densityScale ?? 1,
	};
}

export function estimateSidebarVirtualRowSize(
	row: SidebarVirtualRow | undefined,
	sizing: SidebarRowSizing,
): number;
export function estimateSidebarVirtualRowSize(
	row: SidebarVirtualRow | undefined,
	chatItemLayout: ChatItemLayout,
	showProjectPath?: boolean,
	chatFontScale?: number,
	uiScale?: number,
	densityScale?: number,
): number;
export function estimateSidebarVirtualRowSize(
	row: SidebarVirtualRow | undefined,
	sizingOrLayout: SidebarRowSizing | ChatItemLayout,
	showProjectPath = false,
	chatFontScale = 1,
	uiScale = 1,
	densityScale = 1,
): number {
	const sizing = resolveRowSizing(
		sizingOrLayout,
		showProjectPath,
		chatFontScale,
		uiScale,
		densityScale,
	);
	if (row?.type === 'executor-header') {
		return Math.ceil(
			(16 + (EXECUTOR_HEADER_ROW_HEIGHT - 16) * sizing.densityScale) * sizing.uiScale,
		);
	}
	if (row?.type === 'project-header') {
		return Math.ceil(
			(16 + (PROJECT_HEADER_ROW_HEIGHT - 16) * sizing.densityScale) * sizing.uiScale,
		);
	}
	if (row?.type === 'section-header') {
		return Math.ceil(
			(14 + (SECTION_HEADER_ROW_HEIGHT - 14) * sizing.densityScale) * sizing.uiScale,
		);
	}
	const textScale = Math.max(1, sizing.chatFontScale) * sizing.uiScale;
	const hasPath = Boolean(
		sizing.showProjectPath &&
		(row?.type === 'workflow-run' ? row.run : row?.chat)?.projectPath?.trim(),
	);
	const pathText = hasPath ? 15 : 0;
	const pathSpacing = hasPath ? PROJECT_PATH_LINE_HEIGHT - 15 : 0;
	let baseText: number;
	let baseSpacing: number;
	switch (sizing.chatItemLayout) {
		case 'single-line':
			baseText = 24;
			baseSpacing = SINGLE_LINE_CHAT_ROW_HEIGHT - 24;
			break;
		case 'compact':
			baseText = 50;
			baseSpacing = COMPACT_CHAT_ROW_HEIGHT - 50;
			break;
		case 'detailed':
			baseText = 66;
			baseSpacing = DESKTOP_CHAT_ROW_HEIGHT - 66;
			break;
	}
	return Math.ceil(
		(baseText + pathText) * textScale +
			(baseSpacing + pathSpacing) * textScale * sizing.densityScale,
	);
}

function snapCssPixel(value: number, pixelRatio: number): number {
	const ratio = Math.max(pixelRatio, 1);
	return Math.round(value * ratio) / ratio;
}

export interface SidebarChatSeparatorItem {
	key: string | number;
	top: number;
	left: number;
	height: number;
}

export function computeSidebarSeparatorItems(
	virtualItems: readonly VirtualItem[],
	rows: readonly SidebarVirtualRow[],
	separatorLineHeight: number,
	separatorPixelRatio: number,
): SidebarChatSeparatorItem[] {
	return virtualItems
		.flatMap((virtualItem) => {
			const row = rows[virtualItem.index];
			return row?.type === 'chat' || row?.type === 'workflow-run' ? [{ row, virtualItem }] : [];
		})
		.map(({ row, virtualItem }) => {
			const slotStart = virtualItem.start + virtualItem.size - CHAT_ROW_SEPARATOR_SLOT_HEIGHT;
			const slotEnd = virtualItem.start + virtualItem.size;
			const preferredTop = slotStart + (CHAT_ROW_SEPARATOR_SLOT_HEIGHT - separatorLineHeight) / 2;
			const top = clamp(
				snapCssPixel(preferredTop, separatorPixelRatio),
				slotStart,
				slotEnd - separatorLineHeight,
			);
			return {
				key: row.key,
				top,
				left: groupContentInset(row.depth),
				height: separatorLineHeight,
			};
		});
}
