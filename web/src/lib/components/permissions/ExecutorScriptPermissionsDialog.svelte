<script lang="ts">
	import { onMount } from 'svelte';
	import type { CliPermissions, ExecutorScriptPolicySnapshot, WorkspaceScriptPolicySnapshot } from '$shared/script-permissions';
	import {
		getExecutorScriptPolicy,
		getWorkspaceScriptPolicy,
		setExecutorScriptPermissions,
	} from '$lib/api/script-permissions';
	import { Switch } from '$lib/components/ui/switch';
	import * as m from '$lib/paraglide/messages.js';
	import CliPermissionsDialog from './CliPermissionsDialog.svelte';

	let { evaluationAvailable, executorId, executorLabel, onClose, getFocusReturnTarget, onCommitted }: {
		evaluationAvailable: boolean;
		executorId: string;
		executorLabel: string;
		onClose: () => void;
		getFocusReturnTarget: () => HTMLElement | null;
		onCommitted: () => void;
	} = $props();

	let executor = $state.raw<ExecutorScriptPolicySnapshot>();
	let workspace = $state.raw<WorkspaceScriptPolicySnapshot>();
	let loadError = $state<string | null>(null);
	let reads = $state<boolean>();
	let management = $state<boolean>();
	const id = $props.id();

	onMount(() => {
		const target = executorId;
		const request = new AbortController();
		void Promise.all([
			getExecutorScriptPolicy(target, request.signal),
			getWorkspaceScriptPolicy(request.signal),
		]).then(([policy, defaults]) => {
			if (request.signal.aborted || executorId !== target) return;
			executor = policy;
			workspace = defaults;
		}).catch((error: unknown) => {
			if (!request.signal.aborted && executorId === target) {
				loadError = error instanceof Error ? error.message : m.cli_permissions_unavailable();
			}
		});
		return () => request.abort();
	});

	async function save(cliPermissions: CliPermissions, signal: AbortSignal): Promise<void> {
		const target = executorId;
		const saved = executor;
		if (!saved || saved.executorId !== target) throw new Error(m.cli_permissions_unavailable());
		await setExecutorScriptPermissions(target, {
			policyRevision: saved.policyRevision,
			scriptLimits: { allowWorkspaceReads: reads ?? saved.scriptLimits.allowWorkspaceReads },
			cliPermissions,
			allowExecutorManagement: management ?? saved.allowExecutorManagement,
		}, signal);
		if (!signal.aborted && executorId === target) onCommitted();
	}
</script>

<CliPermissionsDialog
	saved={executor?.cliPermissions}
	defaults={workspace?.cliDefaults}
	effective={executor?.effectiveCliPermissions}
	{executorLabel}
	{loadError}
	onSave={save}
	{onClose}
	{getFocusReturnTarget}
>
	{#snippet extras(saving, mode)}
		{#if executor}
			{#if !evaluationAvailable}
				<p role="status" class="text-xs text-muted-foreground">{m.script_evaluation_unavailable()}</p>
			{/if}
			<div class="grid min-w-0 gap-2 border-t border-border pt-3">
				<div class="flex min-w-0 flex-wrap items-center justify-between gap-2">
					<label for={`${id}-management`} class="text-sm">{m.executors_allow_management()}</label>
					<Switch
						id={`${id}-management`}
						checked={management ?? executor.allowExecutorManagement}
						disabled={saving || mode === 'off'}
						onCheckedChange={(checked) => { management = checked; }}
					/>
				</div>
				<p class="text-xs text-muted-foreground">
					{mode === 'off' ? m.cli_permissions_management_off() : m.executors_management_warning()}
				</p>
			</div>
			<div class="grid min-w-0 gap-2 border-t border-border pt-3">
				<div class="flex min-w-0 flex-wrap items-center justify-between gap-2">
					<label for={`${id}-script-reads`} class="text-sm">{m.script_permissions_executor_reads()}</label>
					<Switch
						id={`${id}-script-reads`}
						checked={reads ?? executor.scriptLimits.allowWorkspaceReads}
						disabled={saving}
						onCheckedChange={(checked) => { reads = checked; }}
					/>
				</div>
				<p class="text-xs text-muted-foreground">{m.script_permissions_workspace_read_risk()}</p>
			</div>
		{/if}
	{/snippet}
</CliPermissionsDialog>
