import type { WorkflowRun, WorkflowRunOrigin, WorkflowSidebarRun } from '$shared/workflow-types';

export interface WorkflowAutomaticRunGroup {
	readonly definitionId: string;
	readonly name: string;
	readonly runs: WorkflowRun[];
}

function automaticOriginSource(
	origin: WorkflowRunOrigin,
): { readonly kind: 'schedule' | 'pullRequest'; readonly id: string } | null {
	switch (origin.kind) {
		case 'schedule':
			return { kind: 'schedule', id: origin.scheduleId };
		case 'pullRequest':
			return { kind: 'pullRequest', id: origin.triggerId };
		case 'manual':
			return null;
	}
}

export function groupAutomaticWorkflowRuns(runs: readonly WorkflowRun[]): {
	readonly individual: readonly WorkflowRun[];
	readonly automatic: readonly WorkflowAutomaticRunGroup[];
} {
	const individual: WorkflowRun[] = [];
	const automatic = new Map<string, WorkflowAutomaticRunGroup>();
	for (const run of runs) {
		if (automaticOriginSource(run.origin) === null || !run.published) {
			individual.push(run);
			continue;
		}
		const id = run.published.definitionId;
		const group = automatic.get(id);
		if (group) group.runs.push(run);
		else automatic.set(id, { definitionId: id, name: run.name, runs: [run] });
	}
	return { individual, automatic: [...automatic.values()] };
}

export function sidebarRunGroupKey(
	run: WorkflowSidebarRun,
	hasChildAttention: boolean,
	stale: boolean,
): string | null {
	if (stale || hasChildAttention) return null;
	if (run.status !== 'completed') return null;
	if (run.hasUnresolvedAttempts !== false || run.linksTruncated !== false) return null;
	const definitionId = run.definitionId;
	if (!definitionId) return null;
	const { running, awaitingDecision, failed, unknown, budgetLimited } = run.attention;
	if (running !== 0 || awaitingDecision !== 0 || failed !== 0 || unknown !== 0 || budgetLimited !== 0) {
		return null;
	}
	const source = automaticOriginSource(run.origin);
	if (source === null || !source.id) return null;
	return JSON.stringify([definitionId, source.kind, source.id]);
}
