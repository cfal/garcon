<script lang="ts">
	import WorkflowSavedSource from './WorkflowSavedSource.svelte';
	import { onDestroy, onMount, untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { WorkflowBundle, WorkflowDefinition, WorkflowTarget } from '$shared/workflow-types';
	import {
		MAX_WORKFLOW_SCHEDULE_INPUT_BYTES,
		type ScheduledPrompt,
		type ScheduledPromptsSnapshot,
		type WorkflowSchedulePreviewResponse,
	} from '$shared/scheduled-prompts';
	import { stableJsonStringify } from '$shared/json';
	import { previewWorkflowScheduleUpdate, updateWorkflowSchedule } from '$lib/api/workflow-schedules.js';
	import { getExecutors, getModelCatalog, getScheduledPrompts, getWorkflowWorkspace } from '$lib/context';
	import { formatScheduledDate, formatScheduledInstant } from '$lib/scheduling/local-schedule';
	import { recurringCadenceLabel, scheduledRunOutcomeLabel } from '$lib/scheduling/schedule-labels';
	import WorkflowLaunchInputs from './WorkflowLaunchInputs.svelte';
	import { launchRoles, launchValues } from './workflow-launch-inputs.js';
	import { convertFields } from '$lib/workflows/fields/workflow-field-values.js';
	import { loadPinnedWorkflowBundle, type WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import { workflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-api.js';
	import { isDefiniteWorkflowRejection } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
	import { WorkflowTriggerPreviewState } from '$lib/workflows/triggers/workflow-trigger-preview.svelte.js';
	import { isAbortError } from '$lib/utils/is-abort-error.js';
	import * as m from '$lib/paraglide/messages.js';
	import { triggerErrorText } from './workflow-labels.js';
	import WorkflowBundleDiff from './WorkflowBundleDiff.svelte';
	import WorkflowPreviewSummary from './WorkflowPreviewSummary.svelte';
	import WorkflowTargetFields from './WorkflowTargetFields.svelte';
	import {
		buildWorkflowScheduleUpdateProposal,
		displayWorkflowInputValue,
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

	let { prepared, onclose, onviewschedules, scheduleId }: {
		prepared: WorkflowPreparedRevision;
		onclose: () => void;
		onviewschedules: (scheduleId?: string) => void;
		scheduleId: string;
	} = $props();
	const schedules = getScheduledPrompts();
	const heads = getWorkflowWorkspace().saveHeads;
	const encoder = new TextEncoder();
	const initialSnapshotLoaded = untrack(() => schedules.snapshot !== null && !schedules.detailsStale);
	const initialPrompt = untrack(() => initialSnapshotLoaded ? schedules.prompts.find((prompt) => prompt.id === scheduleId) ?? null : null);
	let stored = $state.raw<StoredWorkflowSchedule | null>(null);
	let scheduleIssue = $state<'missing' | 'exhausted' | 'not-workflow' | 'load-error' | 'definition-mismatch' | 'invalid' | null>(null);
	let scheduleConflict = $state(false);
	let scheduleAdvanced = $state(false);
	let scheduleLoading = $state(false);
	let target = $state<WorkflowTarget>({ executorId: '', projectPath: '', agentId: '' });
	let maxLaunches = $state<number | undefined>(undefined);
	let inputs = $state<Record<string, string>>({});
	let savePending = $state(false);
	let saveUnknown = $state(false);
	let saveError = $state<string | null>(null);
	let checking = $state(false);
	let headStale = $state(false);
	let headUnavailable = $state(false);
	let reviewed = $state.raw<WorkflowPreparedRevision>(untrack(() => prepared));
	let reloadPending = $state(false);
	let reloadError = $state<string | null>(null);
	let reloadController: AbortController | null = null;
	let pendingProposal = $state.raw<WorkflowScheduleUpdateProposal | null>(null);
	let originalBundle = $state.raw<WorkflowBundle | null>(null);
	let originalBundleLoading = $state(false);
	let originalBundleError = $state(false);
	let originalBundleAttempt = $state(0);
	let previewExpectedRevision = $state<number | null>(null);
	let initialized = false;
	let disposed = false;
	const preview = new WorkflowTriggerPreviewState<WorkflowScheduleUpdateBinding, WorkflowSchedulePreviewResponse>(
		(binding, signal) => previewWorkflowScheduleUpdate(
			previewWorkflowScheduleUpdateRequest(binding.proposal, binding.expectedRevision), signal),
	);
	const executors = getExecutors();
	const catalog = getModelCatalog();
	const schema = $derived(reviewed.program?.inputs ?? {});
	const roles = $derived(launchRoles(schema, reviewed.program?.actions ?? [], target.executorId, inputs, executors, catalog));
	const converted = $derived(convertFields(reviewed.program?.inputs ?? {}, inputs));
	const inputSize = $derived(converted.ok ? encoder.encode(JSON.stringify(converted.value)).length : 0);
	const proposal = $derived(buildProposal());
	const binding = $derived(
		proposal !== null && previewExpectedRevision !== null
			? workflowScheduleUpdateBinding(proposal, previewExpectedRevision)
			: null,
	);
	const knownRevision = $derived(schedules.snapshot?.revision ?? null);
	const previewDrifted = $derived(
		previewExpectedRevision !== null && knownRevision !== null && knownRevision !== previewExpectedRevision,
	);
	const approval = $derived(
		binding === null || previewDrifted ? null : preview.approval(binding),
	);
	const reviewDefinitionId = $derived(reviewed.revision.definitionId);
	const observedHead = $derived(heads.get(reviewDefinitionId));
	const observedHeadChanged = $derived(observedHead !== null && !sameWorkflowHead(observedHead, reviewed.revision));
	const headChanged = $derived(headStale || observedHeadChanged);
	const titleName = $derived(stored?.name ?? reviewed.revision.name);
	const removedInputs = $derived(removedWorkflowInputs(reviewed.program?.inputs ?? null, stored?.inputs ?? {}));
	const history = $derived([...schedules.runLog].filter((entry) => entry.scheduledPromptId === scheduleId).reverse());
	const lockedEndAt = $derived.by(() => {
		const current = stored;
		if (!current || current.schedule.type !== 'recurring') return null;
		return current.schedule.endAtUtc;
	});
	const pinnedDefinitionId = $derived(stored?.definitionId ?? null);
	const pinnedRevision = $derived(stored?.pinnedRevision ?? null);
	const proposedTarget = $derived(proposal?.config.target ?? target);
	const proposedMaxLaunches = $derived(proposal?.config.budget.maxLaunches ?? maxLaunches);
	const formDisabled = $derived(savePending || saveUnknown || headChanged || scheduleConflict || scheduleIssue !== null || scheduleLoading);
	const canPreview = $derived(
		proposal !== null && !savePending && !saveUnknown && !checking && !preview.loading && !headChanged && !scheduleConflict && scheduleIssue === null,
	);
	const canSave = $derived(
		approval !== null && !savePending && !saveUnknown && !checking && !headChanged && !scheduleConflict && scheduleIssue === null,
	);

	function applyStoredPrompt(prompt: ScheduledPrompt): boolean {
		const result = storedWorkflowSchedule(prompt);
		if (!result.ok) {
			stored = null;
			scheduleIssue = result.issue;
			return false;
		}
		const next = result.value;
		if (next.definitionId !== reviewed.revision.definitionId) {
			stored = next;
			scheduleIssue = 'definition-mismatch';
			return false;
		}
		stored = next;
		scheduleIssue = null;
		if (!initialized) {
			target = { ...next.target };
			maxLaunches = next.budget.maxLaunches;
			inputs = launchValues(schema, reviewed.bundle.runDefaults, next.inputs);
			initialized = true;
		}
		return true;
	}

	async function loadInitial(): Promise<void> {
		scheduleLoading = true;
		try {
			const snapshot = await schedules.ensureLoaded();
			if (disposed) return;
			const prompt = snapshot.prompts.find((entry) => entry.id === scheduleId);
			if (prompt) applyStoredPrompt(prompt);
			else scheduleIssue = 'missing';
		} catch {
			if (!disposed) scheduleIssue = 'load-error';
		} finally {
			if (!disposed) scheduleLoading = false;
		}
	}

	onMount(() => {
		const unwatch = schedules.watchDetails();
		if (!initialPrompt && !initialSnapshotLoaded) void loadInitial();
		return unwatch;
	});
	onDestroy(() => {
		disposed = true;
		reloadController?.abort();
		reloadController = null;
		invalidatePreview();
	});

	function invalidatePreview(): void {
		preview.invalidate();
		previewExpectedRevision = null;
	}

	function sameWorkflowHead(head: WorkflowDefinition, revision: WorkflowDefinition): boolean {
		return head.definitionId === revision.definitionId &&
			head.revision === revision.revision &&
			head.bundleDigest === revision.bundleDigest;
	}

	$effect(() => {
		const definitionId = reviewDefinitionId;
		return untrack(() => heads.observe(definitionId));
	});

	$effect(() => {
		if (!observedHeadChanged) return;
		untrack(() => {
			headStale = true;
			headUnavailable = false;
			reloadError = null;
			invalidatePreview();
		});
	});

	$effect(() => {
		const definitionId = pinnedDefinitionId;
		const revision = pinnedRevision;
		const attempt = originalBundleAttempt;
		if (definitionId === null || revision === null) {
			originalBundle = null;
			originalBundleLoading = false;
			originalBundleError = false;
			return;
		}
		const controller = new AbortController();
		originalBundle = null;
		originalBundleError = false;
		originalBundleLoading = true;
		void loadPinnedRevisionBundle(workflowDefinitionApi, definitionId, revision, controller.signal)
			.then((bundle) => {
				if (!controller.signal.aborted && attempt === originalBundleAttempt) originalBundle = bundle;
			})
			.catch((error: unknown) => {
				if (!controller.signal.aborted && !isAbortError(error) && attempt === originalBundleAttempt) originalBundleError = true;
			})
			.finally(() => {
				if (!controller.signal.aborted && attempt === originalBundleAttempt) originalBundleLoading = false;
			});
		return () => controller.abort();
	});

	if (initialPrompt) applyStoredPrompt(initialPrompt);
	else if (initialSnapshotLoaded) scheduleIssue = 'missing';

	function buildProposal(): WorkflowScheduleUpdateProposal | null {
		if (!stored || scheduleIssue || scheduleConflict || !converted.ok || roles.some((role) => !role.valid)) return null;
		return buildWorkflowScheduleUpdateProposal({
			stored,
			prepared: reviewed,
			target,
			maxLaunches,
			inputs: converted.value,
			inputBytes: inputSize,
			maxInputBytes: MAX_WORKFLOW_SCHEDULE_INPUT_BYTES,
		});
	}

	function cadenceText(schedule: StoredWorkflowSchedule['schedule']): string {
		return schedule.type === 'once' ? m.workflow_schedule_once() : recurringCadenceLabel(schedule.intervalMinutes);
	}

	function reviewCurrent(): boolean {
		headUnavailable = !heads.isCurrent(reviewed.revision);
		return !headUnavailable;
	}

	async function checkHead(): Promise<'current' | 'stale' | 'unavailable'> {
		headUnavailable = false;
		try {
			const head = await heads.refreshForReview(reviewed.revision.definitionId);
			if (disposed) return 'unavailable';
			if (!head) {
				headUnavailable = true;
				return 'unavailable';
			}
			if (!sameWorkflowHead(head, reviewed.revision)) {
				headStale = true;
				invalidatePreview();
				return 'stale';
			}
			return reviewCurrent() ? 'current' : 'unavailable';
		} catch {
			if (!disposed) headUnavailable = true;
			return 'unavailable';
		}
	}

	function changeInput(name: string, value: string): void {
		if (formDisabled) return;
		inputs[name] = value;
		invalidatePreview();
		saveError = null;
	}

	function syncInputsForSchema(next: WorkflowPreparedRevision): void {
		const schema = next.program?.inputs ?? {};
		const defaults = launchValues(schema, next.bundle.runDefaults, stored?.inputs);
		const nextInputs: Record<string, string> = {};
		for (const field of Object.keys(schema)) {
			nextInputs[field] = inputs[field] ?? defaults[field] ?? '';
		}
		inputs = nextInputs;
	}

	async function reloadLatest(): Promise<void> {
		if (reloadPending || savePending || disposed || !headChanged) return;
		headStale = true;
		reloadPending = true;
		reloadError = null;
		reloadController?.abort();
		const controller = new AbortController();
		reloadController = controller;
		const definitionId = reviewed.revision.definitionId;
		try {
			const head = await heads.refreshForReview(definitionId);
			if (disposed || controller.signal.aborted) return;
			if (!head || head.definitionId !== definitionId || !heads.isCurrent(head)) {
				reloadError = m.workflow_schedule_review_reload_unavailable();
				return;
			}
			if (sameWorkflowHead(head, reviewed.revision)) {
				headStale = false;
				headUnavailable = false;
				return;
			}
			const bundle = await loadPinnedWorkflowBundle(workflowDefinitionApi.bundle, head.bundleDigest, controller.signal);
			if (disposed || controller.signal.aborted) return;
			const validation = await workflowDefinitionApi.validate({ draftRevision: head.revision, bundle }, controller.signal);
			if (disposed || controller.signal.aborted) return;
			if (!heads.isCurrent(head)) {
				reloadError = m.workflow_schedule_review_reload_unavailable();
				return;
			}
			const next: WorkflowPreparedRevision = {
				revision: head,
				bundle,
				program: validation.program ?? null,
				diagnostics: validation.diagnostics,
			};
			syncInputsForSchema(next);
			reviewed = next;
			headStale = false;
			headUnavailable = false;
			invalidatePreview();
			saveError = null;
		} catch (error) {
			if (disposed || controller.signal.aborted || isAbortError(error)) return;
			reloadError = m.workflow_schedule_review_reload_failed({ detail: triggerErrorText(error) });
		} finally {
			if (reloadController === controller) {
				reloadController = null;
				reloadPending = false;
			}
		}
	}

	function syncScheduleSnapshot(snapshot: ScheduledPromptsSnapshot): 'ok' | 'stop' {
		if (!stored) {
			scheduleIssue = 'missing';
			return 'stop';
		}
		const current = snapshot.prompts.find((entry) => entry.id === scheduleId);
		const sync = syncStoredWorkflowSchedule(current, stored);
		switch (sync.kind) {
			case 'unchanged':
				scheduleAdvanced = false;
				return 'ok';
			case 'advanced':
				stored = sync.stored;
				scheduleAdvanced = true;
				invalidatePreview();
				return 'stop';
			case 'exhausted':
				scheduleIssue = 'exhausted';
				invalidatePreview();
				return 'stop';
			case 'missing':
				scheduleIssue = 'missing';
				invalidatePreview();
				return 'stop';
			case 'conflict':
				scheduleConflict = true;
				invalidatePreview();
				return 'stop';
		}
	}

	async function previewCurrent(): Promise<void> {
		const captured = buildProposal();
		if (!captured || savePending || saveUnknown || checking || preview.loading || headChanged || scheduleConflict || scheduleIssue !== null) return;
		saveError = null;
		const capturedKey = stableJsonStringify(captured);
		let expectedRevision: number | null;
		checking = true;
		try {
			const head = await checkHead();
			if (disposed || head !== 'current') return;
			if (stableJsonStringify(buildProposal()) !== capturedKey) return;
			let snapshot: ScheduledPromptsSnapshot;
			try {
				snapshot = await schedules.refresh();
			} catch (error) {
				if (!disposed) saveError = triggerErrorText(error);
				return;
			}
			if (disposed) return;
			if (syncScheduleSnapshot(snapshot) !== 'ok') return;
			if (stableJsonStringify(buildProposal()) !== capturedKey) return;
			expectedRevision = snapshot.revision;
		} finally {
			if (!disposed) checking = false;
		}
		if (expectedRevision === null || disposed || !reviewCurrent()) return;
		invalidatePreview();
		const nextBinding = workflowScheduleUpdateBinding(captured, expectedRevision);
		previewExpectedRevision = expectedRevision;
		await preview.preview(nextBinding);
	}

	async function refreshAfterConflict(): Promise<void> {
		try {
			const snapshot = await schedules.refresh();
			if (!disposed) syncScheduleSnapshot(snapshot);
		} catch {
			return;
		}
	}

	async function save(): Promise<void> {
		const captured = buildProposal();
		const approvedRevision = previewExpectedRevision;
		const accepted = approval;
		if (!captured || approvedRevision === null || !accepted || savePending || saveUnknown || checking || headChanged || scheduleConflict || scheduleIssue !== null) return;
		const reviewBinding = workflowScheduleUpdateBinding(captured, approvedRevision);
		savePending = true;
		saveError = null;
		let dispatched = false;
		try {
			checking = true;
			const head = await checkHead();
			if (disposed || head !== 'current') return;
			if (preview.approval(reviewBinding) !== accepted || previewExpectedRevision !== approvedRevision) return;
			let snapshot: ScheduledPromptsSnapshot;
			try {
				snapshot = await schedules.refresh();
			} catch (error) {
				if (!disposed) {
					saveError = triggerErrorText(error);
					invalidatePreview();
				}
				return;
			}
			if (disposed) return;
			if (syncScheduleSnapshot(snapshot) !== 'ok') return;
			if (preview.approval(reviewBinding) !== accepted || previewExpectedRevision !== approvedRevision) return;
			if (snapshot.revision !== approvedRevision) {
				invalidatePreview();
				saveError = m.workflow_schedule_review_collection_changed();
				return;
			}
			if (!reviewCurrent() || approval !== accepted || stableJsonStringify(buildProposal()) !== stableJsonStringify(captured)) return;
			checking = false;
			const request = updateWorkflowScheduleRequest(captured, approvedRevision, accepted.configDigest);
			const apply = schedules.captureMutation();
			dispatched = true;
			const result = await updateWorkflowSchedule(request);
			if (!disposed) {
				apply(result.snapshot);
				onviewschedules(result.scheduledPrompt.id);
			}
		} catch (error) {
			if (disposed) return;
			const definite = isDefiniteWorkflowRejection(error);
			if (dispatched && !definite) {
				saveUnknown = true;
				pendingProposal = captured;
				saveError = m.workflow_schedule_review_outcome_unknown();
				invalidatePreview();
			} else {
				saveError = triggerErrorText(error);
				invalidatePreview();
				if (definite && (error.status === 409 || error.status === 422)) await refreshAfterConflict();
			}
		} finally {
			checking = false;
			savePending = false;
		}
	}

	async function reconcileUnknown(): Promise<void> {
		const pending = pendingProposal;
		if (!saveUnknown || !pending || savePending) return;
		savePending = true;
		saveError = null;
		try {
			const snapshot = await schedules.refresh();
			if (disposed) return;
			const current = snapshot.prompts.find((entry) => entry.id === scheduleId);
			if (!current) {
				scheduleIssue = 'missing';
				saveUnknown = false;
				pendingProposal = null;
				saveError = m.workflow_schedule_not_listed();
				return;
			}
			if (scheduleReflectsProposal(current, pending)) {
				saveUnknown = false;
				pendingProposal = null;
				onviewschedules(scheduleId);
				return;
			}
			if (!stored) {
				scheduleIssue = 'missing';
				saveUnknown = false;
				pendingProposal = null;
				return;
			}
			const sync = syncStoredWorkflowSchedule(current, stored);
			saveUnknown = false;
			pendingProposal = null;
			invalidatePreview();
			if (sync.kind === 'unchanged') {
				saveError = m.workflow_schedule_review_not_applied();
				return;
			}
			if (sync.kind === 'advanced') {
				stored = sync.stored;
				scheduleAdvanced = true;
				saveError = m.workflow_schedule_review_not_applied();
				return;
			}
			if (sync.kind === 'exhausted') scheduleIssue = 'exhausted';
			else if (sync.kind === 'missing') scheduleIssue = 'missing';
			else scheduleConflict = true;
		} catch (error) {
			if (!disposed) saveError = triggerErrorText(error);
		} finally {
			if (!disposed) savePending = false;
		}
	}
</script>

{#snippet modelRoute(selection: WorkflowTarget['modelSpec'])}
	{#if selection}
		<span class="block">{selection.model}</span>
		{#if selection.apiProviderId}<span class="block">{m.workflow_preview_provider({ provider: selection.apiProviderId })}</span>{/if}
		{#if selection.modelEndpointId}<span class="block">{m.workflow_preview_endpoint({ endpoint: selection.modelEndpointId })}</span>{/if}
		{#if selection.thinkingMode}<span class="block">{m.workflow_preview_thinking({ mode: selection.thinkingMode })}</span>{/if}
	{:else}
		{m.workflow_run_defaults()} {m.workflow_preview_inherited()}
	{/if}
{/snippet}

<Dialog.Root open requestClose={() => { if (!savePending) onclose(); }}>
	<Dialog.Content class="max-h-[90dvh] overflow-auto sm:max-w-3xl" data-workflow-schedule-dialog data-workflow-schedule-review>
		<Dialog.Header>
			<Dialog.Title>{m.workflow_schedule_review_title({ name: titleName })}</Dialog.Title>
			<Dialog.Description>{m.workflow_schedule_review_description()}</Dialog.Description>
		</Dialog.Header>
		<div class="grid min-w-0 gap-3 text-xs">
			<WorkflowSavedSource prepared={reviewed} />
			{#if checking}<p role="status">{m.workflow_schedule_review_checking()}</p>{/if}
			{#if headChanged}
				<div class="space-y-1">
					<p role="alert" class="text-destructive" data-workflow-schedule-stale>{m.workflow_schedule_review_head_changed()}</p>
					<button type="button" class="workflow-button" disabled={reloadPending || savePending || saveUnknown || checking}
						data-workflow-schedule-reload onclick={() => void reloadLatest()}>
						{reloadPending ? m.workflow_save_dialog_reloading_latest() : m.workflow_editor_action_reload_latest()}
					</button>
					{#if reloadError}<p role="alert" class="text-destructive" data-workflow-schedule-reload-error>{reloadError}</p>{/if}
				</div>
			{:else if headUnavailable}<p role="alert" class="text-destructive">{m.workflow_schedule_review_head_unavailable()}</p>{/if}
			{#if scheduleConflict}<p role="alert" class="text-destructive">{m.workflow_schedule_review_changed()}</p>{/if}
			{#if previewDrifted}<p role="alert" class="text-destructive" data-workflow-schedule-drifted>{m.workflow_schedule_review_collection_changed()}</p>{/if}
			{#if scheduleAdvanced}<p role="status">{m.workflow_schedule_review_schedule_advanced()}</p>{/if}
			{#if scheduleLoading}
				<p role="status">{m.workflow_loading()}</p>
			{:else if scheduleIssue === 'missing'}
				<p role="alert" class="text-destructive">{m.workflow_schedule_not_listed()}</p>
			{:else if scheduleIssue === 'exhausted'}
				<p role="alert" class="text-destructive">{m.workflow_schedule_review_exhausted()}</p>
			{:else if scheduleIssue === 'definition-mismatch'}
				<p role="alert" class="text-destructive">{m.workflow_schedule_review_definition_changed()}</p>
			{:else if scheduleIssue !== null}
				<p role="alert" class="text-destructive">{m.workflow_schedule_review_unavailable()}</p>
			{:else if stored}
				<section class="min-w-0 space-y-1" aria-label={m.workflow_schedule_review_locked()}>
					<h3 class="font-medium">{m.workflow_schedule_review_locked()}</h3>
					<p>{m.workflow_schedule_review_locked_note()}</p>
					<p>{m.workflow_schedule_review_name()}: {stored.name ?? m.workflow_schedule_review_name_unset()}</p>
					<p>{m.workflow_schedule_review_state()}: {stored.enabled ? m.workflow_schedule_review_enabled() : m.workflow_schedule_review_paused()}</p>
					<div class="overflow-auto">
						<table class="w-full border-collapse text-left">
							<caption class="sr-only">{m.workflow_schedule_review_locked()}</caption>
							<thead>
								<tr class="border-b border-border text-muted-foreground">
									<th class="py-1 pr-2 font-medium"></th>
									<th class="py-1 pr-2 font-medium">{m.workflow_schedule_review_current()}</th>
									<th class="py-1 font-medium">{m.workflow_schedule_review_proposed()}</th>
								</tr>
							</thead>
							<tbody>
								<tr class="border-b border-border">
									<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_schedule_cadence()}</th>
									<td class="py-1 pr-2">{cadenceText(stored.schedule)}</td>
									<td class="py-1">{cadenceText(stored.schedule)}</td>
								</tr>
								<tr class="border-b border-border">
									<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_schedule_review_next_slot()}</th>
									<td class="py-1 pr-2">{formatScheduledInstant(stored.nextRunAt)}</td>
									<td class="py-1">{formatScheduledInstant(stored.nextRunAt)}</td>
								</tr>
								{#if lockedEndAt}
									<tr class="border-b border-border">
										<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_schedule_review_end()}</th>
										<td class="py-1 pr-2">{formatScheduledDate(lockedEndAt)}</td>
										<td class="py-1">{formatScheduledDate(lockedEndAt)}</td>
									</tr>
								{/if}
								<tr class="border-b border-border">
									<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_trigger_max_firings()}</th>
									<td class="py-1 pr-2">{stored.maxFirings}</td>
									<td class="py-1">{stored.maxFirings}</td>
								</tr>
							</tbody>
						</table>
					</div>
				</section>
				<section class="min-w-0 space-y-2" aria-label={m.workflow_schedule_review_source()}>
					<h3 class="font-medium">{m.workflow_schedule_review_source()}</h3>
					<p class="text-muted-foreground">{m.workflow_schedule_review_source_note()}</p>
					{#if originalBundleLoading}
						<p role="status">{m.workflow_loading()}</p>
					{:else if originalBundleError}
						<p role="alert" class="text-destructive">{m.workflow_schedule_review_source_unavailable()}</p>
						<button type="button" class="workflow-button" onclick={() => { originalBundleAttempt += 1; }}>
							{m.workflow_schedule_review_retry_source()}
						</button>
					{:else if originalBundle}
						<WorkflowBundleDiff previous={originalBundle} current={reviewed.bundle} />
					{/if}
				</section>
				<section class="min-w-0 space-y-2" aria-label={m.workflow_schedule_review_inputs()}>
					<h3 class="font-medium">{m.workflow_schedule_review_inputs()}</h3>
					<WorkflowLaunchInputs executorId={target.executorId}
						{schema}
						values={inputs}
						disabled={formDisabled}
						invalidField={!converted.ok && inputs[converted.field] !== undefined ? converted.field : undefined}
						onchange={changeInput}
					/>
					{#each Object.keys(schema) as field (field)}
						{@const oldValue = displayWorkflowInputValue(stored.inputs[field])}
						<p class="break-all text-muted-foreground">
							<span class="font-medium">{field}</span> ·
							<span>{oldValue === null ? m.workflow_schedule_review_new_input() : m.workflow_schedule_review_previous_value({ value: oldValue })}</span>
						</p>
					{/each}
					{#each removedInputs as field (field)}
						<p class="text-muted-foreground" data-workflow-schedule-removed-input={field}>
							{m.workflow_schedule_review_removed_input({ field })}
						</p>
					{/each}
				</section>
				<section class="min-w-0 space-y-2" aria-label={m.workflow_schedule_review_target()}>
					<h3 class="font-medium">{m.workflow_schedule_review_target()}</h3>
					<WorkflowTargetFields {target} {maxLaunches} disabled={formDisabled}
						ontarget={(value) => { target = value; invalidatePreview(); saveError = null; }}
						onbudget={(value) => { maxLaunches = value; invalidatePreview(); saveError = null; }} />
					<p class="text-muted-foreground">{m.workflow_schedule_review_target_note()}</p>
					<div class="overflow-auto">
						<table class="w-full border-collapse text-left" data-workflow-schedule-target-comparison>
							<caption class="sr-only">{m.workflow_schedule_review_target()}</caption>
							<thead>
								<tr class="border-b border-border text-muted-foreground">
									<th class="py-1 pr-2 font-medium"></th>
									<th class="py-1 pr-2 font-medium">{m.workflow_schedule_review_current()}</th>
									<th class="py-1 font-medium">{m.workflow_schedule_review_proposed()}</th>
								</tr>
							</thead>
							<tbody>
								<tr class="border-b border-border" data-workflow-schedule-target-row="executor">
									<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_launch_executor()}</th>
									<td class="py-1 pr-2 break-all" data-workflow-schedule-target-current>{stored.target.executorId}</td>
									<td class="py-1 break-all" data-workflow-schedule-target-proposed>{proposedTarget.executorId}</td>
								</tr>
								<tr class="border-b border-border" data-workflow-schedule-target-row="folder">
									<th scope="row" class="py-1 pr-2 font-medium">{m.chat_new_chat_project_path()}</th>
									<td class="py-1 pr-2 break-all" data-workflow-schedule-target-current>{stored.target.projectPath}</td>
									<td class="py-1 break-all" data-workflow-schedule-target-proposed>{proposedTarget.projectPath}</td>
								</tr>
								<tr class="border-b border-border" data-workflow-schedule-target-row="agent">
									<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_launch_agent()}</th>
									<td class="py-1 pr-2 break-all" data-workflow-schedule-target-current>{stored.target.agentId}</td>
									<td class="py-1 break-all" data-workflow-schedule-target-proposed>{proposedTarget.agentId}</td>
								</tr>
								{#if stored.target.modelSpec || proposedTarget.modelSpec}
									<tr class="border-b border-border align-top" data-workflow-schedule-target-row="model">
										<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_default_model()}</th>
										<td class="py-1 pr-2 break-all" data-workflow-schedule-target-current>{@render modelRoute(stored.target.modelSpec)}</td>
										<td class="py-1 break-all" data-workflow-schedule-target-proposed>{@render modelRoute(proposedTarget.modelSpec)}</td>
									</tr>
								{/if}
								<tr class="border-b border-border" data-workflow-schedule-target-row="budget">
									<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_launch_budget()}</th>
									<td class="py-1 pr-2" data-workflow-schedule-target-current>{stored.budget.maxLaunches}</td>
									<td class="py-1" data-workflow-schedule-target-proposed>{proposedMaxLaunches ?? ''}</td>
								</tr>
							</tbody>
						</table>
					</div>
				</section>
				{#if inputSize > MAX_WORKFLOW_SCHEDULE_INPUT_BYTES}
					<p role="status">{m.workflow_schedule_inputs_too_large({ bytes: MAX_WORKFLOW_SCHEDULE_INPUT_BYTES })}</p>
				{/if}
				{#if preview.result && proposal && !previewDrifted}
					{@const schedule = proposal.config.schedule}
					{@const first = schedule.type === 'once' ? schedule.runAtUtc : schedule.firstRunAtUtc}
					<p>{m.workflow_schedule_review_slots({ first: formatScheduledInstant(first), count: proposal.config.maxFirings })}</p>
					<WorkflowPreviewSummary preview={preview.result.preview} />
					<label class="flex items-start gap-2">
						<input type="checkbox" checked={preview.confirmed} disabled={formDisabled}
							onchange={(event) => preview.confirm(event.currentTarget.checked)} />
						<span>{m.workflow_schedule_review_confirm()}</span>
					</label>
				{/if}
				<section class="min-w-0 space-y-1" aria-label={m.workflow_schedule_review_history()}>
					<h3 class="font-medium">{m.workflow_schedule_review_history()}</h3>
					<p class="text-muted-foreground">{m.workflow_schedule_review_in_flight()}</p>
					{#if history.length === 0}
						<p class="text-muted-foreground">{m.workflow_schedule_review_history_empty()}</p>
					{:else}
						<ol class="max-h-40 space-y-1 overflow-auto rounded border border-border p-2">
							{#each history as entry, index (`${entry.at}:${index}`)}
								<li>
									<span>{formatScheduledInstant(entry.at)}</span>
									<span> · {scheduledRunOutcomeLabel(entry.outcome)}</span>
									{#if entry.message && (entry.outcome === 'failed' || entry.outcome === 'missed')}
										<span class="block text-muted-foreground">{entry.message}</span>
									{/if}
								</li>
							{/each}
						</ol>
					{/if}
				</section>
			{/if}
			{#if preview.error || saveError}
				<p role="alert" class="text-destructive" data-workflow-schedule-error>{saveError ?? preview.error}</p>
			{/if}
		</div>
		<Dialog.Footer>
			<button type="button" class="workflow-button" disabled={savePending} onclick={onclose}>{m.workflow_cancel()}</button>
			{#if saveUnknown}
				<button type="button" class="workflow-button" onclick={() => onviewschedules(scheduleId)}>{m.workflow_view_schedules()}</button>
				<button type="button" class="workflow-button" disabled={savePending} data-workflow-schedule-reconcile
					onclick={() => void reconcileUnknown()}>{m.workflow_schedule_review_reconcile()}</button>
			{/if}
			<button type="button" class="workflow-button" disabled={!canPreview}
				data-workflow-schedule-preview onclick={() => void previewCurrent()}>{m.workflow_schedule_review_preview()}</button>
			<button type="button" class="workflow-button workflow-button-primary" disabled={!canSave}
				data-workflow-schedule-save onclick={() => void save()}>{m.workflow_schedule_review_update()}</button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
