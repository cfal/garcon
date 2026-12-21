import { compareChatOrderNewestFirst } from '$shared/chat-order-sort';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type {
	SubagentManagementEntry,
	SubagentManagementStatus,
} from '$lib/chat/transcript/subagent-management';
import * as m from '$lib/paraglide/messages.js';

export type AgentOption =
	{ key: string; chat: ChatSessionRecord } | { key: string; subagent: SubagentManagementEntry };

const byActivity = compareChatOrderNewestFirst('activity');
const byCreation = compareChatOrderNewestFirst('created');

export function agentCounts(
	children: readonly ChatSessionRecord[],
	subagents: readonly SubagentManagementEntry[],
) {
	return {
		total: children.length + subagents.length,
		running: children.filter((chat) => chat.isProcessing).length +
			subagents.filter((entry) => entry.status === 'running').length,
	};
}

export function sortDelegatedChats(chats: readonly ChatSessionRecord[]): ChatSessionRecord[] {
	return chats.toSorted(
		(left, right) =>
			byActivity(left, right) || byCreation(left, right) || right.id.localeCompare(left.id),
	);
}

export function agentSections(
	chats: readonly ChatSessionRecord[],
	subagents: readonly SubagentManagementEntry[],
	query: string,
) {
	const text = query.trim().toLowerCase();
	const matches = (title: string) => !text || title.toLowerCase().includes(text);
	return [
		{
			id: 'chats',
			label: m.delegated_chats(),
			rows: chats
				.filter((chat) => matches(chat.title || m.sidebar_chats_new_chat()))
				.map((chat): AgentOption => ({ key: `chat-${chat.id}`, chat })),
		},
		{
			id: 'subagents',
			label: m.chat_agents_subagents(),
			rows: subagents
				.filter((entry) => matches(entry.name))
				.map((subagent): AgentOption => ({
					key: `subagent-${encodeURIComponent(subagent.id)}`,
					subagent,
				})),
		},
	].filter((section) => section.rows.length);
}

export function canNavigate(row: AgentOption): boolean {
	return 'chat' in row || Boolean(row.subagent.anchorId);
}

export function statusTone(status: SubagentManagementStatus): string {
	switch (status) {
		case 'running':
			return 'text-status-success-foreground';
		case 'waiting':
		case 'interrupted':
			return 'text-status-warning-muted-foreground';
		case 'error':
			return 'text-status-error-foreground';
		default:
			return 'text-muted-foreground';
	}
}
