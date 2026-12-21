import type { PullRequestConnection } from '$shared/pull-request-browser';
import type {
	PullRequestTriggerConfig,
	PullRequestTriggerExclusion,
	PullRequestTriggerView,
} from '$shared/pull-request-trigger';
import type { PullRequestSummary } from '$shared/gh';
import type { WorkflowTarget } from '$shared/workflow-types';
import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import {
	getPullRequestTrigger,
	previewPullRequestTrigger,
} from '$lib/api/workflow-pull-request-triggers.js';
import {
	getPullRequestConnections,
	handoverWorkflowRepository,
	listConnectedPullRequests,
} from '$lib/api/pull-requests.js';
import { isDefiniteWorkflowRejection } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
import {
	pullRequestRunInputs,
	workflowPullRequestInputs,
} from '$lib/workflows/triggers/workflow-pr-inputs.js';
import { WorkflowTriggerPreviewState } from '$lib/workflows/triggers/workflow-trigger-preview.svelte.js';
import type {
	WorkflowSaveHeadReviewStatus,
	WorkflowSaveHeads,
} from '$lib/workflows/triggers/workflow-save-heads.svelte.js';
import * as m from '$lib/paraglide/messages.js';
import { triggerErrorText } from './workflow-labels.js';
import { WorkflowPullRequestTriggerActions } from './workflow-pull-request-trigger-actions.svelte.js';
import { WorkflowPullRequestTriggerProposal } from './workflow-pull-request-trigger-proposal.svelte.js';
import { WorkflowPullRequestTriggerReviewState } from './workflow-pull-request-trigger-review-state.svelte.js';
import type { WorkflowRunOnce } from './WorkflowSavedLaunch.svelte';
import {
	triggerInputChanges,
	triggerMatchesReview,
	type ReviewHeadState,
	type TriggerInputState,
} from './workflow-pull-request-trigger-review.js';

export interface WorkflowPullRequestTriggerDialogHost {
	readonly prepared: WorkflowPreparedRevision;
	readonly connections: readonly PullRequestConnection[];
	readonly onconnectionchanged?: (connection: PullRequestConnection) => void;
	readonly saveHeads: WorkflowSaveHeads;
}

export class WorkflowPullRequestTriggerDialogState {
	readonly host: WorkflowPullRequestTriggerDialogHost;
	readonly proposal: WorkflowPullRequestTriggerProposal;
	readonly reviewState: WorkflowPullRequestTriggerReviewState;
	readonly actions: WorkflowPullRequestTriggerActions;
	readonly preview = new WorkflowTriggerPreviewState(previewPullRequestTrigger);
	connectionId = $state('');
	trigger = $state.raw<PullRequestTriggerView | null>(null);
	loadedFor = $state<string | null>(null);
	loadingError = $state<string | null>(null);
	actionError = $state<string | null>(null);
	recoveryRequired = $state(false);
	pending = $state(false);
	unknown = $state(false);
	previewChecking = $state(false);
	previewHeadRequest = 0;
	confirmedHandover = $state.raw<PullRequestConnection | null>(null);
	handoverUnknown = $state(false);
	reload = $state(0);
	pulls = $state.raw<PullRequestSummary[] | null>(null);
	selectedPull = $state('');
	loadingPulls = $state(false);
	once = $state.raw<WorkflowRunOnce>();
	#pullRequest: AbortController | null = null;
	disposed = false;
	#lastTriggerKey = '';

