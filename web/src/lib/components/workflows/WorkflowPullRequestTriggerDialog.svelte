<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { PullRequestConnection } from '$shared/pull-request-browser';
	import type { WorkflowRun } from '$shared/workflow-types';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import { getWorkflowWorkspace } from '$lib/context';
	import { compatiblePullRequestInputs } from '$lib/workflows/triggers/workflow-pr-inputs.js';
	import * as m from '$lib/paraglide/messages.js';
	import { WorkflowPullRequestTriggerDialogState } from './workflow-pull-request-trigger-dialog-state.svelte.js';
	import WorkflowBundleDiff from './WorkflowBundleDiff.svelte';
	import WorkflowPreviewSummary from './WorkflowPreviewSummary.svelte';
	import WorkflowTargetFields from './WorkflowTargetFields.svelte';
	import WorkflowSavedLaunch from './WorkflowSavedLaunch.svelte';

	let {
		prepared,
		earlier = false,
		connections,
		onconnectionchanged,
		onstarted,
		onclose,
	}: {
		prepared: WorkflowPreparedRevision;
		earlier?: boolean;
		connections: readonly PullRequestConnection[];
		onconnectionchanged?: (connection: PullRequestConnection) => void;
		onstarted?: (run: WorkflowRun) => void;
		onclose: () => void;
	} = $props();
	const workflows = getWorkflowWorkspace();
	const dialog = new WorkflowPullRequestTriggerDialogState({
		get prepared() {
			return prepared;
		},
		get connections() {
			return connections;
		},
		get onconnectionchanged() {
			return onconnectionchanged;
		},
		get saveHeads() {
			return workflows.saveHeads;
		},
	});
	onDestroy(() => dialog.dispose());

	$effect(() => {
		const definitionIds = [
			dialog.trigger?.config.definitionId,
			dialog.reviewReady?.target.revision.definitionId,
		].filter((id): id is string => Boolean(id));
		const heads = dialog.saveHeads;
		if (definitionIds.length === 0) return;
		const releases: (() => void)[] = [];
		untrack(() => {
			for (const definitionId of new Set(definitionIds)) releases.push(heads.observe(definitionId));
		});
		return () =>
			untrack(() => {
				for (const release of releases) release();
			});
	});

	$effect(() => {
		const active = dialog.reviewReady;
		if (!active || dialog.reviewHead !== 'changed') return;
		untrack(() => dialog.reloadReviewAfterHeadChange(active));
	});

	$effect(() => {
		if (!dialog.reviewReady || dialog.reviewHead !== 'missing') return;
		untrack(() => {
			dialog.invalidate();
		});
	});

	$effect(() => {
		const key = dialog.triggerIdentityKey;
		untrack(() => dialog.applyTriggerKey(key));
	});

	$effect(() => {
		const id = dialog.connectionId;
		const selected = dialog.connection;
		const legacy = selected?.legacyReview ?? false;
		const generation = dialog.reload;
		const handoverUnknown = dialog.handoverUnknown;
		const controller = new AbortController();
		dialog.beginTriggerLoad({
			id,
			selected,
			legacy,
			generation,
			handoverUnknown,
			signal: controller.signal,
		});
		return () => {
			controller.abort();
			dialog.preview.invalidate();
		};
	});
</script>

