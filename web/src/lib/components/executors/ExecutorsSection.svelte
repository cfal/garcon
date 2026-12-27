<script lang="ts">
	import * as m from '$lib/paraglide/messages.js';
	import { onDestroy, onMount } from 'svelte';
	import Plus from '@lucide/svelte/icons/plus';
	import Pencil from '@lucide/svelte/icons/pencil';
	import Copy from '@lucide/svelte/icons/copy';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import { Button } from '$lib/components/ui/button';
	import { getAppShell, getExecutors } from '$lib/context';
	import { executorStatus } from '$lib/executors/executors-store.svelte.js';
	import { copyToClipboard } from '$lib/utils/clipboard';
	import type { ExecutorSnapshot } from '$shared/executors';
	import { discardCredentialsOnSessionChange } from '$lib/components/auth/discard-credentials.svelte.js';
	import { ExecutorEditor } from './executor-editor.svelte.js';

	import ExecutorPolicyEditor from '../permissions/ExecutorPolicyEditor.svelte';
	import PolicySummary from '../permissions/PolicySummary.svelte';
	import type { ScriptPermissionKey } from '$shared/script-permissions';
	let policy = $state.raw<{ id: string | null; label: string; ruleKey?: ScriptPermissionKey }>();
	const appShell = getAppShell();
	const executors = getExecutors();
	const editor = new ExecutorEditor(executors);
	let editorOpen = $state(false);
	let copied = $state(false);
	let content = $state<HTMLElement | null>(null);
	const inputClass = 'h-10 w-full min-w-0 rounded-md border border-input bg-background px-3';
	const saveButtonLabel = $derived.by(() => {
		if (editor.busy) return m.common_saving();
		if (editor.id) return m.common_save();
		return m.executors_add();
	});
	const connectionUrlDescription = $derived(
		editor.withoutTls ? 'executor-url-hint executor-tls-warning' : 'executor-url-hint',
	);

	onMount(() => {
		void executors.refresh();
	});
	onDestroy(() => editor.clear());
	discardCredentialsOnSessionChange(() => editor.discardConnectionUrl());

	function beginCreate(): void {
		editor.clear();
		editorOpen = true;
	}

	function beginEdit(executor: ExecutorSnapshot): void {
		editorOpen = true;
		void editor.edit(executor);
	}

	function openPermissions(executor: ExecutorSnapshot): void {
		policy = { id: executor.id, label: executor.label };
	}

	$effect(() => {
		const target = appShell.permissionTarget;
		if (!target) return;
		const executor = target.executorId ? executors.get(target.executorId) : undefined;
		if (target.executorId && !executor && !executors.hasSnapshot && !executors.error) return;
		if (executor) openPermissions(executor);
		else if (target.executorId)
			policy = { id: target.executorId, label: m.workspace_executor_unavailable() };
		else if (target.ruleKey)
			policy = {
				id: 'local',
				label: executors.get('local')?.label ?? 'Local',
				ruleKey: target.ruleKey,
			};
		else if (target.section === 'defaults') policy = { id: null, label: m.executor_policy_initial() };
		else policy = undefined;
		appShell.consumePermissionTarget(target.token);
	});

	function closeEditor(): void {
		editor.clear();
		editorOpen = false;
		copied = false;
	}

	async function removeExecutor(): Promise<void> {
		if (await editor.remove()) closeEditor();
	}

	async function copyExportCommand(): Promise<void> {
		const command = editor.exportCommand;
		if (!command) return;
		copied = await copyToClipboard(command, content ?? undefined, () => editor.exportCommand === command);
		if (!copied) editor.error = m.executors_copy_command_failed();
	}

	function connectionLabel(executor: ExecutorSnapshot): string {
		if (executor.kind === 'local') return m.executor_policy_machine();
		if (executor.direction === 'executor-connects') return m.executors_worker_connects();
		return m.executors_controller_connects();
	}

	function bulkStatus(availability: NonNullable<ExecutorSnapshot['bulk']>['availability']): string {
		switch (availability) {
			case 'ready':
				return m.executors_bulk_ready();
			case 'connecting':
				return m.executors_bulk_connecting();
			case 'reconnecting':
				return m.executors_bulk_reconnecting();
			case 'offline':
				return m.executors_bulk_offline();
		}
	}
</script>

