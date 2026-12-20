import type { WorkflowSidebarResponse } from '$shared/workflow-types';

export class AppShellWorkflowSidebarStub {
	snapshot = $state.raw<WorkflowSidebarResponse | null>(null);
	loading = $state(false);
	stale = $state(false);
	ownershipPending = $state(false);
	failed = $state(false);
	generation = $state(0);
	ownerGeneration = $state(0);
	retryCalls = 0;

	retry(): void {
		this.retryCalls += 1;
	}
}
