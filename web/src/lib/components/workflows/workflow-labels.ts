import type {
	WorkflowOperationKind,
	WorkflowOperationStatus,
	WorkflowRunStatus,
	WorkflowRunOriginKind,
	WorkflowSimulateResponse,
} from '$shared/workflow-types';
import type { WorkflowRunActionError } from '$lib/workflows/runs/workflow-run-session.svelte.js';
import type { WorkflowSimulationActivity } from '$lib/workflows/simulation/workflow-simulation.svelte.js';
import type { WorkflowTraceNode } from '$lib/workflows/trace/workflow-trace-model.js';
import { branchLabel, WORKFLOW_STOP_ACTION_ID } from '$lib/workflows/trace/workflow-trace-model.js';
import * as m from '$lib/paraglide/messages.js';

export function triggerErrorText(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

export function runActionErrorText(error: WorkflowRunActionError): string {
	switch (error.refusal) {
		case 'receipts-full':
			return m.workflow_run_receipts_full();
		case 'receipt-unrecorded':
			return m.workflow_run_receipt_unrecorded();
		case 'receipt-stale':
			return m.workflow_run_receipt_stale();
		case null:
			return error.outcomeUnknown
				? m.workflow_action_outcome_unknown({ detail: error.message })
				: error.message;
	}
}

export function operationStatusLabel(status: WorkflowOperationStatus, awaiting = false): string {
	if (awaiting) return m.workflow_status_awaiting();
	switch (status) {
		case 'pending':
			return m.workflow_status_pending();
		case 'running':
			return m.workflow_status_running();
		case 'completed':
			return m.workflow_status_completed();
		case 'failed':
			return m.workflow_status_failed();
		case 'unknown':
			return m.workflow_status_unknown();
		case 'stopped':
			return m.workflow_status_stopped();
		case 'budget-limited':
			return m.workflow_status_budget_limited();
	}
}

export function operationKindLabel(kind: WorkflowOperationKind): string {
	switch (kind) {
		case 'agent':
			return m.workflow_kind_agent();
		case 'start-agent':
			return m.workflow_kind_start_agent();
		case 'fork':
			return m.workflow_kind_fork();
		case 'shell':
			return m.workflow_kind_shell();
		case 'user_decision':
			return m.workflow_kind_decision();
		case 'timer':
			return m.workflow_kind_timer();
		case 'workspace':
			return m.workflow_kind_workspace();
	}
}

export function operationLabel(node: Pick<WorkflowTraceNode, 'actionId' | 'occurrence'>): string {
	const action = workspaceActions.get(node.actionId)?.() ?? node.actionId;
	return m.workflow_operation_label({ action, occurrence: node.occurrence });
}

const workspaceActions = new Map<string, () => string>([
	['workspace:list_chats', m.workflow_workspace_list_chats],
	['wf.checkpoint', m.workflow_workspace_capture_checkpoint],
	['workspace:search_transcripts', m.workflow_workspace_search_transcripts],
	['workspace:read_chat', m.workflow_workspace_read_chat],
	['workspace:send_message', m.workflow_workspace_send_message],
	['workspace:resume_agent', m.workflow_workspace_resume_agent],
	[WORKFLOW_STOP_ACTION_ID, m.workflow_workspace_stop_agent],
	['workspace:tickets.list', m.workflow_workspace_ticket_list],
	['workspace:tickets.read', m.workflow_workspace_ticket_read],
	['workspace:tickets.history', m.workflow_workspace_ticket_history],
	['workspace:tickets.write', m.workflow_workspace_ticket_write],
	['workspace:schedule', m.workflow_workspace_schedule_prompt],
]);

export function operationBranchLabel(branchPath: readonly string[]): string {
	return branchPath.length === 0 ? m.workflow_branch_root() : branchLabel(branchPath);
}

export function simulationStatusLabel(status: WorkflowSimulateResponse['status']): string {
	switch (status) {
		case 'awaiting-fixture':
			return m.workflow_sim_status_awaiting();
		case 'completed':
			return m.workflow_sim_status_completed();
		case 'failed':
			return m.workflow_sim_status_failed();
		case 'unknown':
			return m.workflow_sim_status_unknown();
		case 'budget-limited':
			return m.workflow_sim_status_budget_limited();
		case 'invalid':
			return m.workflow_sim_status_invalid();
		case 'error':
			return m.workflow_sim_status_error();
		case 'cancelled':
			return m.workflow_sim_status_cancelled();
		case 'stopped':
			return m.workflow_sim_status_stopped();
	}
}

export function simulationActivityLabel(activity: WorkflowSimulationActivity): string | null {
	switch (activity) {
		case 'running':
			return m.workflow_sim_running();
		case 'cancelled':
			return m.workflow_sim_cancelled();
		case 'failed':
			return m.workflow_sim_request_failed();
		case 'idle':
			return null;
	}
}

export function runStatusLabel(status: WorkflowRunStatus): string {
	switch (status) {
		case 'running':
			return m.workflow_run_status_running();
		case 'awaiting-decision':
			return m.workflow_run_status_awaiting_decision();
		case 'needs-attention':
			return m.workflow_run_status_needs_attention();
		case 'completed':
			return m.workflow_run_status_completed();
		case 'failed':
			return m.workflow_run_status_failed();
		case 'stopped':
			return m.workflow_run_status_stopped();
		case 'abandoned':
			return m.workflow_run_status_abandoned();
	}
}

export function runOriginLabel(origin: WorkflowRunOriginKind): string {
	switch (origin) {
		case 'manual': return m.workflow_run_origin_manual();
		case 'schedule': return m.workflow_run_origin_schedule();
		case 'pullRequest': return m.workflow_run_origin_pr();
	}
}

export function statusTone(
	status: WorkflowOperationStatus | WorkflowRunStatus,
	awaiting = false,
): 'success' | 'error' | 'warning' | 'processing' | 'neutral' {
	if (awaiting) return 'warning';
	switch (status) {
		case 'completed':
			return 'success';
		case 'failed':
		case 'abandoned':
			return 'error';
		case 'unknown':
		case 'budget-limited':
		case 'needs-attention':
		case 'awaiting-decision':
			return 'warning';
		case 'running':
		case 'pending':
			return 'processing';
		default:
			return 'neutral';
	}
}
