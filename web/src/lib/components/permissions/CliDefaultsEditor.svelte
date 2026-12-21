<script lang="ts">
	import { tick } from 'svelte';
	import {
		CLI_PERMISSION_KEYS,
		type CliDefaults,
		type CliPermissionKey,
		type CliPermissionValue,
		type CliTargetScope,
		type WorkspaceScriptPolicySnapshot,
	} from '$shared/script-permissions';
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';
	import PermissionEditor from './PermissionEditor.svelte';
	import {
		cliDefaultGroups,
		cliPermissionRuleLabel,
		cliScopeLabel,
		cliScopeOptions,
	} from './cli-permission-editor';

	let {
		snapshot,
		disabled = false,
		onDirty,
		onSave,
	}: {
		snapshot: WorkspaceScriptPolicySnapshot;
		disabled?: boolean;
		onDirty?: (dirty: boolean) => void;
		onSave: (base: WorkspaceScriptPolicySnapshot, defaults: CliDefaults) => Promise<void>;
	} = $props();

	const id = $props.id();
	const scopeOptions = cliScopeOptions();

	let capturedBase = $state.raw<WorkspaceScriptPolicySnapshot | undefined>();
	let ruleChanges = $state.raw<Partial<Record<CliPermissionKey, CliPermissionValue>>>({});
	let scopeOverride = $state<CliTargetScope>();
	let saving = $state(false);
	let error = $state<string | null>(null);
	let generation = $state(0);
	let rulesOpen = $state(false);
	let toggleButton = $state<HTMLButtonElement | HTMLAnchorElement | null>(null);
	let destroyed = false;

	$effect(() => () => {
		destroyed = true;
	});

	const base = $derived(capturedBase ?? snapshot);
	const dirty = $derived(
		Object.keys(ruleChanges).length > 0 ||
			(scopeOverride !== undefined && scopeOverride !== base.cliDefaults.scope),
	);
	const busy = $derived(disabled || saving);
	const scope = $derived(scopeOverride ?? base.cliDefaults.scope);
	const draftDefaults = $derived<CliDefaults>({
		rules: { ...base.cliDefaults.rules, ...ruleChanges },
		scope,
	});
	const groups = $derived(cliDefaultGroups(draftDefaults.rules));
	const baselineGroups = $derived(cliDefaultGroups(base.cliDefaults.rules));
	const resetKey = $derived(`${base.policyRevision}:${generation}`);
	const scopeChanged = $derived(base.cliDefaults.scope !== snapshot.cliDefaults.scope);
	const changedRules = $derived(
		CLI_PERMISSION_KEYS.filter(
			(key) => base.cliDefaults.rules[key] !== snapshot.cliDefaults.rules[key],
		),
	);
	const needsReview = $derived(scopeChanged || changedRules.length > 0);
	const overlap = $derived(
		(scopeChanged && scopeOverride !== undefined) ||
			changedRules.some((key) => ruleChanges[key] !== undefined),
	);
	const stale = $derived(needsReview || base.policyRevision !== snapshot.policyRevision);
	const widening = $derived(
		capturedBase !== undefined && widens(capturedBase.cliDefaults, draftDefaults),
	);

	$effect(() => {
		onDirty?.(dirty);
	});

	function ruleLabel(value: CliPermissionValue | undefined): string {
		if (value === undefined) return m.settings_permissions_cli_merge_missing();
		return value === 'allow' ? m.permission_rule_allow() : m.permission_rule_deny();
	}

	function review(resolution: 'mine' | 'latest'): void {
		if (busy || !needsReview) return;
		const next = { ...ruleChanges };
		for (const key of changedRules) {
			if (resolution === 'latest' || next[key] === snapshot.cliDefaults.rules[key])
				delete next[key];
		}
		const nextScope = scopeChanged && resolution === 'latest' ? undefined : scopeOverride;
		capturedBase = snapshot;
		applyDraft(next, nextScope);
		generation += 1;
	}

	function widens(baseDefaults: CliDefaults, draft: CliDefaults): boolean {
		const addedAllow = CLI_PERMISSION_KEYS.some(
			(key) =>
				(baseDefaults.rules[key] ?? 'deny') === 'deny' && (draft.rules[key] ?? 'deny') === 'allow',
		);
		if (addedAllow) return true;
		const broaderScope = baseDefaults.scope === 'this-executor' && draft.scope === 'all-executors';
		return (
			broaderScope && CLI_PERMISSION_KEYS.some((key) => (draft.rules[key] ?? 'deny') === 'allow')
		);
	}

	function applyDraft(
		nextRules: Partial<Record<CliPermissionKey, CliPermissionValue>>,
		nextScopeOverride: CliTargetScope | undefined,
	): void {
		const baseSnapshot = capturedBase ?? snapshot;
		const normalizedScope =
			nextScopeOverride === baseSnapshot.cliDefaults.scope ? undefined : nextScopeOverride;
		const isDirty = Object.keys(nextRules).length > 0 || normalizedScope !== undefined;
		capturedBase = isDirty ? baseSnapshot : undefined;
		ruleChanges = nextRules;
		scopeOverride = normalizedScope;
		error = null;
	}

	function changeRule(rule: CliPermissionKey, value: CliPermissionValue): void {
		if (busy) return;
		const baseSnapshot = capturedBase ?? snapshot;
		const next = { ...ruleChanges };
		if (value === (baseSnapshot.cliDefaults.rules[rule] ?? 'deny')) delete next[rule];
		else next[rule] = value;
		applyDraft(next, scopeOverride);
	}

	function patchRules(patch: Partial<Record<CliPermissionKey, CliPermissionValue>>): void {
		if (busy) return;
		const baseSnapshot = capturedBase ?? snapshot;
		const next = { ...ruleChanges };
		for (const key of CLI_PERMISSION_KEYS) {
			if (!(key in patch)) continue;
			const value = patch[key];
			if (value === undefined) continue;
			if (value === (baseSnapshot.cliDefaults.rules[key] ?? 'deny')) delete next[key];
			else next[key] = value;
		}
		applyDraft(next, scopeOverride);
	}

	function changeScope(value: string): void {
		if (busy) return;
		const selected = scopeOptions.find((option) => option.value === value);
		if (!selected) return;
		const baseSnapshot = capturedBase ?? snapshot;
		applyDraft(
			ruleChanges,
			selected.value === baseSnapshot.cliDefaults.scope ? undefined : selected.value,
		);
	}

	function resetDraft(): void {
		capturedBase = undefined;
		ruleChanges = {};
		scopeOverride = undefined;
		error = null;
		generation += 1;
	}

	async function cancel(): Promise<void> {
		if (busy) return;
		resetDraft();
		await tick();
		toggleButton?.focus();
	}

	async function save(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (!dirty || busy || needsReview) return;
		const baseSnapshot = capturedBase ?? snapshot;
		const defaults: CliDefaults = {
			rules: { ...baseSnapshot.cliDefaults.rules, ...ruleChanges },
			scope: scopeOverride ?? baseSnapshot.cliDefaults.scope,
		};
		saving = true;
		error = null;
		try {
			await onSave(baseSnapshot, defaults);
			if (destroyed) return;
			resetDraft();
			await tick();
			toggleButton?.focus();
		} catch (cause) {
			if (!destroyed) error = cause instanceof Error ? cause.message : m.settings_save_failed();
		} finally {
			if (!destroyed) saving = false;
		}
	}
