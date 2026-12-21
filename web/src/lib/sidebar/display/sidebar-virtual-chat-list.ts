import type { VirtualItem } from '$lib/virt/virtual-list-types.js';
import type { PersistedChatOrderGroup } from '$shared/chat-order-contracts';
import type { ChatItemLayout } from '$lib/layout/chat-item-layout.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { WorkflowSidebarRun } from '$shared/workflow-types';

export const SINGLE_LINE_CHAT_ROW_HEIGHT = 40;
export const COMPACT_CHAT_ROW_HEIGHT = 62;
export const DESKTOP_CHAT_ROW_HEIGHT = 76;
const PROJECT_PATH_LINE_HEIGHT = 18;
export const PROJECT_HEADER_ROW_HEIGHT = 32;
export const SECTION_HEADER_ROW_HEIGHT = 28;
export const EXECUTOR_HEADER_ROW_HEIGHT = 36;
export const WORKFLOW_RUN_ROW_HEIGHT = SINGLE_LINE_CHAT_ROW_HEIGHT;
export const WORKFLOW_GROUP_ROW_HEIGHT = PROJECT_HEADER_ROW_HEIGHT;
export const WORKFLOW_BAND_ROW_HEIGHT = SECTION_HEADER_ROW_HEIGHT;
export const DEFAULT_CHAT_ROW_OVERSCAN = 8;
export const CHAT_ROW_SEPARATOR_SLOT_HEIGHT = 2;

export const SIDEBAR_WORKFLOW_RUN_KEY_PREFIX = 'run:';
export const SIDEBAR_WORKFLOW_GROUP_KEY_PREFIX = 'run-group:';
export const SIDEBAR_WORKFLOW_BAND_KEY = 'workflow-band';

export type SidebarWorkflowFilter = 'all' | 'chats' | 'workflows';

export function sidebarWorkflowRunKey(runId: string): string {
	return `${SIDEBAR_WORKFLOW_RUN_KEY_PREFIX}${runId}`;
}

export function sidebarWorkflowGroupKey(identity: string): string {
	return `${SIDEBAR_WORKFLOW_GROUP_KEY_PREFIX}${identity}`;
}

const SIDEBAR_HEADER_BASE_INSET = 6;
const SIDEBAR_CHAT_BASE_INSET = 12;
const SIDEBAR_NESTING_STEP = 12;

export function sidebarHeaderInset(depth: number): number {
	return SIDEBAR_HEADER_BASE_INSET + depth * SIDEBAR_NESTING_STEP;
}

function groupContentInset(depth: number): number {
	return depth === 0 ? SIDEBAR_CHAT_BASE_INSET : sidebarHeaderInset(depth - 1);
}

export function sidebarTreeInset(row: SidebarVirtualRow, depth = row.depth): number {
	const hasGroupHeader = row.depth > (row.tree?.delegationDepth ?? 0);
	if (hasGroupHeader) return groupContentInset(depth);
	return SIDEBAR_CHAT_BASE_INSET + depth * SIDEBAR_NESTING_STEP;
}

export function sidebarChatInset(row: SidebarVirtualChatRow, layout: ChatItemLayout): number {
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
	chat: ChatSessionRecord;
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
	readonly searchForcedOpen?: boolean;
}

export interface SidebarVirtualWorkflowGroupRow {
	type: 'workflow-group';
	key: string;
	depth: number;
	tree?: SidebarTreeGuide;
	name: string;
	count: number;
	isCollapsed: boolean;
	containsChat: (chatId: string) => boolean;
	unread: number;
	processing: number;
	selected: boolean;
	readonly searchForcedOpen?: boolean;
}

export interface SidebarVirtualWorkflowBandRow {
	type: 'workflow-band';
	actionableCount?: number;
	key: string;
	depth: number;
	tree?: SidebarTreeGuide;
	count: number;
	isCollapsed: boolean;
	containsChat: (chatId: string) => boolean;
	readonly searchForcedOpen?: boolean;
}

export type SidebarVirtualWorkflowRow =
	| SidebarVirtualWorkflowRunRow
	| SidebarVirtualWorkflowGroupRow
	| SidebarVirtualWorkflowBandRow;

export type SidebarVirtualHeaderRow =
	| SidebarVirtualExecutorHeaderRow
	| SidebarVirtualProjectHeaderRow
	| SidebarVirtualSectionHeaderRow;

export type SidebarVirtualRow =
	| SidebarVirtualHeaderRow
	| SidebarVirtualChatRow
	| SidebarVirtualWorkflowRow;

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

export function estimateSidebarVirtualRowSize(
	row: SidebarVirtualRow | undefined,
	chatItemLayout: ChatItemLayout,
	showProjectPath = false,
	chatFontScale: number,
): number {
	if (row?.type === 'executor-header') {
		return EXECUTOR_HEADER_ROW_HEIGHT;
	}
	if (row?.type === 'project-header') {
		return PROJECT_HEADER_ROW_HEIGHT;
	}
	if (row?.type === 'section-header') {
		return SECTION_HEADER_ROW_HEIGHT;
	}
	if (row?.type === 'workflow-group') {
		return WORKFLOW_GROUP_ROW_HEIGHT;
	}
	if (row?.type === 'workflow-band') {
		return WORKFLOW_BAND_ROW_HEIGHT;
	}
	const scale = Math.max(1, chatFontScale);
	if (row?.type === 'workflow-run') {
		switch (chatItemLayout) {
			case 'single-line':
				return Math.ceil(WORKFLOW_RUN_ROW_HEIGHT * scale);
			case 'compact':
				return Math.ceil(COMPACT_CHAT_ROW_HEIGHT * scale);
			case 'detailed':
				return Math.ceil(DESKTOP_CHAT_ROW_HEIGHT * scale);
		}
	}
	const pathHeight =
		showProjectPath && row?.chat.projectPath?.trim() ? PROJECT_PATH_LINE_HEIGHT : 0;
	switch (chatItemLayout) {
		case 'single-line':
			return Math.ceil((SINGLE_LINE_CHAT_ROW_HEIGHT + pathHeight) * scale);
		case 'compact':
			return Math.ceil((COMPACT_CHAT_ROW_HEIGHT + pathHeight) * scale);
		case 'detailed':
			return Math.ceil((DESKTOP_CHAT_ROW_HEIGHT + pathHeight) * scale);
	}
}

export function clamp(value: number, min: number, max: number): number {
	return Math.min(Math.max(value, min), max);
}

export function snapCssPixel(value: number, pixelRatio: number): number {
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
			return row?.type === 'chat' ? [{ row, virtualItem }] : [];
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
