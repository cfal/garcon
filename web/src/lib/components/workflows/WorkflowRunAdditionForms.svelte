<script lang="ts">
	import type { JsonObject } from '$shared/json';
	import type { WorkflowRunSession } from '$lib/workflows/runs/workflow-run-session.svelte.js';
	import type { WorkflowTraceNode } from '$lib/workflows/trace/workflow-trace-model.js';
	import * as m from '$lib/paraglide/messages.js';

	let { session, node }: { session: WorkflowRunSession; node: WorkflowTraceNode } = $props();
	const capabilities = $derived(node.capabilities.kind === 'live' ? node.capabilities : null);
	const actionIds = $derived(capabilities?.addActionIds ?? []);
	const signalIds = $derived(capabilities?.openSignals ?? []);
	const busy = $derived(session.pendingAction !== null);
	let chosenAction = $state('');
	let operationData = $state('{}');
	let operationProblem = $state<string | null>(null);
	let chosenSignal = $state('');
	let itemKey = $state('');
	let itemData = $state('{}');
	let itemProblem = $state<string | null>(null);
	const actionId = $derived(actionIds.includes(chosenAction) ? chosenAction : (actionIds[0] ?? ''));
	const signalId = $derived(signalIds.includes(chosenSignal) ? chosenSignal : (signalIds[0] ?? ''));

	function parseData(text: string): JsonObject | string {
		let value: unknown;
		try {
			value = JSON.parse(text.trim() === '' ? '{}' : text);
		} catch {
			return m.workflow_add_problem_json();
		}
		if (typeof value !== 'object' || value === null || Array.isArray(value)) {
			return m.workflow_add_problem_object();
		}
		return value as JsonObject;
	}

	async function addOperation(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (busy || !actionId) return;
		const data = parseData(operationData);
		operationProblem = typeof data === 'string' ? data : null;
		if (typeof data === 'string') return;
		if (await session.addOperation(node.id, actionId, data)) operationData = '{}';
	}

	async function addItem(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (busy || !signalId) return;
		if (itemKey.trim() === '') {
			itemProblem = m.workflow_add_problem_key_empty();
			return;
		}
		const data = parseData(itemData);
		itemProblem = typeof data === 'string' ? data : null;
		if (typeof data === 'string') return;
		if (await session.addItem(node.id, signalId, itemKey, data)) {
			itemKey = '';
			itemData = '{}';
		}
	}
</script>

{#if actionIds.length > 0}
	<form class="space-y-1.5" data-workflow-add-operation={node.id} onsubmit={addOperation}>
		<h4 class="font-medium">{m.workflow_add_operation_title()}</h4>
		<p class="text-muted-foreground">{m.workflow_add_operation_fresh()}</p>
		<label class="flex items-center gap-2">
			<span class="text-muted-foreground">{m.workflow_add_action()}</span>
			<select
				class="workflow-input"
				value={actionId}
				onchange={(event) => (chosenAction = event.currentTarget.value)}
			>
				{#each actionIds as id (id)}
					<option value={id}>{id}</option>
				{/each}
			</select>
		</label>
		<label class="block">
			<span class="text-muted-foreground">{m.workflow_add_data()}</span>
			<textarea class="workflow-input mt-1 block min-h-12 w-full font-mono" bind:value={operationData}></textarea>
		</label>
		{#if operationProblem}<p role="alert" class="text-destructive">{operationProblem}</p>{/if}
		<button type="submit" class="workflow-button" disabled={busy}>
			{session.pendingAction === 'add-operation' ? m.workflow_add_pending() : m.workflow_add_operation_submit()}
		</button>
	</form>
{/if}

{#if signalIds.length > 0}
	<form class="space-y-1.5" data-workflow-add-item={node.id} onsubmit={addItem}>
		<h4 class="font-medium">{m.workflow_add_item_title()}</h4>
		<label class="flex items-center gap-2">
			<span class="text-muted-foreground">{m.workflow_fixture_signal()}</span>
			<select
				class="workflow-input"
				value={signalId}
				onchange={(event) => (chosenSignal = event.currentTarget.value)}
			>
				{#each signalIds as id (id)}
					<option value={id}>{id}</option>
				{/each}
			</select>
		</label>
		<label class="flex items-center gap-2">
			<span class="text-muted-foreground">{m.workflow_fixture_signal_key()}</span>
			<input class="workflow-input min-w-0 flex-1 font-mono" bind:value={itemKey} />
		</label>
		<label class="block">
			<span class="text-muted-foreground">{m.workflow_add_data()}</span>
			<textarea class="workflow-input mt-1 block min-h-12 w-full font-mono" bind:value={itemData}></textarea>
		</label>
		{#if itemProblem}<p role="alert" class="text-destructive">{itemProblem}</p>{/if}
		<button type="submit" class="workflow-button" disabled={busy}>
			{session.pendingAction === 'add-item' ? m.workflow_add_pending() : m.workflow_add_item_submit()}
		</button>
	</form>
{/if}
