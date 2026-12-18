import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import { chatActivityTimeMs } from '$shared/chat-order-sort';
import { buildSidebarDelegationForest, type SidebarDelegationForest } from './sidebar-delegation';
import type { SidebarRowModel, SidebarVirtualChatRow } from './sidebar-virtual-chat-list';

export interface SidebarWorkflowChatBranch {
	readonly rootId: string;
	readonly root: SidebarVirtualChatRow;
	readonly rows: readonly SidebarVirtualChatRow[];
	readonly sortActivity: number;
	readonly unread: number;
	readonly processing: number;
}

export interface SidebarWorkflowRunData {
	readonly run: WorkflowSidebarRun;
	readonly ownedRootIds: readonly string[];
	readonly containsChat: (chatId: string) => boolean;
	readonly unread: number;
	readonly processing: number;
	readonly childAttention: boolean;
	readonly jumpChatIds: readonly string[];
	readonly groupingBlocked: boolean;
	readonly directlySelected: boolean;
	readonly containsSelectedChat: boolean;
	readonly ownsMatchingChat: boolean;
	readonly hasMatchingChat: boolean;
	readonly matchesQuery: boolean;
}

export interface SidebarWorkflowDataInput {
	readonly chats: SidebarRowModel;
	readonly allChats: readonly ChatSessionRecord[];
	readonly runs: readonly WorkflowSidebarRun[];
	readonly query: string;
	readonly chatOnlyFilter: boolean;
	readonly selectedChatId: string | null;
	readonly selectedRunId: string | null;
	readonly claimRoots: boolean;
	readonly nestDelegatedChats: boolean;
	readonly separateArchivedBranches: boolean;
}

export interface SidebarWorkflowData {
	readonly runData: readonly SidebarWorkflowRunData[];
	readonly branches: readonly SidebarWorkflowChatBranch[];
	readonly rootBranches: ReadonlyMap<string, SidebarWorkflowChatBranch>;
	readonly ownerByRootId: ReadonlyMap<string, string>;
	readonly forest: SidebarDelegationForest;
	readonly searchActive: boolean;
}

function extractChatBranches(
	chats: SidebarRowModel,
	forest: SidebarDelegationForest,
	allChatById: ReadonlyMap<string, ChatSessionRecord>,
): {
	readonly branches: readonly SidebarWorkflowChatBranch[];
	readonly rootBranches: ReadonlyMap<string, SidebarWorkflowChatBranch>;
	readonly visibleChatRows: ReadonlyMap<string, SidebarVirtualChatRow>;
	readonly rootIdByChatId: ReadonlyMap<string, string>;
} {
	const grouped: { root: SidebarVirtualChatRow; rows: SidebarVirtualChatRow[] }[] = [];
	const visibleChatRows = new Map<string, SidebarVirtualChatRow>();
	const rootIdByChatId = new Map<string, string>();
	let current: { root: SidebarVirtualChatRow; rows: SidebarVirtualChatRow[] } | null = null;
	for (const row of chats.rows) {
		if (row.type !== 'chat') continue;
		visibleChatRows.set(row.chat.id, row);
		const relativeDepth = row.tree?.delegationDepth ?? 0;
		if (relativeDepth === 0 || current === null) {
			current = { root: row, rows: [row] };
			grouped.push(current);
			rootIdByChatId.set(row.chat.id, row.chat.id);
		} else {
			current.rows.push(row);
			rootIdByChatId.set(row.chat.id, current.root.chat.id);
		}
	}
	const branches = grouped.map(({ root, rows }): SidebarWorkflowChatBranch => {
		const branch = forest.branches.get(root.chat.id);
		const chat = allChatById.get(root.chat.id) ?? root.chat;
		return {
			rootId: root.chat.id,
			root,
			rows,
			sortActivity: branch?.sortActivity ?? chatActivityTimeMs(root.chat),
			unread: branch?.unread ?? Number(chat.isUnread),
			processing: branch?.processing ?? Number(chat.isProcessing),
		};
	});
	const rootBranches = new Map(branches.map((branch) => [branch.rootId, branch]));
	return { branches, rootBranches, visibleChatRows, rootIdByChatId };
}

function runSearchValues(run: WorkflowSidebarRun): readonly string[] {
	const origin = run.origin;
	const values = [run.name, run.runId, origin.kind];
	if (origin.kind === 'schedule') {
		values.push(origin.scheduleId, origin.slotUtc);
	} else if (origin.kind === 'pullRequest') {
		values.push(
			origin.triggerId,
			origin.claimId,
			origin.repoId,
			String(origin.prNumber),
			origin.observedHead,
		);
	}
	return values;
}

function runMatchesQuery(run: WorkflowSidebarRun, query: string): boolean {
	const needle = query.toLowerCase();
	return runSearchValues(run).some((value) => value.toLowerCase().includes(needle));
}

