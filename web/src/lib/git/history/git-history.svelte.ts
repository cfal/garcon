import { measureGitReviewSnapshot } from '$lib/git/review/git-review-performance.js';
import type { GitReviewFileBody } from '$lib/git/review/git-review-body-index.js';
import { getGitCommitFileBodies } from '$lib/git/review/git-review-documents.js';
import type { GitProjectTarget } from '$lib/api/git-client.js';
import { sameGitProject } from '$lib/git/targets/git-target.js';
import {
	getGitCommitSnapshot,
	getGitHistoryCommits,
	type GitCommitFileSummary,
	type GitCommitSnapshotReady,
	type GitHistoryCommitListItem,
} from '$lib/api/git.js';
import { GitDiffDocumentController } from '$lib/git/review/git-diff-document.svelte.js';
import type { GitReviewBodyDemand } from '$lib/git/review/git-review-body-demand.js';
import {
	GitComparisonController,
	type GitComparisonDialogDefaults,
	type GitComparisonDisplayOptions,
} from '$lib/git/review/git-comparison.svelte.js';
import type { DiffMode } from '$lib/git/workbench/git-workbench-types.js';
import * as m from '$lib/paraglide/messages.js';
import { isAbortError } from '$lib/utils/is-abort-error.js';

export type GitHistoryScreen = 'list' | 'commit' | 'comparison';

export interface GitHistoryRevertTarget {
	hash: string;
	shortHash: string;
	subject: string;
}

export interface GitHistoryListPosition {
	scrollTop: number;
	anchorHash: string | null;
	anchorOffset: number;
	activeHash: string | null;
}

export type GitHistoryListChangeKind = 'replace' | 'append' | 'reset';

export interface GitHistoryListChange {
	revision: number;
	kind: GitHistoryListChangeKind;
}

export const EMPTY_GIT_HISTORY_LIST_POSITION: GitHistoryListPosition = {
	scrollTop: 0,
	anchorHash: null,
	anchorOffset: 0,
	activeHash: null,
};

interface HistoryLoadGuard {
	generation: number;
	project: GitProjectTarget;
	commitHash: string | null;
	parentHash: string | null;
	contextLines: number;
}

const DEFAULT_HISTORY_LIMIT = 50;
const DEFAULT_CONTEXT_LINES = 5;
const BODY_CANDIDATE_COUNT = 8;

export class GitHistoryController {
	readonly document = new GitDiffDocumentController();
	readonly comparison = new GitComparisonController();
	screen = $state<GitHistoryScreen>('list');
	commits = $state.raw<GitHistoryCommitListItem[]>([]);
	nextOffset = $state<number | null>(0);
	listLoading = $state(false);
	listError = $state<string | null>(null);
	selectedCommitHash = $state<string | null>(null);
	selectedParentHash = $state<string | null>(null);
	commitSnapshot = $state.raw<GitCommitSnapshotReady | null>(null);
	commitLoading = $state(false);
	commitError = $state<string | null>(null);
	listPosition = $state<GitHistoryListPosition>({ ...EMPTY_GIT_HISTORY_LIST_POSITION });
	listChange = $state<GitHistoryListChange>({ revision: 0, kind: 'reset' });

	private listAbort: AbortController | null = null;
	private commitAbort: AbortController | null = null;
	private listGeneration = 0;
	private commitGeneration = 0;
	private loadedProject: GitProjectTarget | null = null;
	private listInitialized = false;

	suspend(): void {
		this.pauseListLoading();
		this.commitAbort?.abort();
		this.commitGeneration++;
		this.commitLoading = false;
		this.document.markStale();
		this.comparison.suspend();
	}

	refreshSession(project: GitProjectTarget): void {
		this.suspend();
		this.loadInitial(project);
		if (this.activeDocument.commentComposer.open) return;
		if (this.screen === 'commit') this.retryCommit(project);
		if (this.screen === 'comparison') this.comparison.refreshSession(project);
	}
	private documentRecoveryAttempted = false;

