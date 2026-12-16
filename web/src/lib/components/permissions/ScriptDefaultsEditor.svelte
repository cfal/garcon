<script lang="ts">
	import type { ExecutorScriptLimits, ScriptDefaults, ScriptPermissionKey, ScriptPermissionValue } from '$shared/script-permissions';
	import { Button } from '$lib/components/ui/button';
	import { Switch } from '$lib/components/ui/switch';
	import * as m from '$lib/paraglide/messages.js';
	import PermissionEditor from './PermissionEditor.svelte';
	import { scriptDefaultGroups } from './script-permission-editor';

	let { rules, limits, enabled, initialSetup = false, onSave }: {
		rules: ScriptDefaults;
		limits: ExecutorScriptLimits;
		enabled: boolean;
		initialSetup?: boolean;
		onSave: (rules: ScriptDefaults, limits: ExecutorScriptLimits, enabled: boolean) => Promise<void>;
	} = $props();

	let changes = $state.raw<ScriptDefaults>({});
	let readOverride = $state<boolean>();
	let enabledOverride = $state<boolean>();
	let saving = $state(false);
	let error = $state<string | null>(null);
	const changed = $derived(
		Object.keys(changes).length > 0 || readOverride !== undefined || enabledOverride !== undefined,
	);
	const canSave = $derived(!saving && (initialSetup || changed));
	const reads = $derived(readOverride ?? limits.allowWorkspaceReads);
	const groups = $derived(scriptDefaultGroups({ ...rules, ...changes }));
	const id = $props.id();

	function changeRule(rule: ScriptPermissionKey, value: ScriptPermissionValue): void {
		if (saving) return;
		changes = { ...changes, [rule]: value };
	}

	async function save(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (!canSave) return;
		saving = true;
		error = null;
		try {
			await onSave({ ...rules, ...changes }, { allowWorkspaceReads: reads }, enabledOverride ?? enabled);
			changes = {};
			readOverride = undefined;
			enabledOverride = undefined;
		} catch (cause) {
			error = cause instanceof Error ? cause.message : m.settings_save_failed();
		} finally {
			saving = false;
		}
	}
</script>

<form class="min-w-0 space-y-3 border-t border-border pt-3" onsubmit={save}>
	{#if initialSetup}
		<p class="text-sm">{m.script_permissions_discovery_rule({ rule: m.script_permissions_rule_chat_id() })}</p>
	{/if}
	<div class="flex min-w-0 flex-wrap items-center justify-between gap-2">
		<label class="min-w-0 text-sm" for={`${id}-enabled`}>{m.script_permissions_enable()}</label>
		<Switch
			id={`${id}-enabled`}
			checked={enabledOverride ?? enabled}
			disabled={saving}
			onCheckedChange={(checked) => { enabledOverride = checked; }}
		/>
	</div>
	<div class="flex min-w-0 flex-wrap items-center justify-between gap-2">
		<label class="min-w-0 text-sm" for={`${id}-reads`}>{m.script_permissions_local_reads()}</label>
		<Switch
			id={`${id}-reads`}
			checked={reads}
			disabled={saving}
			onCheckedChange={(checked) => { readOverride = checked; }}
		/>
	</div>
	<p class="text-xs text-muted-foreground">{m.script_permissions_workspace_read_risk()}</p>
	<PermissionEditor {groups} disabled={saving} onRuleChange={changeRule} />
	{#if error}<p role="alert" class="wrap-anywhere text-sm text-destructive">{error}</p>{/if}
	<div class="flex justify-end gap-2">
		{#if changed}
			<Button type="button" variant="outline" disabled={saving} onclick={() => {
				changes = {};
				readOverride = undefined;
				enabledOverride = undefined;
				error = null;
			}}>
				{m.common_cancel()}
			</Button>
		{/if}
		<Button type="submit" disabled={!canSave}>
			{#if saving}
				{m.common_saving()}
			{:else if initialSetup}
				{m.script_permissions_apply_defaults()}
			{:else}
				{m.common_save()}
			{/if}
		</Button>
	</div>
</form>