function matchingChatStarts(
	matchingChatIds: ReadonlySet<string>,
	allChatIds: ReadonlySet<string>,
	forest: SidebarDelegationForest,
): number[] {
	const starts: number[] = [];
	for (const chatId of matchingChatIds) {
		if (!allChatIds.has(chatId)) continue;
		const branch = forest.branches.get(chatId);
		if (branch) starts.push(branch.start);
	}
	return starts.sort((left, right) => left - right);
}

function linkedChatMatches(
	chatId: string,
	matchingChatIds: ReadonlySet<string>,
	forest: SidebarDelegationForest,
	starts: readonly number[],
): boolean {
	if (matchingChatIds.has(chatId)) return true;
	const branch = forest.branches.get(chatId);
	if (!branch) return false;
	let low = 0;
	let high = starts.length;
	while (low < high) {
		const middle = (low + high) >>> 1;
		if (starts[middle] < branch.start) low = middle + 1;
		else high = middle;
	}
	return low < starts.length && starts[low] < branch.end;
}

function selectRuns(
	runs: readonly WorkflowSidebarRun[],
	query: string,
	chatOnlyFilter: boolean,
	matchingChatIds: ReadonlySet<string>,
	allChatIds: ReadonlySet<string>,
	forest: SidebarDelegationForest,
	matchingStarts: readonly number[],
): {
	readonly runs: readonly WorkflowSidebarRun[];
	readonly matchingRunIds: ReadonlySet<string>;
	readonly matchingChatRunIds: ReadonlySet<string>;
	readonly searchActive: boolean;
} {
	const queryText = query.trim();
	const queryActive = queryText.length > 0 && !chatOnlyFilter;
	const searchActive = queryText.length > 0 || chatOnlyFilter;
	const selected: WorkflowSidebarRun[] = [];
	const matchingRunIds = new Set<string>();
	const matchingChatRunIds = new Set<string>();
	for (const run of runs) {
		const matchesQuery = queryActive && runMatchesQuery(run, queryText);
		if (matchesQuery) matchingRunIds.add(run.runId);
		const linkedMatch =
			searchActive &&
			run.links.some(
				(link) =>
					allChatIds.has(link.chatId) &&
					linkedChatMatches(link.chatId, matchingChatIds, forest, matchingStarts),
			);
		if (linkedMatch) matchingChatRunIds.add(run.runId);
		const visible = chatOnlyFilter ? linkedMatch : queryText ? matchesQuery || linkedMatch : true;
		if (visible) selected.push(run);
	}
	return { runs: selected, matchingRunIds, matchingChatRunIds, searchActive };
}

function resolveOwnership(
	selectedRunIds: ReadonlySet<string>,
	branches: readonly SidebarWorkflowChatBranch[],
	forest: SidebarDelegationForest,
	linkOwners: ReadonlyMap<string, string | null>,
): {
	readonly ownerByRootId: ReadonlyMap<string, string>;
	readonly ownedRootIdsByRunId: ReadonlyMap<string, readonly string[]>;
} {
	const ownerByRootId = new Map<string, string>();
	const ownedRootIdsByRunId = new Map<string, string[]>();
	for (const runId of selectedRunIds) ownedRootIdsByRunId.set(runId, []);
	for (const branch of branches) {
		const owner = linkOwners.get(branch.rootId);
		if (owner === undefined || owner === null || !selectedRunIds.has(owner)) continue;
		const root = branch.root;
		if (root.list !== 'normal' || root.isPinned || root.isArchived) continue;
		if (root.chat.isPinned || root.chat.isArchived || root.chat.status === 'draft') continue;
		if (forest.ambiguousIds.has(branch.rootId)) continue;
		ownerByRootId.set(branch.rootId, owner);
		ownedRootIdsByRunId.get(owner)?.push(branch.rootId);
	}
	return { ownerByRootId, ownedRootIdsByRunId };
}

function containsOwnedChat(
	forest: SidebarDelegationForest,
	ownedRootIds: readonly string[],
	chatId: string,
): boolean {
	const target = forest.branches.get(chatId);
	if (!target) return ownedRootIds.includes(chatId);
	for (const rootId of ownedRootIds) {
		if (rootId === chatId) return true;
		const root = forest.branches.get(rootId);
		if (root && root.start <= target.start && target.start < root.end) return true;
	}
	return false;
}

function linkedChildAttention(
	run: WorkflowSidebarRun,
	forest: SidebarDelegationForest,
	allChatIds: ReadonlySet<string>,
	allChatById: ReadonlyMap<string, ChatSessionRecord>,
): boolean {
	for (const link of run.links) {
		if (!allChatIds.has(link.chatId)) continue;
		const branch = forest.branches.get(link.chatId);
		if (branch) {
			if (branch.unread > 0 || branch.processing > 0) return true;
			continue;
		}
		const chat = allChatById.get(link.chatId);
		if (chat && (chat.isUnread || chat.isProcessing)) return true;
	}
	return false;
}

