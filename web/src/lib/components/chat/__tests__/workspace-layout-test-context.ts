import { setWorkspaceCoordinator, setWorkspaceLayout } from '$lib/context';
import { createWorkspaceLayoutStore } from '$lib/workspace/workspace-layout.svelte.js';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';

export function setCanonicalWorkspaceLayout(): void {
	const layout = createWorkspaceLayoutStore();
	setWorkspaceLayout(layout);
	const workspace = {
		get currentWindowId() {
			return layout.defaultWindowId;
		},
	} satisfies Pick<WorkspaceCoordinator, 'currentWindowId'>;
	setWorkspaceCoordinator(workspace as WorkspaceCoordinator);
}