	readonly triggerStatus = $derived.by(() => {
		if (!this.trigger?.enabled) return m.workflow_pr_trigger_paused();
		return this.trigger.baselineEstablished
			? m.workflow_pr_trigger_waiting()
			: m.workflow_pr_trigger_setting_up();
	});
	readonly connection = $derived.by(() =>
		this.host.connections.find((entry) => entry.id === this.connectionId),
	);
	readonly handoverConnection = $derived.by(() => {
		const connection = this.connection;
		return connection?.legacyReview
			? { ...connection, repository: { ...connection.repository } }
			: null;
	});
	readonly hasViewer = $derived.by(() => Boolean(this.handoverConnection?.viewerLogin?.trim()));
	readonly canHandover = $derived.by(
		() =>
			this.hasViewer &&
			this.confirmedHandover === this.handoverConnection &&
			!this.handoverUnknown &&
			!this.pending,
	);
	readonly target = $derived.by(() =>
		this.connection
			? {
					executorId: this.connection.executorId,
					projectPath: this.connection.projectPath,
					agentId: this.proposal.agentId,
				}
			: null,
	);
	readonly reviewReady = $derived.by(() => this.reviewState.ready);
	readonly reviewHead = $derived.by((): ReviewHeadState | null => {
		const active = this.reviewReady;
		return active ? this.reviewState.reviewHeadStateFor(active) : null;
	});
	readonly schema = $derived.by(() =>
		this.reviewReady
			? (this.reviewReady.target.program?.inputs ?? {})
			: (this.host.prepared.program?.inputs ?? {}),
	);
	readonly inputs = $derived.by(() =>
		workflowPullRequestInputs(this.schema, this.proposal.fixed, this.proposal.mapping),
	);
	readonly config = $derived.by(() => this.buildConfig());
	readonly approval = $derived.by(() => this.preview.approval(this.config));
	readonly saveStatus = $derived.by((): WorkflowSaveHeadReviewStatus | null => {
		const current = this.trigger;
		if (!current) return null;
		return this.saveHeads.reviewStatus(current.config.definitionId, current.config.revision);
	});
	readonly differentDefinition = $derived.by(() =>
		Boolean(
			this.trigger && this.trigger.config.definitionId !== this.host.prepared.revision.definitionId,
		),
	);
	readonly needsReview = $derived.by(() => {
		const current = this.trigger;
		const prepared = this.host.prepared;
		if (!current) return false;
		if (current.config.definitionId !== prepared.revision.definitionId) return true;
		if (current.config.revision !== prepared.revision.revision) return true;
		return this.saveStatus === 'earlier';
	});
	readonly reviewLabel = $derived.by(() => {
		const current = this.trigger;
		const prepared = this.host.prepared;
		if (!current) return '';
		if (current.config.definitionId !== prepared.revision.definitionId)
			return m.workflow_trigger_review_pr_different_workflow();
		if (this.saveStatus === 'earlier' || current.config.revision < prepared.revision.revision)
			return m.workflow_trigger_review_pr_earlier_save();
		return m.workflow_trigger_review_pr_other_save();
	});
	readonly reviewActionLabel = $derived.by(() =>
		this.differentDefinition
			? m.workflow_trigger_review_pr_review_replacement()
			: m.workflow_trigger_review_pr_review_update(),
	);
	readonly displayName = $derived.by(
		() => this.reviewReady?.target.revision.name ?? this.host.prepared.revision.name,
	);
	readonly formDisabled = $derived.by(
		() => this.pending || this.unknown || (this.review !== null && this.review.phase !== 'ready'),
	);
	readonly canEnable = $derived.by(() =>
		Boolean(
			this.approval &&
			this.config !== null &&
			(!this.proposal.postToGithub ||
				(this.proposal.confirmPosting && this.approval.postingActor)) &&
			(this.reviewReady
				? triggerMatchesReview(this.connectionId, this.trigger, this.reviewReady) &&
					this.reviewState.reviewTargetCurrent(this.reviewReady)
				: true),
		),
	);
	readonly mappingChanges = $derived.by(() => {
		const active = this.reviewReady;
		if (!active) return [];
		return triggerInputChanges(
			active.config,
			this.schema,
			this.proposal.fixed,
			this.proposal.mapping,
		).map((change) => ({
			field: change.field,
			before: this.inputDescriptor(change.before),
			after: this.inputDescriptor(change.after),
		}));
	});
	readonly reviewChanges = $derived.by(() => {
		const active = this.reviewReady;
		if (!active) return [];
		const old = active.config;
		const currentTarget = this.target;
		const proposal = this.proposal;
		return [
			{
				label: m.workflow_launch_executor(),
				before: old.target.executorId,
				after: currentTarget?.executorId ?? '',
			},
			{
				label: m.workflow_launch_folder(),
				before: old.target.projectPath,
				after: currentTarget?.projectPath ?? '',
			},
			{
				label: m.workflow_launch_agent(),
				before: old.target.agentId,
				after: currentTarget?.agentId ?? '',
			},
			{
				label: m.workflow_launch_budget(),
				before: String(old.budget.maxLaunches),
				after:
					proposal.maxLaunches === undefined
						? m.workflow_trigger_review_pr_empty_value()
						: String(proposal.maxLaunches),
			},
			{
				label: m.workflow_pr_trigger_skip_drafts(),
				before: this.onOff(old.filters.skipDrafts),
				after: this.onOff(proposal.skipDrafts),
			},
			{
				label: m.workflow_pr_trigger_trusted(),
				before: this.onOff(old.filters.trustedAuthorsOnly),
				after: this.onOff(proposal.trustedAuthorsOnly),
			},
			{
				label: m.workflow_pr_trigger_requested(),
				before: this.onOff(old.filters.onlyWhenReviewRequested),
				after: this.onOff(proposal.onlyWhenReviewRequested),
			},
			{
				label: m.workflow_pr_trigger_debounce(),
				before: String(old.debounceMinutes),
				after:
					proposal.debounceMinutes === undefined
						? m.workflow_trigger_review_pr_empty_value()
						: String(proposal.debounceMinutes),
			},
			{
				label: m.workflow_pr_trigger_daily(),
				before: String(old.dailyLimit),
				after:
					proposal.dailyLimit === undefined
						? m.workflow_trigger_review_pr_empty_value()
						: String(proposal.dailyLimit),
			},
			{
				label: m.workflow_trigger_max_firings(),
				before: String(old.maxFirings),
				after:
					proposal.maxFirings === undefined
						? m.workflow_trigger_review_pr_empty_value()
						: String(proposal.maxFirings),
			},
			{
				label: m.workflow_trigger_review_pr_allowance(),
				before: String(active.remainingFirings),
				after:
					proposal.maxFirings === undefined
						? m.workflow_trigger_review_pr_empty_value()
						: String(proposal.maxFirings),
			},
			{
				label: m.workflow_trigger_review_pr_posting(),
				before: this.onOff(old.postToGithub === true),
				after: this.onOff(proposal.postToGithub),
			},
		];
	});
	readonly manualTarget = $derived.by(() =>
		this.target &&
		this.target.agentId &&
		this.inputs.ok &&
		this.whole(this.proposal.maxLaunches, 1, Number.MAX_SAFE_INTEGER)
			? this.target
			: null,
	);
	readonly triggerIdentityKey = $derived.by(() =>
		this.trigger
			? `${this.trigger.id}:${this.trigger.generation}:${this.trigger.enabled}:${this.trigger.config.connectionId}:${this.trigger.config.definitionId}:${this.trigger.config.revision}`
			: '',
	);
	readonly exclusionLabel = {
		draft: m.workflow_pr_exclusion_draft,
		fork: m.workflow_pr_exclusion_fork,
		untrustedAuthor: m.workflow_pr_exclusion_untrusted,
		reviewNotRequested: m.workflow_pr_exclusion_not_requested,
		invalidEvent: m.workflow_pr_exclusion_invalid,
	} satisfies Record<PullRequestTriggerExclusion, () => string>;