function indexWorkflowLinks(
	runs: readonly WorkflowSidebarRun[],
	allChatIds: ReadonlySet<string>,
	forest: SidebarDelegationForest,
): {
	readonly owners: ReadonlyMap<string, string | null>;
	readonly blockedRunIds: ReadonlySet<string>;
} {
	const owners = new Map<string, string | null>();
	const blockedRunIds = new Set<string>();
	for (const run of runs) {
		for (const link of run.links) {
			if (!allChatIds.has(link.chatId) || forest.ambiguousIds.has(link.chatId)) {
				blockedRunIds.add(run.runId);
				continue;
			}
			const owner = owners.get(link.chatId);
			if (owner === undefined) {
				owners.set(link.chatId, run.runId);
				continue;
			}
			if (owner === null) {
				blockedRunIds.add(run.runId);
				continue;
			}
			owners.set(link.chatId, null);
			blockedRunIds.add(owner);
			blockedRunIds.add(run.runId);
		}
	}
	return { owners, blockedRunIds };
}

export function buildSidebarWorkflowData(input: SidebarWorkflowDataInput): SidebarWorkflowData {
	const allChatById = new Map(input.allChats.map((chat) => [chat.id, chat]));
	const allChatIds = new Set(allChatById.keys());
	const forest = buildSidebarDelegationForest(input.allChats, {
		nestDelegatedChats: input.nestDelegatedChats,
		separateArchivedBranches: input.separateArchivedBranches,
		detectFlatCycles: true,
	});
	const linkIndex = indexWorkflowLinks(input.runs, allChatIds, forest);
	const { branches, rootBranches, visibleChatRows, rootIdByChatId } = extractChatBranches(
		input.chats,
		forest,
		allChatById,
	);
	const matchingChatIds = new Set(input.chats.matchingChatIds);
	const matchingStarts = matchingChatStarts(matchingChatIds, allChatIds, forest);
	const selected = selectRuns(
		input.runs,
		input.query,
		input.chatOnlyFilter,
		matchingChatIds,
		allChatIds,
		forest,
		matchingStarts,
	);
	const selectedRunIds = new Set(selected.runs.map((run) => run.runId));
	const ownership = input.claimRoots
		? resolveOwnership(selectedRunIds, branches, forest, linkIndex.owners)
		: {
				ownerByRootId: new Map<string, string>(),
				ownedRootIdsByRunId: new Map<string, string[]>(
					[...selectedRunIds].map((runId): [string, string[]] => [runId, []]),
				),
			};
	const { ownerByRootId, ownedRootIdsByRunId } = ownership;
	const matchingVisibleRootIds = new Set<string>();
	for (const [chatId] of visibleChatRows) {
		if (!matchingChatIds.has(chatId)) continue;
		const rootId = rootIdByChatId.get(chatId);
		if (rootId !== undefined) matchingVisibleRootIds.add(rootId);
	}
	const runData = selected.runs.map((run): SidebarWorkflowRunData => {
		const ownedRootIds = ownedRootIdsByRunId.get(run.runId) ?? [];
		const containsChat = (chatId: string) => containsOwnedChat(forest, ownedRootIds, chatId);
		let unread = 0;
		let processing = 0;
		for (const rootId of ownedRootIds) {
			const branch = rootBranches.get(rootId);
			if (!branch) continue;
			unread += branch.unread;
			processing += branch.processing;
		}
		const jumpChatIds: string[] = [];
		const seenJumpIds = new Set<string>();
		for (const link of run.links) {
			const chatId = link.chatId;
			if (seenJumpIds.has(chatId)) continue;
			if (!allChatIds.has(chatId)) continue;
			if (!visibleChatRows.has(chatId) && !matchingChatIds.has(chatId)) continue;
			if (containsChat(chatId)) continue;
			seenJumpIds.add(chatId);
			jumpChatIds.push(chatId);
		}
		return {
			run,
			ownedRootIds,
			containsChat,
			unread,
			processing,
			childAttention: linkedChildAttention(run, forest, allChatIds, allChatById),
			jumpChatIds,
			groupingBlocked: linkIndex.blockedRunIds.has(run.runId),
			directlySelected: run.runId === input.selectedRunId,
			containsSelectedChat:
				input.selectedChatId !== null && containsChat(input.selectedChatId),
			ownsMatchingChat: ownedRootIds.some((rootId) => matchingVisibleRootIds.has(rootId)),
			hasMatchingChat: selected.matchingChatRunIds.has(run.runId),
			matchesQuery: selected.matchingRunIds.has(run.runId),
		};
	});
	return {
		runData,
		branches,
		rootBranches,
		ownerByRootId,
		forest,
		searchActive: selected.searchActive,
	};
}
