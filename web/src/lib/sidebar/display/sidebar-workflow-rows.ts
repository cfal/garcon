import { isTerminalRunStatus, isUnreadRunStatus } from '$lib/workflows/runs/workflow-run-status.js';
import {
	createWorkflowRunSearchMatcher,
	hasWorkflowFilter,
	workflowRunCreatedAt,
} from '$lib/sidebar/search/workflow-run-search.js';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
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
	parentChatId: string | null;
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
		createdAt: workflowRunCreatedAt(run),
		lastActivityAt: run.updatedAt,
		status: 'running',
		isProcessing: run.status === 'running',
		isUnread: isUnreadRunStatus(run.status),
		isPinned: run.isPinned,
		isArchived: run.isArchived,
		parentChatId: run.parentChatId ?? null,
		activityStatus: null,
	};
}

export function sidebarEntries(
	chats: readonly ChatSessionRecord[],
	runs: readonly WorkflowSidebarRun[],
	sidebarOrder: readonly string[],
	query: string,
	matches?: ReadonlySet<string>,
) {
	const chatsById = new Map(chats.map((chat) => [chat.id, chat]));
	const parents = new Map<string, string>();
	const entries = new Map<string, SidebarEntry>();
	const matchingChatIds = hasWorkflowFilter(query)
		? new Set<string>()
		: matches && new Set(matches);
	const matchesRun = matchingChatIds ? createWorkflowRunSearchMatcher(query) : null;
	for (const run of runs) {
		const entry = runEntry(run, chatsById);
		if (run.links.some((link) => !chatsById.has(link.chatId))) {
			entry.run = { ...run, links: run.links.filter((link) => chatsById.has(link.chatId)) };
		}
		entries.set(entry.id, entry);
		for (const child of run.childChatIds) parents.set(child, entry.id);
		if (matchesRun && !matchesRun(run)) continue;
		if (matchingChatIds) matchingChatIds.add(entry.id);
	}
	for (const chat of chats) {
		const parentChatId = parents.get(chat.id);
		entries.set(chat.id, parentChatId && !chat.parentChatId ? { ...chat, parentChatId } : chat);
	}
	const authoritativeIds = new Set(sidebarOrder);
	const localIds = [...chats.map((chat) => chat.id), ...runs.map((run) => run.runId)].filter(
		(id) => !authoritativeIds.has(id),
	);
	const allChats: SidebarEntry[] = [];
	const added = new Set<string>();
	for (const id of [...localIds, ...sidebarOrder]) {
		const entry = entries.get(id);
		if (!entry || added.has(id)) continue;
		added.add(id);
		allChats.push(entry);
	}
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
