import { measureGitReviewSnapshot } from '$lib/git/review/git-review-performance.js';
import { getGitComparisonFileBodies } from '$lib/git/review/git-review-documents.js';
import type { GitProjectTarget } from '$lib/api/git-client.js';
import { sameGitProject } from '$lib/git/targets/git-target.js';
import {
	getGitComparisonFreshness,
	getGitComparisonSnapshot,
	type GitComparisonMode,
	type GitComparisonSnapshotReady,
} from '$lib/api/git-comparison.js';
import { GitDiffDocumentController } from '$lib/git/review/git-diff-document.svelte.js';
import type { GitReviewBodyDemand } from '$lib/git/review/git-review-body-demand.js';
import type { DiffMode } from '$lib/git/workbench/git-workbench-types.js';
import * as m from '$lib/paraglide/messages.js';
import { isAbortError } from '$lib/utils/is-abort-error.js';

export type GitComparisonToKind = 'revision' | 'working-tree';

export interface GitComparisonDialogDefaults {
	fromRevision: string;
	toKind: GitComparisonToKind;
	toRevision?: string;
	mode?: GitComparisonMode;
}

export type GitComparisonSpecification =
	| {
			fromRevision: string;
			toKind: 'working-tree';
			mode: 'direct';
	  }
	| {
			fromRevision: string;
			toKind: 'revision';
			toRevision: string;
			mode: GitComparisonMode;
	  };

export interface GitComparisonDisplayOptions {
	diffMode: DiffMode;
	contextLines: number;
}

export class GitComparisonController {
	readonly document = new GitDiffDocumentController();
	dialogOpen = $state(false);
	fromRevision = $state('HEAD');
	toKind = $state<GitComparisonToKind>('working-tree');
	toRevision = $state('HEAD');
	mode = $state<GitComparisonMode>('direct');
	snapshot = $state.raw<GitComparisonSnapshotReady | null>(null);
	isLoading = $state(false);
	error = $state<string | null>(null);
	bodyError = $state<string | null>(null);
	errorStatus = $state<'not-found' | 'no-merge-base' | 'working-tree-changing' | null>(null);
	errorEndpoint = $state<'from' | 'to' | null>(null);
	staleMessage = $state<string | null>(null);

	get documentError(): string | null {
		return this.bodyError ?? (this.dialogOpen ? null : this.error);
	}

	get confirmedSpecification(): GitComparisonSpecification | null {
		const snapshot = this.snapshot;
		if (!snapshot) return null;
		if (snapshot.to.kind === 'working-tree') {
			return {
				fromRevision: snapshot.from.requestedRevision,
				toKind: 'working-tree',
				mode: 'direct',
			};
		}
		return {
			fromRevision: snapshot.from.requestedRevision,
			toKind: 'revision',
			toRevision: snapshot.to.requestedRevision,
			mode: snapshot.mode,
		};
	}

	private snapshotAbort: AbortController | null = null;
	private generation = 0;
	private diffMode: DiffMode = 'unified';
	private contextLines = 5;
	private loadedContextLines = 5;
	private activeProject: GitProjectTarget | null = null;
	private documentRecoveryAttempted = false;

	suspend(): void {
		this.snapshotAbort?.abort();
		this.generation++;
		this.isLoading = false;
		this.document.markStale();
	}

	refreshSession(project: GitProjectTarget): void {
		this.suspend();
		if (!this.document.commentComposer.open && !this.dialogOpen) void this.refresh(project);
	}

	openDialog(
		defaults: GitComparisonDialogDefaults,
		displayOptions?: GitComparisonDisplayOptions,
	): void {
		this.applySpecification(defaults, displayOptions);
		this.dialogOpen = true;
	}

	setSpecification(
		defaults: GitComparisonDialogDefaults,
		displayOptions?: GitComparisonDisplayOptions,
	): void {
		this.applySpecification(defaults, displayOptions);
		this.dialogOpen = false;
	}

	private applySpecification(
		defaults: GitComparisonDialogDefaults,
		displayOptions?: GitComparisonDisplayOptions,
	): void {
		if (displayOptions) {
			this.diffMode = displayOptions.diffMode;
			this.contextLines = displayOptions.contextLines;
			if (!this.snapshot) this.loadedContextLines = displayOptions.contextLines;
			this.document.setDisplayOptions(
				displayOptions.diffMode,
				this.snapshot ? this.loadedContextLines : displayOptions.contextLines,
			);
		}
		this.fromRevision = defaults.fromRevision;
		this.toKind = defaults.toKind;
		this.toRevision = defaults.toRevision ?? 'HEAD';
		this.mode = defaults.toKind === 'working-tree' ? 'direct' : (defaults.mode ?? 'direct');
		this.clearError();
	}

