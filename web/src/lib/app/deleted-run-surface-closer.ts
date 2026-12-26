import type { WorkflowRunStatus } from '$shared/workflow-types';
import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import { workflowRunSurface, type WorkspaceLayoutReader } from '$lib/workspace/surface-types.js';

interface RunsAtFetchStart {
	readonly generation: number;
	readonly open: readonly string[];
	readonly retainedDecisions: ReadonlySet<string>;
}

interface DeletedRunSurfaceCloserDeps {
	chatSessions: Pick<
		ChatSessionsStore,
		'onChatListFetchStart' | 'onChatListRefresh' | 'workflowRuns' | 'workflowRunsAvailable'
	>;
	layout: Pick<WorkspaceLayoutReader, 'snapshot'>;
	workflows: Pick<WorkflowWorkspace, 'retainedDecisionRunIds' | 'pruneRetainedDecisions'>;
	notifications: Pick<NotificationsStore, 'error'>;
	closeSurface(surfaceId: string): Promise<boolean>;
}

export class DeletedRunSurfaceCloser {
	#runsAtFetchStart: RunsAtFetchStart | null = null;
	readonly #stop: readonly (() => void)[];
	#disposed = false;

	constructor(private readonly deps: DeletedRunSurfaceCloserDeps) {
		this.#stop = [
			deps.chatSessions.onChatListFetchStart((generation) => {
				this.#runsAtFetchStart = {
					generation,
					open: openRunIds(deps.layout.snapshot),
					retainedDecisions: deps.workflows.retainedDecisionRunIds(),
				};
			}),
			deps.chatSessions.onChatListRefresh((generation) => this.#closeDeleted(generation)),
		];
	}

	destroy(): void {
		this.#disposed = true;
		this.#runsAtFetchStart = null;
		for (const stop of this.#stop) stop();
	}

	#closeDeleted(generation: number): void {
		if (this.#runsAtFetchStart?.generation !== generation) return;
		const { open: openAtStart, retainedDecisions } = this.#runsAtFetchStart;
		this.#runsAtFetchStart = null;
		if (openAtStart.length === 0 && retainedDecisions.size === 0) return;
		if (!this.deps.chatSessions.workflowRunsAvailable) return;
		const statuses = new Map<string, WorkflowRunStatus>();
		for (const run of this.deps.chatSessions.workflowRuns) {
			statuses.set(run.runId, run.status);
		}
		this.deps.workflows.pruneRetainedDecisions(retainedDecisions, statuses);
		for (const runId of openAtStart) {
			if (!statuses.has(runId)) this.#closeRun(runId);
		}
	}

	#closeRun(runId: string): void {
		void this.deps.closeSurface(workflowRunSurface(runId).id).catch((error: unknown) => {
			if (this.#disposed) return;
			this.deps.notifications.error(error instanceof Error ? error.message : String(error));
		});
	}
}

function openRunIds(snapshot: WorkspaceLayoutReader['snapshot']): string[] {
	return Object.values(snapshot.surfaces).flatMap((surface) =>
		surface.type === 'workflow-run' ? [surface.runId] : [],
	);
}
