import type { WorkspaceProjectState } from '$lib/workspace/workspace-context.svelte.js';

export const portableFilesGateState = $state<{ filesProjectState: WorkspaceProjectState | null }>({
	filesProjectState: null,
});