	editComparison(): void {
		this.restoreInputsFromSnapshot();
		this.clearError();
		this.dialogOpen = true;
	}

	closeDialog(): void {
		if (this.isLoading) {
			this.snapshotAbort?.abort();
			this.snapshotAbort = null;
			this.generation += 1;
			this.isLoading = false;
		}
		this.restoreInputsFromSnapshot();
		this.dialogOpen = false;
		this.clearError();
	}

	setToKind(kind: GitComparisonToKind): void {
		this.toKind = kind;
		if (kind === 'working-tree') this.mode = 'direct';
	}

	swapRevisions(): void {
		if (this.toKind !== 'revision') return;
		const from = this.fromRevision;
		this.fromRevision = this.toRevision;
		this.toRevision = from;
	}

	setDisplayOptions(project: GitProjectTarget, diffMode: DiffMode, contextLines: number): void {
		const contextChanged = this.contextLines !== contextLines;
		if (contextChanged && this.document.commentComposer.open) {
			this.document.markContextChangeBlocked();
			return;
		}
		this.diffMode = diffMode;
		this.contextLines = contextLines;
		this.document.setDisplayOptions(
			diffMode,
			this.snapshot ? this.loadedContextLines : contextLines,
		);
		if (!contextChanged) return;
		if (this.isLoading) {
			void this.compare(project);
			return;
		}
		if (!this.snapshot) return;
		if (this.snapshot.to.kind === 'working-tree') {
			if (contextLines !== this.loadedContextLines) {
				if (!this.document.isStale) {
					this.staleMessage = m.git_compare_context_refresh_required();
				}
			} else if (!this.document.isStale) {
				this.staleMessage = null;
			}
			return;
		}
		void this.refresh(project);
	}

	async compare(project: GitProjectTarget, isDocumentRecovery = false): Promise<boolean> {
		if (!isDocumentRecovery) this.documentRecoveryAttempted = false;
		this.clearError();
		const fromRevision = this.fromRevision.trim();
		const toRevision = this.toRevision.trim();
		if (!fromRevision || (this.toKind === 'revision' && !toRevision)) {
			this.error = m.git_compare_choose_endpoints();
			return false;
		}

		this.snapshotAbort?.abort();
		const controller = new AbortController();
		const generation = ++this.generation;
		this.activeProject = project;
		this.snapshotAbort = controller;
		this.isLoading = true;
		const to =
			this.toKind === 'working-tree'
				? ({ kind: 'working-tree' } as const)
				: ({ kind: 'revision', revision: toRevision } as const);
		const mode = this.toKind === 'working-tree' ? 'direct' : this.mode;
		const requestContextLines = this.contextLines;

		try {
			const result = await measureGitReviewSnapshot(() =>
				getGitComparisonSnapshot(
					project,
					{ kind: 'revision', revision: fromRevision },
					to,
					mode,
					{ context: requestContextLines, bodyCandidateCount: 3, signal: controller.signal },
				),
			);
			if (!this.isCurrent(generation, project, controller.signal)) return false;
			if (result.status !== 'ready') {
				this.error = result.message;
				this.errorStatus = result.status;
				this.errorEndpoint = result.status === 'not-found' ? result.endpoint : null;
				return false;
			}

			this.snapshot = result;
			this.bodyError = null;
			this.loadedContextLines = requestContextLines;
			this.staleMessage = null;
			this.dialogOpen = false;
			this.document.open(result, {
				contextLines: requestContextLines,
				diffMode: this.diffMode,
				commentSource: {
					kind: 'comparison',
					fromLabel: result.from.label,
					fromIdentity: result.from.shortHash,
					toLabel: result.to.label,
					toIdentity:
						result.to.kind === 'revision' ? result.to.shortHash : result.to.shortFingerprint,
					mode: result.mode,
					...(result.mergeBaseHash ? { mergeBaseHash: result.mergeBaseHash } : {}),
				},
				loadBodies: (_snapshot, files, purpose, signal, publish) =>
					getGitComparisonFileBodies(
						project,
						result.document,
						result.effectiveFromHash,
						result.to.kind === 'revision'
							? { kind: 'revision', hash: result.to.hash }
							: { kind: 'working-tree', fingerprint: result.to.fingerprint },
						files,
						{ context: requestContextLines, purpose, signal, onIndexedBodies: publish },
					),
				onError: (detail) => {
					this.bodyError = m.git_compare_load_rows_failed({ detail });
				},
				onBodyLoadSuccess: () => {
					this.bodyError = null;
				},
				onStale: (message) => {
					this.staleMessage = message;
				},
				onExpired: (message) => {
					if (this.documentRecoveryAttempted) {
						this.staleMessage = message;
						return;
					}
					this.documentRecoveryAttempted = true;
					void this.refresh(project, true);
				},
			});
			return true;
		} catch (error) {
			if (isAbortError(error) || !this.isCurrent(generation, project, controller.signal)) {
				return false;
			}
			this.error = error instanceof Error ? error.message : String(error);
			this.errorStatus = null;
			this.errorEndpoint = null;
			return false;
		} finally {
			if (this.isCurrent(generation, project, controller.signal)) {
				this.isLoading = false;
				this.snapshotAbort = null;
			}
		}
	}