</script>

<section class="min-w-0 space-y-3" aria-labelledby={`${id}-title`} data-permissions-section="cli">
	<div class="min-w-0 space-y-1">
		<h2
			id={`${id}-title`}
			tabindex="-1"
			class="scroll-mt-20 text-base font-semibold focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
		>
			{m.settings_permissions_defaults_title()}
		</h2>
		<p class="text-xs text-muted-foreground">{m.settings_permissions_defaults_description()}</p>
	</div>
	<form class="min-w-0 space-y-3" onsubmit={save}>
		<div class="flex min-w-0 flex-wrap items-end justify-between gap-2">
			<label
				class="grid min-w-0 flex-1 basis-56 gap-1 text-sm sm:grid-cols-[auto_minmax(0,1fr)] sm:items-center sm:gap-4"
			>
				<span>{m.cli_permissions_execution_scope()}</span>
				<select
					class="select-native min-h-11 w-full min-w-0 text-base disabled:opacity-70"
					value={scope}
					disabled={busy}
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
				class="min-h-11 sm:min-h-9"
				aria-expanded={rulesOpen}
				aria-controls={`${id}-rules`}
				onclick={() => {
					rulesOpen = !rulesOpen;
				}}
				bind:ref={toggleButton}
			>
				{m.settings_permissions_defaults_edit_rules({ count: CLI_PERMISSION_KEYS.length })}
			</Button>
		</div>
		<p class="text-xs text-muted-foreground">{m.settings_permissions_defaults_risk()}</p>
		{#if rulesOpen}
			<div id={`${id}-rules`} class="min-w-0">
				<PermissionEditor
					{groups}
					{baselineGroups}
					{resetKey}
					disabled={busy}
					onRuleChange={changeRule}
					onPatch={patchRules}
				/>
			</div>
		{/if}
		{#if stale}
			<p role="status" class="text-xs text-status-warning-muted-foreground">
				{m.settings_permissions_defaults_stale()}
			</p>
		{/if}
		{#if needsReview}
			<ul class="space-y-1 text-sm">
				{#if scopeChanged}
					<li>
						{m.settings_permissions_cli_merge_latest({
							field: m.cli_permissions_execution_scope(),
							value: cliScopeLabel(snapshot.cliDefaults.scope),
						})}
						{#if scopeOverride}
							{m.settings_permissions_cli_merge_overlap({
								field: m.cli_permissions_execution_scope(),
								value: cliScopeLabel(scopeOverride),
							})}
						{/if}
					</li>
				{/if}
				{#each changedRules as key (key)}
					<li>
						{m.settings_permissions_cli_merge_latest({
							field: cliPermissionRuleLabel(key),
							value: ruleLabel(snapshot.cliDefaults.rules[key]),
						})}
						{#if ruleChanges[key]}
							{m.settings_permissions_cli_merge_overlap({
								field: cliPermissionRuleLabel(key),
								value: ruleLabel(ruleChanges[key]),
							})}
						{/if}
					</li>
				{/each}
			</ul>
			<div class="flex flex-wrap gap-2">
				<Button type="button" variant="outline" disabled={busy} onclick={() => review('mine')}>
					{overlap
						? m.settings_permissions_cli_merge_keep()
						: m.settings_permissions_cli_merge_review()}
				</Button>
				{#if overlap}
					<Button type="button" variant="outline" disabled={busy} onclick={() => review('latest')}>
						{m.settings_permissions_cli_merge_use()}
					</Button>
				{/if}
			</div>
		{/if}
		{#if widening}
			<p role="status" class="text-xs text-status-warning-muted-foreground">
				{m.settings_permissions_defaults_widening()}
			</p>
		{/if}
		{#if error}
			<p role="alert" class="wrap-anywhere text-sm text-destructive">{error}</p>
		{/if}
		{#if dirty}
			<div class="flex flex-wrap justify-end gap-2 border-t border-border pt-3">
				<Button
					type="button"
					variant="outline"
					class="min-h-11 sm:min-h-9"
					disabled={busy}
					onclick={() => void cancel()}
				>
					{m.common_cancel()}
				</Button>
				<Button type="submit" class="min-h-11 sm:min-h-9" disabled={busy || needsReview}>
					{saving ? m.common_saving() : m.settings_permissions_defaults_save()}
				</Button>
			</div>
		{/if}
	</form>
</section>