	get visibleFiles(): GitCommitFileSummary[] {
		return this.document.visibleFiles;
	}

	get activeDocument(): GitDiffDocumentController {
		return this.screen === 'comparison' ? this.comparison.document : this.document;
	}

	get activeScreenLoading(): boolean {
		if (this.screen === 'comparison') return this.comparison.isLoading;
		if (this.screen === 'commit') return this.commitLoading;
		return this.listLoading;
	}

	get rowSource() {
		return this.document.rowSource;
	}

	get scrollRequest(): { filePath: string; token: number } | null {
		return this.document.scrollRequest;
	}

	get fileFilter(): string {
		return this.document.fileFilter;
	}

	get focusedFilePath(): string | null {
		return this.document.focusedFilePath;
	}

	get fileBodies(): Record<string, GitReviewFileBody> {
		return this.document.fileBodies;
	}

	get diffMode(): DiffMode {
		return this.document.diffMode;
	}

	get contextLines(): number {
		return this.document.contextLines;
	}

	setDisplayOptions(
		project: GitProjectTarget | null,
		diffMode: DiffMode,
		contextLines: number,
	): void {
		const normalizedContext = Number.isFinite(contextLines)
			? Math.max(0, Math.round(contextLines))
			: DEFAULT_CONTEXT_LINES;
		const activeDocument = this.activeDocument;
		const contextChanged = activeDocument.contextLines !== normalizedContext;
		if (contextChanged && activeDocument.commentComposer.open) {
			activeDocument.markContextChangeBlocked();
			return;
		}
		this.document.setDisplayOptions(diffMode, normalizedContext);
		if (project && this.screen === 'comparison') {
			this.comparison.setDisplayOptions(project, diffMode, normalizedContext);
			return;
		}
		if (contextChanged && project && this.screen === 'commit' && this.selectedCommitHash) {
			this.loadCommitSnapshot(project, this.selectedCommitHash, this.selectedParentHash);
		}
	}

	loadInitial(project: GitProjectTarget): void {
		if (!sameGitProject(this.loadedProject, project)) this.resetForProject(project);
		this.listAbort?.abort();
		const controller = new AbortController();
		const generation = ++this.listGeneration;
		this.listAbort = controller;
		this.listLoading = true;
		this.listError = null;
		this.nextOffset = 0;
		this.listInitialized = false;

		void getGitHistoryCommits(project, {
			limit: DEFAULT_HISTORY_LIMIT,
			offset: 0,
			signal: controller.signal,
		})
			.then((result) => {
				if (!this.isCurrentListRequest(generation, project, controller.signal)) return;
				this.commits = result.commits;
				this.nextOffset = result.nextOffset;
				this.markListChange('replace');
				this.listInitialized = true;
			})
			.catch((error) => {
				if (
					isAbortError(error) ||
					!this.isCurrentListRequest(generation, project, controller.signal)
				) {
					return;
				}
				this.listError = m.git_history_load_commits_failed({
					detail: error instanceof Error ? error.message : String(error),
				});
				this.commits = [];
				this.nextOffset = null;
				this.markListChange('replace');
				this.listInitialized = true;
			})
			.finally(() => {
				if (this.isCurrentListRequest(generation, project, controller.signal)) {
					this.listLoading = false;
				}
			});
	}

	ensureInitialLoaded(project: GitProjectTarget): void {
		if (sameGitProject(this.loadedProject, project) && (this.listInitialized || this.listLoading)) {
			return;
		}
		this.loadInitial(project);
	}

	pauseListLoading(): void {
		if (!this.listAbort) return;
		this.listAbort.abort();
		this.listAbort = null;
		this.listGeneration += 1;
		this.listLoading = false;
	}

