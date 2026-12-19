<script lang="ts">
	import type { WorkspaceScriptPolicySnapshot } from '$shared/script-permissions';
	import { Button } from '$lib/components/ui/button';
	import { Switch } from '$lib/components/ui/switch';
	import * as m from '$lib/paraglide/messages.js';
	import ExecutorPermissionsRow from './ExecutorPermissionsRow.svelte';
	import type { ExecutorPermissionsSession } from './executor-permissions-session.svelte.js';

	interface LocalPending {
		readonly base: WorkspaceScriptPolicySnapshot;
		readonly enabled: boolean;
		readonly firstApply: boolean;
		readonly widening: boolean;
		readonly awaitingConfirm: boolean;
	}

	let {
		session,
		snapshot,
		localReady,
		disabled = false,
		cliDefaultsBlock = null,
		onSaveLocal,
		onDirty,
	}: {
		session: ExecutorPermissionsSession;
		snapshot: WorkspaceScriptPolicySnapshot;
		localReady: boolean | null;
		disabled?: boolean;
		cliDefaultsBlock?: string | null;
		onSaveLocal: (base: WorkspaceScriptPolicySnapshot, enabled: boolean) => Promise<void>;
		onDirty?: (dirty: boolean) => void;
	} = $props();

	const id = $props.id();
	const rows = $derived(session.rows);
	const localLabel = $derived(m.settings_permissions_table_local());
	let localPending = $state.raw<LocalPending | null>(null);
	let localSaving = $state(false);
	let localError = $state<string | null>(null);
	let localConfirmButton = $state<HTMLButtonElement | HTMLAnchorElement | null>(null);
	let remoteDirty = $state.raw<Record<string, boolean>>({});
	let destroyed = false;

	const localReads = $derived(localPending?.enabled ?? snapshot.localScriptLimits.allowWorkspaceReads);
	const localStatus = $derived.by(() => {
		if (localReady === null) return m.settings_permissions_table_unknown();
		return localReady
			? m.settings_permissions_table_status_ready()
			: m.settings_permissions_table_status_unavailable();
	});
	const localStale = $derived(
		localPending !== null &&
			(snapshot.policyRevision !== localPending.base.policyRevision ||
				snapshot.localScriptLimits.allowWorkspaceReads !==
					localPending.base.localScriptLimits.allowWorkspaceReads ||
				snapshot.scriptPolicyConfigured !== localPending.base.scriptPolicyConfigured),
	);
	const localBusy = $derived(disabled || localSaving);
	const localNeedsConfirm = $derived(
		localPending !== null && localPending.awaitingConfirm && !localSaving,
	);
	const dirty = $derived(localPending !== null || Object.values(remoteDirty).some(Boolean));

	$effect.pre(() => {
		session.observeCliDefaults(snapshot.cliDefaults);
	});

	$effect(() => {
		onDirty?.(dirty);
	});

	$effect(() => {
		if (localNeedsConfirm && !localStale && localConfirmButton) localConfirmButton.focus();
	});

	$effect(() => () => {
		destroyed = true;
		onDirty?.(false);
	});

	function setRowDirty(executorId: string, value: boolean): void {
		if ((remoteDirty[executorId] ?? false) === value) return;
		remoteDirty = { ...remoteDirty, [executorId]: value };
	}

	function toggleLocalReads(checked: boolean): void {
		if (localBusy) return;
		const firstApply = !snapshot.scriptPolicyConfigured;
		const widening = !snapshot.localScriptLimits.allowWorkspaceReads && checked;
		const awaitingConfirm = firstApply || widening;
		const pending: LocalPending = {
			base: snapshot,
			enabled: checked,
			firstApply,
			widening,
			awaitingConfirm,
		};
		localPending = pending;
		localError = null;
		if (!awaitingConfirm) void applyLocal(pending);
	}

	async function applyLocal(pending: LocalPending): Promise<void> {
		localSaving = true;
		localError = null;
		try {
			await onSaveLocal(pending.base, pending.enabled);
			if (destroyed) return;
			if (localPending === pending) localPending = null;
		} catch (error) {
			if (destroyed) return;
			if (localPending === pending) {
				localError =
					error instanceof Error && error.message ? error.message : m.settings_save_failed();
				localPending = { ...pending, awaitingConfirm: true };
			}
		} finally {
			if (!destroyed) localSaving = false;
		}
	}

	function confirmLocal(): void {
		if (!localPending || localBusy || localStale) return;
		const pending = { ...localPending, awaitingConfirm: false };
		localPending = pending;
		void applyLocal(pending);
	}

	function cancelLocal(): void {
		if (localSaving) return;
		localPending = null;
		localError = null;
	}

	function reviewLocal(): void {
		if (!localPending || localSaving) return;
		const enabled = localPending.enabled;
		const base = snapshot;
		if (base.localScriptLimits.allowWorkspaceReads === enabled) {
			localPending = null;
			localError = null;
			return;
		}
		const firstApply = !base.scriptPolicyConfigured;
		const widening = !base.localScriptLimits.allowWorkspaceReads && enabled;
		const pending: LocalPending = {
			base,
			enabled,
			firstApply,
			widening,
			awaitingConfirm: firstApply || widening,
		};
		localPending = pending;
		localError = null;
		if (!pending.awaitingConfirm) void applyLocal(pending);
	}
