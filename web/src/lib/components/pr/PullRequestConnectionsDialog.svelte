<script lang="ts">
	import Plus from '@lucide/svelte/icons/plus';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import { untrack } from 'svelte';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import { getExecutors, getMinuteClock } from '$lib/context';
	import type { PullRequestsStore } from '$lib/git/pull-requests/pull-requests-store.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { errorMessage } from '$lib/utils/error-message.js';
	import { formatRelativeTimestamp } from '$lib/utils/relative-timestamp.js';
	import type { PullRequestConnection } from '$shared/pull-request-browser';

	let {
		controller,
		initiallyConnecting,
		onClose,
	}: {
		controller: PullRequestsStore;
		initiallyConnecting: boolean;
		onClose: () => void;
	} = $props();
	const executors = getExecutors();
	const clock = getMinuteClock();
	let connecting = $state(untrack(() => initiallyConnecting));
	let executorId = $state('');
	let projectPath = $state('');
	let saving = $state(false);
	let error = $state<string | null>(null);
	const canConnect = $derived(
		Boolean(executorId && projectPath.trim()) && executors.ghAvailable(executorId),
	);

	function scanLabel(connection: PullRequestConnection): string {
		if (controller.isScanningRepository(connection.id)) return m.pull_request_inbox_checking();
		const { scan } = connection;
		if (scan.status === 'executor-unavailable') return m.pull_request_repository_scan_offline();
		if (scan.status === 'failed') return scan.message ?? m.pull_request_repository_scan_failed();
		return (
			formatRelativeTimestamp(scan.scannedAt, clock.currentTime)?.label ??
			m.pull_request_repository_scan_pending()
		);
	}

	async function connect(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (!canConnect || saving) return;
		const input = { executorId, projectPath: projectPath.trim() };
		saving = true;
		error = null;
		try {
			await controller.connect(input);
			connecting = false;
			projectPath = '';
		} catch (failure) {
			error = errorMessage(failure, m.pull_request_repository_save_failed());
		} finally {
			saving = false;
		}
	}
</script>

<Dialog.Root
	open
	onOpenChange={(open) => {
		if (!open && !saving) onClose();
	}}
>
	<Dialog.Content
		class="flex max-h-[90dvh] flex-col sm:max-w-lg"
		showCloseButton={false}
		data-pr-connections
	>
		<Dialog.Header>
			<Dialog.Title>{m.pull_request_repositories()}</Dialog.Title>
			<Dialog.Description class="sr-only"
				>{m.pull_request_connections_description()}</Dialog.Description
			>
		</Dialog.Header>
		<div class="min-h-0 space-y-3 overflow-y-auto">
			{#if controller.connections.length > 0}
				<ul class="divide-y divide-border">
					{#each controller.connections as connection (connection.id)}
						<li
							class="flex items-start justify-between gap-2 py-2"
							data-pr-connection={connection.id}
						>
							<div class="min-w-0 space-y-1 text-xs text-muted-foreground">
								<a
									href={connection.url}
									target="_blank"
									rel="noreferrer noopener"
									class="break-all text-sm font-medium text-foreground hover:underline"
								>
									{connection.repository.host}/{connection.repository.nameWithOwner}
								</a>
								<p>
									{executors.label(connection.executorId)}{connection.viewerLogin
										? ` · @${connection.viewerLogin}`
										: ''}
								</p>
								<p class="break-all font-mono">{connection.projectPath}</p>
								<p role="status">{scanLabel(connection)}</p>
							</div>
							<Button
								variant="ghost"
								size="icon-sm"
								aria-label={m.pull_request_repository_scan_now()}
								title={m.pull_request_repository_scan_now()}
								disabled={!executors.ghAvailable(connection.executorId) ||
									controller.isScanningRepository(connection.id)}
								onclick={() => void controller.scan(connection.id)}
							>
								<RefreshCw class="h-4 w-4" />
							</Button>
						</li>
					{/each}
				</ul>
			{/if}
			{#if controller.scanError || controller.error}
				<p role="alert" class="break-words text-sm text-status-error-foreground">
					{controller.scanError ?? controller.error}
				</p>
			{/if}
			{#if connecting}
				<form class="space-y-3" onsubmit={connect} data-pr-connect-form>
					<fieldset class="min-w-0 space-y-3" disabled={saving}>
						<label class="block space-y-1 text-sm">
							<span>{m.executors_label()}</span>
							<select
								class="select-native w-full text-base pointer-fine:text-sm"
								value={executorId}
								onchange={(event) => (executorId = event.currentTarget.value)}
								required
							>
								<option value="">{m.pull_request_choose_executor()}</option>
								{#if executorId && !executors.get(executorId)}
									<option value={executorId} disabled>{executors.label(executorId)}</option>
								{/if}
								{#each executors.executors as executor (executor.id)}
									<option value={executor.id} disabled={!executors.ghAvailable(executor.id)}
										>{executor.label}</option
									>
								{/each}
							</select>
						</label>
						<label class="block space-y-1 text-sm">
							<span>{m.pull_request_checkout_path()}</span>
							<input
								class="w-full rounded-md border border-border bg-background px-2 py-1.5 font-mono text-base pointer-fine:text-sm"
								bind:value={projectPath}
								required
							/>
						</label>
					</fieldset>
					{#if executorId && !executors.ghAvailable(executorId)}
						<p role="status" class="text-sm text-muted-foreground">
							{m.pull_request_checkout_executor_unavailable()}
						</p>
					{/if}
					{#if error}<p role="alert" class="break-words text-sm text-status-error-foreground">
							{error}
						</p>{/if}
					<Button type="submit" size="sm" disabled={!canConnect || saving}>
						<Plus class="h-4 w-4" />
						{saving ? m.common_saving() : m.pull_request_repository_connect()}
					</Button>
				</form>
			{:else}
				<Button size="sm" variant="outline" onclick={() => (connecting = true)}>
					<Plus class="h-4 w-4" />
					{m.pull_request_repository_connect()}
				</Button>
			{/if}
		</div>
		<Dialog.Footer>
			<Button variant="ghost" disabled={saving} onclick={onClose}>{m.common_close()}</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