	constructor(host: WorkflowPullRequestTriggerDialogHost) {
		this.host = host;
		this.proposal = new WorkflowPullRequestTriggerProposal(host.prepared.program?.inputs ?? {});
		this.connectionId = host.connections[0]?.id ?? '';
		this.reviewState = new WorkflowPullRequestTriggerReviewState({
			prepared: () => this.host.prepared,
			connectionId: () => this.connectionId,
			trigger: () => this.trigger,
			saveHeads: () => this.host.saveHeads,
			disposed: () => this.disposed,
			applyProposal: (prior, nextSchema) => this.proposal.applyPrior(prior, nextSchema),
			invalidate: () => this.invalidate(),
			clearActionError: () => {
				this.actionError = null;
			},
			requestTriggerReload: () => {
				this.actionError = null;
				this.recoveryRequired = false;
				this.reload += 1;
			},
		});
		this.actions = new WorkflowPullRequestTriggerActions(this);
	}

	get prepared(): WorkflowPreparedRevision {
		return this.host.prepared;
	}

	get saveHeads(): WorkflowSaveHeads {
		return this.host.saveHeads;
	}

	get review() {
		return this.reviewState.review;
	}

	dispose(): void {
		this.disposed = true;
		this.#pullRequest?.abort();
		this.previewHeadRequest += 1;
		this.previewChecking = false;
		this.reviewState.dispose();
	}

	whole(value: number | undefined, min: number, max: number): value is number {
		return value !== undefined && Number.isSafeInteger(value) && value >= min && value <= max;
	}

	onOff(value: boolean): string {
		return value ? m.workflow_trigger_review_pr_on() : m.workflow_trigger_review_pr_off();
	}

	inputDescriptor(state: TriggerInputState): string {
		if (state.kind === 'unused') return m.workflow_trigger_review_pr_not_used();
		if (state.kind === 'event')
			return m.workflow_trigger_review_pr_event_value({ field: state.field });
		return state.raw === ''
			? m.workflow_trigger_review_pr_empty_value()
			: m.workflow_trigger_review_pr_fixed_value({ value: state.raw });
	}

	resetReview(): void {
		this.reviewState.reset();
		this.previewHeadRequest += 1;
		this.previewChecking = false;
	}

