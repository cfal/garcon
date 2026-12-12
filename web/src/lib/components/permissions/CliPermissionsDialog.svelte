<script lang="ts">
	import { untrack } from 'svelte';
	import type { CliDefaults, CliPermissionKey, CliPermissions, CliRuleOverride, CliTargetScope } from '$shared/script-permissions';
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

	let { saved, defaults, executorLabel, onSave, onClose, getFocusReturnTarget }: {
		saved: CliPermissions;
		defaults: CliDefaults;
		executorLabel: string;
		onSave: (policy: CliPermissions, signal: AbortSignal) => Promise<void>;
		onClose: () => void;
		getFocusReturnTarget: () => HTMLElement | null;
	} = $props();

	let mode = $state(untrack(() => saved.mode));
	let rules = $state.raw(untrack(() => ({ ...saved.rules })));
	let scope = $state<CliTargetScope>(untrack(() => saved.scope ?? 'this-executor'));
	const groups = $derived(cliPermissionGroups(mode, rules, defaults));
	const scopes = $derived(cliScopeOptions());
	const effectiveScope = $derived(
		mode === 'off'
			? m.cli_permissions_scope_none()
			: scopes.find(({ value }) => value === (mode === 'full' ? 'all-executors' : defaults.scope))?.label,
	);

	function changeRule(key: CliPermissionKey, choice: CliRuleOverride): void {
		if (mode !== 'custom') return;
		const next = { ...rules };
		if (choice === 'global') delete next[key];
		else next[key] = choice;
		rules = next;
	}

	async function save(signal: AbortSignal): Promise<void> {
		await onSave(mode === 'custom' ? { mode, rules, scope } : { mode }, signal);
	}
</script>

<PermissionDialog
	title={m.cli_permissions_title()}
	description={m.cli_permissions_description({ executor: executorLabel })}
	onSave={save}
	{onClose}
	{getFocusReturnTarget}
>
	{#snippet children(saving)}
		<PermissionEditor
			mode={{ value: mode, options: cliPermissionModes() }}
			{groups}
			disabled={saving}
			onModeChange={(value) => { mode = value; }}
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
							if (selected) scope = selected.value;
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
					onclick={() => { rules = cliReadOnlyRules(); scope = 'this-executor'; }}
				>{m.cli_permissions_read_only()}</Button>
			{:else}
				<dl class="grid min-w-0 gap-1 text-sm sm:grid-cols-2 sm:gap-4">
					<dt>{m.cli_permissions_execution_scope()}</dt>
					<dd>{effectiveScope}</dd>
				</dl>
			{/if}
		</div>
	{/snippet}
</PermissionDialog>
