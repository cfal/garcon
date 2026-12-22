export class AppShellWorkflowWorkspaceStub {
	ownerReady = $state(false);
	ownerEpoch = $state(0);
	readonly openRunCalls: string[] = [];

	openRun(runId: string): void {
		this.openRunCalls.push(runId);
	}
}