	loadMore(project: GitProjectTarget): void {
		if (this.listLoading || this.nextOffset === null) return;
		this.listAbort?.abort();
		const controller = new AbortController();
		const generation = ++this.listGeneration;
		const offset = this.nextOffset;
		this.listAbort = controller;
		this.listLoading = true;
		this.listError = null;

		void getGitHistoryCommits(project, {
			limit: DEFAULT_HISTORY_LIMIT,
			offset,
			signal: controller.signal,
		})
			.then((result) => {
				if (!this.isCurrentListRequest(generation, project, controller.signal)) return;
				const existing = new Set(this.commits.map((commit) => commit.hash));
				this.commits = [
					...this.commits,
					...result.commits.filter((commit) => !existing.has(commit.hash)),
				];
				this.nextOffset = result.nextOffset;
				this.markListChange('append');
			})
			.catch((error) => {
				if (
					isAbortError(error) ||
					!this.isCurrentListRequest(generation, project, controller.signal)
				) {
					return;
				}
				this.listError = m.git_history_load_more_commits_failed({
					detail: error instanceof Error ? error.message : String(error),
				});
			})
			.finally(() => {
				if (this.isCurrentListRequest(generation, project, controller.signal)) {
					this.listLoading = false;
				}
			});
	}

	openCommit(project: GitProjectTarget, commitHash: string): void {
		this.comparison.reset();
		this.screen = 'commit';
		this.selectedCommitHash = commitHash;
		this.selectedParentHash = null;
		this.loadCommitSnapshot(project, commitHash, null);
	}

	openComparison(
		project: GitProjectTarget,
		defaults: GitComparisonDialogDefaults,
		displayOptions: GitComparisonDisplayOptions,
	): void {
		this.commitAbort?.abort();
		this.commitAbort = null;
		this.commitGeneration += 1;
		this.document.clear({ preserveCache: true });
		this.commitLoading = false;
		this.screen = 'comparison';
		this.comparison.setSpecification(defaults, displayOptions);
		void this.comparison.compare(project);
	}

	backToList(): void {
		this.screen = 'list';
		this.commitAbort?.abort();
		this.commitAbort = null;
		this.document.clear({ preserveCache: true });
		this.comparison.reset();
		this.commitLoading = false;
		this.documentRecoveryAttempted = false;
	}

	selectParent(project: GitProjectTarget, parentHash: string | null): void {
		if (!this.selectedCommitHash || parentHash === this.selectedParentHash) return;
		this.selectedParentHash = parentHash;
		this.loadCommitSnapshot(project, this.selectedCommitHash, parentHash);
	}

	focusFile(_project: GitProjectTarget, filePath: string): void {
		this.document.focusFile(filePath);
	}

	handleBodyDemand(demand: GitReviewBodyDemand): void {
		this.document.handleBodyDemand(demand);
	}

	setFileFilter(value: string): void {
		this.document.setFileFilter(value);
	}

	saveListPosition(position: GitHistoryListPosition): void {
		this.listPosition = {
			scrollTop: Number.isFinite(position.scrollTop) ? Math.max(0, position.scrollTop) : 0,
			anchorHash: position.anchorHash,
			anchorOffset: Number.isFinite(position.anchorOffset) ? position.anchorOffset : 0,
			activeHash: position.activeHash,
		};
	}

	retryCommit(project: GitProjectTarget): void {
		if (!this.selectedCommitHash) return;
		this.loadCommitSnapshot(project, this.selectedCommitHash, this.selectedParentHash);
	}

	resetForProject(project: GitProjectTarget | null = null): void {
		this.listAbort?.abort();
		this.commitAbort?.abort();
		this.listAbort = null;
		this.commitAbort = null;
		this.document.clear();
		this.comparison.reset();
		this.listGeneration += 1;
		this.commitGeneration += 1;
		this.loadedProject = project;
		this.listInitialized = false;
		this.screen = 'list';
		this.commits = [];
		this.nextOffset = 0;
		this.listLoading = false;
		this.listError = null;
		this.selectedCommitHash = null;
		this.selectedParentHash = null;
		this.commitSnapshot = null;
		this.commitLoading = false;
		this.commitError = null;
		this.documentRecoveryAttempted = false;
		this.listPosition = { ...EMPTY_GIT_HISTORY_LIST_POSITION };
		this.markListChange('reset');
	}

