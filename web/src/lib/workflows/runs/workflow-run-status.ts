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
