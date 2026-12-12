<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { CliDefaults, CliPermissionKey, CliPermissions, CliRuleOverride, CliTargetScope, EffectiveCliPermissions } from '$shared/script-permissions';
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';
	import PermissionEditor from './PermissionEditor.svelte';
	import PermissionDialog from './PermissionDialog.svelte';
	import {
		cliPermissionGroups,
		cliPermissionModes,
		cliReadOnlyRules,
		cliScopeOptions,
	} from './cli-permission-editor';

	let { saved, defaults, effective, executorLabel, loadError, extras, onSave, onClose, getFocusReturnTarget }: {
		saved?: CliPermissions;
		defaults?: CliDefaults;
		effective?: EffectiveCliPermissions;
		executorLabel: string;
		loadError?: string | null;
		extras?: Snippet<[saving: boolean, mode: CliPermissions['mode']]>;
		onSave: (policy: CliPermissions, signal: AbortSignal) => Promise<void>;
		onClose: () => void;
		getFocusReturnTarget: () => HTMLElement | null;
	} = $props();

	let modeDraft = $state<CliPermissions['mode']>();
	let ruleDraft = $state.raw<CliPermissions['rules']>();
	let scopeDraft = $state<CliTargetScope>();
	const mode = $derived(modeDraft ?? saved?.mode);
	const rules = $derived(ruleDraft ?? saved?.rules);
	const scope = $derived(scopeDraft ?? saved?.scope ?? 'this-executor');
	const savedEffective = $derived(modeDraft || ruleDraft || scopeDraft ? undefined : effective);
	const groups = $derived(mode && defaults ? cliPermissionGroups(mode, rules, defaults, savedEffective) : []);
	const scopes = $derived(cliScopeOptions());
	const effectiveScope = $derived(
		mode === 'off'
			? m.cli_permissions_scope_none()
			: scopes.find(({ value }) => value === (savedEffective?.scope ??
				(mode === 'full' ? 'all-executors' : defaults?.scope)))?.label,
	);

	function changeRule(key: CliPermissionKey, choice: CliRuleOverride): void {
		if (mode !== 'custom') return;
		const next = { ...rules };
		if (choice === 'global') delete next[key];
		else next[key] = choice;
		ruleDraft = next;
	}

	async function save(signal: AbortSignal): Promise<void> {
		if (!mode || !defaults) throw new Error(m.cli_permissions_unavailable());
		await onSave(mode === 'custom' ? { mode, rules: { ...rules }, scope } : { mode }, signal);
	}
</script>

<PermissionDialog
	title={m.cli_permissions_title()}
	description={m.cli_permissions_description({ executor: executorLabel })}
	onSave={save}
	{onClose}
	{getFocusReturnTarget}
	saveDisabled={!mode || !defaults}
>
	{#snippet children(saving)}
		{#if loadError}
			<p role="alert" class="wrap-anywhere text-sm text-destructive">{loadError}</p>
		{:else if !mode || !defaults}
			<p role="status" class="text-sm">{m.common_loading()}</p>
		{:else}
		<PermissionEditor
			mode={{ value: mode, options: cliPermissionModes() }}
			{groups}
			disabled={saving}
			onModeChange={(value) => { modeDraft = value; }}
			onRuleChange={changeRule}
		/>
		<div class="grid min-w-0 gap-2 border-t border-border pt-3">
			{#if mode === 'custom'}
				<label class="grid min-w-0 items-center gap-1 text-sm sm:grid-cols-2 sm:gap-4">
					<span>{m.cli_permissions_execution_scope()}</span>
					<select
						class="select-native min-h-11 w-full min-w-0 text-base"
						value={scope}
						disabled={saving}
						onchange={(event) => {
							const selected = scopes.find(({ value }) => value === event.currentTarget.value);
							if (selected) scopeDraft = selected.value;
						}}
					>
						{#each scopes as option (option.value)}
							<option value={option.value}>{option.label}</option>
						{/each}
					</select>
				</label>
				<Button
					type="button"
					variant="outline"
					class="justify-self-start"
					disabled={saving}
					onclick={() => { ruleDraft = cliReadOnlyRules(); scopeDraft = 'this-executor'; }}
				>{m.cli_permissions_read_only()}</Button>
			{:else}
				<dl class="grid min-w-0 gap-1 text-sm sm:grid-cols-2 sm:gap-4">
					<dt>{m.cli_permissions_execution_scope()}</dt>
					<dd>{effectiveScope}</dd>
				</dl>
			{/if}
		</div>
			{#if extras}{@render extras(saving, mode)}{/if}
		{/if}
	{/snippet}
</PermissionDialog>
