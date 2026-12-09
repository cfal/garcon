import {
	PORTABLE_SINGLETON_KINDS,
	isProjectSingletonKind,
	type PortableSingletonKind,
} from '$lib/workspace/surface-types.js';
import type { PortableSingletonController } from '$lib/workspace/portable-singleton-controller.js';
import {
	FilesSurfaceController,
	type FilesExecutorsPort,
} from '$lib/files/surface/files-surface-controller.svelte.js';
import type { GitSurfaceControllerDeps } from '$lib/git/surface/git-surface-controller-deps.js';
import { GitWorkbenchSurfaceController } from '$lib/git/workbench/git-workbench-surface.svelte.js';
import { GitHistorySurfaceController } from '$lib/git/history/git-history-surface.svelte.js';
import { GitCompareSurfaceController } from '$lib/git/review/git-compare-surface.svelte.js';
import type { GitComparisonPreferences } from '$lib/git/review/git-comparison-preferences.js';
import type { PullRequestsStore } from '$lib/git/pull-requests/pull-requests-store.svelte.js';
import { CommitController } from '$lib/git/commit/commit-controller.svelte.js';
import { ChatMapController } from '$lib/chat-map/chat-map-controller.svelte.js';
import { CanvasController } from '$lib/chat-canvas/canvas-controller.svelte.js';
import { CanvasExitGuard } from '$lib/chat-canvas/canvas-exit-guard.js';
import { browserCanvasRecovery } from '$lib/chat-canvas/canvas-recovery.js';
import type { ChatBoardController } from '$lib/chat-board/catalog/chat-board-controller.svelte.js';
import type { TicketsController } from '$lib/tickets/catalog/tickets-controller.svelte.js';
import { UsageController } from '$lib/usage/usage-controller.svelte.js';
import type { LinuxVmController } from '$lib/linux-vm/session/linux-vm-controller.svelte.js';
import type { WorkspaceProjectState } from '$lib/workspace/workspace-context.svelte.js';

export interface SingletonSurfaceRegistryDeps extends GitSurfaceControllerDeps {
	createCommit(): CommitController;
	createPullRequests(): PullRequestsStore;
	comparisonPreferences: GitComparisonPreferences;
	createChatBoard(): ChatBoardController;
	createTickets(): TicketsController;
	createLinuxVm(): LinuxVmController;
	executors?: FilesExecutorsPort;
}

class WorkspaceGitHistory extends GitHistorySurfaceController {
	pruneExecutors(executorIds: ReadonlySet<string>): void {
		this.target.pruneExecutors(executorIds);
	}
}

class WorkspaceGitCompare extends GitCompareSurfaceController {
	pruneExecutors(executorIds: ReadonlySet<string>): void {
		this.target.pruneExecutors(executorIds);
	}
}

export interface SingletonControllerByKind {
	git: GitWorkbenchSurfaceController;
	'git-history': GitHistorySurfaceController;
	'git-compare': GitCompareSurfaceController;
	'pull-requests': PullRequestsStore;
	files: FilesSurfaceController;
	commit: CommitController;
	'chat-map': ChatMapController;
	'chat-canvas': CanvasController;
	'chat-board': ChatBoardController;
	tickets: TicketsController;
	usage: UsageController;
	'linux-vm': LinuxVmController;
}

type SingletonControllerFactories = {
	[K in PortableSingletonKind]: () => SingletonControllerByKind[K];
};

interface OwnedSingletonController {
	controller: PortableSingletonController;
	destroyRoot: () => void;
}

