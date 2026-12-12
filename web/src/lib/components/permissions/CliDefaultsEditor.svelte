<script lang="ts">
	import type { CliDefaults, CliPermissionKey, CliPermissionValue, CliTargetScope } from '$shared/script-permissions';
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';
	import PermissionEditor from './PermissionEditor.svelte';
	import { cliDefaultGroups, cliScopeOptions } from './cli-permission-editor';

	let { defaults, onSave }: {
		defaults: CliDefaults;
		onSave: (defaults: CliDefaults) => Promise<void>;
	} = $props();

	let changes = $state.raw<CliDefaults['rules']>({});
	let scopeOverride = $state<CliTargetScope>();
	let saving = $state(false);
	let error = $state<string | null>(null);
	const changed = $derived(Object.keys(changes).length > 0 || scopeOverride !== undefined);
	const groups = $derived(cliDefaultGroups({ ...defaults.rules, ...changes }));
	const scopeOptions = $derived(cliScopeOptions());

	function changeRule(rule: CliPermissionKey, value: CliPermissionValue): void {
		if (!saving) changes = { ...changes, [rule]: value };
	}

	async function save(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (!changed || saving) return;
		saving = true;
		error = null;
		try {
			await onSave({ rules: { ...defaults.rules, ...changes }, scope: scopeOverride ?? defaults.scope });
			changes = {};
			scopeOverride = undefined;
		} catch (cause) {
			error = cause instanceof Error ? cause.message : m.settings_save_failed();
		} finally {
			saving = false;
		}
	}
</script>

<form class="min-w-0 space-y-3 border-t border-border pt-3" onsubmit={save}>
	<h3 class="text-sm font-semibold">{m.cli_permissions_defaults()}</h3>
	<p class="text-xs text-muted-foreground">{m.cli_permissions_defaults_scope()}</p>
	<label class="grid min-w-0 items-center gap-1 text-sm sm:grid-cols-2 sm:gap-4">
		<span>{m.cli_permissions_execution_scope()}</span>
		<select
			class="select-native min-h-11 w-full min-w-0 text-base"
			value={scopeOverride ?? defaults.scope}
			disabled={saving}
			onchange={(event) => {
				scopeOverride = scopeOptions.find(({ value }) => value === event.currentTarget.value)?.value;
			}}
		>
			{#each scopeOptions as option (option.value)}
				<option value={option.value}>{option.label}</option>
			{/each}
		</select>
	</label>
	<PermissionEditor {groups} disabled={saving} onRuleChange={changeRule} />
	{#if error}<p role="alert" class="wrap-anywhere text-sm text-destructive">{error}</p>{/if}
	<div class="flex justify-end gap-2">
		{#if changed}
			<Button type="button" variant="outline" disabled={saving} onclick={() => { changes = {}; scopeOverride = undefined; error = null; }}>
				{m.common_cancel()}
			</Button>
		{/if}
		<Button type="submit" disabled={!changed || saving}>{saving ? m.common_saving() : m.common_save()}</Button>
	</div>
</form>