	buildConfig(): PullRequestTriggerConfig | null {
		const selected = this.connection;
		const current = this.trigger;
		const active = this.reviewReady;
		const proposal = this.proposal;
		if (
			this.loadedFor !== this.connectionId ||
			!selected ||
			!selected.viewerLogin ||
			selected.legacyReview ||
			selected.scan.status !== 'ok' ||
			!this.target?.agentId ||
			!this.inputs.ok ||
			current?.pendingClaim ||
			current?.enabled ||
			!this.whole(proposal.maxLaunches, 1, Number.MAX_SAFE_INTEGER) ||
			!this.whole(proposal.maxFirings, 1, 1000) ||
			!this.whole(proposal.dailyLimit, 1, Math.min(proposal.maxFirings, 100)) ||
			!this.whole(proposal.debounceMinutes, 0, 120)
		)
			return null;
		const revision = active ? active.target.revision : this.host.prepared.revision;
		if (revision.definitionId !== this.host.prepared.revision.definitionId) return null;
		if (active) {
			if (!triggerMatchesReview(this.connectionId, this.trigger, active)) return null;
			if (
				active.target.program === null ||
				active.target.diagnostics.some((diagnostic) => diagnostic.severity === 'error')
			)
				return null;
			if (!this.reviewState.reviewTargetCurrent(active)) return null;
		} else if (current) {
			if (this.needsReview || (this.saveStatus !== 'current' && this.saveStatus !== 'stale'))
				return null;
			if (
				current.config.definitionId !== revision.definitionId ||
				current.config.revision !== revision.revision
			) {
				return null;
			}
		}
		return {
			connectionId: this.connectionId,
			definitionId: revision.definitionId,
			revision: revision.revision,
			target: this.target,
			budget: { maxLaunches: proposal.maxLaunches },
			...this.inputs.value,
			filters: {
				skipDrafts: proposal.skipDrafts,
				trustedAuthorsOnly: proposal.trustedAuthorsOnly,
				onlyWhenReviewRequested: proposal.onlyWhenReviewRequested,
			},
			debounceMinutes: proposal.debounceMinutes,
			dailyLimit: proposal.dailyLimit,
			maxFirings: proposal.maxFirings,
			...(proposal.postToGithub ? { postToGithub: true } : {}),
		};
	}

	invalidate(): void {
		this.proposal.confirmPosting = false;
		this.preview.invalidate();
	}

	startReview(): void {
		const current = this.trigger;
		const id = this.connectionId;
		if (
			!current ||
			current.enabled ||
			this.pending ||
			this.unknown ||
			this.loadedFor !== id ||
			this.review?.phase === 'loading'
		)
			return;
		void this.reviewState.load(
			{
				connectionId: id,
				triggerId: current.id,
				generation: current.generation,
				config: current.config,
				remainingFirings: current.remainingFirings,
			},
			null,
		);
	}

	reloadReviewAfterHeadChange(active: NonNullable<typeof this.reviewReady>): void {
		this.reviewState.reloadAfterHeadChange(active);
	}

	retryReview(): void {
		this.reviewState.retry();
	}

	checkSave(): void {
		const definitionId = this.trigger?.config.definitionId;
		if (!definitionId) return;
		void this.saveHeads.refresh(definitionId).catch(() => null);
	}

	recheckReviewHead(): void {
		const active = this.reviewReady;
		if (!active || this.pending || this.unknown) return;
		void this.saveHeads.refresh(active.target.revision.definitionId).catch(() => null);
	}

	refreshTrigger(): void {
		this.recoveryRequired = false;
		this.actionError = null;
		this.reload += 1;
	}

