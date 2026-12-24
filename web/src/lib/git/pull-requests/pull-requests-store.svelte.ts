import type { WorkspaceProjectState } from '$lib/workspace/workspace-context.svelte.js';
import {
	GitProjectSelectionController,
	type GitProjectSelectionDeps,
	type GitProjectState,
} from '../targets/git-project-selection.svelte.js';
import type { GitProjectTarget } from '$lib/api/git-client.js';
import {
	listPullRequests,
	getPullRequest,
	type PullRequestDetail,
} from '$lib/api/pull-requests.js';
import * as m from '$lib/paraglide/messages.js';
import type { PortableSingletonController } from '$lib/workspace/portable-singleton-controller.js';
import { errorMessage } from '$lib/utils/error-message.js';
import { untrack } from 'svelte';
import type { PullRequestSummary } from '$shared/gh';
import { groupInbox, inboxEntryKey, type PullRequestInboxEntry } from './pull-request-inbox.js';
import { PullRequestFileProgress } from './pull-request-file-progress.svelte.js';

export type PullRequestDetailTab = 'overview' | 'changes' | 'checks';

export interface PullRequestsApi {
	list: typeof listPullRequests;
	detail: typeof getPullRequest;
}
interface PullRequestsStoreDeps {
	api?: PullRequestsApi;
	projectSelection?: GitProjectSelectionDeps;
}
function detailKey(pull: PullRequestSummary): string {
	return JSON.stringify([
		pull.number,
		pull.headRefOid,
		pull.updatedAt,
		pull.checksState,
		pull.reviewDecision,
	]);
}

export class PullRequestsStore implements PortableSingletonController {
	readonly fileProgress = new PullRequestFileProgress();
	readonly #api: PullRequestsApi;
	readonly selection: GitProjectSelectionController;
	#target: GitProjectTarget | null = null;
	#projectKey: string | null = null;
	#repository = $state.raw<{ host: string; nameWithOwner: string } | null>(null);
	repositoryLabel = $derived(
		this.#repository
			? this.#repository.host === 'github.com'
				? this.#repository.nameWithOwner
				: `${this.#repository.host}/${this.#repository.nameWithOwner}`
			: '',
	);
	#visible = false;
	#disposed = false;
	#controller: AbortController | null = null;
	#refreshAgain = false;
	#detailController: AbortController | null = null;
	#detailKey: string | null = null;
	entries = $state.raw<PullRequestInboxEntry[]>([]);
	ready = $state(false);
	refreshing = $state(false);
	error = $state<string | null>(null);
	query = $state('');
	selectedKey = $state<string | null>(null);
	tab = $state<PullRequestDetailTab>('overview');
	detail = $state.raw<PullRequestDetail | null>(null);
	isDetailLoading = $state(false);
	detailError = $state<string | null>(null);

