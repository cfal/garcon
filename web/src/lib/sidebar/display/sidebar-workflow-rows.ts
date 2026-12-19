import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { WorkflowSidebarResponse, WorkflowSidebarRun } from '$shared/workflow-types';
import { sidebarRunGroupKey } from '$lib/workflows/runs/workflow-run-groups.js';
import {
	SIDEBAR_WORKFLOW_BAND_KEY,
	sidebarWorkflowGroupKey,
	sidebarWorkflowRunKey,
	type SidebarRowModel,
	type SidebarVirtualRow,
	type SidebarWorkflowFilter,
} from './sidebar-virtual-chat-list';
import {
	buildSidebarWorkflowData,
	type SidebarWorkflowChatBranch,
	type SidebarWorkflowData,
	type SidebarWorkflowRunData,
} from './sidebar-workflow-data';
import {
	appendSidebarWorkflowLayout,
	chatBranchLayoutNodes,
	type SidebarWorkflowLayoutNode,
} from './sidebar-workflow-layout';

export interface SidebarWorkflowInput {
	readonly chats: SidebarRowModel;
	readonly allChats: readonly ChatSessionRecord[];
	readonly snapshot: WorkflowSidebarResponse | null;
	readonly stale: boolean;
	readonly filter: SidebarWorkflowFilter;
	readonly query: string;
	readonly chatOnlyFilter: boolean;
	readonly useBand: boolean;
	readonly selectedChatId: string | null;
	readonly selectedRunId: string | null;
	readonly expandedKeys: ReadonlySet<string>;
	readonly collapsedKeys: ReadonlySet<string>;
	readonly nestDelegatedChats: boolean;
	readonly separateArchivedBranches: boolean;
}

export interface SidebarWorkflowRowModel extends SidebarRowModel {
	readonly selectedAncestorKeys?: readonly string[];
}

interface SidebarWorkflowRunUnit {
	readonly kind: 'run';
	readonly data: SidebarWorkflowRunData;
	readonly recency: number;
	readonly tieKey: string;
}

interface SidebarWorkflowGroupUnit {
	readonly kind: 'group';
	readonly identity: string;
	readonly key: string;
	readonly name: string;
	readonly members: readonly SidebarWorkflowRunData[];
	readonly recency: number;
	readonly tieKey: string;
	readonly containsChat: (chatId: string) => boolean;
	readonly unread: number;
	readonly processing: number;
	readonly selected: boolean;
}

type SidebarWorkflowUnit = SidebarWorkflowRunUnit | SidebarWorkflowGroupUnit;

function compareIds(left: string, right: string): number {
	return left < right ? -1 : left > right ? 1 : 0;
}

function runRecency(run: WorkflowSidebarRun): number {
	const parsed = Date.parse(run.updatedAt);
	return Number.isFinite(parsed) ? parsed : 0;
}

function compareRunData(left: SidebarWorkflowRunData, right: SidebarWorkflowRunData): number {
	const difference = runRecency(right.run) - runRecency(left.run);
	return difference !== 0 ? difference : compareIds(left.run.runId, right.run.runId);
}

function compareUnits(left: SidebarWorkflowUnit, right: SidebarWorkflowUnit): number {
	const difference = right.recency - left.recency;
	return difference !== 0 ? difference : compareIds(left.tieKey, right.tieKey);
}

function runUnit(data: SidebarWorkflowRunData): SidebarWorkflowRunUnit {
	return {
		kind: 'run',
		data,
		recency: runRecency(data.run),
		tieKey: sidebarWorkflowRunKey(data.run.runId),
	};
}

