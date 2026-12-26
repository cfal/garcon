import type { ProjectResolutionSnapshot } from '$lib/project-paths/project-resolution-store.svelte.js';
import type { ProjectTarget } from '$shared/project-resolution';
import type { WorkspaceContextStore } from './workspace-context.svelte.js';
import * as m from '$lib/paraglide/messages.js';
import { effectiveExecutorId } from '$shared/executors';

export interface ProjectResolver {
	retain(target: ProjectTarget): {
		readonly snapshot: ProjectResolutionSnapshot;
		resolve(): Promise<void>;
		release(): void;
	};
}

interface ProjectPathResolutionDeps {
	workspaceContext: Pick<WorkspaceContextStore, 'currentTarget'>;
	projectResolution: ProjectResolver;
}

export interface TerminalCreationTarget {
	executorId: string;
	projectPath: string | null;
}

export async function resolveProjectPath(
	deps: ProjectPathResolutionDeps,
	executorId?: string,
): Promise<TerminalCreationTarget> {
	const target = deps.workspaceContext.currentTarget;
	const selectedExecutor = executorId ?? effectiveExecutorId(target?.executorId);
	if (!target || selectedExecutor !== effectiveExecutorId(target.executorId))
		return { executorId: selectedExecutor, projectPath: null };
	return resolveProjectTarget(deps, target);
}

export async function resolveProjectTarget(
	deps: Pick<ProjectPathResolutionDeps, 'projectResolution'>,
	target: ProjectTarget,
): Promise<TerminalCreationTarget> {
	const lease = deps.projectResolution.retain(target);
	try {
		await lease.resolve();
		const snapshot = lease.snapshot;
		if (snapshot.kind === 'available')
			return {
				executorId: effectiveExecutorId(target.executorId),
				projectPath: target.projectPath,
			};
		if (snapshot.kind === 'request-failed') throw new Error(snapshot.message);
		throw new Error(m.workspace_project_unavailable());
	} finally {
		lease.release();
	}
}
