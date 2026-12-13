<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { PullRequestConnection } from '$shared/pull-request-browser';
	import type { PullRequestEventField, PullRequestTriggerConfig, PullRequestTriggerExclusion, PullRequestTriggerResponse, PullRequestTriggerView } from '$shared/pull-request-trigger';
	import type { PullRequestSummary } from '$shared/gh';
	import type { WorkflowRun, WorkflowTarget } from '$shared/workflow-types';
	import { enablePullRequestTrigger, getPullRequestTrigger, pausePullRequestTrigger, previewPullRequestTrigger } from '$lib/api/workflow-pull-request-triggers.js';
	import {
		getPullRequestConnections,
		handoverWorkflowRepository,
		listConnectedPullRequests,
	} from '$lib/api/pull-requests.js';
	import { isDefiniteWorkflowRejection } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import { compatiblePullRequestInputs, pullRequestRunInputs, suggestedPullRequestInputs, workflowPullRequestInputs } from '$lib/workflows/triggers/workflow-pr-inputs.js';
	import { WorkflowTriggerPreviewState } from '$lib/workflows/triggers/workflow-trigger-preview.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { triggerErrorText } from './workflow-labels.js';
	import WorkflowPreviewSummary from './WorkflowPreviewSummary.svelte';
	import WorkflowTargetFields from './WorkflowTargetFields.svelte';
	import WorkflowPublishedLaunch, { type WorkflowRunOnce } from './WorkflowPublishedLaunch.svelte';

	let { prepared, connections, onconnectionchanged, onstarted, onclose }: {
		prepared: WorkflowPreparedRevision;
		connections: readonly PullRequestConnection[];
		onconnectionchanged?: (connection: PullRequestConnection) => void;
		onstarted?: (run: WorkflowRun) => void;
		onclose: () => void;
	} = $props();
	let connectionId = $state(untrack(() => connections[0]?.id ?? ''));
	let agentId = $state('');
	let maxLaunches = $state<number | undefined>(1);
	let maxFirings = $state<number | undefined>(10);
	let dailyLimit = $state<number | undefined>(2);
	let debounceMinutes = $state<number | undefined>(5);
	let skipDrafts = $state(true);
	let trustedAuthorsOnly = $state(true);
	let onlyWhenReviewRequested = $state(false);
	let postToGithub = $state(false);
	let confirmPosting = $state(false);
	let fixed = $state<Record<string, string>>({});
	let mapping = $state<Partial<Record<string, PullRequestEventField>>>(untrack(() => suggestedPullRequestInputs(prepared.program?.inputs ?? {})));
	let trigger = $state.raw<PullRequestTriggerView | null>(null);
	const triggerStatus = $derived.by(() => {
		if (!trigger?.enabled) return m.workflow_pr_trigger_paused();
		return trigger.baselineEstablished ? m.workflow_pr_trigger_waiting() : m.workflow_pr_trigger_setting_up();
	});
	let loadedFor = $state<string | null>(null);
	let loadingError = $state<string | null>(null);
	let actionError = $state<string | null>(null);
	let pending = $state(false);
	let unknown = $state(false);
	let confirmedHandover = $state.raw<PullRequestConnection | null>(null);
	let handoverUnknown = $state(false);
	let reload = $state(0);
	let pulls = $state.raw<PullRequestSummary[] | null>(null);
	let selectedPull = $state('');
	let loadingPulls = $state(false);
	let once = $state.raw<WorkflowRunOnce>();
	let pullRequest: AbortController | null = null;
	let disposed = false;
	onDestroy(() => { disposed = true; pullRequest?.abort(); });
	const preview = new WorkflowTriggerPreviewState(previewPullRequestTrigger);
	const connection = $derived(connections.find((entry) => entry.id === connectionId));
	const handoverConnection = $derived(connection?.legacyReview
		? { ...connection, repository: { ...connection.repository } }
		: null);
	const hasViewer = $derived(Boolean(handoverConnection?.viewerLogin?.trim()));
	const canHandover = $derived(hasViewer && confirmedHandover === handoverConnection && !handoverUnknown && !pending);
	const target = $derived(connection ? { executorId: connection.executorId, projectPath: connection.projectPath, agentId } : null);
	const schema = $derived(prepared.program?.inputs ?? {});
	const inputs = $derived(workflowPullRequestInputs(schema, fixed, mapping));
	const config = $derived(buildConfig());
	const approval = $derived(preview.approval(config));
	const canEnable = $derived(Boolean(approval && (!postToGithub || (confirmPosting && approval.postingActor))));
	const manualTarget = $derived(target && target.agentId && inputs.ok && whole(maxLaunches, 1, Number.MAX_SAFE_INTEGER) ? target : null);

	$effect(() => {
		const id = connectionId;
		if (!id || connection?.legacyReview || handoverUnknown) return;
		const generation = reload;
		const controller = new AbortController();
		loadedFor = null;
		loadingError = null;
		invalidate();
		void getPullRequestTrigger(id, controller.signal).then((response) => {
			if (controller.signal.aborted || generation !== reload || id !== connectionId) return;
			if (response.trigger && response.trigger.config.connectionId !== id) throw new Error(m.workflow_trigger_invalid_response());
			trigger = response.trigger;
			loadedFor = id;
			unknown = false;
		}).catch((error: unknown) => {
			if (!controller.signal.aborted) loadingError = triggerErrorText(error);
		});
		return () => { controller.abort(); preview.invalidate(); };
	});

	function whole(value: number | undefined, min: number, max: number): value is number {
		return value !== undefined && Number.isSafeInteger(value) && value >= min && value <= max;
	}

	function buildConfig(): PullRequestTriggerConfig | null {
		if (loadedFor !== connectionId || !connection?.viewerLogin || connection.legacyReview || connection.scan.status !== 'ok' ||
			!target?.agentId || !inputs.ok || trigger?.pendingClaim || trigger?.enabled ||
			!whole(maxLaunches, 1, Number.MAX_SAFE_INTEGER) || !whole(maxFirings, 1, 1000) ||
			!whole(dailyLimit, 1, Math.min(maxFirings, 100)) || !whole(debounceMinutes, 0, 120)) return null;
		return {
			connectionId, definitionId: prepared.revision.definitionId, revision: prepared.revision.revision,
			target, budget: { maxLaunches }, ...inputs.value,
			filters: { skipDrafts, trustedAuthorsOnly, onlyWhenReviewRequested }, debounceMinutes, dailyLimit, maxFirings,
			...(postToGithub ? { postToGithub: true } : {}),
		};
	}

	function invalidate(): void {
		confirmPosting = false;
		preview.invalidate();
	}

	function selectConnection(id: string): void {
		if (pending || unknown || handoverUnknown || id === connectionId) return;
		invalidate();
		agentId = '';
		trigger = null;
		loadedFor = null;
		confirmedHandover = null;
		pullRequest?.abort();
		pullRequest = null;
		loadingPulls = false;
		pulls = null;
		selectedPull = '';
		connectionId = id;
		actionError = null;
	}

	async function loadPulls(): Promise<void> {
		const selected = connection;
		if (!selected || selected.legacyReview || loadingPulls || pending || unknown) return;
		const request = new AbortController();
		pullRequest = request;
		loadingPulls = true;
		pulls = null;
		selectedPull = '';
		actionError = null;
		try {
			const response = await listConnectedPullRequests(selected.id, { signal: request.signal });
			if (request.signal.aborted) return;
			const next = response.connection;
			if (next.id !== selected.id || next.legacyReview || next.scan.status !== 'ok' ||
				next.executorId !== selected.executorId || next.projectPath !== selected.projectPath ||
				next.viewerLogin !== selected.viewerLogin || next.repository.host !== selected.repository.host ||
				next.repository.nameWithOwner !== selected.repository.nameWithOwner) throw new Error(m.workflow_pr_trigger_scan_required());
			pulls = response.pulls.filter((pull) => pull.state === 'open' && /^[0-9a-f]{40}(?:[0-9a-f]{24})?$/i.test(pull.headRefOid));
		} catch (error) {
			if (!request.signal.aborted) actionError = triggerErrorText(error);
		} finally {
			if (pullRequest === request) {
				pullRequest = null;
				loadingPulls = false;
			}
		}
	}

	function prepareOnce(): void {
		const pull = pulls?.find((entry) => String(entry.number) === selectedPull);
		if (!pull || !connection || !manualTarget || !inputs.ok || maxLaunches === undefined || pending || unknown || handoverUnknown) return;
		invalidate();
		once = {
			target: manualTarget, inputs: pullRequestRunInputs(inputs.value, connection, pull), maxLaunches,
			subject: `${connection.repository.nameWithOwner} #${pull.number} (${pull.headRefOid.slice(0, 12)})`,
		};
	}

	async function handoverOrRefresh(action: 'handover' | 'refresh'): Promise<void> {
		const readOnly = action === 'refresh';
		const selected = readOnly ? handoverConnection : confirmedHandover;
		if (!selected || !onconnectionchanged || pending || (!readOnly && !canHandover)) return;
		pending = true;
		actionError = null;
		confirmedHandover = null;
		invalidate();
		try {
			const next = readOnly
				? (await getPullRequestConnections()).connections.find((entry) => entry.id === selected.id)
				: await handoverWorkflowRepository(selected);
			if (disposed || handoverConnection !== selected) return;
			if (!next) throw new Error(m.workflow_trigger_invalid_response());
			onconnectionchanged(next);
			handoverUnknown = false;
		} catch (error) {
			if (disposed || handoverConnection !== selected) return;
			if (!readOnly) handoverUnknown = !isDefiniteWorkflowRejection(error);
			actionError = handoverUnknown ? m.workflow_pr_handover_unknown() : triggerErrorText(error);
		} finally {
			pending = false;
		}
	}

	function selectTarget(value: WorkflowTarget): void {
		agentId = value.agentId;
		invalidate();
	}

	const exclusionLabel = {
		draft: m.workflow_pr_exclusion_draft, fork: m.workflow_pr_exclusion_fork,
		untrustedAuthor: m.workflow_pr_exclusion_untrusted, reviewNotRequested: m.workflow_pr_exclusion_not_requested,
		invalidEvent: m.workflow_pr_exclusion_invalid,
	} satisfies Record<PullRequestTriggerExclusion, () => string>;

	async function changeTrigger(action: 'enable' | 'pause'): Promise<void> {
		const id = connectionId;
		const current = trigger;
		if (pending || unknown || loadedFor !== id) return;

		let submit: () => Promise<PullRequestTriggerResponse>;
		if (action === 'pause') {
			if (!current?.enabled) return;
			submit = () => pausePullRequestTrigger({ triggerId: current.id, expectedGeneration: current.generation });
		} else {
			const captured = config;
			const consent = preview.approval(captured);
			if (!captured || !consent) return;
			if (captured.postToGithub && (!confirmPosting || !consent.postingActor)) return;
			submit = () => enablePullRequestTrigger({
				config: captured,
				configDigest: consent.configDigest,
				...(captured.postToGithub ? { confirmGithubPosting: true } : {}),
				...(current ? { expectedGeneration: current.generation } : {}),
			});
		}

		pending = true;
		actionError = null;
		try {
			const response = await submit();
			if (disposed || connectionId !== id) return;
			if (!response?.trigger || response.trigger.config.connectionId !== id) throw new Error(m.workflow_trigger_invalid_response());
			trigger = response.trigger;
		} catch (error) {
			if (disposed || connectionId !== id) return;
			unknown = !isDefiniteWorkflowRejection(error);
			actionError = unknown ? m.workflow_pr_trigger_outcome_unknown() : triggerErrorText(error);
		} finally {
			pending = false;
			invalidate();
		}
	}
