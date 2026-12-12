import type { WorkflowRun } from '$shared/workflow-types';

export interface WorkflowAutomaticRunGroup {
	readonly definitionId: string;
	readonly name: string;
	readonly runs: WorkflowRun[];
}

export function groupAutomaticWorkflowRuns(runs: readonly WorkflowRun[]): {
	readonly individual: readonly WorkflowRun[];
	readonly automatic: readonly WorkflowAutomaticRunGroup[];
} {
	const individual: WorkflowRun[] = [];
	const automatic = new Map<string, WorkflowAutomaticRunGroup>();
	for (const run of runs) {
		if (run.origin.kind === 'manual' || !run.published) {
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
