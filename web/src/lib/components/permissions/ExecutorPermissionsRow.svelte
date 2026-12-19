<script lang="ts">
	import { tick } from 'svelte';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import {
		CLI_PERMISSION_KEYS,
		type CliPermissionKey,
		type CliPermissions,
		type CliPermissionValue,
		type CliRuleOverride,
		type CliTargetScope,
		type ExecutorScriptPolicySnapshot,
		type WorkspaceScriptPolicySnapshot,
	} from '$shared/script-permissions';
	import type { ExecutorSnapshot } from '$shared/executors';
	import { Button } from '$lib/components/ui/button';
	import { Switch } from '$lib/components/ui/switch';
	import * as m from '$lib/paraglide/messages.js';
	import PermissionEditor from './PermissionEditor.svelte';
	import {
		type CliAccessWidening,
		cliAccessWidening,
		cliEffectiveScope,
		cliPermissionGroups,
		cliPermissionModeLabel,
		cliPermissionModes,
		cliPermissionRuleLabel,
		cliReadOnlyRules,
		cliScopeLabel,
		cliScopeOptions,
		customCliPermissions,
		hasCliAccessWidening,
		sameCliPermissions,
		sparseCliRules,
	} from './cli-permission-editor';
	import type {
		ExecutorPermissionsChanges,
		ExecutorPermissionsRow as ExecutorPermissionsRowState,
		ExecutorPermissionsSaveOutcome,
		ExecutorPermissionsSession,
	} from './executor-permissions-session.svelte.js';

	interface RowDraft {
		readonly base: ExecutorScriptPolicySnapshot;
		readonly mode: CliPermissions['mode'];
		readonly rules: Partial<Record<CliPermissionKey, CliPermissionValue>>;
		readonly scope: CliTargetScope;
		readonly reads: boolean;
		readonly management: boolean;
	}

	let {
		session,
		row,
		workspace,
		cliDefaultsBlock,
		onDirtyChange,
	}: {
		session: ExecutorPermissionsSession;
		row: ExecutorPermissionsRowState;
		workspace: WorkspaceScriptPolicySnapshot;
		cliDefaultsBlock: string | null;
		onDirtyChange: (dirty: boolean) => void;
	} = $props();

	const id = $props.id();
	const cliModes = cliPermissionModes();
	const scopeOptions = cliScopeOptions();

	let draft = $state.raw<RowDraft | null>(null);
	let expanded = $state(false);
	let epoch = $state(0);
	let confirmation = $state.raw<CliAccessWidening | null>(null);
	let actionError = $state<string | null>(null);
	let submitting = $state(false);
	let destroyed = false;
	let rowElement = $state<HTMLDivElement>();
	let toggleButton = $state<HTMLButtonElement | HTMLAnchorElement | null>(null);
	let confirmButton = $state<HTMLButtonElement | HTMLAnchorElement | null>(null);
	let saveButton = $state<HTMLButtonElement | HTMLAnchorElement | null>(null);

	const snapshot = $derived(row.snapshot);
	const executorLabel = $derived(row.executor.label);
	const controlsDisabled = $derived(
		row.saving || submitting || row.status !== 'ready' || snapshot === null,
	);
	const draftMode = $derived(draft?.mode ?? snapshot?.cliPermissions.mode ?? 'off');
	const displayReads = $derived(
		draft?.reads ?? snapshot?.scriptLimits.allowWorkspaceReads ?? false,
	);
	const displayManagement = $derived(
		draft?.management ?? snapshot?.allowExecutorManagement ?? false,
	);
	const savedCustomRules = $derived(
		sparseCliRules(
			snapshot?.cliPermissions.mode === 'custom' ? snapshot.cliPermissions.rules : undefined,
		),
	);
	const draftRules = $derived(draft?.rules ?? savedCustomRules);
	const draftScope = $derived(
		draft?.scope ??
			(snapshot?.cliPermissions.mode === 'custom'
				? (snapshot.cliPermissions.scope ?? 'this-executor')
				: 'this-executor'),
	);
	const savedEffective = $derived(
		snapshot && row.defaultsChanged && inheritsDefaults(snapshot.cliPermissions)
			? undefined
			: snapshot?.effectiveCliPermissions,
	);
	const cliChanged = $derived(
		draft !== null && !sameCliPermissions(draft.base.cliPermissions, draftPermissions(draft)),
	);
	const groups = $derived(
		cliPermissionGroups(
			draftMode,
			draftMode === 'custom' ? draftRules : undefined,
			workspace.cliDefaults,
			cliChanged ? undefined : savedEffective,
		),
	);
	const baselineGroups = $derived(
		cliPermissionGroups(
			'custom',
			draft ? createDraft(draft.base).rules : savedCustomRules,
			workspace.cliDefaults,
		),
	);
	const resetKey = $derived(
		`${row.executorId}:${draft?.base.policyRevision ?? snapshot?.policyRevision ?? 'none'}:${epoch}`,
	);
	const dirty = $derived(draft !== null && !sameDraft(draft));
	const baseChanged = $derived(
		draft !== null && snapshot !== null && snapshot.policyRevision !== draft.base.policyRevision,
	);
	const reviewNeeded = $derived(row.conflict !== null || (dirty && baseChanged));
	const reviewPolicy = $derived(row.conflict?.current ?? snapshot);
	type Decisions = Partial<Record<CliPermissionKey | 'mode', string>>;
	let review = $derived({ draft, policy: reviewPolicy, decisions: {} as Decisions });
	const decisions = $derived(review.decisions);
	const merge = $derived(
		reviewNeeded && draft && reviewPolicy ? planMerge(draft, reviewPolicy) : null,
	);
	const canAcceptReview = $derived(
		!submitting &&
			!merge?.unresolved &&
			(row.conflict !== null
				? row.conflict.current !== null && row.status === 'ready' && !row.loading
				: snapshot !== null && row.status === 'ready' && !row.loading),
	);
	const reviewedCliDefaults = $derived(
		draft &&
			cliChanged &&
			draft.mode !== 'off' &&
			(inheritsDefaults(draft.base.cliPermissions) || inheritsDefaults(draftPermissions(draft)))
			? workspace.cliDefaults
			: undefined,
	);
	const saveBlock = $derived(reviewedCliDefaults ? cliDefaultsBlock : null);
	const widening = $derived.by(() => {
		if (!draft || saveBlock) return null;
		return cliAccessWidening(
			{
				cliPermissions: draft.base.cliPermissions,
				allowExecutorManagement: draft.base.allowExecutorManagement,
				allowWorkspaceReads: draft.base.scriptLimits.allowWorkspaceReads,
			},
			{
				cliPermissions: draftPermissions(draft),
				allowExecutorManagement: draft.management,
				allowWorkspaceReads: draft.reads,
			},
			workspace.cliDefaults,
		);
	});
	const confirming = $derived(confirmation !== null && confirmation === widening);
	const hasWidening = $derived(widening !== null && hasCliAccessWidening(widening));
	const attention = $derived(
		dirty ||
			reviewNeeded ||
			row.uncertain ||
			confirming ||
			actionError !== null ||
			row.saveError !== null ||
			row.stale,
	);
	const open = $derived(snapshot !== null && (expanded || attention));
	const canCollapse = $derived(
		!dirty &&
			!reviewNeeded &&
			!row.uncertain &&
			!confirming &&
			actionError === null &&
			row.saveError === null,
	);
	const toggleDisabled = $derived(
		row.saving || submitting || snapshot === null || (open && !canCollapse),
	);
	const reviewSummary = $derived.by(() => {
		const policy = reviewPolicy;
		if (!policy) return null;
		return {
			reads: policy.scriptLimits.allowWorkspaceReads
				? m.settings_permissions_table_on()
				: m.settings_permissions_table_off(),
			mode: cliPermissionModeLabel(policy.cliPermissions.mode),
			scope: cliScopeLabel(
				savedEffective?.scope ??
					cliEffectiveScope(
						policy.cliPermissions.mode,
						policy.cliPermissions.mode === 'custom' ? policy.cliPermissions.scope : undefined,
						workspace.cliDefaults,
					),
			),
			management:
				policy.cliPermissions.mode === 'off'
					? m.settings_permissions_table_management_off()
					: policy.allowExecutorManagement
						? m.settings_permissions_table_on()
						: m.settings_permissions_table_off(),
		};
	});

	$effect.pre(() => {
		if (baseChanged && !dirty && !reviewNeeded) draft = null;
	});

	$effect(() => {
		onDirtyChange(dirty);
	});

	$effect(() => {
		if (confirming && confirmButton) confirmButton.focus();
	});

	$effect(() => () => {
		destroyed = true;
		onDirtyChange(false);
	});

	function inheritsDefaults(policy: CliPermissions): boolean {
		if (policy.mode === 'global') return true;
		if (policy.mode !== 'custom') return false;
		return CLI_PERMISSION_KEYS.some((key) => (policy.rules?.[key] ?? 'global') === 'global');
	}

	function draftPermissions(current: RowDraft): CliPermissions {
		return current.mode === 'custom'
			? customCliPermissions(current.rules, current.scope)
			: { mode: current.mode };
	}

	function sameDraft(current: RowDraft): boolean {
		return (
			current.reads === current.base.scriptLimits.allowWorkspaceReads &&
			current.management === current.base.allowExecutorManagement &&
			sameCliPermissions(draftPermissions(current), current.base.cliPermissions)
		);
	}

	function createDraft(base: ExecutorScriptPolicySnapshot): RowDraft {
		return {
			base,
			mode: base.cliPermissions.mode,
			rules: sparseCliRules(
				base.cliPermissions.mode === 'custom' ? base.cliPermissions.rules : undefined,
			),
			scope:
				base.cliPermissions.mode === 'custom'
					? (base.cliPermissions.scope ?? 'this-executor')
					: 'this-executor',
			reads: base.scriptLimits.allowWorkspaceReads,
			management: base.allowExecutorManagement,
		};
	}

	function ensureDraft(): RowDraft | null {
		if (draft) return draft;
		const base = snapshot;
		if (!base) return null;
		const created = createDraft(base);
		draft = created;
		return created;
	}

	function updateDraft(changes: Partial<Omit<RowDraft, 'base'>>): void {
		const current = ensureDraft();
		if (!current || controlsDisabled) return;
		draft = { ...current, ...changes };
		confirmation = null;
		actionError = null;
	}

	function changeReads(checked: boolean): void {
		updateDraft({ reads: checked });
	}

	function changeManagement(checked: boolean): void {
		if (draftMode === 'off') return;
		updateDraft({ management: checked });
	}

	function changeMode(value: string): void {
		const selected = cliModes.find((option) => option.value === value);
		if (!selected || controlsDisabled) return;
		if (selected.value === draftMode && draft === null) return;
		updateDraft({ mode: selected.value });
		if (selected.value === 'custom') expanded = true;
	}

	function changeScope(value: string): void {
		const selected = scopeOptions.find((option) => option.value === value);
		if (!selected) return;
		updateDraft({ scope: selected.value });
	}

	function changeRule(rule: CliPermissionKey, value: CliRuleOverride): void {
		if (controlsDisabled) return;
		const current = ensureDraft();
		if (!current || current.mode !== 'custom') return;
		const rules = { ...current.rules };
		if (value === 'global') delete rules[rule];
		else rules[rule] = value;
		updateDraft({ rules });
	}

	function patchRules(patch: Partial<Record<CliPermissionKey, CliRuleOverride>>): void {
		if (controlsDisabled) return;
		const current = ensureDraft();
		if (!current || current.mode !== 'custom') return;
		const rules = { ...current.rules };
		for (const key of CLI_PERMISSION_KEYS) {
			if (!Object.hasOwn(patch, key)) continue;
			const value = patch[key];
			if (value === undefined) continue;
			if (value === 'global') delete rules[key];
			else rules[key] = value;
		}
		updateDraft({ rules });
	}

	function applyReadOnlyPreset(): void {
		if (controlsDisabled) return;
		const current = ensureDraft();
		if (!current || current.mode !== 'custom') return;
		updateDraft({ rules: sparseCliRules(cliReadOnlyRules()), scope: 'this-executor' });
	}

	function toggleExpanded(): void {
		if (toggleDisabled) return;
		expanded = !expanded;
	}

	function cancelDraft(): void {
		if (row.saving || submitting) return;
		draft = null;
		confirmation = null;
		actionError = null;
		epoch += 1;
		void tick().then(() => {
			if (row.conflict) rowElement?.focus();
			else toggleButton?.focus();
		});
	}

	function ruleLabel(value: CliPermissionValue | undefined): string {
		if (!value) return m.permission_mode_global();
		return value === 'allow' ? m.permission_rule_allow() : m.permission_rule_deny();
	}

	function planMerge(current: RowDraft, policy: ExecutorScriptPolicySnapshot) {
		const before = createDraft(current.base);
		const updated = createDraft(policy);
		const localCliChanged = !sameCliPermissions(
			draftPermissions(current),
			current.base.cliPermissions,
		);
		const rules = { ...updated.rules };
		const items = [];
		for (const key of CLI_PERMISSION_KEYS) {
			const original = before.rules[key];
			const saved = updated.rules[key];
			const local = localCliChanged ? current.rules[key] : original;
			if (local !== original && decisions[key] !== 'saved') {
				if (local === undefined) delete rules[key];
				else rules[key] = local;
			}
			if (saved === original && local === original) continue;
			items.push({
				key,
				description: m.settings_permissions_executor_merge_rule({
					rule: cliPermissionRuleLabel(key),
					before: ruleLabel(original),
					updated: ruleLabel(saved),
					draft: ruleLabel(local),
				}),
				overlap:
					current.mode === 'custom' &&
					updated.mode === 'custom' &&
					local !== original &&
					saved !== original &&
					local !== saved,
				saved: ruleLabel(saved),
				local: ruleLabel(local),
			});
		}
		const remoteCliChanged = !sameCliPermissions(
			policy.cliPermissions,
			current.base.cliPermissions,
		);
		const modeConflict = localCliChanged && remoteCliChanged && current.mode !== updated.mode;
		const keepUpdated = !localCliChanged || (modeConflict && decisions.mode !== 'draft');
		const cli = keepUpdated
			? updated
			: modeConflict
				? current
				: {
						mode: current.mode === before.mode ? updated.mode : current.mode,
						rules,
						scope: current.scope === before.scope ? updated.scope : current.scope,
					};
		const merged: RowDraft = {
			...updated,
			mode: cli.mode,
			rules: cli.mode === 'custom' ? cli.rules : {},
			scope: cli.mode === 'custom' ? cli.scope : 'this-executor',
			reads: current.reads === before.reads ? updated.reads : current.reads,
			management:
				current.management === before.management ? updated.management : current.management,
		};
		return {
			merged,
			items,
			modeConflict,
			unresolved:
				(modeConflict && !decisions.mode) ||
				items.some((item) => item.overlap && !decisions[item.key]),
		};
	}

	function acceptReview(): void {
		if (!canAcceptReview) return;
		const rebased = merge?.merged;
		if (row.conflict && !session.acceptReview(row.executorId)) return;
		if (rebased) draft = rebased;
		confirmation = null;
		actionError = null;
		epoch += 1;
	}

	function reloadRow(): void {
		if (row.saving || row.loading) return;
		actionError = null;
		void session.reload(row.executorId);
	}

	function buildChanges(current: RowDraft): ExecutorPermissionsChanges {
		const changes: ExecutorPermissionsChanges = {};
		if (current.reads !== current.base.scriptLimits.allowWorkspaceReads) {
			changes.scriptLimits = { allowWorkspaceReads: current.reads };
		}
		if (current.management !== current.base.allowExecutorManagement) {
			changes.allowExecutorManagement = current.management;
		}
		const nextCli = draftPermissions(current);
		if (!sameCliPermissions(nextCli, current.base.cliPermissions)) {
			changes.cliPermissions = nextCli;
			if (reviewedCliDefaults) changes.reviewedCliDefaults = reviewedCliDefaults;
		}
		return changes;
	}

	function blockedMessage(reason: 'unavailable' | 'busy' | 'review-required' | 'stale'): string {
		switch (reason) {
			case 'unavailable':
				return m.settings_permissions_table_policy_unavailable();
			case 'busy':
				return m.common_saving();
			case 'review-required':
				return row.uncertain
					? m.settings_permissions_table_uncertain()
					: m.settings_permissions_table_review_required();
			case 'stale':
				return m.settings_permissions_table_stale();
		}
	}

	function requestSave(): void {
		if (controlsDisabled || !draft || !dirty || reviewNeeded || saveBlock) return;
		if (!row.canSave) {
			actionError = blockedMessage(
				row.uncertain ? 'review-required' : row.stale ? 'stale' : row.status !== 'ready' ? 'unavailable' : 'review-required',
			);
			return;
		}
		const changes = buildChanges(draft);
		if (Object.keys(changes).length === 0) return;
		if (hasWidening) {
			actionError = null;
			confirmation = widening;
			return;
		}
		void performSave(changes);
	}

	function confirmSave(): void {
		if (!confirming || controlsDisabled || !draft || !dirty || reviewNeeded || !row.canSave) {
			confirmation = null;
			return;
		}
		const changes = buildChanges(draft);
		confirmation = null;
		if (Object.keys(changes).length === 0) return;
		void performSave(changes);
	}

	function backToEdit(): void {
		confirmation = null;
		void tick().then(() => saveButton?.focus());
	}

	async function performSave(changes: ExecutorPermissionsChanges): Promise<void> {
		submitting = true;
		actionError = null;
		let outcome: ExecutorPermissionsSaveOutcome;
		try {
			outcome = await session.save(row.executorId, changes);
		} catch (error) {
			if (destroyed) return;
			submitting = false;
			actionError =
				error instanceof Error && error.message ? error.message : m.settings_save_failed();
			return;
		}
		if (destroyed) return;
		submitting = false;
		if (outcome.kind === 'saved') {
			draft = null;
			confirmation = null;
			epoch += 1;
			void tick().then(() => toggleButton?.focus());
			return;
		}
		if (outcome.kind === 'conflict') {
			confirmation = null;
			epoch += 1;
			return;
		}
		if (outcome.kind === 'uncertain' || outcome.kind === 'rejected') {
			confirmation = null;
			return;
		}
		confirmation = null;
		actionError = blockedMessage(outcome.reason);
	}

	function executorStatusLabel(executor: ExecutorSnapshot): string {
		if (!executor.enabled) return m.settings_permissions_table_status_disabled();
		if (executor.availability === 'ready') return m.settings_permissions_table_status_ready();
		if (executor.availability === 'reconnecting')
			return m.settings_permissions_table_status_reconnecting();
		return executor.direction === 'executor-connects'
			? m.settings_permissions_table_status_waiting()
			: m.settings_permissions_table_status_offline();
	}

	function modeNote(mode: CliPermissions['mode']): string {
		switch (mode) {
			case 'global':
				return m.settings_permissions_table_global_note();
			case 'full':
				return m.settings_permissions_table_full_note();
			case 'custom':
				return m.settings_permissions_table_custom_note();
			case 'off':
				return m.settings_permissions_table_off_note();
		}
	}
