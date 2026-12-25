import type { WorkflowRunStatus } from '$shared/workflow-types';

const TERMINAL_RUN_STATUSES = new Set<WorkflowRunStatus>([
	'completed',
	'failed',
	'stopped',
	'abandoned',
]);

export function isTerminalRunStatus(status: WorkflowRunStatus): boolean {
	return TERMINAL_RUN_STATUSES.has(status);
}

const UNREAD_RUN_STATUSES = new Set<WorkflowRunStatus>([
	'awaiting-decision',
	'needs-attention',
	'failed',
]);

export function isUnreadRunStatus(status: WorkflowRunStatus): boolean {
	return UNREAD_RUN_STATUSES.has(status);
}