<div bind:this={content} class="min-w-0 space-y-4">
	{#if policy}
		{#key policy}
			<ExecutorPolicyEditor
				executorId={policy.id}
				label={policy.label}
				ruleKey={policy.ruleKey}
				onClose={() => (policy = undefined)}
			/>
		{/key}
	{:else if !editorOpen}
		<div class="flex flex-wrap items-center justify-between gap-2">
			<Button
				variant="outline"
				onclick={() => (policy = { id: null, label: m.executor_policy_initial() })}
				>{m.executor_policy_defaults_button()}</Button
			>
			<Button onclick={beginCreate}><Plus class="size-4" />{m.executors_add()}</Button>
		</div>
		{#if executors.error}<p role="alert" class="text-sm text-destructive">
				{executors.error}<Button variant="link" onclick={() => void executors.refresh()}
					>{m.common_retry()}</Button
				>
			</p>{/if}
		{#if executors.loading && executors.executors.length === 0}<p role="status">
				{m.common_loading()}
			</p>{/if}
		<ul class="@container divide-y divide-border border-y border-border">
			{#each executors.executors as executor (executor.id)}
				<svelte:boundary>
					<li class="flex min-w-0 flex-wrap items-center gap-1 py-3">
						<div class="min-w-0 wrap-anywhere @max-[26rem]:basis-full @min-[26rem]:flex-1">
							<div class="text-sm font-medium">{executor.label}</div>
							<p class="text-xs text-muted-foreground">
								{executorStatus(executor)} · {connectionLabel(executor)}
							</p>
							<PolicySummary executorId={executor.id} />
							{#if executor.bulk}
								<p class="text-xs text-muted-foreground">
									{bulkStatus(executor.bulk.availability)}
								</p>
								{#if executor.bulk.lastError}<p class="mt-1 break-words text-xs text-destructive">
										{executor.bulk.lastError.message}
									</p>{/if}
							{/if}
							{#if executor.lastError}<p class="mt-1 break-words text-xs text-destructive">
									{executor.lastError.message}
								</p>{/if}
						</div>
						<Button
							variant="link"
							class="min-h-10 @max-[26rem]:ps-0"
							size="sm"
							type="button"
							aria-label={m.settings_permissions_entry_named({ executor: executor.label })}
							title={m.settings_permissions_entry_named({ executor: executor.label })}
							onclick={() => openPermissions(executor)}
							>{m.settings_permissions_entry_link()}</Button
						>
						{#if executor.kind === 'remote'}
							<Button
								variant="ghost"
								size="icon-sm"
								aria-label={m.executors_edit_named({ label: executor.label })}
								title={m.executors_edit_named({ label: executor.label })}
								onclick={() => beginEdit(executor)}><Pencil class="size-4" /></Button
							>
						{/if}
					</li>
					{#snippet failed()}<li class="py-3 text-sm text-destructive">
							{m.executors_display_failed()}
						</li>{/snippet}
				</svelte:boundary>
			{/each}
		</ul>
	{:else}
		<form
			class="space-y-4"
			onsubmit={(event) => {
				event.preventDefault();
				if (!editor.confirmDelete) void editor.save();
			}}
		>
			<div class="flex items-center gap-2">
				<Button
					type="button"
					variant="ghost"
					size="icon-sm"
					onclick={closeEditor}
					aria-label={m.executors_back()}
					title={m.executors_back()}><ArrowLeft class="size-4" /></Button
				>
				<h3 class="text-sm font-medium">{editor.id ? m.executors_edit() : m.executors_add()}</h3>
			</div>
			<label class="block space-y-1 text-sm"
				>{m.executors_name()}<input
					id="executor-label"
					class={`${inputClass} text-base pointer-fine:text-sm`}
					bind:value={editor.label}
					required
					maxlength="100"
					disabled={editor.busy}
				/></label
			>
			<label class="block space-y-1 text-sm"
				>{m.executors_connection_direction()}
				<select
					id="executor-direction"
					class={`${inputClass} text-base pointer-fine:text-sm`}
					bind:value={editor.direction}
					disabled={!editor.canEditConnection}
				>
					<option value="executor-connects">{m.executors_worker_connects()}</option>
					<option value="controller-connects">{m.executors_controller_connects()}</option>
				</select>
			</label>
			{#if editor.showsSavedTarget}
				<div class="space-y-1 text-sm">
					<p>{m.executors_saved_address()}</p>
					<p id="executor-saved-address" class="break-all font-mono text-xs text-muted-foreground">
						{editor.savedTargetUrl}
					</p>
				</div>
			{/if}
			{#if editor.acceptsConnectionUrl}
				<label class="block space-y-1 text-sm"
					>{editor.showsSavedTarget ? m.executors_replacement_connection_url() : m.executors_connection_url()}
					<input
						id="executor-url"
						class={`${inputClass} text-base pointer-fine:text-sm`}
						type="text"
						bind:value={editor.connectionUrl}
						required={editor.requiresConnectionUrl}
						autocomplete="off"
						spellcheck={false}
						disabled={!editor.canEditConnection}
						aria-describedby={connectionUrlDescription}
					/>
				</label>
				<p id="executor-url-hint" class="text-xs text-muted-foreground">
					{editor.showsSavedTarget ? m.executors_replace_connection_hint() : m.executors_paste_connection_hint()}
					{m.executors_secret_warning()}
				</p>
			{/if}
			{#if editor.convertsToWorkerConnects}
				<p id="executor-convert-hint" class="text-xs text-muted-foreground">
					{m.executors_convert_to_worker_hint()}
				</p>
			{/if}
			{#if editor.withoutTls}
				<p id="executor-tls-warning" role="alert" class="text-sm text-destructive">
					{m.executors_no_tls_warning()}
				</p>
			{/if}
			{#if editor.showsWorkerOnboarding && editor.exportCommand}
				<div class="space-y-2 rounded-md border border-border bg-muted/50 p-3 text-sm">
					<p id="executor-export-save-first" class="text-xs text-muted-foreground">
						{m.executors_export_save_first()}
					</p>
					<p>{m.executors_export_instructions()}</p>
					<div class="flex min-w-0 items-start gap-2">
						<code id="executor-export-command" class="min-w-0 flex-1 break-all font-mono text-xs"
							>{editor.exportCommand}</code
						>
						<Button
							type="button"
							variant="outline"
							size="icon-sm"
							title={m.executors_copy_command()}
							aria-label={m.executors_copy_command()}
							disabled={editor.busy}
							onclick={copyExportCommand}><Copy class="size-4" /></Button
						>
					</div>
					{#if copied}<p role="status" class="text-xs text-muted-foreground">{m.common_copied()}</p>{/if}
					<p class="text-xs text-muted-foreground">
						{m.executors_export_start()}
					</p>
				</div>
			{/if}
			<label class="flex items-center gap-2 text-sm"
				><input
					id="executor-insecure"
					type="checkbox"
					bind:checked={editor.noTls}
					disabled={!editor.canEditConnection}
				/>{m.executors_allow_no_tls()}</label
			>
			{#if editor.direction === 'controller-connects' && !editor.withoutTls}
				<label class="flex items-center gap-2 text-sm"
					><input
						id="executor-unverified-tls"
						type="checkbox"
						bind:checked={editor.allowUnverifiedTls}
						disabled={!editor.canEditConnection}
					/>{m.executors_allow_unverified_tls()}</label
				>
				{#if editor.allowUnverifiedTls}
					<p role="alert" class="text-sm text-destructive">
						{m.executors_unverified_tls_warning()}
					</p>
				{/if}
			{/if}
			{#if editor.id}<label class="flex items-center gap-2 text-sm"
					><input
						type="checkbox"
						bind:checked={editor.enabled}
						disabled={editor.busy}
					/>{m.executors_enabled()}</label
				>{/if}
			{#if editor.connectionLoadError || editor.canRetryConnectionLoad}
				<div class="space-y-2 text-sm">
					{#if editor.connectionLoadError}
						<div role="alert" class="space-y-1 text-destructive">
							<p>{m.executors_connection_load_failed()}</p>
							<p class="break-words text-xs">{editor.connectionLoadError}</p>
						</div>
					{/if}
					<Button
						type="button"
						variant="outline"
						size="sm"
						disabled={!editor.canRetryConnectionLoad}
						onclick={() => void editor.retryConnectionLoad()}>{m.common_retry()}</Button
					>
				</div>
			{/if}
			{#if editor.error}<p role="alert" class="break-words text-sm text-destructive">
					{editor.error}
				</p>{/if}
			{#if editor.confirmDelete}
				<p id="executor-delete-warning" role="status" class="text-sm text-muted-foreground">
					{m.executors_delete_warning()}
				</p>
			{/if}
			{#if !editor.id}{@render defaults()}{/if}
			<div class="flex flex-wrap items-center justify-between gap-2 border-t border-border pt-4">
				{#if editor.id && editor.confirmDelete}
					<div class="flex flex-wrap gap-2">
						<Button
							type="button"
							variant="destructive"
							disabled={editor.busy}
							aria-describedby="executor-delete-warning"
							onclick={removeExecutor}
							>{editor.busy ? m.common_deleting() : m.executors_delete_confirm()}</Button
						>
						<Button
							type="button"
							variant="ghost"
							disabled={editor.busy}
							onclick={() => (editor.confirmDelete = false)}>{m.common_cancel()}</Button
						>
					</div>
				{:else if editor.id}
					<Button
						type="button"
						variant="ghost"
						size="icon-sm"
						aria-label={m.executors_delete()}
						title={m.executors_delete()}
						disabled={editor.busy}
						onclick={() => (editor.confirmDelete = true)}><Trash2 class="size-4" /></Button
					>
				{:else}
					<span></span>
				{/if}
				{#if !editor.confirmDelete}
					<Button
						type="submit"
						disabled={!editor.canSave}
						>{saveButtonLabel}</Button
					>
				{/if}
			</div>
		</form>
	{/if}
</div>

{#snippet defaults()}
	<div class="flex flex-wrap items-center justify-between gap-2 rounded-lg border bg-muted/50 p-4">
		<div>
			<h4 class="text-sm font-medium">{m.executor_policy_initial()}</h4>
			<PolicySummary executorId={null} />
			<p class="mt-1 text-xs text-muted-foreground">{m.executor_policy_copy()}</p>
		</div>
		<Button
			type="button"
			variant="link"
			disabled={editor.busy}
			onclick={() => (policy = { id: null, label: m.executor_policy_initial() })}
			>{m.executor_policy_defaults()}</Button
		>
	</div>
{/snippet}
