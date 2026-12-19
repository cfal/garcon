<script lang="ts">
	import { untrack, type Snippet } from 'svelte';
	import { Button } from '$lib/components/ui/button';
	import type {
		EffectiveScriptPolicy,
		ScriptPermissionKey,
		ScriptPermissions,
		ScriptRuleOverride,
		WorkspaceScriptPolicySnapshot,
	} from '$shared/script-permissions';
	import { SCRIPT_PERMISSION_KEYS } from '$shared/script-permissions';
	import * as m from '$lib/paraglide/messages.js';
	import PermissionEditor from './PermissionEditor.svelte';
	import PermissionDialog from './PermissionDialog.svelte';
	import { scriptProfileName } from './script-profile-names';
	import {
		patchScriptRules,
		scriptPermissionGroups,
		scriptPermissionModeLabel,
		scriptPermissionModes,
		scriptPermissionRuleLabel,
		scriptPermissionValueLabel,
		stageScriptProfile,
		type ScriptMode,
	} from './script-permission-editor';
	import {
		emptyStaleResolutions,
		reviewStaleChatPolicy,
		type ScriptPolicyBaseline,
		type ScriptPolicyConstraint,
		type StaleChatPolicyResolutions,
		type StaleChoiceResolution,
	} from './stale-chat-policy-review';

	let {
		saved,
		effective,
		policyRevision,
		policyIdentity = '',
		catalog,
		catalogError,
		catalogLoading = false,
		chatTitle,
		approvals,
		unavailable = false,
		loadError,
		onRefresh,
		onRefreshCatalog,
		onReviewRule,
		onSave,
		onClose,
		getFocusReturnTarget,
	}: {
		saved?: ScriptPermissions;
		effective?: EffectiveScriptPolicy;
		policyRevision?: string;
		policyIdentity?: string;
		catalog?: WorkspaceScriptPolicySnapshot;
		catalogError?: string | null;
		catalogLoading?: boolean;
		chatTitle: string;
		approvals?: Snippet<[saving: boolean]>;
		unavailable?: boolean;
		loadError?: string | null;
		onRefresh?: () => void;
		onRefreshCatalog?: () => void;
		onReviewRule?: (rule: ScriptPermissionKey) => void;
		onSave: (policy: ScriptPermissions, signal: AbortSignal, revision?: string) => Promise<void>;
		onClose: () => void;
		getFocusReturnTarget: () => HTMLElement | null;
	} = $props();

	type ScriptDraft = {
		mode: ScriptMode;
		rules: ScriptPermissions['rules'];
		revision?: string;
		applied?: { name: string; skipped: readonly ScriptPermissionKey[] };
		identity: string;
		base: ScriptPolicyBaseline;
	};

	let draft = $state.raw<ScriptDraft>();
	let previewProfileId = $state<string | null>(null);
	let confirmedPreview = $state.raw<{ identity: string; revision?: string; key: string } | null>(null);
	let resolutionState = $state.raw<{
		identity: string;
		revision?: string;
		mode?: StaleChoiceResolution;
		rules: Partial<Record<ScriptPermissionKey, StaleChoiceResolution>>;
	}>();
	let confirmedStaleWidening = $state.raw<{ identity: string; signature: string } | null>(null);
	let draftEpoch = $state(0);
	let navigationNotice = $state<string | null>(null);
	let identity = $state<string | null>(null);
	const id = $props.id();

	const activeDraft = $derived(draft && draft.identity === policyIdentity ? draft : undefined);
	const mode = $derived(activeDraft?.mode ?? saved?.mode);
	const rules = $derived(activeDraft ? activeDraft.rules : saved?.rules);
	const groups = $derived(mode && effective ? scriptPermissionGroups(mode, rules, effective, !!activeDraft) : []);
	const baselineGroups = $derived(
		effective
			? scriptPermissionGroups(
					'custom',
					saved?.mode === 'custom' ? saved.rules : undefined,
					effective,
					false,
				)
			: [],
	);
	const stale = $derived(activeDraft !== undefined && activeDraft.revision !== policyRevision);
	const profiles = $derived(catalog ? [...catalog.builtInProfiles, ...catalog.profiles] : []);
	const previewProfile = $derived(
		previewProfileId ? profiles.find((profile) => profile.id === previewProfileId) : undefined,
	);
	const preview = $derived(
		previewProfile && mode && effective ? stageScriptProfile(mode, rules, effective, previewProfile) : undefined,
	);
	const previewKey = $derived(
		previewProfile && preview
			? [
					previewProfile.id,
					preview.changes.map((change) => `${change.key}:${change.from}:${change.to}`).join(','),
					preview.skipped.join(','),
				].join('|')
			: '',
	);
	const widenConfirmed = $derived(
		confirmedPreview !== null &&
		confirmedPreview.identity === policyIdentity &&
		confirmedPreview.revision === policyRevision &&
		confirmedPreview.key === previewKey,
	);
	const resolutions: StaleChatPolicyResolutions = $derived(
		resolutionState && resolutionState.identity === policyIdentity &&
			resolutionState.revision === policyRevision
			? resolutionState
			: emptyStaleResolutions(),
	);
	const review = $derived(
		stale && activeDraft && saved && effective
			? reviewStaleChatPolicy(
					activeDraft,
					activeDraft.base,
					{ saved, effective, policyRevision },
					resolutions,
				)
			: undefined,
	);
	const reviewWidenConfirmed = $derived(
		confirmedStaleWidening !== null &&
		confirmedStaleWidening.identity === policyIdentity &&
		confirmedStaleWidening.signature === review?.signature,
	);
	const executorRules = $derived(
		onReviewRule && effective
			? SCRIPT_PERMISSION_KEYS.filter((key) => effective[key].constraint === 'executor-limit')
			: [],
	);

	$effect(() => {
		const next = policyIdentity;
		untrack(() => {
			if (identity === next) return;
			const previous = identity;
			identity = next;
			if (previous === null) return;
			draft = undefined;
			resolutionState = undefined;
			confirmedPreview = null;
			confirmedStaleWidening = null;
			previewProfileId = null;
			draftEpoch += 1;
			navigationNotice = null;
		});
	});

	function copyPolicy(policy: ScriptPermissions): ScriptPermissions {
		return policy.mode === 'custom'
			? { mode: 'custom', rules: { ...policy.rules } }
			: { mode: policy.mode };
	}

	function baselineForDraft(): ScriptPolicyBaseline | undefined {
		if (!effective) return undefined;
		return {
			saved: copyPolicy(saved ?? { mode: 'global' }),
			effective,
			...(policyRevision !== undefined ? { revision: policyRevision } : {}),
		};
	}

	function sameRules(
		left: ScriptPermissions['rules'],
		right: ScriptPermissions['rules'],
	): boolean {
		const leftKeys = left ? Object.keys(left) : [];
		const rightKeys = right ? Object.keys(right) : [];
		return leftKeys.length === rightKeys.length &&
			leftKeys.every((key) => left?.[key as ScriptPermissionKey] === right?.[key as ScriptPermissionKey]);
	}

	function stageRules(
		next: NonNullable<ScriptPermissions['rules']>,
		applied?: ScriptDraft['applied'],
	): void {
		const existing = activeDraft;
		const base = existing?.base ?? baselineForDraft();
		if (!base) return;
		draft = {
			mode: 'custom',
			rules: next,
			revision: existing ? existing.revision : policyRevision,
			applied,
			identity: policyIdentity,
			base,
		};
		navigationNotice = null;
	}

	function changeMode(value: ScriptMode): void {
		const existing = activeDraft;
		const base = existing?.base ?? baselineForDraft();
		if (!base) return;
		draft = {
			mode: value,
			rules,
			revision: existing ? existing.revision : policyRevision,
			applied: value === 'custom' && existing?.mode === 'custom' ? existing.applied : undefined,
			identity: policyIdentity,
			base,
		};
		draftEpoch += 1;
		confirmedPreview = null;
		navigationNotice = null;
	}

	function patchRules(patch: Partial<Record<ScriptPermissionKey, ScriptRuleOverride>>): void {
		if (mode !== 'custom' || !effective || stale) return;
		const next = patchScriptRules(rules, patch, (key) => !!effective[key].constraint);
		if (sameRules(next, rules)) return;
		const applied = activeDraft?.applied;
		const skipped = applied?.skipped.filter((key) => next[key] === rules?.[key]);
		stageRules(next, applied && skipped?.length ? { name: applied.name, skipped } : undefined);
	}

	function changeRule(key: ScriptPermissionKey, choice: ScriptRuleOverride): void {
		patchRules({ [key]: choice });
	}

	function selectProfile(profileId: string): void {
		previewProfileId = previewProfileId === profileId ? null : profileId;
		confirmedPreview = null;
	}

	function applyProfile(): void {
		if (!previewProfile || !preview || !mode || !effective || unavailable || stale) return;
		if (preview.widening && !widenConfirmed) return;
		stageRules(preview.rules, {
			name: scriptProfileName(previewProfile),
			skipped: preview.skipped,
		});
		draftEpoch += 1;
		previewProfileId = null;
		confirmedPreview = null;
	}

	function resolveRule(key: ScriptPermissionKey, choice: StaleChoiceResolution): void {
		resolutionState = {
			identity: policyIdentity,
			revision: policyRevision,
			...(resolutions.mode ? { mode: resolutions.mode } : {}),
			rules: { ...resolutions.rules, [key]: choice },
		};
	}

	function resolveMode(choice: StaleChoiceResolution): void {
		resolutionState = {
			identity: policyIdentity,
			revision: policyRevision,
			mode: choice,
			rules: { ...resolutions.rules },
		};
	}

	function retainDraft(): void {
		const currentReview = review;
		const existing = activeDraft;
		if (!currentReview || !existing || !saved || !effective || unavailable || currentReview.unresolved) return;
		if (currentReview.widening.length && !reviewWidenConfirmed) return;
		draft = {
			mode: currentReview.rebased.mode,
			rules: currentReview.rebased.rules,
			revision: policyRevision,
			applied: currentReview.rebased.mode === 'custom' ? existing.applied : undefined,
			identity: policyIdentity,
			base: {
				saved: copyPolicy(saved),
				effective,
				...(policyRevision !== undefined ? { revision: policyRevision } : {}),
			},
		};
		draftEpoch += 1;
		previewProfileId = null;
		confirmedPreview = null;
		resolutionState = undefined;
		confirmedStaleWidening = null;
		navigationNotice = null;
	}

	function constraintReason(constraint: ScriptPolicyConstraint): string {
		switch (constraint) {
			case 'workspace-disabled': return m.script_permissions_workspace_disabled();
			case 'executor-limit': return m.script_permissions_executor_limit();
			case 'turn-profile': return m.script_permissions_turn_profile();
		}
	}

	function choiceLabel(choice: ScriptRuleOverride): string {
		return choice === 'global' ? m.permission_profile_stale_chat_inherit() : scriptPermissionValueLabel(choice);
	}

	function reviewRule(rule: ScriptPermissionKey): void {
		if (!onReviewRule || unavailable || stale) return;
		if (activeDraft) {
			navigationNotice = m.permission_profile_chat_review_draft();
			return;
		}
		navigationNotice = null;
		onReviewRule(rule);
	}

	async function save(signal: AbortSignal): Promise<void> {
		if (!mode || unavailable || stale) throw new Error(m.script_permissions_policy_unavailable());
		await onSave(
			mode === 'custom' ? { mode, rules: { ...rules } } : { mode },
			signal,
			activeDraft ? activeDraft.revision : policyRevision,
		);
	}
