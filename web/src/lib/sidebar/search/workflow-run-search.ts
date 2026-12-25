import {
	matchesChatFilter,
	parseChatSearch,
	tokenizeChatFilter,
	type ChatFilterTarget,
} from '$shared/chat-filter-query';
import type { WorkflowSidebarRun } from '$shared/workflow-types';

export function workflowRunCreatedAt(run: WorkflowSidebarRun): string {
	return /^\d{16}$/.test(run.runId)
		? new Date(Number(run.runId) / 1000).toISOString()
		: run.updatedAt;
}

function workflowRunFilterTarget(run: WorkflowSidebarRun): ChatFilterTarget {
	return {
		id: run.runId,
		parentChatId: run.parentChatId ?? null,
		lineage: null,
		title: run.name,
		projectPath: run.projectPath,
		agentId: '',
		model: null,
		tags: [],
		isProcessing: run.status === 'running',
		isUnread: ['awaiting-decision', 'needs-attention', 'failed'].includes(run.status),
		isPinned: run.isPinned,
		isArchived: run.isArchived,
		createdAt: workflowRunCreatedAt(run),
		lastActivityAt: run.updatedAt,
		lastMessage: [run.runId, ...Object.values(run.origin)].join(' '),
	};
}

export function createWorkflowRunSearchMatcher(
	query: string,
): (run: WorkflowSidebarRun) => boolean {
	const terms = tokenizeChatFilter(query);
	const workflowTerms = terms.filter((term) => /^workflow:/i.test(term.source));
	const spec = parseChatSearch(
		terms
			.filter((term) => !/^workflow:/i.test(term.source))
			.map((term) => term.source)
			.join(' '),
	);
	return (run) => {
		if (
			!workflowTerms.every((term) => {
				const value = term.text.slice('workflow:'.length);
				if (term.quoted) return value.toLowerCase() === run.name.toLowerCase();
				if (value.startsWith('id:')) return value.slice(3) === run.definitionId;
				return value === run.definitionId || run.name.toLowerCase().includes(value.toLowerCase());
			})
		)
			return false;
		return matchesChatFilter(workflowRunFilterTarget(run), spec);
	};
}

export function filterWorkflowRunSearchResults(
	workflowRuns: readonly WorkflowSidebarRun[],
	query: string,
): WorkflowSidebarRun[] {
	return workflowRuns.filter(createWorkflowRunSearchMatcher(query));
}
