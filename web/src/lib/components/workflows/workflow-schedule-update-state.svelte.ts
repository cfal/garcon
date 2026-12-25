import { untrack } from 'svelte';
import type { WorkflowBundle, WorkflowDefinition, WorkflowTarget } from '$shared/workflow-types';
import {
	MAX_WORKFLOW_SCHEDULE_INPUT_BYTES,
	type ScheduledPrompt,
	type ScheduledPromptsSnapshot,
	type WorkflowSchedulePreviewResponse,
} from '$shared/scheduled-prompts';
import { stableJsonStringify } from '$shared/json';
import { previewWorkflowScheduleUpdate, updateWorkflowSchedule } from '$lib/api/workflow-schedules.js';
import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import type { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte.js';
import type { WorkflowSaveHeads } from '$lib/workflows/triggers/workflow-save-heads.svelte.js';
import { recurringCadenceLabel } from '$lib/scheduling/schedule-labels';
import { launchRoles, launchValues } from './workflow-launch-inputs.js';
import { convertFields } from '$lib/workflows/fields/workflow-field-values.js';
import { loadPinnedWorkflowBundle, type WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import { workflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-api.js';
import { isDefiniteWorkflowRejection } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
import { WorkflowTriggerPreviewState } from '$lib/workflows/triggers/workflow-trigger-preview.svelte.js';
import { isAbortError } from '$lib/utils/is-abort-error.js';
import * as m from '$lib/paraglide/messages.js';
import { triggerErrorText } from './workflow-labels.js';
import {
	buildWorkflowScheduleUpdateProposal,
	loadPinnedRevisionBundle,
	previewWorkflowScheduleUpdateRequest,
	removedWorkflowInputs,
	scheduleReflectsProposal,
	storedWorkflowSchedule,
	syncStoredWorkflowSchedule,
	updateWorkflowScheduleRequest,
	workflowScheduleUpdateBinding,
	type StoredWorkflowSchedule,
	type WorkflowScheduleUpdateBinding,
	type WorkflowScheduleUpdateProposal,
} from './workflow-schedule-update.js';

interface ReviewOptions {
	readonly schedules: ScheduledPromptsStore;
	readonly heads: WorkflowSaveHeads;
	readonly executors: ExecutorsStore;
	readonly catalog: ModelCatalogStore;
	readonly prepared: WorkflowPreparedRevision;
	readonly scheduleId: string;
	onviewschedules(scheduleId: string): void;
}

export class WorkflowScheduleUpdateState {
	private readonly encoder = new TextEncoder();
	#stored = $state.raw<StoredWorkflowSchedule | null>(null);
	#scheduleIssue = $state<'missing' | 'exhausted' | 'not-workflow' | 'load-error' | 'definition-mismatch' | 'invalid' | null>(null);
	#scheduleConflict = $state(false);
	#scheduleAdvanced = $state(false);
	#scheduleLoading = $state(false);
	#target = $state<WorkflowTarget>({ executorId: '', projectPath: '', agentId: '' });
	#maxLaunches = $state<number | undefined>(undefined);
	#inputs = $state<Record<string, string>>({});
	#savePending = $state(false);
	#saveUnknown = $state(false);
	#saveError = $state<string | null>(null);
	#checking = $state(false);
	private headStale = $state(false);
	#headUnavailable = $state(false);
	#reviewed!: WorkflowPreparedRevision;
	#reloadPending = $state(false);
	#reloadError = $state<string | null>(null);
	private reloadController: AbortController | null = null;
	private pendingProposal = $state.raw<WorkflowScheduleUpdateProposal | null>(null);
	#originalBundle = $state.raw<WorkflowBundle | null>(null);
	#originalBundleLoading = $state(false);
	#originalBundleError = $state(false);
	private bundleController: AbortController | null = null;
	private previewExpectedRevision = $state<number | null>(null);
	private initialized = false;
	private disposed = false;
	private readonly preview = new WorkflowTriggerPreviewState<WorkflowScheduleUpdateBinding, WorkflowSchedulePreviewResponse>(
		(binding, signal) => previewWorkflowScheduleUpdate(
			previewWorkflowScheduleUpdateRequest(binding.proposal, binding.expectedRevision), signal),
	);
	readonly schema = $derived(this.#reviewed.program?.inputs ?? {});
	private readonly roles = $derived.by(() => launchRoles(this.schema, this.#reviewed.program?.actions ?? [], this.#target.executorId, this.#inputs, this.options.executors, this.options.catalog));
	readonly converted = $derived(convertFields(this.#reviewed.program?.inputs ?? {}, this.#inputs));
	readonly inputSize = $derived(this.converted.ok ? this.encoder.encode(JSON.stringify(this.converted.value)).length : 0);
	readonly proposal = $derived(this.buildProposal());
	private readonly binding = $derived(
		this.proposal !== null && this.previewExpectedRevision !== null
			? workflowScheduleUpdateBinding(this.proposal, this.previewExpectedRevision)
			: null,
	);
	private readonly knownRevision = $derived.by(() => this.options.schedules.snapshot?.revision ?? null);
	readonly previewDrifted = $derived(
		this.previewExpectedRevision !== null && this.knownRevision !== null && this.knownRevision !== this.previewExpectedRevision,
	);
	private readonly approval = $derived(
		this.binding === null || this.previewDrifted ? null : this.preview.approval(this.binding),
	);
	private readonly reviewDefinitionId = $derived(this.#reviewed.revision.definitionId);
	private readonly observedHead = $derived.by(() => this.options.heads.get(this.reviewDefinitionId));
	private readonly observedHeadChanged = $derived(this.observedHead !== null && !this.sameWorkflowHead(this.observedHead, this.#reviewed.revision));
	readonly headChanged = $derived(this.headStale || this.observedHeadChanged);
	readonly titleName = $derived(this.#stored?.name ?? this.#reviewed.revision.name);
	readonly removedInputs = $derived(removedWorkflowInputs(this.#reviewed.program?.inputs ?? null, this.#stored?.inputs ?? {}));
	readonly history = $derived.by(() => [...this.options.schedules.runLog].filter((entry) => entry.scheduledPromptId === this.options.scheduleId).reverse());
	readonly lockedEndAt = $derived.by(() => {
		const current = this.#stored;
		if (!current || current.schedule.type !== 'recurring') return null;
		return current.schedule.endAtUtc;
	});
	private readonly pinnedDefinitionId = $derived(this.#stored?.definitionId ?? null);
	private readonly pinnedRevision = $derived(this.#stored?.pinnedRevision ?? null);
	readonly proposedTarget = $derived(this.proposal?.config.target ?? this.#target);
	readonly proposedMaxLaunches = $derived(this.proposal?.config.budget.maxLaunches ?? this.#maxLaunches);
	readonly formDisabled = $derived(this.#savePending || this.#saveUnknown || this.headChanged || this.#scheduleConflict || this.#scheduleIssue !== null || this.#scheduleLoading);
	readonly canPreview = $derived(
		this.proposal !== null && !this.#savePending && !this.#saveUnknown && !this.#checking && !this.preview.loading && !this.headChanged && !this.#scheduleConflict && this.#scheduleIssue === null,
	);
	readonly canSave = $derived(
		this.approval !== null && !this.#savePending && !this.#saveUnknown && !this.#checking && !this.headChanged && !this.#scheduleConflict && this.#scheduleIssue === null,
	);

	private readonly initialSnapshotLoaded: boolean;

	constructor(private readonly options: ReviewOptions) {
		this.#reviewed = $state.raw(options.prepared);
		this.initialSnapshotLoaded = options.schedules.snapshot !== null && !options.schedules.detailsStale;
		const prompt = this.initialSnapshotLoaded ? this.options.schedules.prompts.find((item) => item.id === this.options.scheduleId) : null;
		if (prompt) this.applyStoredPrompt(prompt);
		else if (this.initialSnapshotLoaded) this.#scheduleIssue = 'missing';
	}

	get stored() {
		return this.#stored;
	}

	get scheduleIssue() {
		return this.#scheduleIssue;
	}

	get scheduleConflict() {
		return this.#scheduleConflict;
	}

	get scheduleAdvanced() {
		return this.#scheduleAdvanced;
	}

	get scheduleLoading() {
		return this.#scheduleLoading;
	}

	get target() {
		return this.#target;
	}

	get maxLaunches() {
		return this.#maxLaunches;
	}

	get inputs() {
		return this.#inputs;
	}

	get savePending() {
		return this.#savePending;
	}

	get saveUnknown() {
		return this.#saveUnknown;
	}

	get saveError() {
		return this.#saveError;
	}

	get checking() {
		return this.#checking;
	}

	get headUnavailable() {
		return this.#headUnavailable;
	}

	get reviewed() {
		return this.#reviewed;
	}

	get reloadPending() {
		return this.#reloadPending;
	}

	get reloadError() {
		return this.#reloadError;
	}

	get originalBundle() {
		return this.#originalBundle;
	}

	get originalBundleLoading() {
		return this.#originalBundleLoading;
	}

	get originalBundleError() {
		return this.#originalBundleError;
	}

	get previewResult() {
		return this.preview.result;
	}

	get previewConfirmed() {
		return this.preview.confirmed;
	}

	get previewError() {
		return this.preview.error;
	}

	confirmPreview(confirmed: boolean): void {
		this.preview.confirm(confirmed);
	}

	mount(): () => void {
		const unwatch = this.options.schedules.watchDetails();
		if (!this.initialSnapshotLoaded) void this.loadInitial();
		else if (this.#stored) this.loadOriginalBundle();
		return () => {
			unwatch();
			this.dispose();
		};
	}

	dispose(): void {
		this.bundleController?.abort();
		this.disposed = true;
		this.reloadController?.abort();
		this.reloadController = null;
		this.invalidatePreview();
	}

	observeHead(): void {
		$effect(() => {
			const definitionId = this.reviewDefinitionId;
			return untrack(() => this.options.heads.observe(definitionId));
		});
		$effect(() => {
			if (this.observedHeadChanged) untrack(() => {
				this.headStale = true;
				this.#headUnavailable = false;
				this.#reloadError = null;
				this.invalidatePreview();
			});
		});
	}

	changeTarget(value: WorkflowTarget): void {
		this.#target = value;
		this.invalidatePreview();
		this.#saveError = null;
	}

	changeBudget(value: number | undefined): void {
		this.#maxLaunches = value;
		this.invalidatePreview();
		this.#saveError = null;
	}

	private applyStoredPrompt(prompt: ScheduledPrompt): boolean {
		const result = storedWorkflowSchedule(prompt);
		if (!result.ok) {
			this.#stored = null;
			this.#scheduleIssue = result.issue;
			return false;
		}
		const next = result.value;
		this.#stored = next;
		if (next.definitionId !== this.#reviewed.revision.definitionId) {
			this.#scheduleIssue = 'definition-mismatch';
			return false;
		}
		this.#scheduleIssue = null;
		if (!this.initialized) {
			this.#target = { ...next.target };
			this.#maxLaunches = next.budget.maxLaunches;
			this.#inputs = launchValues(this.schema, this.#reviewed.bundle.runDefaults, next.inputs);
			this.initialized = true;
		}
		return true;
	}

	private async loadInitial(): Promise<void> {
		this.#scheduleLoading = true;
		try {
			const snapshot = await this.options.schedules.ensureLoaded();
			if (this.disposed) return;
			const prompt = snapshot.prompts.find((entry) => entry.id === this.options.scheduleId);
			if (prompt) {
				this.applyStoredPrompt(prompt);
				this.loadOriginalBundle();
			} else this.#scheduleIssue = 'missing';
		} catch {
			if (!this.disposed) this.#scheduleIssue = 'load-error';
		} finally {
			if (!this.disposed) this.#scheduleLoading = false;
		}
	}

	private invalidatePreview(): void {
		this.preview.invalidate();
		this.previewExpectedRevision = null;
	}

	private sameWorkflowHead(head: WorkflowDefinition, revision: WorkflowDefinition): boolean {
		return head.definitionId === revision.definitionId &&
			head.revision === revision.revision &&
			head.bundleDigest === revision.bundleDigest;
	}

	loadOriginalBundle(): void {
		this.bundleController?.abort();
		const definitionId = this.pinnedDefinitionId;
		const revision = this.pinnedRevision;
		if (definitionId === null || revision === null) {
			this.#originalBundle = null;
			this.#originalBundleLoading = false;
			this.#originalBundleError = false;
			return;
		}
		const controller = new AbortController();
		this.bundleController = controller;
		this.#originalBundle = null;
		this.#originalBundleError = false;
		this.#originalBundleLoading = true;
		void loadPinnedRevisionBundle(workflowDefinitionApi, definitionId, revision, controller.signal)
			.then((bundle) => {
				if (!controller.signal.aborted) this.#originalBundle = bundle;
			})
			.catch((error: unknown) => {
				if (!controller.signal.aborted && !isAbortError(error)) this.#originalBundleError = true;
			})
			.finally(() => {
				if (!controller.signal.aborted) this.#originalBundleLoading = false;
			});
	}

	private buildProposal(): WorkflowScheduleUpdateProposal | null {
		if (!this.#stored || this.#scheduleIssue || this.#scheduleConflict || !this.converted.ok || this.roles.some((role) => !role.valid)) return null;
		return buildWorkflowScheduleUpdateProposal({
			stored: this.#stored,
			prepared: this.#reviewed,
			target: this.#target,
			maxLaunches: this.#maxLaunches,
			inputs: this.converted.value,
			inputBytes: this.inputSize,
			maxInputBytes: MAX_WORKFLOW_SCHEDULE_INPUT_BYTES,
		});
	}

	cadenceText(schedule: StoredWorkflowSchedule['schedule']): string {
		return schedule.type === 'once' ? m.workflow_schedule_once() : recurringCadenceLabel(schedule.intervalMinutes);
	}

	private reviewCurrent(): boolean {
		this.#headUnavailable = !this.options.heads.isCurrent(this.#reviewed.revision);
		return !this.#headUnavailable;
	}

	private async checkHead(): Promise<'current' | 'stale' | 'unavailable'> {
		this.#headUnavailable = false;
		try {
			const head = await this.options.heads.refreshForReview(this.#reviewed.revision.definitionId);
			if (this.disposed) return 'unavailable';
			if (!head) {
				this.#headUnavailable = true;
				return 'unavailable';
			}
			if (!this.sameWorkflowHead(head, this.#reviewed.revision)) {
				this.headStale = true;
				this.invalidatePreview();
				return 'stale';
			}
			return this.reviewCurrent() ? 'current' : 'unavailable';
		} catch {
			if (!this.disposed) this.#headUnavailable = true;
			return 'unavailable';
		}
	}

	changeInput(name: string, value: string): void {
		if (this.formDisabled) return;
		this.#inputs[name] = value;
		this.invalidatePreview();
		this.#saveError = null;
	}

	private syncInputsForSchema(next: WorkflowPreparedRevision): void {
		const nextSchema = next.program?.inputs ?? {};
		const defaults = launchValues(nextSchema, next.bundle.runDefaults, this.#stored?.inputs);
		const nextInputs: Record<string, string> = {};
		for (const field of Object.keys(nextSchema)) {
			nextInputs[field] = this.#inputs[field] ?? defaults[field] ?? '';
		}
		this.#inputs = nextInputs;
	}

	async reloadLatest(): Promise<void> {
		if (this.#reloadPending || this.#savePending || this.disposed || !this.headChanged) return;
		this.headStale = true;
		this.#reloadPending = true;
		this.#reloadError = null;
		this.reloadController?.abort();
		const controller = new AbortController();
		this.reloadController = controller;
		const definitionId = this.#reviewed.revision.definitionId;
		try {
			const head = await this.options.heads.refreshForReview(definitionId);
			if (this.disposed || controller.signal.aborted) return;
			if (!head || head.definitionId !== definitionId || !this.options.heads.isCurrent(head)) {
				this.#reloadError = m.workflow_schedule_review_reload_unavailable();
				return;
			}
			if (this.sameWorkflowHead(head, this.#reviewed.revision)) {
				this.headStale = false;
				this.#headUnavailable = false;
				return;
			}
			const bundle = await loadPinnedWorkflowBundle(workflowDefinitionApi.bundle, head.bundleDigest, controller.signal);
			if (this.disposed || controller.signal.aborted) return;
			const validation = await workflowDefinitionApi.validate({ draftRevision: head.revision, bundle }, controller.signal);
			if (this.disposed || controller.signal.aborted) return;
			if (!this.options.heads.isCurrent(head)) {
				this.#reloadError = m.workflow_schedule_review_reload_unavailable();
				return;
			}
			const next: WorkflowPreparedRevision = {
				revision: head,
				bundle,
				program: validation.program ?? null,
				diagnostics: validation.diagnostics,
			};
			this.syncInputsForSchema(next);
			this.#reviewed = next;
			this.headStale = false;
			this.#headUnavailable = false;
			this.invalidatePreview();
			this.#saveError = null;
		} catch (error) {
			if (this.disposed || controller.signal.aborted || isAbortError(error)) return;
			this.#reloadError = m.workflow_schedule_review_reload_failed({ detail: triggerErrorText(error) });
		} finally {
			if (this.reloadController === controller) {
				this.reloadController = null;
				this.#reloadPending = false;
			}
		}
	}

	private syncScheduleSnapshot(snapshot: ScheduledPromptsSnapshot): 'ok' | 'stop' {
		if (!this.#stored) {
			this.#scheduleIssue = 'missing';
			return 'stop';
		}
		const current = snapshot.prompts.find((entry) => entry.id === this.options.scheduleId);
		const sync = syncStoredWorkflowSchedule(current, this.#stored);
		switch (sync.kind) {
			case 'unchanged':
				this.#scheduleAdvanced = false;
				return 'ok';
			case 'advanced':
				this.#stored = sync.stored;
				this.#scheduleAdvanced = true;
				this.invalidatePreview();
				return 'stop';
			case 'exhausted':
				this.#scheduleIssue = 'exhausted';
				this.invalidatePreview();
				return 'stop';
			case 'missing':
				this.#scheduleIssue = 'missing';
				this.invalidatePreview();
				return 'stop';
			case 'conflict':
				this.#scheduleConflict = true;
				this.invalidatePreview();
				return 'stop';
		}
	}

	async previewCurrent(): Promise<void> {
		const captured = this.buildProposal();
		if (!captured || this.#savePending || this.#saveUnknown || this.#checking || this.preview.loading || this.headChanged || this.#scheduleConflict || this.#scheduleIssue !== null) return;
		this.#saveError = null;
		const capturedKey = stableJsonStringify(captured);
		let expectedRevision: number | null;
		this.#checking = true;
		try {
			const head = await this.checkHead();
			if (this.disposed || head !== 'current') return;
			if (stableJsonStringify(this.buildProposal()) !== capturedKey) return;
			let snapshot: ScheduledPromptsSnapshot;
			try {
				snapshot = await this.options.schedules.refresh();
			} catch (error) {
				if (!this.disposed) this.#saveError = triggerErrorText(error);
				return;
			}
			if (this.disposed) return;
			if (this.syncScheduleSnapshot(snapshot) !== 'ok') return;
			if (stableJsonStringify(this.buildProposal()) !== capturedKey) return;
			expectedRevision = snapshot.revision;
		} finally {
			if (!this.disposed) this.#checking = false;
		}
		if (expectedRevision === null || this.disposed || !this.reviewCurrent()) return;
		this.invalidatePreview();
		const nextBinding = workflowScheduleUpdateBinding(captured, expectedRevision);
		this.previewExpectedRevision = expectedRevision;
		await this.preview.preview(nextBinding);
	}

	private async refreshAfterConflict(): Promise<void> {
		try {
			const snapshot = await this.options.schedules.refresh();
			if (!this.disposed) this.syncScheduleSnapshot(snapshot);
		} catch {
			return;
		}
	}

	async save(): Promise<void> {
		const captured = this.buildProposal();
		const approvedRevision = this.previewExpectedRevision;
		const accepted = this.approval;
		if (!captured || approvedRevision === null || !accepted || this.#savePending || this.#saveUnknown || this.#checking || this.headChanged || this.#scheduleConflict || this.#scheduleIssue !== null) return;
		const reviewBinding = workflowScheduleUpdateBinding(captured, approvedRevision);
		this.#savePending = true;
		this.#saveError = null;
		let dispatched = false;
		try {
			this.#checking = true;
			const head = await this.checkHead();
			if (this.disposed || head !== 'current') return;
			if (this.preview.approval(reviewBinding) !== accepted || this.previewExpectedRevision !== approvedRevision) return;
			let snapshot: ScheduledPromptsSnapshot;
			try {
				snapshot = await this.options.schedules.refresh();
			} catch (error) {
				if (!this.disposed) {
					this.#saveError = triggerErrorText(error);
					this.invalidatePreview();
				}
				return;
			}
			if (this.disposed) return;
			if (this.syncScheduleSnapshot(snapshot) !== 'ok') return;
			if (this.preview.approval(reviewBinding) !== accepted || this.previewExpectedRevision !== approvedRevision) return;
			if (snapshot.revision !== approvedRevision) {
				this.invalidatePreview();
				this.#saveError = m.workflow_schedule_review_collection_changed();
				return;
			}
			if (!this.reviewCurrent() || this.approval !== accepted || stableJsonStringify(this.buildProposal()) !== stableJsonStringify(captured)) return;
			this.#checking = false;
			const request = updateWorkflowScheduleRequest(captured, approvedRevision, accepted.configDigest);
			const apply = this.options.schedules.captureMutation();
			dispatched = true;
			const result = await updateWorkflowSchedule(request);
			if (!this.disposed) {
				apply(result.snapshot);
				this.options.onviewschedules(result.scheduledPrompt.id);
			}
		} catch (error) {
			if (this.disposed) return;
			const definite = isDefiniteWorkflowRejection(error);
			if (dispatched && !definite) {
				this.#saveUnknown = true;
				this.pendingProposal = captured;
				this.#saveError = m.workflow_schedule_review_outcome_unknown();
				this.invalidatePreview();
			} else {
				this.#saveError = triggerErrorText(error);
				this.invalidatePreview();
				if (definite && (error.status === 409 || error.status === 422)) await this.refreshAfterConflict();
			}
		} finally {
			this.#checking = false;
			this.#savePending = false;
		}
	}

	async reconcileUnknown(): Promise<void> {
		const pending = this.pendingProposal;
		if (!this.#saveUnknown || !pending || this.#savePending) return;
		this.#savePending = true;
		this.#saveError = null;
		try {
			const snapshot = await this.options.schedules.refresh();
			if (this.disposed) return;
			const current = snapshot.prompts.find((entry) => entry.id === this.options.scheduleId);
			if (!current) {
				this.#scheduleIssue = 'missing';
				this.#saveUnknown = false;
				this.pendingProposal = null;
				this.#saveError = m.workflow_schedule_not_listed();
				return;
			}
			if (scheduleReflectsProposal(current, pending)) {
				this.#saveUnknown = false;
				this.pendingProposal = null;
				this.options.onviewschedules(this.options.scheduleId);
				return;
			}
			if (!this.#stored) {
				this.#scheduleIssue = 'missing';
				this.#saveUnknown = false;
				this.pendingProposal = null;
				return;
			}
			const sync = syncStoredWorkflowSchedule(current, this.#stored);
			this.#saveUnknown = false;
			this.pendingProposal = null;
			this.invalidatePreview();
			if (sync.kind === 'unchanged') {
				this.#saveError = m.workflow_schedule_review_not_applied();
				return;
			}
			if (sync.kind === 'advanced') {
				this.#stored = sync.stored;
				this.#scheduleAdvanced = true;
				this.#saveError = m.workflow_schedule_review_not_applied();
				return;
			}
			if (sync.kind === 'exhausted') this.#scheduleIssue = 'exhausted';
			else if (sync.kind === 'missing') this.#scheduleIssue = 'missing';
			else this.#scheduleConflict = true;
		} catch (error) {
			if (!this.disposed) this.#saveError = triggerErrorText(error);
		} finally {
			if (!this.disposed) this.#savePending = false;
		}
	}
}