</script>

<PermissionDialog
	title={m.script_permissions_title()}
	description={chatTitle}
	onSave={save}
	{onClose}
	{getFocusReturnTarget}
	saveDisabled={!mode || unavailable || stale}
>
	{#snippet children(saving)}
		{#if stale}
			{#if review}
				<section
					class="grid min-w-0 gap-3 rounded-md border border-border p-3"
					aria-labelledby={`${id}-stale`}
					aria-live="polite"
				>
					<div class="grid gap-1">
						<h3 id={`${id}-stale`} class="text-sm font-semibold">
							{m.permission_profile_stale_chat_title()}
						</h3>
						<p role="status" class="text-sm">{m.permission_profile_stale_chat_notice()}</p>
					</div>
					{#if !review.modeChanged && !review.modeOverlap && !review.defaults.length && !review.constraints.length && !review.base.length && !review.locked.length && !review.overlaps.length && !review.widening.length}
						<p class="text-xs text-muted-foreground">{m.permission_profile_stale_chat_unchanged()}</p>
					{/if}
					{#if review.modeChanged && !review.modeOverlap}
						<p class="text-sm">
							{m.permission_profile_stale_chat_base_mode({
								from: scriptPermissionModeLabel(review.modeChanged.from),
								to: scriptPermissionModeLabel(review.modeChanged.to),
							})}
						</p>
					{/if}
					{#if review.defaults.length}
						<div class="grid gap-1">
							<p class="text-sm font-medium">{m.permission_profile_stale_chat_defaults_title()}</p>
							<ul class="grid gap-1 text-sm">
								{#each review.defaults as change (change.key)}
									<li>
										{m.permission_profile_stale_chat_default_row({
											rule: scriptPermissionRuleLabel(change.key),
											from: scriptPermissionValueLabel(change.from),
											to: scriptPermissionValueLabel(change.to),
										})}
									</li>
								{/each}
							</ul>
						</div>
					{/if}
					{#if review.constraints.length}
						<div class="grid gap-1">
							<p class="text-sm font-medium">{m.permission_profile_stale_chat_constraints_title()}</p>
							<ul class="grid gap-1 text-sm">
								{#each review.constraints as change (change.key)}
									<li>
										{#if change.to}
											{m.permission_profile_stale_chat_constraint_added({
												rule: scriptPermissionRuleLabel(change.key),
												reason: constraintReason(change.to),
											})}
										{:else}
											{m.permission_profile_stale_chat_constraint_removed({
												rule: scriptPermissionRuleLabel(change.key),
											})}
										{/if}
									</li>
								{/each}
							</ul>
						</div>
					{/if}
					{#if review.base.length}
						<div class="grid gap-1">
							<p class="text-sm font-medium">{m.permission_profile_stale_chat_base_title()}</p>
							<ul class="grid gap-1 text-sm">
								{#each review.base as change (change.key)}
									<li>
										{m.permission_profile_stale_chat_base_row({
											rule: scriptPermissionRuleLabel(change.key),
											from: choiceLabel(change.from),
											to: choiceLabel(change.to),
										})}
									</li>
								{/each}
							</ul>
						</div>
					{/if}
					{#if review.modeOverlap}
						<fieldset class="grid min-w-0 gap-1">
							<legend class="text-sm font-medium">
								{m.permission_profile_stale_chat_mode_overlap({
									draft: scriptPermissionModeLabel(review.modeOverlap.draft),
									refreshed: scriptPermissionModeLabel(review.modeOverlap.refreshed),
								})}
							</legend>
							<label class="flex min-h-11 items-center gap-2 text-sm">
								<input
									type="radio"
									name={`${id}-stale-mode`}
									value="draft"
									checked={resolutions.mode === 'draft'}
									disabled={saving || unavailable}
									onchange={() => resolveMode('draft')}
								/>
								<span>
									{m.permission_profile_stale_chat_keep_draft({
										value: scriptPermissionModeLabel(review.modeOverlap.draft),
									})}
								</span>
							</label>
							<label class="flex min-h-11 items-center gap-2 text-sm">
								<input
									type="radio"
									name={`${id}-stale-mode`}
									value="refreshed"
									checked={resolutions.mode === 'refreshed'}
									disabled={saving || unavailable}
									onchange={() => resolveMode('refreshed')}
								/>
								<span>
									{m.permission_profile_stale_chat_use_refreshed({
										value: scriptPermissionModeLabel(review.modeOverlap.refreshed),
									})}
								</span>
							</label>
						</fieldset>
					{/if}
					{#if review.overlaps.length}
						<div class="grid gap-2">
							<p class="text-sm font-medium">{m.permission_profile_stale_chat_overlaps_title()}</p>
							{#each review.overlaps as overlap (overlap.key)}
								<fieldset class="grid min-w-0 gap-1">
									<legend class="text-sm">
										{m.permission_profile_stale_chat_overlap_row({
											rule: scriptPermissionRuleLabel(overlap.key),
											draft: choiceLabel(overlap.draft),
											refreshed: choiceLabel(overlap.refreshed),
										})}
									</legend>
									<label class="flex min-h-11 items-center gap-2 text-sm">
										<input
											type="radio"
											name={`${id}-stale-${overlap.key}`}
											value="draft"
											checked={resolutions.rules[overlap.key] === 'draft'}
											disabled={saving || unavailable}
											onchange={() => resolveRule(overlap.key, 'draft')}
										/>
										<span>
											{m.permission_profile_stale_chat_keep_draft({
												value: choiceLabel(overlap.draft),
											})}
										</span>
									</label>
									<label class="flex min-h-11 items-center gap-2 text-sm">
										<input
											type="radio"
											name={`${id}-stale-${overlap.key}`}
											value="refreshed"
											checked={resolutions.rules[overlap.key] === 'refreshed'}
											disabled={saving || unavailable}
											onchange={() => resolveRule(overlap.key, 'refreshed')}
										/>
										<span>
											{m.permission_profile_stale_chat_use_refreshed({
												value: choiceLabel(overlap.refreshed),
											})}
										</span>
									</label>
								</fieldset>
							{/each}
						</div>
					{/if}
					{#if review.locked.length}
						<div class="grid gap-1">
							<p class="text-sm font-medium">{m.permission_profile_stale_chat_locked_title()}</p>
							<ul class="grid gap-1 text-sm">
								{#each review.locked as entry (entry.key)}
									<li>
										{#if entry.conflict}
											{m.permission_profile_stale_chat_locked_overlap_row({
												rule: scriptPermissionRuleLabel(entry.key),
												draft: choiceLabel(entry.choice),
												refreshed: choiceLabel(entry.refreshed),
												reason: constraintReason(entry.constraint),
											})}
										{:else}
											{m.permission_profile_stale_chat_locked_row({
												rule: scriptPermissionRuleLabel(entry.key),
												choice: choiceLabel(entry.choice),
												reason: constraintReason(entry.constraint),
											})}
										{/if}
									</li>
								{/each}
							</ul>
						</div>
					{/if}
					{#if review.widening.length}
						<div class="grid min-w-0 gap-1 rounded-md border border-status-warning-border bg-status-warning/10 p-2">
							<p class="text-sm font-medium text-status-warning-foreground">
								{m.permission_profile_stale_chat_widening()}
							</p>
							<ul class="grid gap-1 text-sm">
								{#each review.widening as change (change.key)}
									<li>
										{m.permission_profile_stale_chat_widening_row({
											rule: scriptPermissionRuleLabel(change.key),
											from: scriptPermissionValueLabel(change.from),
											to: scriptPermissionValueLabel(change.to),
										})}
									</li>
								{/each}
							</ul>
							<label class="flex min-w-0 items-start gap-2 text-sm" for={`${id}-stale-widen`}>
								<input
									id={`${id}-stale-widen`}
									type="checkbox"
									class="mt-1 size-4 shrink-0"
									checked={reviewWidenConfirmed}
									disabled={saving || unavailable || review.unresolved}
									onchange={(event) => {
										confirmedStaleWidening = event.currentTarget.checked && review
											? { identity: policyIdentity, signature: review.signature }
											: null;
									}}
								/>
								<span>{m.permission_profile_stale_chat_widen_confirm()}</span>
							</label>
						</div>
					{/if}
					<Button
						type="button"
						variant="outline"
						class="justify-self-start"
						disabled={saving || unavailable || review.unresolved ||
							(review.widening.length > 0 && !reviewWidenConfirmed)}
						onclick={retainDraft}
					>{m.permission_profile_stale_chat_retain()}</Button>
				</section>
			{:else}
				<p role="status" class="text-sm">{m.script_permissions_target_changed()}</p>
			{/if}
		{:else if loadError}
			<div class="space-y-2" role="status">
				<p class="wrap-anywhere text-sm text-destructive">{loadError}</p>
				{#if onRefresh}
					<Button type="button" variant="outline" onclick={onRefresh}>{m.chat_feed_retry()}</Button>
				{/if}
			</div>
		{:else if !mode}
			<p role="status" class="text-sm">{m.common_loading()}</p>
		{/if}
		{#if navigationNotice}
			<p role="alert" class="wrap-anywhere text-sm text-destructive">{navigationNotice}</p>
		{/if}
		{#if mode && effective}
			<PermissionEditor
				mode={{ value: mode, options: scriptPermissionModes() }}
				{groups}
				{baselineGroups}
				resetKey={`${policyRevision ?? ''}:${draftEpoch}`}
				disabled={saving || unavailable || stale}
				onModeChange={changeMode}
				onRuleChange={changeRule}
				onPatch={patchRules}
				reviewRules={executorRules}
				onReviewRule={onReviewRule ? reviewRule : undefined}
			/>
		{/if}
		{#if catalog || catalogError || catalogLoading}
			<section class="min-w-0 space-y-2 border-t border-border pt-3" aria-labelledby={`${id}-profiles`}>
				<h3 id={`${id}-profiles`} class="text-sm font-semibold">{m.permission_profile_chat_title()}</h3>
				{#if catalogError}
					<p role="alert" class="wrap-anywhere text-sm text-destructive">{catalogError}</p>
					{#if onRefreshCatalog}
						<Button type="button" variant="outline" onclick={onRefreshCatalog}>{m.chat_feed_retry()}</Button>
					{/if}
				{:else if catalog}
					<p class="text-xs text-muted-foreground">{m.permission_profile_chat_hint()}</p>
					<div class="flex flex-wrap gap-2">
						{#each profiles as profile (profile.id)}
							{@const selected = previewProfileId === profile.id}
							<Button
								type="button"
								variant={selected ? 'default' : 'outline'}
								class="h-auto min-h-11 min-w-0 max-w-full wrap-anywhere whitespace-normal"
								aria-pressed={selected}
								disabled={saving || unavailable || stale}
								onclick={() => selectProfile(profile.id)}
							>{scriptProfileName(profile)}</Button>
						{/each}
					</div>
					{#if previewProfile && preview}
						<div class="grid min-w-0 gap-2 rounded-md border border-border p-2" aria-live="polite">
							<p class="text-sm font-medium">{m.permission_profile_chat_diff_title()}</p>
							{#if preview.changes.length}
								<ul class="grid gap-1 text-sm">
									{#each preview.changes as change (change.key)}
										{@const choice = preview.rules[change.key] ?? 'global'}
										{@const describeChange = !preview.skipped.includes(change.key)
											? m.permission_profile_chat_diff_row
											: choice === 'global'
												? m.permission_profile_chat_inherited_change
												: m.permission_profile_chat_override_change}
										<li>{describeChange({
											rule: scriptPermissionRuleLabel(change.key),
											from: scriptPermissionValueLabel(change.from),
											to: scriptPermissionValueLabel(change.to),
										})}</li>
									{/each}
								</ul>
							{:else}
								<p class="text-sm">{m.permission_profile_chat_no_changes()}</p>
							{/if}
							{#if preview.skipped.length}
								<p class="text-xs text-muted-foreground">
									{m.permission_profile_chat_skipped({ count: preview.skipped.length })}
								</p>
							{/if}
							<p class="text-xs text-muted-foreground">{m.permission_profile_chat_copy_note()}</p>
							{#if preview.widening}
								<div class="grid min-w-0 gap-1 rounded-md border border-status-warning-border bg-status-warning/10 p-2">
									<p class="text-sm font-medium text-status-warning-foreground">
										{m.permission_profile_chat_widening()}
									</p>
									<label class="flex min-w-0 items-start gap-2 text-sm" for={`${id}-widen`}>
										<input
											id={`${id}-widen`}
											type="checkbox"
											class="mt-1 size-4 shrink-0"
											checked={widenConfirmed}
											disabled={saving || unavailable || stale}
											onchange={(event) => {
												confirmedPreview = event.currentTarget.checked
													? { identity: policyIdentity, revision: policyRevision, key: previewKey }
													: null;
											}}
										/>
										<span>{m.permission_profile_chat_widen_confirm()}</span>
									</label>
								</div>
							{/if}
							<Button
								type="button"
								variant="outline"
								class="justify-self-start"
								disabled={saving || unavailable || stale || (preview.widening && !widenConfirmed)}
								onclick={applyProfile}
							>{m.permission_profile_chat_apply()}</Button>
						</div>
					{/if}
				{:else if catalogLoading}
					<p role="status" class="text-sm">{m.common_loading()}</p>
				{/if}
			</section>
		{/if}
		{#if activeDraft?.applied && mode === 'custom'}
			<div role="status" class="grid gap-1 text-sm">
				<p class="min-w-0 wrap-anywhere">{m.permission_profile_chat_applied({ name: activeDraft.applied.name })}</p>
				{#if activeDraft.applied.skipped.length}
					<p>{m.permission_profile_chat_partial({ count: activeDraft.applied.skipped.length })}</p>
					<ul class="list-disc ps-4 text-xs text-muted-foreground">
						{#each activeDraft.applied.skipped as key (key)}
							<li>{scriptPermissionRuleLabel(key)}</li>
						{/each}
					</ul>
					<p class="text-xs text-muted-foreground">{m.permission_profile_chat_caps_lift()}</p>
				{/if}
			</div>
		{/if}
		{#if approvals}{@render approvals(saving)}{/if}
	{/snippet}
</PermissionDialog>