</script>

<div class="min-w-0">
	<div
		aria-hidden="true"
		class="hidden border-y border-border py-2 text-xs font-medium text-muted-foreground md:grid md:grid-cols-[minmax(0,1.15fr)_minmax(0,0.65fr)_minmax(0,1fr)_minmax(0,0.95fr)_minmax(0,1fr)] md:gap-x-3"
	>
		<span>{m.settings_permissions_table_column_executor()}</span>
		<span>{m.settings_permissions_table_column_status()}</span>
		<span>{m.settings_permissions_table_column_reads()}</span>
		<span>{m.settings_permissions_table_column_cli()}</span>
		<span>{m.settings_permissions_table_column_management()}</span>
	</div>

	<div class="grid min-w-0 gap-3 md:gap-0">
		<div
			data-permission-executor="local"
			tabindex="-1"
			class="grid min-w-0 gap-3 rounded-md border border-border p-3 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-background md:grid-cols-[minmax(0,1.15fr)_minmax(0,0.65fr)_minmax(0,1fr)_minmax(0,0.95fr)_minmax(0,1fr)] md:items-start md:gap-x-3 md:gap-y-2 md:rounded-none md:border-0 md:border-b md:border-border md:p-0 md:py-3"
		>
			<div class="min-w-0">
				<div class="wrap-anywhere text-sm font-medium">{localLabel}</div>
			</div>

			<div class="grid min-w-0 gap-1">
				<span class="text-xs text-muted-foreground md:sr-only"
					>{m.settings_permissions_table_column_status()}</span
				>
				<span class="text-sm">{localStatus}</span>
			</div>

			<div class="grid min-w-0 gap-1">
				<span class="text-xs text-muted-foreground md:sr-only"
					>{m.settings_permissions_table_column_reads()}</span
				>
				<Switch
					id={`${id}-local-reads`}
					aria-label={m.settings_permissions_table_reads_named({ executor: localLabel })}
					checked={localReads}
					disabled={localBusy}
					onCheckedChange={toggleLocalReads}
				/>
			</div>

			<div class="grid min-w-0 gap-1">
				<span class="text-xs text-muted-foreground md:sr-only"
					>{m.settings_permissions_table_column_cli()}</span
				>
				<span class="text-sm">{m.settings_permissions_table_local_cli()}</span>
			</div>

			<div class="grid min-w-0 gap-1">
				<span class="text-xs text-muted-foreground md:sr-only"
					>{m.settings_permissions_table_column_management()}</span
				>
				<span class="text-sm text-muted-foreground"
					>{m.settings_permissions_table_not_available()}</span
				>
			</div>

			{#if localSaving}
				<p role="status" class="text-xs text-muted-foreground md:col-span-5">
					{m.common_saving()}
				</p>
			{:else if localPending}
				{#if localStale}
					<div
						class="grid min-w-0 gap-2 rounded-md border border-status-warning-border bg-muted/30 p-3 text-sm md:col-span-5"
						role="alert"
					>
						<p>{m.settings_permissions_table_stale_workspace()}</p>
						{#if localError}
							<p class="wrap-anywhere text-xs text-destructive">{localError}</p>
						{/if}
						<div class="flex flex-wrap justify-end gap-2">
							<Button type="button" variant="outline" disabled={localBusy} onclick={cancelLocal}>
								{m.common_cancel()}
							</Button>
							<Button type="button" variant="outline" disabled={localBusy} onclick={reviewLocal}>
								{m.settings_permissions_table_review_settings()}
							</Button>
						</div>
					</div>
				{:else if localPending.awaitingConfirm}
					<div
						class="grid min-w-0 gap-2 rounded-md border border-status-warning-border bg-muted/30 p-3 text-sm md:col-span-5"
						role="group"
						aria-labelledby={`${id}-local-confirm`}
					>
						<p id={`${id}-local-confirm`} class="font-medium text-status-warning-muted-foreground">
							{m.settings_permissions_table_local_confirm_title()}
						</p>
						{#if localPending.firstApply}
							<p class="text-xs">{m.settings_permissions_table_local_first_apply()}</p>
						{/if}
						{#if localPending.widening}
							<p class="text-xs">
								{m.settings_permissions_table_widening_reads({ executor: localLabel })}
							</p>
						{/if}
						{#if localError}
							<p role="alert" class="wrap-anywhere text-xs text-destructive">{localError}</p>
						{/if}
						<div class="flex flex-wrap justify-end gap-2">
							<Button type="button" variant="outline" disabled={localBusy} onclick={cancelLocal}>
								{m.common_cancel()}
							</Button>
							<Button
								type="button"
								disabled={localBusy || localStale}
								onclick={confirmLocal}
								bind:ref={localConfirmButton}
							>
								{m.settings_permissions_table_confirm_apply()}
							</Button>
						</div>
					</div>
				{/if}
			{/if}
		</div>

		{#each rows as row (row.executorId)}
			<ExecutorPermissionsRow
				{session}
				{row}
				workspace={snapshot}
				cliDefaultsBlock={cliDefaultsBlock ?? (disabled ? m.settings_permissions_section_saving() : null)}
				onDirtyChange={(value) => setRowDirty(row.executorId, value)}
			/>
		{/each}
	</div>
</div>
