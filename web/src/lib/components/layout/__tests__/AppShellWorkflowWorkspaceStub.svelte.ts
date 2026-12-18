import { AppShellWorkflowSidebarStub } from './AppShellWorkflowSidebarStub.svelte.js';

export class AppShellWorkflowWorkspaceStub {
	ownerReady = $state(false);
	readonly sidebar = new AppShellWorkflowSidebarStub();
	readonly openRunCalls: string[] = [];

	openRun(runId: string): void {
		this.openRunCalls.push(runId);
	}
}