function buildWorkflowUnits(
	runData: readonly SidebarWorkflowRunData[],
	stale: boolean,
): SidebarWorkflowUnit[] {
	const grouped = new Map<string, SidebarWorkflowRunData[]>();
	const units: SidebarWorkflowUnit[] = [];
	for (const data of runData) {
		const identity = data.groupingBlocked
			? null
			: sidebarRunGroupKey(data.run, data.childAttention, stale);
		if (identity === null) {
			units.push(runUnit(data));
			continue;
		}
		const members = grouped.get(identity);
		if (members) members.push(data);
		else grouped.set(identity, [data]);
	}
	for (const [identity, members] of grouped) {
		if (members.length < 2) {
			for (const data of members) units.push(runUnit(data));
			continue;
		}
		const sorted = [...members].sort(compareRunData);
		const newest = sorted[0];
		const key = sidebarWorkflowGroupKey(identity);
		units.push({
			kind: 'group',
			identity,
			key,
			name: newest.run.name,
			members: sorted,
			recency: runRecency(newest.run),
			tieKey: key,
			containsChat: (chatId) => sorted.some((member) => member.containsChat(chatId)),
			unread: sorted.reduce((sum, member) => sum + member.unread, 0),
			processing: sorted.reduce((sum, member) => sum + member.processing, 0),
			selected: sorted.some(
				(member) => member.directlySelected || member.containsSelectedChat,
			),
		});
	}
	return units;
}

function sortedUnits(units: SidebarWorkflowUnit[]): SidebarWorkflowUnit[] {
	return [...units].sort(compareUnits);
}

function selectedWorkflowAncestorKeys(
	input: SidebarWorkflowInput,
	units: readonly SidebarWorkflowUnit[],
	bandMode: boolean,
): string[] {
	const runKeys = new Set<string>();
	const groupKeys = new Set<string>();
	let selectedRunVisible = false;
	const chatNested = !bandMode;
	for (const unit of units) {
		if (unit.kind === 'run') {
			const data = unit.data;
			const runSelected = input.selectedRunId === data.run.runId;
			const chatSelected =
				chatNested &&
				input.selectedChatId !== null &&
				data.containsChat(input.selectedChatId);
			if (!runSelected && !chatSelected) continue;
			if (runSelected) selectedRunVisible = true;
			runKeys.add(sidebarWorkflowRunKey(data.run.runId));
			continue;
		}
		let groupSelected = false;
		for (const member of unit.members) {
			const runSelected = input.selectedRunId === member.run.runId;
			const chatSelected =
				chatNested &&
				input.selectedChatId !== null &&
				member.containsChat(input.selectedChatId);
			if (!runSelected && !chatSelected) continue;
			if (runSelected) selectedRunVisible = true;
			runKeys.add(sidebarWorkflowRunKey(member.run.runId));
			groupSelected = true;
		}
		if (groupSelected) groupKeys.add(unit.key);
	}
	const keys: string[] = [];
	if (bandMode && selectedRunVisible) keys.push(SIDEBAR_WORKFLOW_BAND_KEY);
	for (const key of groupKeys) keys.push(key);
	for (const key of runKeys) keys.push(key);
	return keys;
}

function runLayoutNode(
	data: SidebarWorkflowRunData,
	input: SidebarWorkflowInput,
	dataModel: SidebarWorkflowData,
	nesting: boolean,
): SidebarWorkflowLayoutNode {
	const key = sidebarWorkflowRunKey(data.run.runId);
	const collapsible = nesting && data.ownedRootIds.length > 0;
	const selectionReveal = nesting && data.containsSelectedChat;
	const searchForce =
		nesting && collapsible && dataModel.searchActive && data.ownsMatchingChat;
	const expanded =
		collapsible &&
		(searchForce ||
			(!input.collapsedKeys.has(key) && (selectionReveal || input.expandedKeys.has(key))));
	const children = expanded
		? data.ownedRootIds.flatMap((rootId) => {
				const branch = dataModel.rootBranches.get(rootId);
				return branch ? chatBranchLayoutNodes(branch) : [];
			})
		: [];
	const containsChat = nesting ? data.containsChat : () => false;
	const jumpChatIds = [...data.jumpChatIds];
	return {
		kind: 'workflow-run',
		children,
		build: (depth, tree) => ({
			type: 'workflow-run',
			key,
			depth,
			tree,
			run: data.run,
			isCollapsed: collapsible ? !expanded : false,
			collapsible,
			containsChat,
			unread: nesting ? data.unread : 0,
			processing: nesting ? data.processing : 0,
			selected: data.directlySelected,
			jumpChatIds,
			...(searchForce ? { searchForcedOpen: true } : {}),
		}),
	};
}

