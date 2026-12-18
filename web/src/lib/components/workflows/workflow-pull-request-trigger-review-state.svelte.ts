import type {
	PullRequestTriggerConfig,
	PullRequestTriggerView,
} from '$shared/pull-request-trigger';
import type { WorkflowBundle, WorkflowDefinition, WorkflowSchema } from '$shared/workflow-types';
import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import { isAbortError } from '$lib/utils/is-abort-error.js';
import { workflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-api.js';
import { loadPinnedWorkflowBundle } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import type { WorkflowSaveHeads } from '$lib/workflows/triggers/workflow-save-heads.svelte.js';
import * as m from '$lib/paraglide/messages.js';
import { triggerErrorText } from './workflow-labels.js';
import {
	reviewHeadState,
	reviewSnapshot,
	sameWorkflowRevision,
	triggerMatchesSnapshot,
	type ReplacementBase,
	type ReplacementReview,
	type ReviewHeadState,
} from './workflow-pull-request-trigger-review.js';

const MAX_PINNED_DETAIL_PAGES = 20;

export interface WorkflowPullRequestTriggerReviewHost {
	prepared(): WorkflowPreparedRevision;
	connectionId(): string;
	trigger(): PullRequestTriggerView | null;
	saveHeads(): WorkflowSaveHeads;
	disposed(): boolean;
	applyProposal(prior: PullRequestTriggerConfig, nextSchema: WorkflowSchema): void;
	invalidate(): void;
	clearActionError(): void;
	requestTriggerReload(): void;
}

async function findPinnedDefinition(
	definitionId: string,
	revision: number,
	signal: AbortSignal,
): Promise<WorkflowDefinition | null> {
	let cursor: string | undefined;
	for (let page = 0; page < MAX_PINNED_DETAIL_PAGES; page += 1) {
		const response = await workflowDefinitionApi.detail(definitionId, cursor, signal);
		if (signal.aborted) return null;
		if (response.definition.definitionId !== definitionId) return null;
		const match = [response.definition, ...response.revisions].find(
			(entry) => entry.definitionId === definitionId && entry.revision === revision,
		);
		if (match) return match;
		if (!response.nextCursor || response.nextCursor === cursor) return null;
		cursor = response.nextCursor;
	}
	return null;
}

export class WorkflowPullRequestTriggerReviewState {
	review = $state.raw<ReplacementReview | null>(null);
	#controller: AbortController | null = null;
	#request = 0;

	constructor(private readonly host: WorkflowPullRequestTriggerReviewHost) {}

	get ready(): (ReplacementReview & { phase: 'ready' }) | null {
		const current = this.review;
		return current && current.phase === 'ready' ? current : null;
	}

	reset(): void {
		this.#request += 1;
		this.#controller?.abort();
		this.#controller = null;
		this.review = null;
	}

	dispose(): void {
		this.#request += 1;
		this.#controller?.abort();
		this.#controller = null;
	}

	reviewHeadStateFor(active: ReplacementReview & { phase: 'ready' }): ReviewHeadState {
		const revision = active.target.revision;
		const heads = this.host.saveHeads();
		return reviewHeadState(
			heads.reviewStatus(revision.definitionId, revision.revision),
			heads.get(revision.definitionId),
			revision,
		);
	}

	reviewTargetCurrent(active: ReplacementReview & { phase: 'ready' }): boolean {
		const head = this.reviewHeadStateFor(active);
		return head === 'current' || head === 'stale';
	}

	async load(snapshot: ReplacementBase, notice: string | null): Promise<void> {
		if (this.host.disposed()) return;
		this.#controller?.abort();
		const controller = new AbortController();
		this.#controller = controller;
		const request = ++this.#request;
		const base = reviewSnapshot(snapshot);
		const heads = this.host.saveHeads();
		this.review = { phase: 'loading', ...base };
		this.host.clearActionError();
		this.host.invalidate();
		try {
			const basePrepared = this.host.prepared();
			const targetDefinitionId = basePrepared.revision.definitionId;
			const latest = await heads.refresh(targetDefinitionId);
			if (this.#reviewStale(controller, request, base.connectionId, heads)) return;
			if (!latest || latest.definitionId !== targetDefinitionId)
				throw new Error(m.workflow_trigger_review_pr_save_unavailable());
			let targetPrepared: WorkflowPreparedRevision;
			if (sameWorkflowRevision(basePrepared.revision, latest)) {
				targetPrepared = basePrepared;
			} else {
				const bundle = await loadPinnedWorkflowBundle(
					workflowDefinitionApi.bundle,
					latest.bundleDigest,
					controller.signal,
				);
				if (this.#reviewStale(controller, request, base.connectionId, heads)) return;
				const validation = await workflowDefinitionApi.validate(
					{ draftRevision: latest.revision, bundle },
					controller.signal,
				);
				if (this.#reviewStale(controller, request, base.connectionId, heads)) return;
				targetPrepared = {
					revision: latest,
					bundle,
					program: validation.program ?? null,
					diagnostics: validation.diagnostics,
				};
			}
			let oldDefinition: WorkflowDefinition | null = null;
			let oldBundle: WorkflowBundle | null = null;
			let oldBundleUnavailable = false;
			try {
				oldDefinition = await findPinnedDefinition(
					base.config.definitionId,
					base.config.revision,
					controller.signal,
				);
			} catch (error) {
				if (this.#reviewStale(controller, request, base.connectionId, heads) || isAbortError(error))
					return;
				oldDefinition = null;
			}
			if (this.#reviewStale(controller, request, base.connectionId, heads)) return;
			if (oldDefinition) {
				if (sameWorkflowRevision(oldDefinition, latest)) oldBundle = targetPrepared.bundle;
				else if (sameWorkflowRevision(oldDefinition, basePrepared.revision))
					oldBundle = basePrepared.bundle;
				else {
					try {
						oldBundle = await loadPinnedWorkflowBundle(
							workflowDefinitionApi.bundle,
							oldDefinition.bundleDigest,
							controller.signal,
						);
					} catch (error) {
						if (
							this.#reviewStale(controller, request, base.connectionId, heads) ||
							isAbortError(error)
						)
							return;
						oldBundleUnavailable = true;
					}
				}
			} else {
				oldBundleUnavailable = true;
			}
			if (this.#reviewStale(controller, request, base.connectionId, heads)) return;
			if (!triggerMatchesSnapshot(this.host.trigger(), base)) {
				this.review = { phase: 'error', ...base, message: m.workflow_trigger_review_pr_stale() };
				return;
			}
			this.host.applyProposal(base.config, targetPrepared.program?.inputs ?? {});
			this.review = {
				phase: 'ready',
				...base,
				target: targetPrepared,
				oldBundle,
				oldBundleUnavailable,
				notice,
			};
		} catch (error) {
			if (
				controller.signal.aborted ||
				request !== this.#request ||
				this.host.disposed() ||
				isAbortError(error)
			)
				return;
			this.review = { phase: 'error', ...base, message: triggerErrorText(error) };
		}
	}

	reloadAfterHeadChange(active: ReplacementReview & { phase: 'ready' }): void {
		if (
			this.review !== active ||
			this.host.disposed() ||
			this.host.connectionId() !== active.connectionId
		)
			return;
		void this.load(reviewSnapshot(active), m.workflow_trigger_review_pr_head_changed());
	}

	retry(): void {
		const current = this.review;
		if (!current) return;
		if (!triggerMatchesSnapshot(this.host.trigger(), current)) {
			this.host.clearActionError();
			this.host.requestTriggerReload();
			return;
		}
		void this.load(reviewSnapshot(current), null);
	}

	#reviewStale(
		controller: AbortController,
		request: number,
		id: string,
		heads: WorkflowSaveHeads,
	): boolean {
		return (
			controller.signal.aborted ||
			request !== this.#request ||
			this.host.disposed() ||
			this.host.connectionId() !== id ||
			heads !== this.host.saveHeads()
		);
	}
}