export class SingletonSurfaceRegistry {
	#controllers = new Map<PortableSingletonKind, OwnedSingletonController>();
	readonly #factories: SingletonControllerFactories;
	#projectState: WorkspaceProjectState = { kind: 'absent' };
	#filesProjectState: WorkspaceProjectState = { kind: 'absent' };
	#visible: Partial<Record<PortableSingletonKind, boolean>> = {};
	#hasVisibleProjectSurface = $state(false);
	readonly #canvasExitGuard = new CanvasExitGuard(
		browserCanvasRecovery,
		() => this.chatCanvasIfPresent()?.session ?? null,
	);

	constructor(private readonly deps: SingletonSurfaceRegistryDeps) {
		this.#canvasExitGuard.activate();
		this.#factories = {
			tickets: () => this.deps.createTickets(),
			git: () => new GitWorkbenchSurfaceController(this.deps),
			'git-history': () => new WorkspaceGitHistory(this.deps),
			'git-compare': () => new WorkspaceGitCompare(this.deps),
			files: () => new FilesSurfaceController(this.deps.executors),
			commit: () => this.deps.createCommit(),
			'chat-map': () => new ChatMapController(),
			'chat-canvas': () => new CanvasController(),
			'chat-board': () => this.deps.createChatBoard(),
			'pull-requests': () => this.deps.createPullRequests(),
			usage: () => new UsageController(),
			'linux-vm': () => this.deps.createLinuxVm(),
		};
	}

	gitWorkbench(): GitWorkbenchSurfaceController {
		return this.#controller('git');
	}

	gitHistory(): GitHistorySurfaceController {
		return this.#controller('git-history');
	}

	gitCompare(): GitCompareSurfaceController {
		return this.#controller('git-compare');
	}

	files(): FilesSurfaceController {
		return this.#controller('files');
	}

	filesIfPresent(): FilesSurfaceController | null {
		return (
			(this.#controllers.get('files')?.controller as FilesSurfaceController | undefined) ?? null
		);
	}

	usage(): UsageController {
		return this.#controller('usage');
	}

	linuxVm(): LinuxVmController {
		return this.#controller('linux-vm');
	}

	chatMap(): ChatMapController {
		return this.#controller('chat-map');
	}

	chatCanvas(): CanvasController {
		return this.#controller('chat-canvas');
	}

	chatCanvasIfPresent(): CanvasController | null {
		return (
			(this.#controllers.get('chat-canvas')?.controller as CanvasController | undefined) ?? null
		);
	}

	chatBoard(): ChatBoardController {
		return this.#controller('chat-board');
	}

	tickets(): TicketsController {
		return this.#controller('tickets');
	}
	ticketsIfPresent(): TicketsController | null {
		return (this.#controllers.get('tickets')?.controller as TicketsController | undefined) ?? null;
	}

	commit(): CommitController {
		return this.#controller('commit');
	}

	commitIfPresent(): CommitController | null {
		return (this.#controllers.get('commit')?.controller as CommitController | undefined) ?? null;
	}

	pullRequests(): PullRequestsStore {
		return this.#controller('pull-requests');
	}

	setProjectState(projectState: WorkspaceProjectState, filesProjectState = projectState): void {
		this.#projectState = projectState;
		this.#filesProjectState = filesProjectState;
		for (const [kind, owned] of this.#controllers) {
			owned.controller.setProjectState(kind === 'files' ? filesProjectState : projectState);
		}
	}

	pruneGitExecutors(executorIds: ReadonlySet<string>): void {
		for (const { controller } of this.#controllers.values()) {
			controller.pruneExecutors?.(executorIds);
		}
	}

	setPresentationVisible(kind: PortableSingletonKind, visible: boolean): void {
		if (this.#visible[kind] === visible) return;
		this.#visible[kind] = visible;
		this.#updateVisibleProjectSurface();
		this.#controllers.get(kind)?.controller.setPresentationVisible(visible);
	}

	get hasVisibleProjectSurface(): boolean {
		return this.#hasVisibleProjectSurface;
	}

	disposeSurface(kind: PortableSingletonKind): void {
		if (kind === 'tickets' && this.ticketsIfPresent()?.drafts.needsExitGuard) {
			this.setPresentationVisible(kind, false);
			this.ticketsIfPresent()?.releaseReadOnly();
			return;
		}
		this.#destroySurface(kind);
	}

	#destroySurface(kind: PortableSingletonKind): void {
		this.#visible[kind] = false;
		this.#updateVisibleProjectSurface();
		const owned = this.#controllers.get(kind);
		if (!owned) return;
		this.#controllers.delete(kind);
		try {
			owned.controller.setPresentationVisible(false);
			owned.controller.dispose();
		} finally {
			owned.destroyRoot();
		}
	}

	#updateVisibleProjectSurface(): void {
		this.#hasVisibleProjectSurface = PORTABLE_SINGLETON_KINDS.some(
			(kind) => this.#visible[kind] && isProjectSingletonKind(kind),
		);
	}

	destroy(): void {
		for (const kind of [...this.#controllers.keys()]) this.#destroySurface(kind);
		this.#canvasExitGuard.dispose();
	}

	#controller<K extends PortableSingletonKind>(kind: K): SingletonControllerByKind[K] {
		const existing = this.#controllers.get(kind);
		if (existing) return existing.controller as SingletonControllerByKind[K];
		let controller!: SingletonControllerByKind[K];
		// A registry-owned root keeps lazy rune state alive across presentation remounts.
		const destroyRoot = $effect.root(() => {
			controller = this.#factories[kind]();
			controller.setProjectState(kind === 'files' ? this.#filesProjectState : this.#projectState);
			controller.setPresentationVisible(this.#visible[kind] ?? false);
		});
		this.#controllers.set(kind, { controller, destroyRoot });
		return controller;
	}
}
