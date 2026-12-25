import type { WorkflowSidebarRun } from '$shared/workflow-types';

export class AppShellSidebarRosterStub {
	workflowRuns = $state.raw<WorkflowSidebarRun[]>([]);
	sidebarOrder = $state.raw<string[]>([]);
}