	private markListChange(kind: GitHistoryListChangeKind): void {
		this.listChange = {
			revision: this.listChange.revision + 1,
			kind,
		};
	}

	private loadCommitSnapshot(
		project: GitProjectTarget,
		commitHash: string,
		parentHash: string | null,
		isDocumentRecovery = false,
	): void {
		if (!isDocumentRecovery) this.documentRecoveryAttempted = false;
		this.commitAbort?.abort();
		this.document.clear({ preserveCache: true });
		this.commitSnapshot = null;
		this.commitError = null;
		this.commitLoading = true;
		const controller = new AbortController();
		const generation = ++this.commitGeneration;
		const guard = this.createGuard(project, generation);
		this.commitAbort = controller;

		void measureGitReviewSnapshot(() =>
			getGitCommitSnapshot(project, commitHash, {
				parent: parentHash,
				context: this.contextLines,
				bodyCandidateCount: BODY_CANDIDATE_COUNT,
				signal: controller.signal,
			}),
		)
			.then((result) => {
				if (!this.isCurrentGuard(guard, controller.signal)) return;
				if (result.status === 'not-found') {
					this.commitError = result.message;
					this.commitSnapshot = null;
					return;
				}
				this.selectedCommitHash = result.commit.hash;
				this.selectedParentHash = result.selectedParent;
				guard.commitHash = result.commit.hash;
				guard.parentHash = result.selectedParent;
				this.commitSnapshot = result;
				this.document.open(result, {
					contextLines: this.contextLines,
					diffMode: this.diffMode,
					commentSource: {
						kind: 'commit',
						shortHash: result.commit.shortHash,
						subject: result.commit.subject,
						baseLabel: result.selectedParent
							? `parent ${result.selectedParent.slice(0, 10)}`
							: 'the empty tree',
					},
					loadBodies: (_snapshot, files, purpose, signal, publish) =>
						getGitCommitFileBodies(project, result.document, result.commit.hash, files, {
							parent: result.selectedParent,
							context: this.contextLines,
							purpose,
							signal,
							onIndexedBodies: publish,
						}),
					onError: (detail) => {
						this.commitError = m.git_history_load_diff_rows_failed({ detail });
					},
					onExpired: (message) => {
						if (this.documentRecoveryAttempted) {
							this.commitError = message;
							return;
						}
						this.documentRecoveryAttempted = true;
						this.loadCommitSnapshot(project, result.commit.hash, result.selectedParent, true);
					},
				});
			})
			.catch((error) => {
				if (isAbortError(error) || !this.isCurrentGuard(guard, controller.signal)) return;
				this.commitError = m.git_history_load_commit_failed({
					detail: error instanceof Error ? error.message : String(error),
				});
				this.commitSnapshot = null;
			})
			.finally(() => {
				if (this.isCurrentGuard(guard, controller.signal)) this.commitLoading = false;
			});
	}

	private createGuard(project: GitProjectTarget, generation: number): HistoryLoadGuard {
		return {
			generation,
			project,
			commitHash: this.selectedCommitHash,
			parentHash: this.selectedParentHash,
			contextLines: this.contextLines,
		};
	}

	private isCurrentGuard(guard: HistoryLoadGuard, signal?: AbortSignal): boolean {
		return (
			!signal?.aborted &&
			guard.generation === this.commitGeneration &&
			sameGitProject(guard.project, this.loadedProject) &&
			guard.commitHash === this.selectedCommitHash &&
			guard.parentHash === this.selectedParentHash &&
			guard.contextLines === this.contextLines
		);
	}

	private isCurrentListRequest(
		generation: number,
		project: GitProjectTarget,
		signal: AbortSignal,
	): boolean {
		return (
			!signal.aborted &&
			generation === this.listGeneration &&
			sameGitProject(project, this.loadedProject)
		);
	}
}
