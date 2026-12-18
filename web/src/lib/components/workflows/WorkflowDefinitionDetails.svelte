<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import type { WorkflowBundle, WorkflowDefinition } from '$shared/workflow-types';
	import * as Dialog from '$lib/components/ui/dialog';
	import { workflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-api.js';
	import {
		loadPinnedWorkflowBundle,
		type WorkflowDefinitionApi,
		type WorkflowDefinitionBrowser,
		type WorkflowPreparedRevision,
	} from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowBundleDiff from './WorkflowBundleDiff.svelte';

	let {
		api = workflowDefinitionApi,
		browser,
		onopendraft,
		onstart,
		onconfigurepr,
		onconfigureschedule,
		onrestore,
		onclose,
	}: {
		api?: WorkflowDefinitionApi;
		browser: WorkflowDefinitionBrowser;
		onopendraft: (prepared: WorkflowPreparedRevision, asCopy: boolean) => void;
		onstart: (prepared: WorkflowPreparedRevision, earlier: boolean) => void;
		onconfigurepr?: (prepared: WorkflowPreparedRevision, earlier: boolean) => void;
		onconfigureschedule?: (prepared: WorkflowPreparedRevision) => void;
		onrestore: (prepared: WorkflowPreparedRevision, latest: WorkflowDefinition) => void;
		onclose: () => void;
	} = $props();
	const historyId = $props.id();
	const latest = $derived(browser.selectedDefinition);
	const selected = $derived(browser.selectedRevision);
	const prepared = $derived(browser.ready ? browser.prepared : null);
	const blocked = $derived(
		prepared !== null && prepared.diagnostics.some((diagnostic) => diagnostic.severity === 'error'),
	);
	const isEarlier = $derived(latest !== null && selected !== null && !sameSave(selected, latest));
	const allSaves = $derived.by(() => {
		const saves: WorkflowDefinition[] = [];
		const seen = new Set<string>();
		const add = (save: WorkflowDefinition | null) => {
			if (!save) return;
			const key = selectionKey(save);
			if (seen.has(key)) return;
			seen.add(key);
			saves.push(save);
		};
		add(latest);
		for (const revision of browser.revisions) add(revision);
		return saves;
	});
	const earlierRevisions = $derived(
		latest === null ? allSaves : allSaves.filter((save) => !sameSave(save, latest)),
	);
	const comparableSaves = $derived(
		selected === null ? allSaves : allSaves.filter((save) => !sameSave(save, selected)),
	);
	let compareTarget = $state.raw<WorkflowDefinition | null>(null);
	const activeCompareTarget = $derived(
		compareTarget !== null &&
			selected !== null &&
			prepared !== null &&
			compareTarget.definitionId === selected.definitionId &&
			!sameSave(compareTarget, selected)
			? compareTarget
			: null,
	);
	let comparison = $state.raw<WorkflowBundle | null>(null);
	let compareStatus = $state<'idle' | 'loading' | 'ready' | 'unavailable'>('idle');
	const compareOlder = $derived(
		activeCompareTarget !== null &&
			selected !== null &&
			activeCompareTarget.revision < selected.revision,
	);
	const comparePrevious = $derived(
		compareStatus === 'ready' && prepared !== null
			? compareOlder
				? comparison
				: prepared.bundle
			: null,
	);
	const compareCurrent = $derived(
		compareStatus === 'ready' && prepared !== null
			? compareOlder
				? prepared.bundle
				: comparison
			: null,
	);
	let historyOpen = $state(false);
	const restoreKey = $derived(
		prepared !== null && selected !== null && latest !== null && isEarlier
			? `${selectionKey(selected)}|${selectionKey(latest)}`
			: null,
	);
	let restoreFor = $state<string | null>(null);
	const restoreOpen = $derived(restoreFor !== null && restoreFor === restoreKey);
	let restoreBundle = $state.raw<WorkflowBundle | null>(null);
	let restoreStatus = $state<'idle' | 'loading' | 'ready' | 'unavailable'>('idle');
	let restoreAttempt = $state(0);
	let activeDefinitionId = untrack(() => browser.selectedDefinitionId);

	$effect(() => {
		const definitionId = browser.selectedDefinitionId;
		if (definitionId === activeDefinitionId) return;
		activeDefinitionId = definitionId;
		historyOpen = false;
		compareTarget = null;
		restoreFor = null;
	});

	$effect(() => {
		const current = prepared;
		const target = activeCompareTarget;
		comparison = null;
		compareStatus = 'idle';
		if (!current || !target) return;
		const controller = new AbortController();
		compareStatus = 'loading';
		void loadPinnedWorkflowBundle(api.bundle, target.bundleDigest, controller.signal)
			.then((bundle) => {
				if (controller.signal.aborted) return;
				comparison = bundle;
				compareStatus = 'ready';
			})
			.catch(() => {
				if (!controller.signal.aborted) compareStatus = 'unavailable';
			});
		return () => controller.abort();
	});

	$effect(() => {
		const open = restoreOpen;
		const head = latest;
		const earlier = prepared;
		const attempt = restoreAttempt;
		restoreBundle = null;
		if (!open || !head || !earlier) {
			restoreStatus = 'idle';
			return;
		}
		const controller = new AbortController();
		restoreStatus = 'loading';
		void loadPinnedWorkflowBundle(api.bundle, head.bundleDigest, controller.signal)
			.then((bundle) => {
				if (controller.signal.aborted || attempt !== restoreAttempt) return;
				restoreBundle = bundle;
				restoreStatus = 'ready';
			})
			.catch(() => {
				if (!controller.signal.aborted && attempt === restoreAttempt) restoreStatus = 'unavailable';
			});
		return () => controller.abort();
	});

	onDestroy(() => browser.clearSelection());

	function selectionKey(definition: WorkflowDefinition): string {
		return `${definition.definitionId}:${definition.revision}:${definition.bundleDigest}`;
	}

	function sameSave(a: WorkflowDefinition, b: WorkflowDefinition): boolean {
		return (
			a.definitionId === b.definitionId &&
			a.revision === b.revision &&
			a.bundleDigest === b.bundleDigest
		);
	}

	function shortDigest(digest: string): string {
		return digest.length > 19 ? `${digest.slice(0, 19)}...` : digest;
	}

	function saveOrderLabel(definition: WorkflowDefinition): string {
		if (latest !== null && sameSave(definition, latest)) return m.workflow_detail_latest_save();
		const count = latest === null ? 1 : Math.max(1, latest.revision - definition.revision);
		return m.workflow_detail_saves_earlier({ count });
	}

	function compareOptionLabel(definition: WorkflowDefinition): string {
		return m.workflow_detail_compare_option({
			order: saveOrderLabel(definition),
			name: definition.name,
			digest: shortDigest(definition.bundleDigest),
		});
	}

	function selectSave(definition: WorkflowDefinition): void {
		if (selected !== null && sameSave(selected, definition)) return;
		if (compareTarget !== null && sameSave(compareTarget, definition)) compareTarget = null;
		restoreFor = null;
		void browser.selectRevision(definition);
	}

	function selectCompare(event: Event & { currentTarget: HTMLSelectElement }): void {
		const key = event.currentTarget.value;
		compareTarget =
			key === '' ? null : (allSaves.find((save) => selectionKey(save) === key) ?? null);
	}

	function compareWithLatest(): void {
		if (latest !== null && (selected === null || !sameSave(latest, selected))) {
			compareTarget = latest;
		}
	}

	function run(): void {
		if (prepared === null || blocked) return;
		onstart(prepared, isEarlier);
	}

	function edit(): void {
		if (prepared === null) return;
		onopendraft(prepared, isEarlier);
	}

	function schedule(): void {
		if (prepared === null || blocked || prepared.program === null) return;
		onconfigureschedule?.(prepared);
	}

	function configurePr(): void {
		if (prepared === null || blocked) return;
		onconfigurepr?.(prepared, isEarlier);
	}

	function openRestore(): void {
		if (restoreKey === null) return;
		restoreFor = restoreKey;
	}

	function retryRestore(): void {
		restoreAttempt += 1;
	}

	function confirmRestore(): void {
		if (prepared === null || latest === null || restoreStatus !== 'ready' || restoreBundle === null)
			return;
		onrestore(prepared, latest);
		restoreFor = null;
	}
</script>

<Dialog.Root
	open
	requestClose={() => {
		if (restoreOpen) restoreFor = null;
		else onclose();
	}}
>
	<Dialog.Content class="max-h-[90dvh] overflow-auto sm:max-w-3xl" data-workflow-definition-details>
		{#if restoreOpen && prepared && selected && latest}
			<Dialog.Header>
				<Dialog.Title>{m.workflow_detail_restore_title()}</Dialog.Title>
				<Dialog.Description>{m.workflow_detail_restore_description()}</Dialog.Description>
			</Dialog.Header>
			<div class="grid min-w-0 gap-3 text-xs" data-workflow-restore-confirm>
				<div class="grid gap-2 sm:grid-cols-2">
					<section
						class="min-w-0 rounded border border-border p-2"
						aria-label={m.workflow_detail_restore_prior()}
						data-workflow-restore-prior
					>
						<h3 class="font-medium">{m.workflow_detail_restore_prior()}</h3>
						<p class="break-words">{selected.name}</p>
						<p class="text-muted-foreground">{saveOrderLabel(selected)}</p>
						<code
							class="block truncate text-[11px] text-muted-foreground"
							title={selected.bundleDigest}
						>
							{shortDigest(selected.bundleDigest)}
							<span class="sr-only">({selected.bundleDigest})</span>
						</code>
					</section>
					<section
						class="min-w-0 rounded border border-border p-2"
						aria-label={m.workflow_detail_restore_current()}
						data-workflow-restore-current
					>
						<h3 class="font-medium">{m.workflow_detail_restore_current()}</h3>
						<p class="break-words">{latest.name}</p>
						<p class="text-muted-foreground">{m.workflow_detail_latest_save()}</p>
						<code
							class="block truncate text-[11px] text-muted-foreground"
							title={latest.bundleDigest}
						>
							{shortDigest(latest.bundleDigest)}
							<span class="sr-only">({latest.bundleDigest})</span>
						</code>
					</section>
				</div>
				{#if restoreStatus === 'loading'}
					<p role="status">{m.workflow_loading()}</p>
				{:else if restoreStatus === 'unavailable'}
					<p role="alert" class="text-destructive">{m.workflow_diff_unavailable()}</p>
					<button
						type="button"
						class="workflow-button"
						onclick={retryRestore}
						data-workflow-restore-retry>{m.workflow_retry()}</button
					>
				{:else if restoreStatus === 'ready' && restoreBundle}
					<WorkflowBundleDiff previous={prepared.bundle} current={restoreBundle} />
				{/if}
			</div>
			<Dialog.Footer>
				<button type="button" class="workflow-button" onclick={() => (restoreFor = null)}
					>{m.workflow_cancel()}</button
				>
				<button
					type="button"
					class="workflow-button workflow-button-primary"
					disabled={restoreStatus !== 'ready' || restoreBundle === null}
					data-workflow-restore-confirm-button
					onclick={confirmRestore}>{m.workflow_detail_restore_confirm()}</button
				>
			</Dialog.Footer>
		{:else}
			<Dialog.Header>
				<Dialog.Title
					>{latest
						? m.workflow_detail_title({ name: latest.name })
						: m.workflow_detail_title_loading()}</Dialog.Title
				>
				<Dialog.Description>{m.workflow_detail_description()}</Dialog.Description>
			</Dialog.Header>
			<div class="grid min-w-0 gap-3 text-xs" data-workflow-detail-content>
				{#if latest}
					<fieldset class="min-w-0 space-y-2" data-workflow-saves>
						<legend class="sr-only">{m.workflow_detail_saves()}</legend>
						<label
							class="flex items-start gap-2 rounded border border-border px-2 py-2 hover:bg-accent"
						>
							<input
								type="radio"
								name="workflow-save-selection"
								value={selectionKey(latest)}
								checked={selected === null || sameSave(selected, latest)}
								onchange={() => selectSave(latest)}
								data-workflow-latest-save={latest.revision}
							/>
							<span class="min-w-0 flex-1">
								<span class="block font-medium">{m.workflow_detail_latest_save()}</span>
								<span class="block break-words">{latest.name}</span>
								<code
									class="block truncate text-[11px] text-muted-foreground"
									title={latest.bundleDigest}
								>
									{shortDigest(latest.bundleDigest)}
									<span class="sr-only">({latest.bundleDigest})</span>
								</code>
							</span>
						</label>
						{#if selected && isEarlier}
							<div
								class="rounded border border-border bg-muted/40 px-2 py-2"
								data-workflow-selected-earlier
							>
								<p class="font-medium">{m.workflow_detail_selected_earlier()}</p>
								<p class="break-words">{selected.name}</p>
								<p class="text-muted-foreground">{saveOrderLabel(selected)}</p>
								<code
									class="block truncate text-[11px] text-muted-foreground"
									title={selected.bundleDigest}
								>
									{shortDigest(selected.bundleDigest)}
									<span class="sr-only">({selected.bundleDigest})</span>
								</code>
								<p class="mt-1 text-muted-foreground">{m.workflow_detail_viewing_earlier()}</p>
							</div>
						{/if}
						<div>
							<button
								type="button"
								class="workflow-button"
								aria-expanded={historyOpen}
								aria-controls={historyId}
								onclick={() => (historyOpen = !historyOpen)}
								data-workflow-history-toggle>{m.workflow_detail_history()}</button
							>
							{#if historyOpen}
								<section
									id={historyId}
									class="mt-2 space-y-2"
									aria-label={m.workflow_detail_history()}
									data-workflow-history
								>
									{#if browser.loadingRevisions && earlierRevisions.length === 0}
										<p role="status">{m.workflow_loading()}</p>
									{:else if earlierRevisions.length === 0}
										<p class="text-muted-foreground">{m.workflow_detail_history_empty()}</p>
									{:else}
										<ul class="space-y-1">
											{#each earlierRevisions as revision (selectionKey(revision))}
												<li>
													<label class="flex items-start gap-2 rounded px-2 py-1.5 hover:bg-accent">
														<input
															type="radio"
															name="workflow-save-selection"
															value={selectionKey(revision)}
															checked={selected !== null && sameSave(selected, revision)}
															onchange={() => selectSave(revision)}
															data-workflow-revision={revision.revision}
															data-workflow-save={selectionKey(revision)}
														/>
														<span class="min-w-0 flex-1">
															<span class="block break-words">{revision.name}</span>
															<span class="block text-muted-foreground"
																>{saveOrderLabel(revision)}</span
															>
															<code
																class="block truncate text-[11px] text-muted-foreground"
																title={revision.bundleDigest}
															>
																{shortDigest(revision.bundleDigest)}
																<span class="sr-only">({revision.bundleDigest})</span>
															</code>
														</span>
													</label>
												</li>
											{/each}
										</ul>
									{/if}
									{#if browser.revisionsCursor}
										<button
											type="button"
											class="workflow-button"
											disabled={browser.loadingRevisions}
											onclick={() => void browser.loadMoreRevisions()}
											data-workflow-history-more>{m.workflow_load_more()}</button
										>
									{/if}
								</section>
							{/if}
						</div>
					</fieldset>
					{#if comparableSaves.length > 0}
						<section
							class="space-y-2"
							aria-label={m.workflow_detail_compare()}
							data-workflow-compare
						>
							<div class="flex flex-wrap items-center gap-2">
								<label class="flex flex-wrap items-center gap-2">
									<span>{m.workflow_detail_compare_with()}</span>
									<select
										class="workflow-input text-base"
										value={activeCompareTarget ? selectionKey(activeCompareTarget) : ''}
										onchange={selectCompare}
										data-workflow-compare-select
									>
										<option value="">{m.workflow_detail_compare_none()}</option>
										{#each comparableSaves as revision (selectionKey(revision))}
											<option value={selectionKey(revision)}>{compareOptionLabel(revision)}</option>
										{/each}
									</select>
								</label>
								{#if isEarlier && latest}
									<button
										type="button"
										class="workflow-button"
										onclick={compareWithLatest}
										data-workflow-compare-latest>{m.workflow_detail_compare_latest()}</button
									>
								{/if}
							</div>
							{#if activeCompareTarget && prepared}
								<div data-workflow-compare-result>
									{#if compareStatus === 'loading'}
										<p role="status">{m.workflow_loading()}</p>
									{:else if compareStatus === 'unavailable'}
										<p role="alert" class="text-destructive">{m.workflow_diff_unavailable()}</p>
									{:else if compareStatus === 'ready' && comparePrevious && compareCurrent}
										<WorkflowBundleDiff previous={comparePrevious} current={compareCurrent} />
									{/if}
								</div>
							{/if}
						</section>
					{/if}
				{:else if !browser.error}
					<p role="status">{m.workflow_loading()}</p>
				{/if}
				<p class="text-xs" role="status" data-workflow-revision-status>
					{#if browser.loadingRevisions || browser.preparing}
						{m.workflow_loading()}
					{:else if browser.error}
						<span class="text-destructive">{browser.error}</span>
					{:else if blocked}
						<span class="text-destructive">{m.workflow_detail_invalid()}</span>
					{:else if prepared}
						{m.workflow_detail_ready({ name: prepared.revision.name })}
					{/if}
				</p>
			</div>
			<Dialog.Footer>
				<button type="button" class="workflow-button" onclick={onclose} data-workflow-detail-close
					>{m.workflow_detail_close()}</button
				>
				<button
					type="button"
					class="workflow-button"
					disabled={prepared === null}
					data-workflow-open-draft
					onclick={edit}
				>
					{isEarlier ? m.workflow_detail_edit_copy() : m.workflow_detail_edit_latest()}
				</button>
				{#if isEarlier}
					<button
						type="button"
						class="workflow-button"
						disabled={prepared === null || latest === null}
						data-workflow-restore-save
						onclick={openRestore}>{m.workflow_detail_restore()}</button
					>
				{/if}
				{#if onconfigurepr}
					<button
						type="button"
						class="workflow-button"
						disabled={prepared === null || blocked}
						data-workflow-configure-pr
						onclick={configurePr}>{m.workflow_detail_pr_trigger()}</button
					>
				{/if}
				{#if onconfigureschedule}
					<button
						type="button"
						class="workflow-button"
						disabled={prepared === null || prepared.program === null || blocked}
						data-workflow-configure-schedule
						onclick={schedule}>{m.workflow_detail_schedule()}</button
					>
				{/if}
				<button
					type="button"
					class="workflow-button workflow-button-primary"
					disabled={prepared === null || blocked}
					data-workflow-start-saved
					onclick={run}
				>
					{prepared === null
						? m.workflow_detail_run()
						: isEarlier
							? m.workflow_detail_run_earlier()
							: m.workflow_detail_run_latest()}
				</button>
			</Dialog.Footer>
		{/if}
	</Dialog.Content>
</Dialog.Root>