	constructor(deps: PullRequestsStoreDeps = {}) {
		this.#api = deps.api ?? { list: listPullRequests, detail: getPullRequest };
		this.selection = new GitProjectSelectionController(
			(project) => untrack(() => this.#setTarget(project)),
			deps.projectSelection,
		);
	}
	groups = $derived(groupInbox(this.entries, this.query));
	selectedEntry = $derived(
		this.entries.find((entry) => inboxEntryKey(entry) === this.selectedKey) ?? null,
	);
	hasSelection = $derived(this.selectedEntry !== null);
	setProjectState(project: WorkspaceProjectState): void {
		this.selection.setProjectState(project);
	}
	#setTarget(project: GitProjectState): void {
		const active = project.kind === 'available' ? project.project : null;
		const key = active
			? JSON.stringify([
					active.executorId,
					active.projectPath,
					active.effectiveProjectKey,
					active.executorContextKey,
				])
			: null;
		if (key === this.#projectKey) return;
		this.#reset();
		this.#projectKey = key;
		this.#target = active
			? { executorId: active.executorId, projectPath: active.projectPath }
			: null;
		void this.refresh();
	}
	setPresentationVisible(visible: boolean): void {
		if (this.#visible === visible || this.#disposed) return;
		this.selection.setPresentationVisible(visible);
		this.#visible = visible;
		if (visible) {
			void this.refresh();
		} else {
			this.#cancelRefresh();
			this.#cancelDetail();
		}
	}

	async refresh(): Promise<void> {
		if (!this.#visible || this.#disposed || !this.#target) return;
		if (this.#controller) {
			this.#refreshAgain = true;
			return;
		}
		const controller = new AbortController();
		this.#controller = controller;
		this.refreshing = true;
		this.error = null;
		try {
			const { repo, pulls } = await this.#api.list(this.#target, { signal: controller.signal });
			if (controller.signal.aborted) return;
			if (!repo && pulls.length) throw new Error(m.pull_request_load_failed());
			const repository = repo
				? { host: new URL(repo.url).hostname, nameWithOwner: repo.nameWithOwner }
				: null;
			this.#repository = repository;
			const repositoryId = this.repositoryLabel;
			this.entries = pulls.map((pull) => ({ repositoryId, pull }));
			this.ready = true;
			if (!this.selectedEntry) this.clearSelection();
			else void this.loadDetail();
		} catch (error) {
			if (!controller.signal.aborted)
				this.error = errorMessage(error, m.pull_request_load_failed());
		} finally {
			if (this.#controller === controller) {
				this.#controller = null;
				this.refreshing = false;
				if (this.#refreshAgain) {
					this.#refreshAgain = false;
					void this.refresh();
				}
			}
		}
	}
	select(entry: PullRequestInboxEntry): void {
		const key = inboxEntryKey(entry);
		if (key === this.selectedKey) return;
		this.clearSelection();
		this.selectedKey = key;
		void this.loadDetail();
	}

	clearSelection(): void {
		this.#cancelDetail();
		this.#detailKey = null;

		this.selectedKey = null;
		this.tab = 'overview';
		this.fileProgress.selectReview(null);
		this.detail = null;
		this.detailError = null;
	}

	async loadDetail(force = false): Promise<void> {
		const entry = this.selectedEntry;
		if (!this.#visible || !entry || !this.#target || !this.#repository) return;
		const target = { ...this.#target, repository: this.#repository };
		const key = detailKey(entry.pull);
		if (!force && key === this.#detailKey && (this.#detailController || this.detail)) return;
		this.#cancelDetail();
		if (key !== this.#detailKey && this.detail?.headRefOid !== entry.pull.headRefOid) {
			this.detail = null;
			this.fileProgress.selectReview(null);
		}
		const controller = new AbortController();
		this.#detailController = controller;
		this.#detailKey = key;

		this.isDetailLoading = true;
		this.detailError = null;
		try {
			const detail = await this.#api.detail(target, entry.pull.number, {
				signal: controller.signal,
			});
			if (controller.signal.aborted) return;
			if (detail.number !== entry.pull.number) throw new Error(m.pull_request_load_failed());
			this.detail = detail;
			this.fileProgress.selectReview(detail);
		} catch (error) {
			if (!controller.signal.aborted)
				this.detailError = errorMessage(error, m.pull_request_load_failed());
		} finally {
			if (this.#detailController === controller) {
				this.#detailController = null;
				this.isDetailLoading = false;
			}
		}
	}

	#cancelRefresh(): void {
		this.#controller?.abort();
		this.#controller = null;
		this.#refreshAgain = false;
		this.refreshing = false;
	}

	#cancelDetail(): void {
		this.#detailController?.abort();
		this.#detailController = null;
		this.isDetailLoading = false;
	}

	#reset(): void {
		this.#cancelRefresh();
		this.entries = [];
		this.#repository = null;
		this.ready = false;
		this.error = null;
		this.query = '';
		this.clearSelection();
	}

	dispose(): void {
		this.#disposed = true;
		this.#visible = false;
		this.selection.dispose();
		untrack(() => this.#reset());
	}
}

export function createPullRequestsStore(deps: PullRequestsStoreDeps): PullRequestsStore {
	return new PullRequestsStore(deps);
}
