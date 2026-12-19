<script lang="ts">
	import { onMount } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { PullRequestConnection } from '$shared/pull-request-browser';
	import { getPullRequestConnections } from '$lib/api/pull-requests.js';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import type { WorkflowRun } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowPullRequestTriggerDialog from './WorkflowPullRequestTriggerDialog.svelte';

	let {
		prepared,
		earlier = false,
		onstarted,
		onclose,
	}: {
		prepared: WorkflowPreparedRevision;
		earlier?: boolean;
		onstarted?: (run: WorkflowRun) => void;
		onclose: () => void;
	} = $props();
	let connections = $state.raw<readonly PullRequestConnection[] | null>(null);
	let error = $state<string | null>(null);
	const updateConnection = (connection: PullRequestConnection): void => {
		connections =
			connections?.map((entry) => (entry.id === connection.id ? connection : entry)) ?? null;
	};
	onMount(() => {
		const controller = new AbortController();
		void getPullRequestConnections({ signal: controller.signal })
			.then((response) => {
				if (!controller.signal.aborted) connections = response.connections;
			})
			.catch((cause: unknown) => {
				if (!controller.signal.aborted)
					error = cause instanceof Error ? cause.message : String(cause);
			});
		return () => controller.abort();
	});
</script>

{#if connections}
	<WorkflowPullRequestTriggerDialog
		{prepared}
		{earlier}
		{connections}
		onconnectionchanged={updateConnection}
		{onstarted}
		{onclose}
	/>
{:else}
	<Dialog.Root
		open
		onOpenChange={(open) => {
			if (!open) onclose();
		}}
	>
		<Dialog.Content>
			<Dialog.Header
				><Dialog.Title>{m.workflow_pr_trigger_repository()}</Dialog.Title></Dialog.Header
			>
			{#if error}<p role="alert">{error}</p>{:else}<p role="status">{m.workflow_loading()}</p>{/if}
		</Dialog.Content>
	</Dialog.Root>
{/if}