</script>

{#snippet chooseValue(key: keyof Decisions, description: string, saved: string, local: string)}
	<label class="grid gap-1">
		{description}
		<select
			class="min-w-0 rounded border bg-background p-2"
			value={decisions[key] ?? ''}
			onchange={(event) =>
				(review = { ...review, decisions: { ...decisions, [key]: event.currentTarget.value } })}
		>
			<option value="">{m.settings_permissions_executor_merge_choose()}</option>
			<option value="saved">{m.settings_permissions_executor_merge_saved({ value: saved })}</option>
			<option value="draft">{m.settings_permissions_executor_merge_draft({ value: local })}</option>
		</select>
	</label>
{/snippet}

<div
	bind:this={rowElement}
	data-permission-executor={row.executorId}
	tabindex="-1"
	class="grid min-w-0 gap-3 rounded-md border border-border p-3 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-background md:grid-cols-[minmax(0,1.15fr)_minmax(0,0.65fr)_minmax(0,1fr)_minmax(0,0.95fr)_minmax(0,1fr)] md:items-start md:gap-x-3 md:gap-y-2 md:rounded-none md:border-0 md:border-b md:border-border md:p-0 md:py-3"
>
	<div class="flex min-w-0 items-start gap-1">
		<Button
			type="button"
			variant="ghost"
			size="icon-sm"
			class="-mt-1"
			aria-label={open
				? m.settings_permissions_table_collapse_named({ executor: executorLabel })
				: m.settings_permissions_table_expand_named({ executor: executorLabel })}
			title={open
				? m.settings_permissions_table_collapse_named({ executor: executorLabel })
				: m.settings_permissions_table_expand_named({ executor: executorLabel })}
			aria-expanded={open}
			aria-controls={`${id}-details`}
			disabled={toggleDisabled}
			onclick={toggleExpanded}
			bind:ref={toggleButton}
		>
			{#if open}<ChevronDown class="size-4" />{:else}<ChevronRight class="size-4" />{/if}
		</Button>
		<div class="min-w-0 pt-0.5">
			<div class="wrap-anywhere text-sm font-medium">{executorLabel}</div>
		</div>
	</div>

	<div class="grid min-w-0 gap-1">
		<span class="text-xs text-muted-foreground md:sr-only"
			>{m.settings_permissions_table_column_status()}</span
		>
		<span class="text-sm">{executorStatusLabel(row.executor)}</span>
	</div>

	<div class="grid min-w-0 gap-1">
		<span class="text-xs text-muted-foreground md:sr-only"
			>{m.settings_permissions_table_column_reads()}</span
		>
		{#if snapshot}
			<Switch
				id={`${id}-reads`}
				aria-label={m.settings_permissions_table_reads_named({ executor: executorLabel })}
				checked={displayReads}
				disabled={controlsDisabled}
				onCheckedChange={changeReads}
			/>
		{:else}
			<span class="text-sm text-muted-foreground"
				>{row.loading ? m.common_loading() : m.settings_permissions_table_unknown()}</span
			>
		{/if}
	</div>

	<div class="grid min-w-0 gap-1">
		<span class="text-xs text-muted-foreground md:sr-only"
			>{m.settings_permissions_table_column_cli()}</span
		>
		{#if snapshot}
			<select
				class="select-native min-h-11 w-full min-w-0 text-base disabled:opacity-70"
				value={draftMode}
				disabled={controlsDisabled}
				aria-label={m.settings_permissions_table_cli_access_named({ executor: executorLabel })}
				onchange={(event) => changeMode(event.currentTarget.value)}
			>
				{#each cliModes as option (option.value)}
					<option value={option.value}>{option.label}</option>
				{/each}
			</select>
		{:else}
			<span class="text-sm text-muted-foreground"
				>{row.loading ? m.common_loading() : m.settings_permissions_table_unknown()}</span
			>
		{/if}
	</div>

	<div class="grid min-w-0 gap-1">
		<span class="text-xs text-muted-foreground md:sr-only"
			>{m.settings_permissions_table_column_management()}</span
		>
		{#if snapshot}
			<div class="flex min-h-11 min-w-0 items-center">
				<Switch
					id={`${id}-management`}
					aria-label={m.settings_permissions_table_management_named({ executor: executorLabel })}
					checked={displayManagement}
					disabled={controlsDisabled || draftMode === 'off'}
					onCheckedChange={changeManagement}
				/>
			</div>
			{#if draftMode === 'off'}
				<span class="text-xs text-muted-foreground"
					>{m.settings_permissions_table_management_off()}</span
				>
			{/if}
		{:else}
			<span class="text-sm text-muted-foreground"
				>{row.loading ? m.common_loading() : m.settings_permissions_table_unknown()}</span
			>
		{/if}
	</div>

	{#if row.loading && snapshot !== null && !(row.conflict && !row.conflict.current)}
		<p role="status" class="text-xs text-muted-foreground md:col-span-5">{m.common_loading()}</p>
	{/if}

	{#if row.uncertain}
		<div
			class="grid min-w-0 gap-2 rounded-md border border-status-warning-border bg-muted/30 p-3 text-sm md:col-span-5"
			role="alert"
		>
			<p class="font-medium">{m.settings_permissions_table_uncertain_title()}</p>
			<p class="text-xs">{m.settings_permissions_table_uncertain()}</p>
			{#if row.saveError}
				<p class="wrap-anywhere text-xs text-destructive">{row.saveError}</p>
			{/if}
			<div>
				<Button
					type="button"
					variant="outline"
					disabled={row.loading || row.saving}
					onclick={reloadRow}>{m.settings_permissions_table_reload()}</Button
				>
			</div>
		</div>
	{:else if reviewNeeded}
		{#if row.conflict && !row.conflict.current}
			{#if row.loading}
				<p role="status" class="text-xs text-muted-foreground md:col-span-5">
					{m.common_loading()}
				</p>
			{:else}
				<div
					class="grid min-w-0 gap-2 rounded-md border border-status-warning-border bg-muted/30 p-3 text-sm md:col-span-5"
					role="alert"
				>
					<p>{m.settings_permissions_table_conflict({ executor: executorLabel })}</p>
					<p class="text-xs">{m.settings_permissions_table_conflict_refresh_failed()}</p>
					{#if row.loadError}
						<p class="wrap-anywhere text-xs text-destructive">{row.loadError}</p>
					{/if}
					<div>
						<Button
							type="button"
							variant="outline"
							disabled={row.loading || row.saving}
							onclick={reloadRow}>{m.settings_permissions_table_reload()}</Button
						>
					</div>
				</div>
			{/if}
		{:else}
			<div
				class="grid min-w-0 gap-2 rounded-md border border-status-warning-border bg-muted/30 p-3 text-sm md:col-span-5"
				role="status"
			>
				<p>{m.settings_permissions_table_conflict({ executor: executorLabel })}</p>
				{#if reviewSummary}
					<div class="text-xs">
						<p class="font-medium">{m.settings_permissions_table_updated_policy()}</p>
						<dl class="mt-1 grid min-w-0 gap-1 sm:grid-cols-[auto_minmax(0,1fr)] sm:gap-x-3">
							<dt>{m.settings_permissions_table_column_reads()}</dt>
							<dd>{reviewSummary.reads}</dd>
							<dt>{m.settings_permissions_table_column_cli()}</dt>
							<dd>{reviewSummary.mode}</dd>
							<dt>{m.cli_permissions_execution_scope()}</dt>
							<dd>{reviewSummary.scope}</dd>
							<dt>{m.settings_permissions_table_column_management()}</dt>
							<dd>{reviewSummary.management}</dd>
						</dl>
					</div>
				{/if}
				{#if merge && draft && reviewPolicy}
					{#each merge.items as item (item.key)}
						{#if item.overlap}
							{@render chooseValue(item.key, item.description, item.saved, item.local)}
						{:else}
							<p>{item.description}</p>
						{/if}
					{/each}
					{#if merge.modeConflict}
						{@render chooseValue(
							'mode',
							draft.mode === 'custom' || reviewPolicy.cliPermissions.mode === 'custom'
								? m.settings_permissions_executor_merge_mode()
								: m.settings_permissions_table_column_cli(),
							cliPermissionModeLabel(reviewPolicy.cliPermissions.mode),
							cliPermissionModeLabel(draft.mode),
						)}
					{/if}
				{/if}
				<div>
					<Button
						type="button"
						variant="outline"
						disabled={!canAcceptReview}
						onclick={acceptReview}>{m.settings_permissions_table_accept_review()}</Button
					>
				</div>
			</div>
		{/if}
	{:else if row.status === 'unavailable' && !row.loading}
		<div class="grid min-w-0 gap-2 md:col-span-5" role="alert">
			<p class="wrap-anywhere text-sm text-destructive">
				{row.loadError ?? m.settings_permissions_table_policy_unavailable()}
			</p>
			<div>
				<Button type="button" variant="outline" onclick={reloadRow}
					>{m.settings_permissions_table_reload()}</Button
				>
			</div>
		</div>
	{:else if row.stale}
		<div class="grid min-w-0 gap-2 md:col-span-5" role="alert">
			<p class="text-sm text-destructive">{m.settings_permissions_table_stale()}</p>
			<div>
				<Button
					type="button"
					variant="outline"
					disabled={row.loading || row.saving}
					onclick={reloadRow}>{m.settings_permissions_table_reload()}</Button
				>
			</div>
		</div>
	{:else if row.saveError}
		<p role="alert" class="wrap-anywhere text-sm text-destructive md:col-span-5">
			{row.saveError}
		</p>
	{/if}

	{#if actionError}
		<p role="alert" class="wrap-anywhere text-sm text-destructive md:col-span-5">
			{actionError}
		</p>
	{/if}

	{#if snapshot}
		<div
			id={`${id}-details`}
			hidden={!open}
			class="min-w-0 space-y-3 border-t border-border pt-3 md:col-span-5"
		>
			{#if open}
				{#if draftMode === 'custom'}
					<div class="grid min-w-0 gap-2 sm:grid-cols-[minmax(0,1fr)_auto] sm:items-end">
						<label class="grid min-w-0 gap-1 text-sm">
							<span>{m.cli_permissions_execution_scope()}</span>
							<select
								class="select-native min-h-11 w-full min-w-0 text-base disabled:opacity-70"
								value={draftScope}
								disabled={controlsDisabled}
								onchange={(event) => changeScope(event.currentTarget.value)}
							>
								{#each scopeOptions as option (option.value)}
									<option value={option.value}>{option.label}</option>
								{/each}
							</select>
						</label>
						<Button
							type="button"
							variant="outline"
							disabled={controlsDisabled}
							onclick={applyReadOnlyPreset}>{m.cli_permissions_read_only()}</Button
						>
					</div>
				{:else}
					<dl class="grid min-w-0 gap-1 text-sm sm:grid-cols-[auto_minmax(0,1fr)] sm:gap-x-4">
						<dt>{m.cli_permissions_execution_scope()}</dt>
						<dd>
							{cliScopeLabel(
								(cliChanged ? undefined : savedEffective?.scope) ??
									cliEffectiveScope(draftMode, undefined, workspace.cliDefaults),
							)}
						</dd>
					</dl>
				{/if}
				<p class="text-xs text-muted-foreground">{modeNote(draftMode)}</p>
				{#if draftMode === 'off' && displayManagement}
					<p class="text-xs text-muted-foreground">
						{m.settings_permissions_table_management_retained()}
					</p>
				{/if}
				<PermissionEditor
					{groups}
					baselineGroups={draftMode === 'custom' ? baselineGroups : undefined}
					{resetKey}
					disabled={controlsDisabled}
					onRuleChange={changeRule}
					onPatch={patchRules}
				/>
				{#if confirming && widening}
					<div
						class="grid min-w-0 gap-2 rounded-md border border-status-warning-border bg-muted/30 p-3 text-sm"
						role="group"
						aria-labelledby={`${id}-widening-title`}
					>
						<p id={`${id}-widening-title`} class="font-medium text-status-warning-muted-foreground">
							{m.settings_permissions_table_widening_title({ executor: executorLabel })}
						</p>
						<p class="text-xs">
							{m.settings_permissions_table_widening_account({ executor: executorLabel })}
						</p>
						<ul class="list-disc space-y-1 ps-5 text-xs">
							{#if widening.rules.length > 0}
								<li>
									{m.settings_permissions_table_widening_rules({
										rules: widening.rules.map(cliPermissionRuleLabel).join(', '),
									})}
								</li>
							{/if}
							{#if widening.scope}
								<li>
									{m.settings_permissions_table_widening_scope({ executor: executorLabel })}
								</li>
							{/if}
							{#if widening.management}
								<li>
									{widening.managementRetained
										? m.settings_permissions_table_widening_management_retained()
										: m.settings_permissions_table_widening_management()}
								</li>
							{/if}
							{#if widening.workspaceReads}
								<li>
									{m.settings_permissions_table_widening_reads({ executor: executorLabel })}
								</li>
							{/if}
						</ul>
						<div class="flex flex-wrap justify-end gap-2">
							<Button type="button" variant="outline" disabled={controlsDisabled} onclick={backToEdit}>
								{m.settings_permissions_table_back_to_edit()}
							</Button>
							<Button
								type="button"
								disabled={controlsDisabled}
								onclick={confirmSave}
								bind:ref={confirmButton}
							>
								{m.settings_permissions_table_confirm_save()}
							</Button>
						</div>
					</div>
				{:else if dirty}
					{#if saveBlock}
						<p class="text-sm" role="status">{saveBlock}</p>
					{/if}
					<div class="flex flex-wrap justify-end gap-2 border-t border-border pt-3">
						<Button type="button" variant="outline" disabled={controlsDisabled} onclick={cancelDraft}>
							{m.common_cancel()}
						</Button>
						<Button
							type="button"
							disabled={controlsDisabled || !dirty || reviewNeeded || saveBlock !== null}
							onclick={requestSave}
							bind:ref={saveButton}
						>
							{submitting || row.saving
								? m.common_saving()
								: m.settings_permissions_table_save({ executor: executorLabel })}
						</Button>
					</div>
				{/if}
			{/if}
		</div>
	{/if}
</div>
