import type {
	PullRequestTriggerConfig,
	PullRequestTriggerPreviewResponse,
	PullRequestTriggerView,
} from '$shared/pull-request-trigger';
import { stableJsonStringify } from '$shared/json';
import type { WorkflowDefinition } from '$shared/workflow-types';
import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import {
	enablePullRequestTrigger,
	getPullRequestTrigger,
	pausePullRequestTrigger,
} from '$lib/api/workflow-pull-request-triggers.js';
import { isDefiniteWorkflowRejection } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
import type { WorkflowTriggerPreviewState } from '$lib/workflows/triggers/workflow-trigger-preview.svelte.js';
import type { WorkflowSaveHeads } from '$lib/workflows/triggers/workflow-save-heads.svelte.js';
import * as m from '$lib/paraglide/messages.js';
import { triggerErrorText } from './workflow-labels.js';
import type { WorkflowPullRequestTriggerProposal } from './workflow-pull-request-trigger-proposal.svelte.js';
import type { WorkflowPullRequestTriggerReviewState } from './workflow-pull-request-trigger-review-state.svelte.js';
import {
	reviewSnapshot,
	triggerMatchesReview,
	workflowHeadRelation,
} from './workflow-pull-request-trigger-review.js';

interface SaveCheck {
	heads: WorkflowSaveHeads;
	prepared: WorkflowDefinition;
	latest: WorkflowDefinition | null;
	id: string;
}

type ActiveReview = NonNullable<WorkflowPullRequestTriggerReviewState['ready']>;

export interface WorkflowPullRequestTriggerActionsHost {
	readonly prepared: WorkflowPreparedRevision;
	readonly connectionId: string;
	readonly reviewState: WorkflowPullRequestTriggerReviewState;
	readonly preview: WorkflowTriggerPreviewState<
		PullRequestTriggerConfig,
		PullRequestTriggerPreviewResponse
	>;
	readonly proposal: WorkflowPullRequestTriggerProposal;
	readonly saveHeads: WorkflowSaveHeads;
	readonly config: PullRequestTriggerConfig | null;
	readonly disposed: boolean;
	trigger: PullRequestTriggerView | null;
	loadedFor: string | null;
	pending: boolean;
	unknown: boolean;
	actionError: string | null;
	recoveryRequired: boolean;
	previewChecking: boolean;
	previewHeadRequest: number;
	buildConfig(): PullRequestTriggerConfig | null;
	invalidate(): void;
	resetReview(): void;
}

export class WorkflowPullRequestTriggerActions {
	constructor(private readonly host: WorkflowPullRequestTriggerActionsHost) {}

	async previewProposal(): Promise<void> {
		const active = this.host.reviewState.ready;
		const current = this.host.trigger;
		const captured = this.host.config;
		if (
			!captured ||
			this.host.pending ||
			this.host.unknown ||
			this.host.preview.loading ||
			this.host.previewChecking
		)
			return;
		if (current) {
			if (active && !this.reviewRefreshable(active)) return;
			const request = ++this.host.previewHeadRequest;
			this.host.previewChecking = true;
			this.host.actionError = null;
			try {
				const capturedKey = stableJsonStringify(captured);
				const check = await this.checkSave(active);
				if (request !== this.host.previewHeadRequest || !this.verifyTarget(current, active, check))
					return;
				const currentConfig = this.host.buildConfig();
				if (!currentConfig || stableJsonStringify(currentConfig) !== capturedKey) return;
			} finally {
				if (request === this.host.previewHeadRequest) this.host.previewChecking = false;
			}
		}
		this.host.invalidate();
		await this.host.preview.preview(captured);
	}