</script>

{#if once && onstarted}
	<WorkflowPublishedLaunch {prepared} {once} {onstarted} onclose={() => (once = undefined)} />
{:else}
<Dialog.Root open requestClose={() => { if (!pending) onclose(); }}>
	<Dialog.Content class="max-h-[90dvh] overflow-auto sm:max-w-3xl" data-workflow-pr-trigger>
		<Dialog.Header>
			<Dialog.Title>{m.workflow_pr_trigger_title({ name: prepared.revision.name, revision: prepared.revision.revision })}</Dialog.Title>
			<Dialog.Description>{m.workflow_pr_trigger_description()}</Dialog.Description>
		</Dialog.Header>
		<div class="grid gap-3 text-xs">
			<label class="block"><span>{m.workflow_pr_trigger_repository()}</span>
				<select class="workflow-input text-base mt-1 block w-full" value={connectionId} disabled={pending || unknown || handoverUnknown}
					onchange={(event) => selectConnection(event.currentTarget.value)}>
					{#each connections as item (item.id)}<option value={item.id}>{item.repository.host}/{item.repository.nameWithOwner} · {item.executorId}</option>{/each}
				</select>
			</label>
			{#if !connection}
				<p role="status">{m.workflow_pr_trigger_no_connections()}</p>
			{:else if connection.viewerLogin && connection.viewerLogin.trim()}
				<p>{m.workflow_pr_trigger_viewer({ login: connection.viewerLogin })}</p>
			{/if}
			{#if connection && connection.scan.status !== 'ok'}<p role="status">{m.workflow_pr_trigger_scan_required()}</p>{/if}
			{#if connection?.legacyReview && onconnectionchanged}
				<p>{m.workflow_pr_handover_description()}</p>
				{#if !hasViewer}
					<p role="status">{m.workflow_pr_handover_sign_in()}</p>
				{:else if !handoverUnknown}
					<label class="flex items-start gap-2"><input type="checkbox" checked={canHandover} disabled={pending}
						onchange={(event) => { confirmedHandover = event.currentTarget.checked ? handoverConnection : null; }} />{m.workflow_pr_handover_confirm()}</label>
				{/if}
			{/if}
			{#if trigger && loadedFor === connectionId}
				<p role="status" data-workflow-pr-trigger-status>
					{triggerStatus}
					· {m.workflow_revision_label({ revision: trigger.config.revision })} · {m.workflow_pr_trigger_remaining({ count: trigger.remainingFirings })}
				</p>
				{#if trigger.pendingClaim}<p role="status">{m.workflow_pr_trigger_pending_claim()}</p>{/if}
				{#if trigger.enabled}<p role="status">{m.workflow_pr_trigger_pause_to_replace()}</p>{/if}
			{/if}
			{#if target && !connection?.legacyReview}
				<WorkflowTargetFields {target} {maxLaunches} fixedCheckout disabled={pending || unknown}
					ontarget={selectTarget} onbudget={(value) => { maxLaunches = value; invalidate(); }} />
				<fieldset disabled={pending || unknown} class="grid gap-2 sm:grid-cols-2" oninput={invalidate} onchange={invalidate}>
					<label><input type="checkbox" bind:checked={skipDrafts} /> {m.workflow_pr_trigger_skip_drafts()}</label>
					<label><input type="checkbox" bind:checked={trustedAuthorsOnly} /> {m.workflow_pr_trigger_trusted()}</label>
					<label><input type="checkbox" bind:checked={onlyWhenReviewRequested} /> {m.workflow_pr_trigger_requested()}</label>
					<label><input type="checkbox" bind:checked={postToGithub} data-workflow-pr-post-option /> {m.workflow_pr_trigger_post_option()}</label>
					<label class="block"><span>{m.workflow_pr_trigger_debounce()}</span><input class="workflow-input text-base mt-1 w-full" type="number" min="0" max="120" bind:value={debounceMinutes} /></label>
					<label class="block"><span>{m.workflow_pr_trigger_daily()}</span><input class="workflow-input text-base mt-1 w-full" type="number" min="1" max="100" bind:value={dailyLimit} /></label>
					<label class="block"><span>{m.workflow_trigger_max_firings()}</span><input class="workflow-input text-base mt-1 w-full" type="number" min="1" max="1000" bind:value={maxFirings} /></label>
					{#each Object.entries(schema) as [field, type] (field)}
						<div class="min-w-0">
							<label class="block"><span>{m.workflow_pr_trigger_map_input({ field })}</span>
								<select class="workflow-input text-base mt-1 w-full" bind:value={mapping[field]}>
									<option value={undefined}>{m.workflow_pr_trigger_fixed_input()}</option>
									{#each compatiblePullRequestInputs(type) as event (event)}<option value={event}>{event}</option>{/each}
								</select>
							</label>
							{#if !mapping[field]}<label class="block"><span>{m.workflow_fixture_field({ name: field, type })}</span><input class="workflow-input text-base mt-1 w-full" bind:value={fixed[field]} /></label>{/if}
						</div>
					{/each}
				</fieldset>
				{#if !inputs.ok}<p role="status">{m.workflow_launch_inputs_invalid({ field: inputs.field })}</p>{/if}
			{/if}
			{#if onstarted && connection && !connection.legacyReview}
				<div class="flex flex-wrap items-end gap-2 border-t border-border pt-3">
					<button type="button" class="workflow-button" disabled={loadingPulls || pending || unknown} onclick={() => void loadPulls()}>{m.workflow_pr_run_once_load()}</button>
					{#if loadingPulls}<span role="status">{m.workflow_loading()}</span>{/if}
					{#if pulls?.length}
						<label class="min-w-0 flex-1"><span>{m.workflow_pr_run_once_pull()}</span><select class="workflow-input text-base mt-1 block w-full" value={selectedPull}
							onchange={(event) => { selectedPull = event.currentTarget.value; }}>
							<option value="" disabled>{m.workflow_pr_run_once_choose()}</option>
							{#each pulls as pull (pull.number)}<option value={String(pull.number)}>#{pull.number} · {pull.title} · {pull.headRefOid.slice(0, 12)}</option>{/each}
						</select></label>
						<button type="button" class="workflow-button" disabled={!selectedPull || !manualTarget || pending || unknown} onclick={prepareOnce}>{m.workflow_pr_run_once()}</button>
					{:else if pulls}<span role="status">{m.workflow_pr_run_once_empty()}</span>{/if}
				</div>
			{/if}
			{#if preview.result}
				<WorkflowPreviewSummary preview={preview.result.preview} />
				<ul class="max-h-36 overflow-auto" data-workflow-pr-trigger-matches>
					{#each preview.result.pulls as pull (pull.number)}
						<li>#{pull.number} · {pull.observedHead.slice(0, 12)} · {pull.exclusion ? exclusionLabel[pull.exclusion]() : m.workflow_pr_trigger_match()}</li>
					{/each}
				</ul>
				<label class="flex items-start gap-2"><input type="checkbox" checked={preview.confirmed} disabled={pending || unknown}
					onchange={(event) => preview.confirm(event.currentTarget.checked)} />{m.workflow_pr_trigger_confirm()}</label>
				{#if postToGithub}
					{#if preview.result.postingActor}
						{@const actor = preview.result.postingActor}
						<p>{m.workflow_pr_post_actor({ login: actor.login, id: actor.id })}</p>
						<label class="flex items-start gap-2"><input type="checkbox" bind:checked={confirmPosting} disabled={pending || unknown} data-workflow-pr-post-consent />{m.workflow_pr_post_consider()}</label>
					{:else}
						<p role="status">{m.workflow_pr_post_actor_missing()}</p>
					{/if}
				{/if}
			{/if}
			{#if loadingError || actionError || preview.error}<p role="alert" class="text-destructive">{loadingError ?? actionError ?? preview.error}</p>{/if}
		</div>
		<Dialog.Footer>
			<button type="button" class="workflow-button" disabled={pending} onclick={onclose}>{m.workflow_cancel()}</button>
			{#if handoverUnknown || (handoverConnection && onconnectionchanged && !hasViewer)}
				<button type="button" class="workflow-button" disabled={pending} onclick={() => void handoverOrRefresh('refresh')}>{m.workflow_refresh()}</button>
			{:else if connection?.legacyReview && onconnectionchanged}
				<button type="button" class="workflow-button" disabled={!canHandover} onclick={() => void handoverOrRefresh('handover')}>{m.workflow_pr_handover_action()}</button>
			{/if}
			{#if loadingError || unknown}<button type="button" class="workflow-button" onclick={() => { reload += 1; actionError = null; }}>{m.workflow_refresh()}</button>{/if}
			{#if trigger?.enabled}<button type="button" class="workflow-button" disabled={pending || unknown} onclick={() => void changeTrigger('pause')}>{m.workflow_pr_trigger_pause()}</button>{/if}
			<button type="button" class="workflow-button" disabled={!config || pending || unknown || preview.loading}
				data-workflow-pr-trigger-preview onclick={() => { invalidate(); if (config) void preview.preview(config); }}>{m.workflow_launch_preview()}</button>
			<button type="button" class="workflow-button workflow-button-primary" disabled={!canEnable || pending || unknown}
				data-workflow-pr-trigger-enable onclick={() => void changeTrigger('enable')}>{m.workflow_pr_trigger_enable()}</button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
{/if}
