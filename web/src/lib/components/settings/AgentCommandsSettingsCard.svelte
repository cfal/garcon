<script lang="ts">
	import { tick } from 'svelte';
	import { getRemoteSettings } from '$lib/context';
	import { Button } from '$lib/components/ui/button';
	import { Switch } from '$lib/components/ui/switch';
	import type { WorkspaceScriptPolicySnapshot } from '$shared/script-permissions';
	import type { AgentCommandSettingKey } from '$shared/settings';
	import * as m from '$lib/paraglide/messages.js';
	import AgentCommandCategories from './AgentCommandCategories.svelte';

	let {
		snapshot,
		disabled = false,
		onFeature,
		onEnabled,
	}: {
		snapshot: WorkspaceScriptPolicySnapshot;
		disabled?: boolean;
		onFeature: (
			base: WorkspaceScriptPolicySnapshot,
			key: AgentCommandSettingKey,
			enabled: boolean,
		) => Promise<void>;
		onEnabled: (base: WorkspaceScriptPolicySnapshot, enabled: boolean) => Promise<void>;
	} = $props();

	const id = $props.id();
	const remoteSettings = getRemoteSettings();
	let pendingWrite = $state(false);
	let saveError = $state<string | null>(null);
	let confirmingFirstApply = $state(false);
	let scriptSwitch = $state<HTMLButtonElement | null>(null);
	let confirmButton = $state<HTMLButtonElement | null>(null);
	let destroyed = false;

	$effect(() => () => {
		destroyed = true;
	});

	const commands = $derived(remoteSettings.snapshot?.features.agentCommands);
	const masterEnabled = $derived(commands?.enabled ?? snapshot.masterEnabled);
	const locked = $derived(disabled || pendingWrite);
	const showFirstApply = $derived(
		confirmingFirstApply && !snapshot.scriptsEnabled && !snapshot.scriptPolicyConfigured,
	);

	function errorMessage(cause: unknown): string {
		return cause instanceof Error ? cause.message : m.settings_save_failed();
	}

	function currentFeature(key: AgentCommandSettingKey): boolean {
		if (key === 'enabled') return masterEnabled;
		return commands?.[key] ?? true;
	}

	async function changeFeature(key: AgentCommandSettingKey, enabled: boolean): Promise<void> {
		if (locked || currentFeature(key) === enabled) return;
		const base = snapshot;
		pendingWrite = true;
		saveError = null;
		try {
			await onFeature(base, key, enabled);
		} catch (cause) {
			if (!destroyed) saveError = errorMessage(cause);
		} finally {
			if (!destroyed) pendingWrite = false;
		}
	}

	async function applyScriptsEnabled(enabled: boolean): Promise<boolean> {
		const base = snapshot;
		pendingWrite = true;
		saveError = null;
		try {
			await onEnabled(base, enabled);
			return true;
		} catch (cause) {
			if (!destroyed) saveError = errorMessage(cause);
			return false;
		} finally {
			if (!destroyed) pendingWrite = false;
		}
	}

	async function changeScriptsEnabled(enabled: boolean): Promise<void> {
		if (locked || snapshot.scriptsEnabled === enabled) return;
		saveError = null;
		if (enabled && !snapshot.scriptPolicyConfigured) {
			confirmingFirstApply = true;
			await tick();
			confirmButton?.focus();
			return;
		}
		confirmingFirstApply = false;
		await applyScriptsEnabled(enabled);
	}

	async function confirmFirstApply(): Promise<void> {
		if (locked) return;
		if (await applyScriptsEnabled(true)) confirmingFirstApply = false;
	}

	async function cancelFirstApply(): Promise<void> {
		confirmingFirstApply = false;
		saveError = null;
		await tick();
		scriptSwitch?.focus();
	}
</script>

<div class="min-w-0 space-y-3">
	<p id={`${id}-purpose`} class="text-xs text-muted-foreground">
		{m.settings_permissions_master_purpose()}
	</p>
	<div class="flex min-w-0 flex-col gap-3 sm:flex-row sm:items-center sm:gap-6">
		<div class="flex min-w-0 flex-1 items-center justify-between gap-3">
			<label for={`${id}-enabled`} class="min-w-0 text-sm font-medium text-foreground">
				{m.settings_permissions_master_enabled()}
			</label>
			<Switch
				id={`${id}-enabled`}
				bind:checked={() => masterEnabled, (checked) => void changeFeature('enabled', checked)}
				disabled={locked}
				data-permission-master
			/>
		</div>
		<div class="flex min-w-0 flex-1 items-center justify-between gap-3">
			<label for={`${id}-scripts`} class="min-w-0 text-sm font-medium text-foreground">
				{m.settings_permissions_master_script_enabled()}
			</label>
			<Switch
				bind:ref={scriptSwitch}
				id={`${id}-scripts`}
				bind:checked={
					() => snapshot.scriptsEnabled, (checked) => void changeScriptsEnabled(checked)
				}
				disabled={locked}
				aria-describedby={`${id}-purpose`}
			/>
		</div>
	</div>
	{#if showFirstApply}
		<div
			class="min-w-0 space-y-2 rounded-md border border-status-warning-border bg-status-warning/20 p-3"
		>
			<p id={`${id}-first-apply-warning`} class="text-xs">
				{m.settings_permissions_master_first_apply_warning()}
			</p>
			<div class="flex flex-wrap justify-end gap-2">
				<Button
					type="button"
					variant="outline"
					class="min-h-11 sm:min-h-9"
					disabled={locked}
					onclick={() => void cancelFirstApply()}
				>
					{m.common_cancel()}
				</Button>
				<Button
					bind:ref={confirmButton}
					type="button"
					class="min-h-11 sm:min-h-9"
					disabled={locked}
					aria-describedby={`${id}-first-apply-warning`}
					onclick={() => void confirmFirstApply()}
				>
					{locked ? m.common_saving() : m.settings_permissions_master_confirm_enable()}
				</Button>
			</div>
		</div>
	{/if}
	{#if commands && masterEnabled && !snapshot.scriptPolicyConfigured}
		<AgentCommandCategories
			{commands}
			disabled={locked}
			onToggle={(key, enabled) => void changeFeature(key, enabled)}
		/>
	{/if}
	{#if saveError}
		<p role="alert" class="wrap-anywhere text-sm text-destructive">{saveError}</p>
	{/if}
</div>
