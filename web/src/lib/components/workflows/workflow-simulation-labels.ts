import type {
	WorkflowAction,
	WorkflowFixture,
	WorkflowObservationKind,
	WorkflowProgram,
	WorkflowSimulateResponse,
} from '$shared/workflow-types';
import { observationKind } from '$lib/workflows/simulation/workflow-scenario.svelte.js';
import type { WorkflowTraceNode } from '$lib/workflows/trace/workflow-trace-model.js';
import * as m from '$lib/paraglide/messages.js';
import type { WorkflowEditorStatusTone } from './workflow-editor-status.js';
import { operationBranchLabel, operationLabel, simulationStatusLabel } from './workflow-labels.js';

export function fixtureLabel(fixture: WorkflowFixture): string {
	return `${operationLabel(fixture)} · ${operationBranchLabel(fixture.branchPath)}`;
}

export function actionFor(
	program: WorkflowProgram | null,
	actionId: string,
): WorkflowAction | undefined {
	return program?.actions.find((action) => action.id === actionId);
}

export function observationAccepts(
	fixture: WorkflowFixture,
	program: WorkflowProgram | null,
): readonly WorkflowObservationKind[] {
	const action = actionFor(program, fixture.actionId);
	const kind = observationKind(fixture.observation);
	if (kind === 'agent-started' || kind === 'receipt' || kind === 'turn' || kind === 'refused') return [kind];
	if (!action) return [kind];
	if (action.kind === 'user_decision') return ['decision', 'failure', 'unknown', 'stopped'];
	if (action.kind === 'shell') return ['shell', 'failure', 'unknown', 'stopped'];
	return ['agent', 'signal', 'close', 'failure', 'unknown', 'stopped'];
}

export function observationSummary(fixture: WorkflowFixture): string {
	if ('turn' in fixture.observation) return fixture.observation.turn.result.status;
	if ('receipt' in fixture.observation) return fixture.observation.receipt.receipt.delivery;
	if ('agentStarted' in fixture.observation) return m.workflow_observation_agent_started();
	if ('timerFired' in fixture.observation) {
		return m.workflow_fixture_timer_summary({ deadline: fixture.observation.timerFired.dueAtMs });
	}
	if ('workspace' in fixture.observation) return m.workflow_kind_workspace();
	const observation = fixture.observation as Record<string, Record<string, unknown>>;
	const kind = observationKind(fixture.observation);
	const body = observation[kind];
	switch (kind) {
		case 'agent':
			return String(body.text ?? '');
		case 'decision':
			return String(body.choice ?? '');
		case 'shell':
			return m.workflow_fixture_exit_summary({ code: String(body.exitCode ?? '') });
		case 'signal':
			return `${String(body.signalId ?? '')} ${String(body.key ?? '')}`;
		case 'close':
			return String(body.signalId ?? '');
		default:
			return String(body.message ?? '');
	}
}

export function operationSummary(node: WorkflowTraceNode): string | null {
	if (node.operation.turn) {
		const turn = node.operation.turn;
		return [turn.status, turn.delivery, turn.error ?? (turn.kind === 'chat' ? turn.text : turn.output)].filter(Boolean).join(' · ');
	}
	if (node.operation.receipt) return `${node.operation.receipt.delivery} · ${node.operation.receipt.turnId}`;
	if (node.resultText !== null) return node.resultText;
	const result = node.operation.result;
	if (result === undefined || result === null) return null;
	const choice =
		typeof result === 'object' && !Array.isArray(result) && 'choice' in result
			? result.choice
			: undefined;
	return typeof choice === 'string' ? choice : JSON.stringify(result);
}

export function simulationSummaryText(
	status: WorkflowSimulateResponse['status'],
	count: number,
): string {
	const label = simulationStatusLabel(status);
	return count === 1
		? m.workflow_editor_summary_singular({ status: label })
		: m.workflow_editor_summary({ status: label, count });
}

export function simulationTone(
	status: WorkflowSimulateResponse['status'],
): WorkflowEditorStatusTone {
	switch (status) {
		case 'completed':
			return 'success';
		case 'failed':
		case 'invalid':
		case 'error':
			return 'error';
		case 'awaiting-fixture':
		case 'unknown':
		case 'budget-limited':
			return 'warning';
		default:
			return 'neutral';
	}
}