	applyTriggerKey(key: string): void {
		if (key === this.#lastTriggerKey) return;
		this.#lastTriggerKey = key;
		this.invalidate();
	}

	selectConnection(id: string): void {
		if (this.pending || this.unknown || this.handoverUnknown || id === this.connectionId) return;
		this.invalidate();
		this.resetReview();
		this.proposal.reset(this.host.prepared.program?.inputs ?? {});
		this.recoveryRequired = false;
		this.trigger = null;
		this.loadedFor = null;
		this.confirmedHandover = null;
		this.#pullRequest?.abort();
		this.#pullRequest = null;
		this.loadingPulls = false;
		this.pulls = null;
		this.selectedPull = '';
		this.connectionId = id;
		this.actionError = null;
	}

	async loadPulls(): Promise<void> {
		const selected = this.connection;
		if (!selected || selected.legacyReview || this.loadingPulls || this.pending || this.unknown)
			return;
		const request = new AbortController();
		this.#pullRequest = request;
		this.loadingPulls = true;
		this.pulls = null;
		this.selectedPull = '';
		this.actionError = null;
		try {
			const response = await listConnectedPullRequests(selected.id, { signal: request.signal });
			if (request.signal.aborted) return;
			const next = response.connection;
			if (
				next.id !== selected.id ||
				next.legacyReview ||
				next.scan.status !== 'ok' ||
				next.executorId !== selected.executorId ||
				next.projectPath !== selected.projectPath ||
				next.viewerLogin !== selected.viewerLogin ||
				next.repository.host !== selected.repository.host ||
				next.repository.nameWithOwner !== selected.repository.nameWithOwner
			)
				throw new Error(m.workflow_pr_trigger_scan_required());
			this.pulls = response.pulls.filter(
				(pull) => pull.state === 'open' && /^[0-9a-f]{40}(?:[0-9a-f]{24})?$/i.test(pull.headRefOid),
			);
		} catch (error) {
			if (!request.signal.aborted) this.actionError = triggerErrorText(error);
		} finally {
			if (this.#pullRequest === request) {
				this.#pullRequest = null;
				this.loadingPulls = false;
			}
		}
	}

	prepareOnce(): void {
		const pull = this.pulls?.find((entry) => String(entry.number) === this.selectedPull);
		if (
			!pull ||
			!this.connection ||
			this.review ||
			!this.manualTarget ||
			!this.inputs.ok ||
			this.proposal.maxLaunches === undefined ||
			this.pending ||
			this.unknown ||
			this.handoverUnknown
		)
			return;
		this.invalidate();
		this.once = {
			target: this.manualTarget,
			inputs: pullRequestRunInputs(this.inputs.value, this.connection, pull),
			maxLaunches: this.proposal.maxLaunches,
			subject: `${this.connection.repository.nameWithOwner} #${pull.number} (${pull.headRefOid.slice(0, 12)})`,
		};
	}

	async handoverOrRefresh(action: 'handover' | 'refresh'): Promise<void> {
		const readOnly = action === 'refresh';
		const selected = readOnly ? this.handoverConnection : this.confirmedHandover;
		if (
			!selected ||
			!this.host.onconnectionchanged ||
			this.pending ||
			(!readOnly && !this.canHandover)
		)
			return;
		this.pending = true;
		this.actionError = null;
		this.confirmedHandover = null;
		this.invalidate();
		try {
			const next = readOnly
				? (await getPullRequestConnections()).connections.find((entry) => entry.id === selected.id)
				: await handoverWorkflowRepository(selected);
			if (this.disposed || this.handoverConnection !== selected) return;
			if (!next) throw new Error(m.workflow_trigger_invalid_response());
			this.host.onconnectionchanged(next);
			this.handoverUnknown = false;
		} catch (error) {
			if (this.disposed || this.handoverConnection !== selected) return;
			if (!readOnly) this.handoverUnknown = !isDefiniteWorkflowRejection(error);
			this.actionError = this.handoverUnknown
				? m.workflow_pr_handover_unknown()
				: triggerErrorText(error);
		} finally {
			this.pending = false;
		}
	}

	selectTarget(value: WorkflowTarget): void {
		this.proposal.selectTarget(value);
		this.invalidate();
	}

	beginTriggerLoad(options: {
		id: string;
		selected: PullRequestConnection | null | undefined;
		legacy: boolean;
		generation: number;
		handoverUnknown: boolean;
		signal: AbortSignal;
	}): void {
		const { id, selected, legacy, generation, handoverUnknown, signal } = options;
		this.resetReview();
		if (!id || !selected || legacy || handoverUnknown) {
			this.trigger = null;
			this.loadedFor = null;
			this.loadingError = null;
			this.recoveryRequired = false;
			this.invalidate();
			return;
		}
		this.loadedFor = null;
		this.loadingError = null;
		this.recoveryRequired = false;
		this.invalidate();
		void getPullRequestTrigger(id, signal)
			.then((response) => {
				if (signal.aborted || generation !== this.reload || id !== this.connectionId) return;
				if (response.trigger && response.trigger.config.connectionId !== id)
					throw new Error(m.workflow_trigger_invalid_response());
				this.trigger = response.trigger;
				this.loadedFor = id;
				this.unknown = false;
				this.recoveryRequired = false;
			})
			.catch((error: unknown) => {
				if (!signal.aborted) this.loadingError = triggerErrorText(error);
			});
	}

	async previewProposal(): Promise<void> {
		await this.actions.previewProposal();
	}

	async changeTrigger(action: 'enable' | 'pause'): Promise<void> {
		await this.actions.changeTrigger(action);
	}
}
