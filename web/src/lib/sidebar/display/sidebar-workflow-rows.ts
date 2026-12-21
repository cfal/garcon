import { isTerminalRunStatus } from '$lib/workflows/runs/workflow-run-status.js';
import {
	PERSISTED_CHAT_ORDER_GROUPS,
	type PersistedChatOrderGroup,
} from '$shared/chat-order-contracts';
import type { PinnedInsertPosition } from '$shared/settings';
import {
	chatOrderGroupFor,
	matchesChatFilter,
	parseChatSearch,
	tokenizeChatFilter,
} from '$shared/chat-filter-query';
import type { WorkflowSidebarResponse, WorkflowSidebarRun } from '$shared/workflow-types';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { SidebarRowModel, SidebarVirtualRow } from './sidebar-virtual-chat-list';

interface RunEntry {
	approvals: number;
	run: WorkflowSidebarRun;
	id: string;
	title: string;
	projectPath: string;
	executorId?: string | null;
	createdAt: string;
	lastActivityAt: string;
	activeOrderAt?: string;
	status: 'running';
	isProcessing: boolean;
	isUnread: boolean;
	isPinned: boolean;
	isArchived: boolean;
	parentChatId: null;
	activityStatus: null;
}

export type SidebarEntry = ChatSessionRecord | RunEntry;

function awaitingApproval(chat: ChatSessionRecord | undefined): boolean {
	return chat?.activityStatus === 'pending-user-action' && !chat.isArchived;
}

function runEntry(
	run: WorkflowSidebarRun,
	chats: ReadonlyMap<string, ChatSessionRecord>,
): RunEntry {
	const approvals = new Set<string>();
	if (!run.isArchived && !isTerminalRunStatus(run.status)) {
		const linked = new Set<string>();
		for (const { chatId, active } of run.links) {
			linked.add(chatId);
			if (active && awaitingApproval(chats.get(chatId))) approvals.add(chatId);
		}
		if (run.linksTruncated && run.attention.running > 0) {
			for (const id of run.childChatIds) {
				if (!linked.has(id) && awaitingApproval(chats.get(id))) approvals.add(id);
			}
		}
	}
	return {
		run,
		approvals: approvals.size,
		id: run.runId,
		title: run.name,
		projectPath: run.projectPath,
		executorId: run.executorId,
		createdAt: /^\d{16}$/.test(run.runId)
			? new Date(Number(run.runId) / 1000).toISOString()
			: run.updatedAt,
		lastActivityAt: run.updatedAt,
		status: 'running',
		isProcessing: run.status === 'running',
		isUnread: ['awaiting-decision', 'needs-attention', 'failed'].includes(run.status),
		isPinned: run.isPinned,
		isArchived: run.isArchived,
		parentChatId: null,
		activityStatus: null,
	};
}

function isWorkflowTerm(term: { source: string }): boolean {
	return /^workflow:/i.test(term.source);
}
export function hasWorkflowFilter(query: string): boolean {
	return tokenizeChatFilter(query).some(isWorkflowTerm);
}
function mergeSidebarOrder(
	entries: Map<string, SidebarEntry>,
	orders: WorkflowSidebarResponse['orders'],
	pinnedInsertPosition: PinnedInsertPosition,
): SidebarEntry[] {
	const chats: Record<PersistedChatOrderGroup, ChatSessionRecord[]> = {
		pinned: [],
		normal: [],
		archived: [],
	};
	for (const entry of entries.values()) {
		if (!('run' in entry)) chats[chatOrderGroupFor(entry)].push(entry);
	}
	const merged: SidebarEntry[] = [];
	for (const group of PERSISTED_CHAT_ORDER_GROUPS) {
		const current = chats[group];
		const slots = new Set(orders[group]);
		let index = 0;
		if (group !== 'pinned' || pinnedInsertPosition === 'top') {
			while (index < current.length && !slots.has(current[index].id)) merged.push(current[index++]);
		}
		for (const id of slots) {
			const entry = entries.get(id);
			if (!entry || chatOrderGroupFor(entry) !== group) continue;
			if ('run' in entry) {
				merged.push(entry);
				entries.delete(id);
			} else {
				while (index < current.length) {
					const chat = current[index++];
					merged.push(chat);
					if (slots.has(chat.id)) break;
				}
			}
		}
		while (index < current.length) merged.push(current[index++]);
	}
	for (const entry of entries.values()) if ('run' in entry) merged.push(entry);
	return merged;
}

export function sidebarEntries(
	chats: readonly ChatSessionRecord[],
	snapshot: WorkflowSidebarResponse | null,
	query: string,
	matches?: Set<string>,
	pinnedInsertPosition: PinnedInsertPosition = 'top',
) {
	const terms = tokenizeChatFilter(query);
	const filters = terms.filter(isWorkflowTerm);
	const spec = parseChatSearch(
		terms
			.filter((term) => !isWorkflowTerm(term))
			.map((term) => term.source)
			.join(' '),
	);
	const matchingChatIds = filters.length ? new Set<string>() : matches && new Set(matches);
	const chatsById = new Map(chats.map((chat) => [chat.id, chat]));
	const parents = new Map<string, string>();
	const entries = new Map<string, SidebarEntry>();
	for (const run of snapshot?.runs ?? []) {
		const entry = runEntry(run, chatsById);
		if (run.links.some((link) => !chatsById.has(link.chatId))) {
			entry.run = { ...run, links: run.links.filter((link) => chatsById.has(link.chatId)) };
		}
		entries.set(entry.id, entry);
		for (const child of run.childChatIds) parents.set(child, entry.id);
		if (!matchingChatIds) continue;
		if (
			!filters.every((term) => {
				const value = term.text.slice('workflow:'.length);
				if (term.quoted) return value.toLowerCase() === run.name.toLowerCase();
				if (value.startsWith('id:')) return value.slice(3) === run.definitionId;
				return value === run.definitionId || run.name.toLowerCase().includes(value.toLowerCase());
			})
		)
			continue;
		if (
			matchesChatFilter(
				{
					...entry,
					agentId: '',
					model: null,
					tags: [],
					lineage: null,
					lastMessage: [run.runId, ...Object.values(run.origin)].join(' '),
				},
				spec,
			)
		)
			matchingChatIds.add(entry.id);
	}
	for (const chat of chats) {
		const parentChatId = parents.get(chat.id);
		entries.set(chat.id, parentChatId && !chat.parentChatId ? { ...chat, parentChatId } : chat);
	}
	const allChats = snapshot?.runs.length
		? mergeSidebarOrder(entries, snapshot.orders, pinnedInsertPosition)
		: Array.from(entries.values());
	return { allChats, matchingChatIds };
}

export function buildSidebarWorkflowRows(
	model: SidebarRowModel,
	selectedRunId: string | null,
): SidebarRowModel {
	const rows = model.rows.map((row): SidebarVirtualRow => {
		if (row.type !== 'chat' || !('run' in row.chat)) return row;
		const { run } = row.chat;

		return {
			type: 'workflow-run',
			key: row.key,
			depth: row.depth,
			tree: row.tree,
			run,
			sortable: row,
			isCollapsed: row.branch?.isCollapsed ?? false,
			collapsible: row.branch?.collapsible ?? false,
			containsChat: row.branch?.containsChat ?? (() => false),
			unread: row.branch?.unread ?? 0,
			processing: row.branch?.processing ?? 0,
			selected: selectedRunId === run.runId,
			jumpChatIds: [
				...new Set(
					run.links.map((link) => link.chatId).filter((id) => !row.branch?.containsChat(id)),
				),
			],
		};
	});
	return { ...model, rows };
}
