<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Button } from '$lib/components/ui/button';
	import type {
		EffectiveScriptPolicy,
		ScriptPermissionKey,
		ScriptPermissions,
		ScriptRuleOverride,
	} from '$shared/script-permissions';
	import * as m from '$lib/paraglide/messages.js';
	import PermissionEditor from './PermissionEditor.svelte';
	import PermissionDialog from './PermissionDialog.svelte';
	import {
		scriptPermissionGroups,
		scriptPermissionModes,
		scriptRuleLockReason,
		type ScriptMode,
	} from './script-permission-editor';

	let {
		saved,
		effective,
		policyRevision,
		chatTitle,
		approvals,
		unavailable = false,
		loadError,
		onRefresh,
		onSave,
		onClose,
		getFocusReturnTarget,
	}: {
		saved?: ScriptPermissions;
		effective?: EffectiveScriptPolicy;
		policyRevision?: string;
		chatTitle: string;
		approvals?: Snippet<[saving: boolean]>;
		unavailable?: boolean;
		loadError?: string | null;
		onRefresh?: () => void;
		onSave: (policy: ScriptPermissions, signal: AbortSignal, revision?: string) => Promise<void>;
		onClose: () => void;
		getFocusReturnTarget: () => HTMLElement | null;
	} = $props();

	let draft = $state.raw<{
		mode: ScriptMode;
		rules: ScriptPermissions['rules'];
		revision?: string;
	}>();
	const mode = $derived(draft?.mode ?? saved?.mode);
	const rules = $derived(draft ? draft.rules : saved?.rules);
	const groups = $derived(mode && effective ? scriptPermissionGroups(mode, rules, effective, !!draft) : []);
	const stale = $derived(draft !== undefined && draft.revision !== policyRevision);

	function changeMode(value: ScriptMode): void {
		draft = { mode: value, rules, revision: draft ? draft.revision : policyRevision };
	}

	function changeRule(key: ScriptPermissionKey, choice: ScriptRuleOverride): void {
		if (mode !== 'custom' || !effective || scriptRuleLockReason(effective[key].constraint)) return;
		const next = { ...rules };
		if (choice === 'global') delete next[key];
		else next[key] = choice;
		draft = { mode, rules: next, revision: draft ? draft.revision : policyRevision };
	}

	async function save(signal: AbortSignal): Promise<void> {
		if (!mode || unavailable || stale) throw new Error(m.script_permissions_policy_unavailable());
		await onSave(
			mode === 'custom' ? { mode, rules: { ...rules } } : { mode },
			signal,
			draft ? draft.revision : policyRevision,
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
			<p role="status" class="text-sm">{m.script_permissions_target_changed()}</p>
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
		{#if mode && effective}
			{#if effective.chat_id.constraint === 'workspace-disabled'}
				<p class="text-sm">{m.script_permissions_master_disabled()}</p>
			{:else if Object.values(effective).some((rule) => rule.constraint === 'workspace-disabled')}
				<p class="text-sm">{m.script_permissions_workspace_disabled()}</p>
			{/if}
			<PermissionEditor
				mode={{ value: mode, options: scriptPermissionModes() }}
				{groups}
				disabled={saving || unavailable || stale}
				onModeChange={changeMode}
				onRuleChange={changeRule}
			/>
		{/if}
		{#if approvals}{@render approvals(saving)}{/if}
	{/snippet}
</PermissionDialog>