{#if dialog.once && onstarted}
	<WorkflowSavedLaunch
		{prepared}
		once={dialog.once}
		{earlier}
		{onstarted}
		onclose={() => (dialog.once = undefined)}
	/>
{:else}
	<Dialog.Root
		open
		requestClose={() => {
			if (!dialog.pending) onclose();
		}}
	>
		<Dialog.Content class="max-h-[90dvh] overflow-auto sm:max-w-3xl" data-workflow-pr-trigger>
			<Dialog.Header>
				<Dialog.Title
					>{m.workflow_trigger_review_pr_trigger_title({ name: dialog.displayName })}</Dialog.Title
				>
				<Dialog.Description>{m.workflow_pr_trigger_description()}</Dialog.Description>
			</Dialog.Header>
			<div class="grid gap-3 text-xs">
				<label class="block"
					><span>{m.workflow_pr_trigger_repository()}</span>
					<select
						class="workflow-input text-base mt-1 block w-full"
						value={dialog.connectionId}
						disabled={dialog.pending || dialog.unknown || dialog.handoverUnknown}
						onchange={(event) => dialog.selectConnection(event.currentTarget.value)}
					>
						{#each connections as item (item.id)}<option value={item.id}
								>{item.repository.host}/{item.repository.nameWithOwner} · {item.executorId}</option
							>{/each}
					</select>
				</label>
				{#if !dialog.connection}
					<p role="status">{m.workflow_pr_trigger_no_connections()}</p>
				{:else if dialog.connection.viewerLogin && dialog.connection.viewerLogin.trim()}
					<p>{m.workflow_pr_trigger_viewer({ login: dialog.connection.viewerLogin })}</p>
				{/if}
				{#if dialog.connection && dialog.connection.scan.status !== 'ok'}<p role="status">
						{m.workflow_pr_trigger_scan_required()}
					</p>{/if}
				{#if dialog.connection?.legacyReview && onconnectionchanged}
					<p>{m.workflow_pr_handover_description()}</p>
					{#if !dialog.hasViewer}
						<p role="status">{m.workflow_pr_handover_sign_in()}</p>
					{:else if !dialog.handoverUnknown}
						<label class="flex items-start gap-2"
							><input
								type="checkbox"
								checked={dialog.canHandover}
								disabled={dialog.pending}
								onchange={(event) => {
									dialog.confirmedHandover = event.currentTarget.checked
										? dialog.handoverConnection
										: null;
								}}
							/>{m.workflow_pr_handover_confirm()}</label
						>
					{/if}
				{/if}
				{#if dialog.trigger && dialog.loadedFor === dialog.connectionId}
					<p role="status" data-workflow-pr-trigger-status>
						{dialog.triggerStatus} · {m.workflow_pr_trigger_remaining({
							count: dialog.trigger.remainingFirings,
						})}
					</p>
					{#if dialog.saveStatus === 'checking'}
						<p role="status" class="text-muted-foreground" data-workflow-pr-save-status="checking">
							{m.workflow_trigger_review_pr_checking_save()}
						</p>
					{:else if dialog.saveStatus === 'unavailable'}
						<div
							class="flex flex-wrap items-center gap-2"
							data-workflow-pr-save-status="unavailable"
						>
							<p role="status">{m.workflow_trigger_review_pr_save_unavailable()}</p>
							<button
								type="button"
								class="workflow-button"
								disabled={dialog.pending || dialog.unknown}
								onclick={() => dialog.checkSave()}
								>{m.workflow_trigger_review_pr_check_save()}</button
							>
						</div>
					{/if}
					{#if dialog.trigger.pendingClaim}<p role="status">
							{m.workflow_pr_trigger_pending_claim()}
						</p>{/if}
					{#if dialog.trigger.enabled}<p role="status">
							{m.workflow_pr_trigger_pause_to_replace()}
						</p>{/if}
					{#if dialog.needsReview && !dialog.review}
						<div
							class="flex flex-wrap items-center gap-2"
							data-workflow-pr-save-review
							data-workflow-pr-save-state={dialog.saveStatus}
						>
							<p role="status">{dialog.reviewLabel}</p>
							<button
								type="button"
								class="workflow-button"
								disabled={dialog.pending || dialog.unknown || dialog.trigger.enabled}
								data-workflow-pr-review-start
								onclick={() => dialog.startReview()}>{dialog.reviewActionLabel}</button
							>
						</div>
					{/if}
				{/if}
				{#if dialog.review}
					{@const currentReview = dialog.review}
					<section
						class="grid gap-2 rounded border border-border p-2"
						aria-label={m.workflow_trigger_review_pr_title()}
						data-workflow-pr-review
						data-workflow-pr-review-phase={currentReview.phase}
					>
						{#if currentReview.phase === 'loading'}
							<p role="status">{m.workflow_trigger_review_pr_loading()}</p>
						{:else if currentReview.phase === 'error'}
							<p role="alert" class="text-destructive">{currentReview.message}</p>
							<div>
								<button
									type="button"
									class="workflow-button"
									disabled={dialog.pending || dialog.unknown}
									onclick={() => dialog.retryReview()}>{m.workflow_refresh()}</button
								>
							</div>
						{:else}
							{@const active = currentReview}
							{#if dialog.reviewHead === 'checking'}
								<p
									role="status"
									class="text-muted-foreground"
									data-workflow-pr-review-head="checking"
								>
									{m.workflow_trigger_review_pr_checking_save()}
								</p>
							{:else if dialog.reviewHead === 'missing'}
								<div
									class="flex flex-wrap items-center gap-2"
									data-workflow-pr-review-head="missing"
								>
									<p role="alert" class="text-destructive">
										{m.workflow_trigger_review_pr_save_unavailable()}
									</p>
									<button
										type="button"
										class="workflow-button"
										disabled={dialog.pending || dialog.unknown}
										data-workflow-pr-review-check-save
										onclick={() => dialog.recheckReviewHead()}
										>{m.workflow_trigger_review_pr_check_save()}</button
									>
								</div>
							{/if}
							<h3 class="font-medium">{m.workflow_trigger_review_pr_title()}</h3>
							<p>{m.workflow_trigger_review_pr_description()}</p>
							{#if active.notice}<p role="status" data-workflow-pr-review-notice>
									{active.notice}
								</p>{/if}
							{#if active.oldBundleUnavailable}
								<p role="status" data-workflow-pr-review-source-unavailable>
									{m.workflow_trigger_review_pr_source_unavailable()}
								</p>
							{:else if active.oldBundle}
								<WorkflowBundleDiff previous={active.oldBundle} current={active.target.bundle} />
							{:else}
								<p role="status" data-workflow-pr-review-source-unavailable>
									{m.workflow_trigger_review_pr_source_unavailable()}
								</p>
							{/if}
							<section
								class="min-w-0 space-y-1"
								aria-label={m.workflow_trigger_review_pr_input_changes()}
							>
								<h4 class="font-medium">{m.workflow_trigger_review_pr_input_changes()}</h4>
								{#if dialog.mappingChanges.length === 0}
									<p class="text-muted-foreground">
										{m.workflow_trigger_review_pr_no_input_changes()}
									</p>
								{:else}
									<div class="overflow-auto">
										<table class="w-full border-collapse text-left">
											<caption class="sr-only"
												>{m.workflow_trigger_review_pr_input_changes()}</caption
											>
											<thead>
												<tr class="border-b border-border text-muted-foreground">
													<th class="py-1 pr-2 font-medium"
														>{m.workflow_trigger_review_pr_field()}</th
													>
													<th class="py-1 pr-2 font-medium"
														>{m.workflow_trigger_review_pr_before()}</th
													>
													<th class="py-1 font-medium">{m.workflow_trigger_review_pr_after()}</th>
												</tr>
											</thead>
											<tbody>
												{#each dialog.mappingChanges as row (row.field)}
													<tr
														class="border-b border-border align-top"
														data-workflow-pr-review-input={row.field}
													>
														<th scope="row" class="py-1 pr-2 font-medium break-all">{row.field}</th>
														<td class="py-1 pr-2 break-all">{row.before}</td>
														<td class="py-1 break-all">{row.after}</td>
													</tr>
												{/each}
											</tbody>
										</table>
									</div>
								{/if}
							</section>
							<section
								class="min-w-0 space-y-1"
								aria-label={m.workflow_trigger_review_pr_changes()}
							>
								<h4 class="font-medium">{m.workflow_trigger_review_pr_changes()}</h4>
								<div class="overflow-auto">
									<table class="w-full border-collapse text-left">
										<caption class="sr-only">{m.workflow_trigger_review_pr_changes()}</caption>
										<thead>
											<tr class="border-b border-border text-muted-foreground">
												<th class="py-1 pr-2 font-medium"
													>{m.workflow_trigger_review_pr_setting()}</th
												>
												<th class="py-1 pr-2 font-medium"
													>{m.workflow_trigger_review_pr_before()}</th
												>
												<th class="py-1 font-medium">{m.workflow_trigger_review_pr_after()}</th>
											</tr>
										</thead>
										<tbody>
											{#each dialog.reviewChanges as row (row.label)}
												<tr
													class="border-b border-border align-top"
													data-workflow-pr-review-row={row.label}
												>
													<th scope="row" class="py-1 pr-2 font-medium">{row.label}</th>
													<td class="py-1 pr-2 break-words">{row.before}</td>
													<td class="py-1 break-words">{row.after}</td>
												</tr>
											{/each}
										</tbody>
									</table>
								</div>
								<p class="text-muted-foreground">{m.workflow_trigger_review_pr_allowance_note()}</p>
								{#if dialog.proposal.postToGithub}<p>
										{m.workflow_trigger_review_pr_posting_note()}
									</p>{/if}
								<p class="text-muted-foreground">{m.workflow_trigger_review_pr_preview_note()}</p>
							</section>
							{#if active.target.program === null || active.target.diagnostics.some((diagnostic) => diagnostic.severity === 'error')}
								<p role="status" class="text-destructive">
									{m.workflow_trigger_review_pr_save_invalid()}
								</p>
							{/if}
						{/if}
					</section>
				{/if}
				{#if dialog.reviewReady}
					<h3 class="font-medium">{m.workflow_trigger_review_pr_proposed()}</h3>
				{/if}
				{#if dialog.target && !dialog.connection?.legacyReview}
					{@const target = dialog.target}
					<WorkflowTargetFields
						{target}
						maxLaunches={dialog.proposal.maxLaunches}
						fixedCheckout
						disabled={dialog.formDisabled}
						ontarget={(value) => dialog.selectTarget(value)}
						onbudget={(value) => {
							dialog.proposal.maxLaunches = value;
							dialog.invalidate();
						}}
					/>
					<fieldset
						disabled={dialog.formDisabled}
						class="grid gap-2 sm:grid-cols-2"
						oninput={() => dialog.invalidate()}
						onchange={() => dialog.invalidate()}
					>
						<label
							><input type="checkbox" bind:checked={dialog.proposal.skipDrafts} />
							{m.workflow_pr_trigger_skip_drafts()}</label
						>
						<label
							><input type="checkbox" bind:checked={dialog.proposal.trustedAuthorsOnly} />
							{m.workflow_pr_trigger_trusted()}</label
						>
						<label
							><input type="checkbox" bind:checked={dialog.proposal.onlyWhenReviewRequested} />
							{m.workflow_pr_trigger_requested()}</label
						>
						<label
							><input
								type="checkbox"
								bind:checked={dialog.proposal.postToGithub}
								data-workflow-pr-post-option
							/>
							{m.workflow_pr_trigger_post_option()}</label
						>
						<label class="block"
							><span>{m.workflow_pr_trigger_debounce()}</span><input
								class="workflow-input text-base mt-1 w-full"
								type="number"
								min="0"
								max="120"
								bind:value={dialog.proposal.debounceMinutes}
							/></label
						>
						<label class="block"
							><span>{m.workflow_pr_trigger_daily()}</span><input
								class="workflow-input text-base mt-1 w-full"
								type="number"
								min="1"
								max="100"
								bind:value={dialog.proposal.dailyLimit}
							/></label
						>
						<label class="block"
							><span>{m.workflow_trigger_max_firings()}</span><input
								class="workflow-input text-base mt-1 w-full"
								type="number"
								min="1"
								max="1000"
								bind:value={dialog.proposal.maxFirings}
							/></label
						>
						{#each Object.entries(dialog.schema) as [field, type] (field)}
							<div class="min-w-0">
								<label class="block"
									><span>{m.workflow_pr_trigger_map_input({ field })}</span>
									<select
										class="workflow-input text-base mt-1 w-full"
										bind:value={dialog.proposal.mapping[field]}
									>
										<option value={undefined}>{m.workflow_pr_trigger_fixed_input()}</option>
										{#each compatiblePullRequestInputs(type) as event (event)}<option value={event}
												>{event}</option
											>{/each}
									</select>
								</label>
								{#if !dialog.proposal.mapping[field]}<label class="block"
										><span>{m.workflow_fixture_field({ name: field, type })}</span><input
											class="workflow-input text-base mt-1 w-full"
											bind:value={dialog.proposal.fixed[field]}
										/></label
									>{/if}
							</div>
						{/each}
					</fieldset>
					{#if !dialog.inputs.ok}<p role="status">
							{m.workflow_launch_inputs_invalid({ field: dialog.inputs.field })}
						</p>{/if}
				{/if}
				{#if onstarted && dialog.connection && !dialog.connection.legacyReview && !dialog.review}
					<div class="flex flex-wrap items-end gap-2 border-t border-border pt-3">
						<button
							type="button"
							class="workflow-button"
							disabled={dialog.loadingPulls || dialog.pending || dialog.unknown}
							onclick={() => void dialog.loadPulls()}>{m.workflow_pr_run_once_load()}</button
						>
						{#if dialog.loadingPulls}<span role="status">{m.workflow_loading()}</span>{/if}
						{#if dialog.pulls?.length}
							<label class="min-w-0 flex-1"
								><span>{m.workflow_pr_run_once_pull()}</span><select
									class="workflow-input text-base mt-1 block w-full"
									value={dialog.selectedPull}
									onchange={(event) => {
										dialog.selectedPull = event.currentTarget.value;
									}}
								>
									<option value="" disabled>{m.workflow_pr_run_once_choose()}</option>
									{#each dialog.pulls as pull (pull.number)}<option value={String(pull.number)}
											>#{pull.number} · {pull.title} · {pull.headRefOid.slice(0, 12)}</option
										>{/each}
								</select></label
							>
							<button
								type="button"
								class="workflow-button"
								disabled={!dialog.selectedPull ||
									!dialog.manualTarget ||
									dialog.pending ||
									dialog.unknown}
								onclick={() => dialog.prepareOnce()}>{m.workflow_pr_run_once()}</button
							>
						{:else if dialog.pulls}<span role="status">{m.workflow_pr_run_once_empty()}</span>{/if}
					</div>
				{/if}
				{#if dialog.preview.result}
					<WorkflowPreviewSummary preview={dialog.preview.result.preview} />
					<ul class="max-h-36 overflow-auto" data-workflow-pr-trigger-matches>
						{#each dialog.preview.result.pulls as pull (pull.number)}
							<li>
								#{pull.number} · {pull.observedHead.slice(0, 12)} · {pull.exclusion
									? dialog.exclusionLabel[pull.exclusion]()
									: m.workflow_pr_trigger_match()}
							</li>
						{/each}
					</ul>
					<label class="flex items-start gap-2"
						><input
							type="checkbox"
							checked={dialog.preview.confirmed}
							disabled={dialog.pending || dialog.unknown}
							onchange={(event) => dialog.preview.confirm(event.currentTarget.checked)}
						/>{m.workflow_pr_trigger_confirm()}</label
					>
					{#if dialog.proposal.postToGithub}
						{#if dialog.preview.result.postingActor}
							{@const actor = dialog.preview.result.postingActor}
							<p>{m.workflow_pr_post_actor({ login: actor.login, id: actor.id })}</p>
							<label class="flex items-start gap-2"
								><input
									type="checkbox"
									bind:checked={dialog.proposal.confirmPosting}
									disabled={dialog.pending || dialog.unknown}
									data-workflow-pr-post-consent
								/>{m.workflow_pr_post_consider()}</label
							>
						{:else}
							<p role="status">{m.workflow_pr_post_actor_missing()}</p>
						{/if}
					{/if}
				{/if}
				{#if dialog.loadingError || dialog.actionError || dialog.preview.error}<p
						role="alert"
						class="text-destructive"
					>
						{dialog.loadingError ?? dialog.actionError ?? dialog.preview.error}
					</p>{/if}
			</div>
			<Dialog.Footer>
				<button type="button" class="workflow-button" disabled={dialog.pending} onclick={onclose}
					>{m.workflow_cancel()}</button
				>
				{#if dialog.handoverUnknown || (dialog.handoverConnection && onconnectionchanged && !dialog.hasViewer)}
					<button
						type="button"
						class="workflow-button"
						disabled={dialog.pending}
						onclick={() => void dialog.handoverOrRefresh('refresh')}>{m.workflow_refresh()}</button
					>
				{:else if dialog.connection?.legacyReview && onconnectionchanged}
					<button
						type="button"
						class="workflow-button"
						disabled={!dialog.canHandover}
						onclick={() => void dialog.handoverOrRefresh('handover')}
						>{m.workflow_pr_handover_action()}</button
					>
				{/if}
				{#if dialog.loadingError || dialog.unknown || dialog.recoveryRequired}<button
						type="button"
						class="workflow-button"
						onclick={() => dialog.refreshTrigger()}>{m.workflow_refresh()}</button
					>{/if}
				{#if dialog.trigger?.enabled}<button
						type="button"
						class="workflow-button"
						disabled={dialog.pending || dialog.unknown}
						onclick={() => void dialog.changeTrigger('pause')}
						>{m.workflow_pr_trigger_pause()}</button
					>{/if}
				<button
					type="button"
					class="workflow-button"
					disabled={!dialog.config ||
						dialog.pending ||
						dialog.unknown ||
						dialog.preview.loading ||
						dialog.previewChecking}
					data-workflow-pr-trigger-preview
					onclick={() => void dialog.previewProposal()}>{m.workflow_launch_preview()}</button
				>
				<button
					type="button"
					class="workflow-button workflow-button-primary"
					disabled={!dialog.canEnable || dialog.pending || dialog.unknown}
					data-workflow-pr-trigger-enable
					onclick={() => void dialog.changeTrigger('enable')}
					>{m.workflow_pr_trigger_enable()}</button
				>
			</Dialog.Footer>
		</Dialog.Content>
	</Dialog.Root>
{/if}
