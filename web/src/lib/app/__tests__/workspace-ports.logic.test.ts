import { expectTypeOf, it } from 'vitest';
import type { ProjectResolutionStore } from '$lib/project-paths/project-resolution-store.svelte.js';
import type { WorkspaceProjectLookup } from '$lib/workspace/workspace-context.svelte.js';
import type { ProjectResolver } from '$lib/workspace/workspace-project-path-resolution.js';
import type { WorkspaceSingletons } from '$lib/workspace/workspace-resource-ports.js';
import type { WorkspaceShortcutDeps } from '$lib/workspace/workspace-shortcuts.js';
import type { SingletonSurfaceRegistry } from '../singleton-surfaces.svelte.js';
import type { WorkbenchCommandRegistry } from '../workbench-commands.svelte.js';

it('supplies the workspace kernel ports', () => {
	expectTypeOf<ProjectResolutionStore>().toExtend<WorkspaceProjectLookup>();
	expectTypeOf<ProjectResolutionStore>().toExtend<ProjectResolver>();
	expectTypeOf<SingletonSurfaceRegistry>().toExtend<WorkspaceSingletons>();
	expectTypeOf<WorkbenchCommandRegistry>().toExtend<WorkspaceShortcutDeps['commands']>();
});
