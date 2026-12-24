import type { ChatListEntry, ChatListResponse } from '$shared/chat-list';
import type { WorkflowSidebarRun } from '$shared/workflow-types';

interface ChatListFixture {
	sessions?: ChatListEntry[];
	total?: number;
	lastSelectedChatId?: string | null;
	workflowRuns?: WorkflowSidebarRun[];
	sidebarOrder?: string[];
}

export function chatListResponse({
	sessions = [],
	total = sessions.length,
	lastSelectedChatId = null,
	workflowRuns = [],
	sidebarOrder = [
		...sessions.map((session) => session.id),
		...workflowRuns.map((run) => run.runId),
	],
}: ChatListFixture = {}): ChatListResponse {
	return {
		sessions,
		total,
		lastSelectedChatId,
		workflowRuns,
		sidebarOrder,
	};
}
