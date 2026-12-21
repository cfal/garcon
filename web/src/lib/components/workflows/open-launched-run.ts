import * as m from '$lib/paraglide/messages.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import { workflowRunSurface, type WorkspaceWindowId } from '$lib/workspace/surface-types.js';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';

interface LaunchDestination {
	readonly workflows: WorkflowWorkspace;
	readonly workspace: Pick<WorkspaceCoordinator, 'openWorkflowSurface'>;
	readonly notifications: Pick<NotificationsStore, 'error'>;
}

export async function openLaunchedRun(
	{ workflows, workspace, notifications }: LaunchDestination,
	runId: string,
	windowId: WorkspaceWindowId | undefined,
): Promise<void> {
	const epoch = workflows.ownerEpoch;
	try {
		workflows.closeLibrary();
		workflows.openRun(runId);
		await workspace.openWorkflowSurface(workflowRunSurface(runId), windowId);
	} catch {
		if (workflows.ownerReady && workflows.ownerEpoch === epoch) {
			notifications.error(
				`${m.workflow_schedule_started()} ${runId}. ${m.workspace_open_failed()}.`,
			);
		}
	}
}