	async changeTrigger(action: 'enable' | 'pause'): Promise<void> {
		const id = this.host.connectionId;
		const current = this.host.trigger;
		const activeReview = this.host.reviewState.ready;
		if (
			this.host.pending ||
			this.host.previewChecking ||
			this.host.unknown ||
			this.host.loadedFor !== id
		)
			return;

		if (action === 'pause') {
			if (!current?.enabled) return;
			const triggerId = current.id;
			const generation = current.generation;
			const triggerDefinitionId = current.config.definitionId;
			this.host.pending = true;
			this.host.actionError = null;
			let dispatched = false;
			try {
				dispatched = true;
				const response = await pausePullRequestTrigger({
					triggerId,
					expectedGeneration: generation,
				});
				dispatched = false;
				if (this.host.disposed || this.host.connectionId !== id) return;
				if (
					!response?.trigger ||
					response.trigger.config.connectionId !== id ||
					response.trigger.enabled
				) {
					throw new Error(m.workflow_trigger_invalid_response());
				}
				let refreshed: Awaited<ReturnType<typeof getPullRequestTrigger>>;
				try {
					refreshed = await getPullRequestTrigger(id);
				} catch (error) {
					if (this.host.disposed || this.host.connectionId !== id) return;
					this.requireTriggerRefresh(triggerErrorText(error));
					return;
				}
				if (this.host.disposed || this.host.connectionId !== id) return;
				if (!refreshed?.trigger || refreshed.trigger.config.connectionId !== id) {
					this.requireTriggerRefresh(m.workflow_trigger_invalid_response());
					return;
				}
				this.host.trigger = refreshed.trigger;
				this.host.loadedFor = id;
				this.host.unknown = false;
				this.host.resetReview();
			} catch (error) {
				if (this.host.disposed || this.host.connectionId !== id) return;
				if (dispatched) {
					const ambiguous = !isDefiniteWorkflowRejection(error);
					if (ambiguous) {
						this.host.unknown = true;
						this.host.actionError = m.workflow_pr_trigger_outcome_unknown();
						this.host.resetReview();
					} else if (this.isConflictRejection(error)) {
						this.refreshSaveHeads(triggerDefinitionId);
						this.requireTriggerRefresh(triggerErrorText(error));
					} else {
						this.host.actionError = triggerErrorText(error);
					}
				} else {
					this.host.actionError = triggerErrorText(error);
				}
			} finally {
				this.host.pending = false;
				this.host.invalidate();
			}
			return;
		}

		const captured = this.host.config;
		const consent = this.host.preview.approval(captured);
		if (!captured || !consent) return;
		if (captured.postToGithub && (!this.host.proposal.confirmPosting || !consent.postingActor))
			return;
		if (activeReview) {
			if (!this.reviewRefreshable(activeReview)) return;
		} else if (
			current &&
			(current.config.definitionId !== captured.definitionId ||
				current.config.revision !== captured.revision)
		) {
			this.host.actionError = m.workflow_trigger_review_pr_stale();
			this.host.invalidate();
			return;
		}

		const expectedGeneration = activeReview ? activeReview.generation : current?.generation;
		const capturedKey = stableJsonStringify(captured);
		const triggerDefinitionId = current?.config.definitionId;
		this.host.pending = true;
		this.host.actionError = null;
		let dispatched = false;
		try {
			if (current) {
				const check = await this.checkSave(activeReview);
				if (!this.verifyTarget(current, activeReview, check)) return;
			}
			if (!this.consentStillMatches(capturedKey, consent)) {
				this.host.invalidate();
				return;
			}
			this.host.invalidate();
			dispatched = true;
			const response = await enablePullRequestTrigger({
				config: captured,
				configDigest: consent.configDigest,
				...(captured.postToGithub ? { confirmGithubPosting: true } : {}),
				...(expectedGeneration !== undefined ? { expectedGeneration } : {}),
			});
			dispatched = false;
			if (this.host.disposed || this.host.connectionId !== id) return;
			if (!response?.trigger || response.trigger.config.connectionId !== id) {
				throw new Error(m.workflow_trigger_invalid_response());
			}
			this.host.trigger = response.trigger;
			this.host.loadedFor = id;
			this.host.unknown = false;
			this.host.resetReview();
		} catch (error) {
			if (this.host.disposed || this.host.connectionId !== id) return;
			if (dispatched) {
				const ambiguous = !isDefiniteWorkflowRejection(error);
				if (ambiguous) {
					this.host.unknown = true;
					this.host.actionError = m.workflow_pr_trigger_outcome_unknown();
					this.host.resetReview();
				} else if (this.isConflictRejection(error)) {
					this.refreshSaveHeads(captured.definitionId, triggerDefinitionId);
					this.requireTriggerRefresh(triggerErrorText(error));
				} else {
					this.host.actionError = triggerErrorText(error);
				}
			} else {
				this.host.actionError = triggerErrorText(error);
			}
		} finally {
			this.host.pending = false;
		}
	}