function groupLayoutNode(
	unit: SidebarWorkflowGroupUnit,
	input: SidebarWorkflowInput,
	dataModel: SidebarWorkflowData,
	nesting: boolean,
): SidebarWorkflowLayoutNode {
	const searchForce =
		dataModel.searchActive &&
		unit.members.some((member) => member.matchesQuery || member.hasMatchingChat);
	const selectionReveal = unit.members.some(
		(member) => member.directlySelected || member.containsSelectedChat,
	);
	const expanded =
		searchForce ||
		(!input.collapsedKeys.has(unit.key) && (selectionReveal || input.expandedKeys.has(unit.key)));
	const children = expanded
		? unit.members.map((member) => runLayoutNode(member, input, dataModel, nesting))
		: [];
	const containsChat = nesting ? unit.containsChat : () => false;
	return {
		kind: 'workflow-group',
		children,
		build: (depth, tree) => ({
			type: 'workflow-group',
			key: unit.key,
			depth,
			tree,
			name: unit.name,
			count: unit.members.length,
			isCollapsed: !expanded,
			containsChat,
			unread: nesting ? unit.unread : 0,
			processing: nesting ? unit.processing : 0,
			selected: unit.selected,
			...(searchForce ? { searchForcedOpen: true } : {}),
		}),
	};
}

function needsRunAttention({ run }: SidebarWorkflowRunData): boolean {
	switch (run.status) {
		case 'awaiting-decision':
		case 'needs-attention':
		case 'failed':
			return true;
		case 'running': {
			const { awaitingDecision, failed, unknown, budgetLimited } = run.attention;
			return awaitingDecision > 0 || failed > 0 || unknown > 0 || budgetLimited > 0;
		}
		case 'stopped':
			return run.hasUnresolvedAttempts;
		case 'completed':
		case 'abandoned':
			return false;
	}
}

function bandLayoutNode(
	units: readonly SidebarWorkflowUnit[],
	input: SidebarWorkflowInput,
	dataModel: SidebarWorkflowData,
): SidebarWorkflowLayoutNode {
	const searchForce = dataModel.searchActive && dataModel.runData.length > 0;
	const expanded = searchForce || !input.collapsedKeys.has(SIDEBAR_WORKFLOW_BAND_KEY);
	const children = expanded
		? units.map((unit) =>
				unit.kind === 'group'
					? groupLayoutNode(unit, input, dataModel, false)
					: runLayoutNode(unit.data, input, dataModel, false),
			)
		: [];
	const count = dataModel.runData.length;
	const actionableCount = expanded ? 0 : dataModel.runData.filter(needsRunAttention).length;
	return {
		kind: 'workflow-band',
		children,
		build: (depth, tree) => ({
			type: 'workflow-band',
			key: SIDEBAR_WORKFLOW_BAND_KEY,
			...(actionableCount > 0 ? { actionableCount } : {}),
			depth,
			tree,
			count,
			isCollapsed: !expanded,
			containsChat: () => false,
			...(searchForce ? { searchForcedOpen: true } : {}),
		}),
	};
}

function appendRawBranch(rows: SidebarVirtualRow[], branch: SidebarWorkflowChatBranch): void {
	for (const row of branch.rows) rows.push(row);
}

function appendUnit(
	rows: SidebarVirtualRow[],
	unit: SidebarWorkflowUnit,
	input: SidebarWorkflowInput,
	dataModel: SidebarWorkflowData,
): void {
	const node =
		unit.kind === 'group'
			? groupLayoutNode(unit, input, dataModel, true)
			: runLayoutNode(unit.data, input, dataModel, true);
	appendSidebarWorkflowLayout([node], rows);
}

