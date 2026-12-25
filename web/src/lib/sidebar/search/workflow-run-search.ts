import {
	matchesChatFilter,
	parseChatSearch,
	tokenizeChatFilter,
	type ChatFilterTarget,
} from '$shared/chat-filter-query';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import { isUnreadRunStatus } from '$lib/workflows/runs/workflow-run-status.js';

export function workflowRunCreatedAt(run: WorkflowSidebarRun): string {
	return /^\d{16}$/.test(run.runId)
		? new Date(Number(run.runId) / 1000).toISOString()
		: run.updatedAt;
}

function workflowRunFilterTarget(
	run: WorkflowSidebarRun,
	includeCreatedAt: boolean,
): ChatFilterTarget {
	return {
		id: run.runId,
		parentChatId: null,
		lineage: null,
		title: run.name,
		projectPath: run.projectPath,
		agentId: '',
		model: null,
		tags: [],
		isProcessing: run.status === 'running',
		isUnread: isUnreadRunStatus(run.status),
		isPinned: run.isPinned,
		isArchived: run.isArchived,
		createdAt: includeCreatedAt ? workflowRunCreatedAt(run) : null,
		lastActivityAt: run.updatedAt,
		lastMessage: [run.runId, ...Object.values(run.origin)].join(' '),
	};
}

function isWorkflowTerm(term: { source: string }): boolean {
	return /^workflow:/i.test(term.source);
}

export function hasWorkflowFilter(query: string): boolean {
	return tokenizeChatFilter(query).some(isWorkflowTerm);
}

export function createWorkflowRunSearchMatcher(
	query: string,
): (run: WorkflowSidebarRun) => boolean {
	const terms = tokenizeChatFilter(query);
	const workflowTerms = terms.filter(isWorkflowTerm);
	const spec = parseChatSearch(
		terms
			.filter((term) => !isWorkflowTerm(term))
			.map((term) => term.source)
			.join(' '),
	);
	const includeCreatedAt =
		(spec.createdBefore?.length ?? 0) > 0 || (spec.createdAfter?.length ?? 0) > 0;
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
		return matchesChatFilter(workflowRunFilterTarget(run, includeCreatedAt), spec);
	};
}

export function filterWorkflowRunSearchResults(
	workflowRuns: readonly WorkflowSidebarRun[],
	query: string,
): WorkflowSidebarRun[] {
	return workflowRuns.filter(createWorkflowRunSearchMatcher(query));
}