	private reviewRefreshable(active: ActiveReview): boolean {
		if (!triggerMatchesReview(this.host.connectionId, this.host.trigger, active)) {
			this.host.reviewState.review = {
				phase: 'error',
				...reviewSnapshot(active),
				message: m.workflow_trigger_review_pr_stale(),
			};
			this.host.invalidate();
			return false;
		}
		const head = this.host.reviewState.reviewHeadStateFor(active);
		if (head === 'checking') return false;
		if (head === 'missing') {
			this.host.invalidate();
			return false;
		}
		if (head === 'changed') {
			this.host.invalidate();
			this.host.reviewState.reloadAfterHeadChange(active);
			return false;
		}
		return true;
	}

	private refreshedReviewCurrent(active: ActiveReview, latest: WorkflowDefinition | null): boolean {
		if (
			this.host.reviewState.review !== active ||
			this.host.reviewState.review.phase !== 'ready' ||
			!triggerMatchesReview(this.host.connectionId, this.host.trigger, active)
		) {
			this.host.invalidate();
			return false;
		}
		const relation = workflowHeadRelation(active.target.revision, latest);
		if (relation !== 'current' || this.host.reviewState.reviewHeadStateFor(active) !== 'current') {
			this.host.invalidate();
			if (relation === 'changed') this.host.reviewState.reloadAfterHeadChange(active);
			return false;
		}
		return true;
	}

	private async checkSave(active: ActiveReview | null): Promise<SaveCheck> {
		const id = this.host.connectionId;
		const heads = this.host.saveHeads;
		const prepared = this.host.prepared.revision;
		const target = active?.target.revision ?? prepared;
		const latest = await heads.refreshForReview(target.definitionId);
		return { id, heads, prepared, latest };
	}

	private verifyTarget(
		current: PullRequestTriggerView,
		active: ActiveReview | null,
		check: SaveCheck,
	): boolean {
		const { id, heads, prepared, latest } = check;
		if (
			this.host.disposed ||
			this.host.connectionId !== id ||
			this.host.loadedFor !== id ||
			this.host.saveHeads !== heads ||
			this.host.trigger !== current ||
			this.host.prepared.revision !== prepared ||
			this.host.reviewState.ready !== active
		)
			return false;
		const target = active?.target.revision ?? prepared;
		const relation = workflowHeadRelation(target, latest);
		const status = heads.reviewStatus(target.definitionId, target.revision);
		if (relation === 'current' && (status === 'stale' || status === 'checking')) {
			this.host.actionError = m.workflow_schedule_status_unavailable();
			return false;
		}
		if (active) return this.refreshedReviewCurrent(active, latest);
		if (relation === 'current' && heads.isCurrent(target)) return true;
		this.host.invalidate();
		if (relation === 'changed') this.host.actionError = m.workflow_trigger_review_pr_stale();
		return false;
	}

	private consentStillMatches(
		capturedKey: string,
		consent: PullRequestTriggerPreviewResponse,
	): boolean {
		const currentConfig = this.host.buildConfig();
		if (!currentConfig || stableJsonStringify(currentConfig) !== capturedKey) return false;
		const currentConsent = this.host.preview.approval(currentConfig);
		if (currentConsent !== consent) return false;
		return (
			!currentConfig.postToGithub ||
			(this.host.proposal.confirmPosting && Boolean(currentConsent.postingActor))
		);
	}

	private refreshSaveHeads(...definitionIds: (string | undefined)[]): void {
		for (const definitionId of new Set(definitionIds)) {
			if (definitionId) void this.host.saveHeads.refresh(definitionId).catch(() => null);
		}
	}

	private isConflictRejection(error: unknown): boolean {
		return isDefiniteWorkflowRejection(error) && error.status === 409;
	}

	private requireTriggerRefresh(message: string): void {
		this.host.recoveryRequired = true;
		this.host.loadedFor = null;
		this.host.trigger = null;
		this.host.actionError = message;
		this.host.resetReview();
		this.host.invalidate();
	}
}