function allRecentRows(
	input: SidebarWorkflowInput,
	dataModel: SidebarWorkflowData,
	units: readonly SidebarWorkflowUnit[],
): SidebarVirtualRow[] {
	const rows: SidebarVirtualRow[] = [];
	const pinned: SidebarWorkflowChatBranch[] = [];
	const draft: SidebarWorkflowChatBranch[] = [];
	const regular: SidebarWorkflowChatBranch[] = [];
	const archived: SidebarWorkflowChatBranch[] = [];
	for (const branch of dataModel.branches) {
		if (dataModel.ownerByRootId.has(branch.rootId)) continue;
		const root = branch.root;
		const chat = root.chat;
		if (root.list === 'pinned' || root.isPinned || chat.isPinned) pinned.push(branch);
		else if (root.list === 'archived' || root.isArchived || chat.isArchived) archived.push(branch);
		else if (chat.status === 'draft') draft.push(branch);
		else regular.push(branch);
	}
	for (const branch of pinned) appendRawBranch(rows, branch);
	for (const branch of draft) appendRawBranch(rows, branch);
	let chatIndex = 0;
	let unitIndex = 0;
	while (chatIndex < regular.length || unitIndex < units.length) {
		if (unitIndex >= units.length) {
			appendRawBranch(rows, regular[chatIndex]);
			chatIndex += 1;
			continue;
		}
		const unit = units[unitIndex];
		if (chatIndex >= regular.length || regular[chatIndex].sortActivity < unit.recency) {
			appendUnit(rows, unit, input, dataModel);
			unitIndex += 1;
			continue;
		}
		appendRawBranch(rows, regular[chatIndex]);
		chatIndex += 1;
	}
	for (const branch of archived) appendRawBranch(rows, branch);
	return rows;
}

function workflowsRows(
	input: SidebarWorkflowInput,
	dataModel: SidebarWorkflowData,
	units: readonly SidebarWorkflowUnit[],
): SidebarVirtualRow[] {
	const rows: SidebarVirtualRow[] = [];
	const nodes = units.map((unit) =>
		unit.kind === 'group'
			? groupLayoutNode(unit, input, dataModel, true)
			: runLayoutNode(unit.data, input, dataModel, true),
	);
	appendSidebarWorkflowLayout(nodes, rows);
	return rows;
}

function allBandRows(
	input: SidebarWorkflowInput,
	dataModel: SidebarWorkflowData,
	units: readonly SidebarWorkflowUnit[],
): SidebarVirtualRow[] {
	const rows: SidebarVirtualRow[] = [];
	if (dataModel.runData.length > 0) {
		appendSidebarWorkflowLayout([bandLayoutNode(units, input, dataModel)], rows);
	}
	for (const row of input.chats.rows) rows.push(row);
	return rows;
}

function finalizeRows(
	rows: SidebarVirtualRow[],
	input: SidebarWorkflowInput,
	dataModel: SidebarWorkflowData,
): SidebarRowModel {
	const visibleChatIds: string[] = [];
	const actionableChatIds: string[] = [];
	for (const row of rows) {
		if (row.type !== 'chat') continue;
		visibleChatIds.push(row.chat.id);
		if (!row.contextOnly) actionableChatIds.push(row.chat.id);
	}
	const matchingChatIds = input.chats.matchingChatIds.filter((id) =>
		dataModel.forest.branches.has(id),
	);
	return { rows, visibleChatIds, matchingChatIds, actionableChatIds };
}

export function buildSidebarWorkflowRows(input: SidebarWorkflowInput): SidebarWorkflowRowModel {
	if (input.filter === 'chats') return input.chats;
	const runs = input.snapshot?.runs ?? [];
	if (input.filter === 'all' && runs.length === 0) return input.chats;
	const claimRoots = input.filter === 'workflows' || !input.useBand;
	const dataModel = buildSidebarWorkflowData({
		chats: input.chats,
		allChats: input.allChats,
		runs,
		query: input.query,
		chatOnlyFilter: input.chatOnlyFilter,
		selectedChatId: input.selectedChatId,
		selectedRunId: input.selectedRunId,
		claimRoots,
		nestDelegatedChats: input.nestDelegatedChats,
		separateArchivedBranches: input.separateArchivedBranches,
	});
	const units = sortedUnits(buildWorkflowUnits(dataModel.runData, input.stale));
	const bandMode = input.filter === 'all' && input.useBand;
	const selectedAncestorKeys = selectedWorkflowAncestorKeys(input, units, bandMode);
	const rows =
		input.filter === 'workflows'
			? workflowsRows(input, dataModel, units)
			: bandMode
				? allBandRows(input, dataModel, units)
				: allRecentRows(input, dataModel, units);
	return { ...finalizeRows(rows, input, dataModel), selectedAncestorKeys };
}