	async refresh(project: GitProjectTarget, isDocumentRecovery = false): Promise<void> {
		this.restoreInputsFromSnapshot();
		await this.compare(project, isDocumentRecovery);
	}

	async checkFreshness(project: GitProjectTarget): Promise<void> {
		const snapshot = this.snapshot;
		if (!snapshot || !sameGitProject(this.activeProject, project) || this.document.isStale) return;
		if (
			snapshot.to.kind === 'revision' &&
			snapshot.from.requestedRevision === snapshot.from.hash &&
			snapshot.to.requestedRevision === snapshot.to.hash
		)
			return;
		try {
			const result = await getGitComparisonFreshness(
				{ executorId: project.executorId, projectPath: snapshot.repoRoot },
				{
					kind: 'revision',
					revision: snapshot.from.requestedRevision,
					hash: snapshot.from.hash,
				},
				snapshot.to.kind === 'revision'
					? {
							kind: 'revision',
							revision: snapshot.to.requestedRevision,
							hash: snapshot.to.hash,
						}
					: { kind: 'working-tree', fingerprint: snapshot.to.fingerprint },
			);
			if (this.snapshot?.documentId !== snapshot.documentId) return;
			if (result.status === 'not-found') {
				this.document.markStale(m.git_compare_revision_unavailable());
				return;
			}
			if (result.changedEndpoints.length === 0) return;
			const onlyWorkingTreeChanged =
				snapshot.to.kind === 'working-tree' &&
				result.changedEndpoints.length === 1 &&
				result.changedEndpoints[0] === 'to';
			this.document.markStale(
				onlyWorkingTreeChanged
					? m.git_compare_working_tree_changed()
					: m.git_compare_revision_changed(),
			);
		} catch {
		}
	}

	focusFile(filePath: string): void {
		this.document.focusFile(filePath);
	}

	handleBodyDemand(demand: GitReviewBodyDemand): void {
		this.document.handleBodyDemand(demand);
	}

	setFileFilter(value: string): void {
		this.document.setFileFilter(value);
	}

	reset(): void {
		this.snapshotAbort?.abort();
		this.snapshotAbort = null;
		this.generation += 1;
		this.activeProject = null;
		this.dialogOpen = false;
		this.snapshot = null;
		this.isLoading = false;
		this.error = null;
		this.bodyError = null;
		this.errorStatus = null;
		this.errorEndpoint = null;
		this.staleMessage = null;
		this.documentRecoveryAttempted = false;
		this.loadedContextLines = this.contextLines;
		this.document.clear();
	}

	dismissDocumentError(): void {
		this.bodyError = null;
		if (!this.dialogOpen) this.clearError();
	}

	private isCurrent(generation: number, project: GitProjectTarget, signal: AbortSignal): boolean {
		return (
			!signal.aborted &&
			generation === this.generation &&
			sameGitProject(this.activeProject, project)
		);
	}

	private clearError(): void {
		this.error = null;
		this.errorStatus = null;
		this.errorEndpoint = null;
	}

	private restoreInputsFromSnapshot(): void {
		const specification = this.confirmedSpecification;
		if (!specification) return;
		this.fromRevision = specification.fromRevision;
		this.toKind = specification.toKind;
		this.mode = specification.mode;
		if (specification.toKind === 'revision') {
			this.toRevision = specification.toRevision;
		}
	}
}
