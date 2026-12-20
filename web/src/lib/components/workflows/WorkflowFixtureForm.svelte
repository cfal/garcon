<script lang="ts">
	import { untrack } from 'svelte';
	import Copy from '@lucide/svelte/icons/copy';
	import { isRecord, type JsonObject } from '$shared/json';
	import type {
		WorkflowChoice,
		WorkflowObservation,
		WorkflowObservationKind,
		WorkflowSchema,
	} from '$shared/workflow-types';
	import type { WorkflowDecisionDraft } from '$lib/workflows/runs/workflow-run-session.svelte.js';
	import { convertFields, isWorkflowData } from '$lib/workflows/fields/workflow-field-values.js';
	import { decodeWorkflowWorkspaceFixtureResult } from '$lib/api/workflow-decoders.js';
	import { isSimulatedWorkflowChatId, isSimulatedWorkflowTurnId } from '$lib/workflows/simulation/workflow-simulated-chat-address.js';
	import { copyToClipboard } from '$lib/utils/clipboard.js';
	import { observationKind } from '$lib/workflows/simulation/workflow-scenario.svelte.js';
	import * as m from '$lib/paraglide/messages.js';

	let {
		formId,
		accepts,
		choices,
		signals = {},
		initial,
		timerDeadline,
		workspaceIntent,
		submitLabel,
		disabled = false,
		liveDecision = false,
		onsubmit,
		ondecisiondraft,
		oncancel,
	}: {
		formId: string;
		accepts: readonly WorkflowObservationKind[];
		choices: readonly WorkflowChoice[];
		signals?: Readonly<Record<string, WorkflowSchema>>;
		initial?: WorkflowObservation;
		timerDeadline?: number;
		workspaceIntent?: JsonObject;
		submitLabel: string;
		disabled?: boolean;
		liveDecision?: boolean;
		onsubmit: (observation: WorkflowObservation) => void;
		ondecisiondraft?: (draft: WorkflowDecisionDraft) => void;
		oncancel?: () => void;
	} = $props();

	const seed = untrack(() => ({ initial, accepts, choices, signals, timerDeadline, liveDecision }));
	const initialKind = seed.initial ? observationKind(seed.initial) : undefined;
	const start = seed.initial as
		| Partial<Record<WorkflowObservationKind, Record<string, unknown>>>
		| undefined;
	let kind = $state<WorkflowObservationKind>(initialKind ?? seed.accepts[0] ?? 'agent');
	let text = $state(String(start?.agent?.text ?? ''));
	let exitCode = $state(String(start?.shell?.exitCode ?? '0'));
	let output = $state(String(start?.shell?.output ?? ''));
	let complete = $state(start?.shell?.complete !== false);
	let choice = $state(String(start?.decision?.choice ?? (seed.liveDecision ? '' : seed.choices[0]?.id ?? '')));
	let choiceFields = $state<Record<string, string>>(
		Object.fromEntries(
			Object.entries((start?.decision?.fields as JsonObject | undefined) ?? {}).map(([key, value]) => [
				key,
				typeof value === 'string' ? value : JSON.stringify(value),
			]),
		),
	);
	let signalId = $state(
		String(start?.signal?.signalId ?? start?.close?.signalId ?? Object.keys(seed.signals)[0] ?? ''),
	);
	let signalKey = $state(String(start?.signal?.key ?? ''));
	let signalData = $state(start?.signal?.data ? JSON.stringify(start.signal.data) : '{}');
	let timerMs = $state(String(seed.initial && 'timerFired' in seed.initial ? seed.initial.timerFired.dueAtMs : seed.timerDeadline ?? ''));
	let workspaceResult = $state(start?.workspace?.result ? JSON.stringify(start.workspace.result, null, 2) : '');
	let message = $state(
		String(start?.failure?.message ?? start?.unknown?.message ?? start?.stopped?.message ?? ''),
	);
	let error = $state<string | null>(null);
	let copyResult = $state<'copied' | 'failed' | null>(null);
	const pendingChatId = $derived(workspaceIntent?.chatId ?? (isRecord(workspaceIntent?.request) ? workspaceIntent.request.chatId : undefined));
	const pendingChatIds = $derived([...new Set((Array.isArray(workspaceIntent?.recipients) ? workspaceIntent.recipients : [pendingChatId])
		.filter(isSimulatedWorkflowChatId))]);
	const pendingTurnId = $derived(workspaceIntent?.turnId);
	const kinds = $derived(accepts.length > 0 ? accepts : (['agent'] as const));
	const selectedChoice = $derived(choices.find((entry) => entry.id === choice) ?? null);
	const submitDisabled = $derived(disabled || (liveDecision && !selectedChoice));

	async function copyAddress(value: string): Promise<void> {
		copyResult = await copyToClipboard(value) ? 'copied' : 'failed';
	}

	function kindLabel(value: WorkflowObservationKind): string {
		switch (value) {
			case 'agent':
				return m.workflow_observation_agent();
			case 'agent-started':
				return m.workflow_observation_agent_started();
			case 'shell':
				return m.workflow_observation_shell();
			case 'decision':
				return m.workflow_observation_decision();
			case 'signal':
				return m.workflow_observation_signal();
			case 'close':
				return m.workflow_observation_close();
			case 'timer-fired':
				return m.workflow_kind_timer();
			case 'workspace':
				return m.workflow_kind_workspace();
			case 'failure':
				return m.workflow_observation_failure();
			case 'unknown':
				return m.workflow_observation_unknown();
			case 'stopped':
				return m.workflow_observation_stopped();
		}
	}

	function build(): WorkflowObservation | string {
		switch (kind) {
			case 'agent':
				return { agent: { text } };
			case 'agent-started':
				return { agentStarted: {} };
			case 'shell': {
				const code = Number(exitCode.trim());
				if (exitCode.trim() === '' || !Number.isInteger(code)) return m.workflow_fixture_invalid_exit();
				return { shell: { exitCode: code, output, complete } };
			}
			case 'decision': {
				if (!selectedChoice) return m.workflow_fixture_choice_required();
				const fields = convertFields(selectedChoice.fields, choiceFields);
				if (!fields.ok) return m.workflow_fixture_invalid_field({ field: fields.field });
				return { decision: { choice: selectedChoice.id, fields: fields.value } };
			}
			case 'signal': {
				let data: unknown;
				try {
					data = JSON.parse(signalData);
				} catch {
					return m.workflow_fixture_invalid_json();
				}
				if (typeof data !== 'object' || data === null || Array.isArray(data)) {
					return m.workflow_fixture_invalid_json();
				}
				if (!Object.values(data as JsonObject).every((value) => isWorkflowData(value))) {
					return m.workflow_fixture_invalid_data();
				}
				if (!signalId || !signalKey) return m.workflow_fixture_signal_required();
				return { signal: { signalId, key: signalKey, data: data as JsonObject } };
			}
			case 'close':
				if (!signalId) return m.workflow_fixture_signal_required();
				return { close: { signalId } };
			case 'timer-fired': {
				const dueAtMs = timerDeadline ?? Number(timerMs);
				if ((timerDeadline === undefined && !timerMs.trim()) || !Number.isSafeInteger(dueAtMs)) return m.workflow_fixture_invalid_timer();
				return { timerFired: { dueAtMs } };
			}
			case 'workspace': {
				try {
					return { workspace: { result: decodeWorkflowWorkspaceFixtureResult(JSON.parse(workspaceResult)) } };
				} catch {
					return m.workflow_fixture_invalid_workspace();
				}
			}
			case 'failure':
				return { failure: { message } };
			case 'unknown':
				return { unknown: { message } };
			case 'stopped':
				return { stopped: { message } };
		}
	}

	function saveDecisionDraft(): void {
		if (kind === 'decision') ondecisiondraft?.({ choice, fields: $state.snapshot(choiceFields) });
	}

	function submit(event: SubmitEvent): void {
		event.preventDefault();
		if (submitDisabled) return;
		const result = build();
		if (typeof result === 'string') {
			error = result;
			return;
		}
		error = null;
		onsubmit(result);
	}
</script>

<form
	class="space-y-2 text-xs"
	onsubmit={submit}
	oninput={saveDecisionDraft}
	onchange={saveDecisionDraft}
	data-workflow-fixture-form={formId}
>
	{#if kinds.length > 1}
		<label class="flex items-center gap-2">
			<span class="text-muted-foreground">{m.workflow_fixture_kind()}</span>
			<select class="workflow-input" bind:value={kind}>
				{#each kinds as value (value)}
					<option {value}>{kindLabel(value)}</option>
				{/each}
			</select>
		</label>
	{/if}
	{#if kind === 'agent'}
		<label class="block">
			<span class="text-muted-foreground">{m.workflow_fixture_agent_text()}</span>
			<textarea class="workflow-input mt-1 block min-h-16 w-full" bind:value={text}></textarea>
		</label>
	{:else if kind === 'agent-started'}
		<p class="text-muted-foreground">{m.workflow_observation_agent_started()}</p>
	{:else if kind === 'shell'}
		<div class="flex flex-wrap items-center gap-3">
			<label class="flex items-center gap-2">
				<span class="text-muted-foreground">{m.workflow_fixture_exit_code()}</span>
				<input class="workflow-input w-20" inputmode="numeric" bind:value={exitCode} />
			</label>
			<label class="flex items-center gap-2">
				<input type="checkbox" bind:checked={complete} />
				<span>{m.workflow_fixture_output_complete()}</span>
			</label>
		</div>
		<label class="block">
			<span class="text-muted-foreground">{m.workflow_fixture_output()}</span>
			<textarea class="workflow-input mt-1 block min-h-12 w-full font-mono" bind:value={output}></textarea>
		</label>
	{:else if kind === 'decision'}
		<fieldset class="space-y-1">
			<legend class="text-muted-foreground">{m.workflow_fixture_choice()}</legend>
			{#each choices as entry (entry.id)}
				<label class={['mr-3 inline-flex max-w-full items-center gap-1.5 [overflow-wrap:anywhere]', liveDecision && 'min-h-11 min-w-11 cursor-pointer px-1 text-sm']}>
					<input type="radio" name={`${formId}-choice`} value={entry.id} bind:group={choice} />
					<span>{entry.id}</span>
				</label>
			{/each}
		</fieldset>
		{#each Object.entries(selectedChoice?.fields ?? {}) as [name, type] (name)}
			<label class="block">
				<span class="text-muted-foreground">{m.workflow_fixture_field({ name, type })}</span>
				<input class="workflow-input mt-1 block w-full" bind:value={choiceFields[name]} />
			</label>
		{/each}
	{:else if kind === 'signal' || kind === 'close'}
		<label class="flex items-center gap-2">
			<span class="text-muted-foreground">{m.workflow_fixture_signal()}</span>
			<input class="workflow-input" bind:value={signalId} />
		</label>
		{#if kind === 'signal'}
			<label class="flex items-center gap-2">
				<span class="text-muted-foreground">{m.workflow_fixture_signal_key()}</span>
				<input class="workflow-input" bind:value={signalKey} />
			</label>
			<label class="block">
				<span class="text-muted-foreground">{m.workflow_fixture_signal_data()}</span>
				<textarea class="workflow-input mt-1 block min-h-12 w-full font-mono" bind:value={signalData}></textarea>
			</label>
		{/if}
	{:else if kind === 'timer-fired'}
		<label class="block">
			<span class="text-muted-foreground">{m.workflow_fixture_timer_ms()}</span>
			{#if timerDeadline !== undefined}
				<input class="workflow-input mt-1 block w-full" value={timerDeadline} readonly />
			{:else}
				<input class="workflow-input mt-1 block w-full" inputmode="numeric" bind:value={timerMs} />
			{/if}
		</label>
	{:else if kind === 'workspace'}
		{#each pendingChatIds as chatId (chatId)}
			{@render simulatedAddress(chatId, m.workflow_fixture_simulated_chat(), m.workflow_fixture_copy_simulated_chat())}
		{/each}
		{#if isSimulatedWorkflowTurnId(pendingTurnId)}
			{@render simulatedAddress(pendingTurnId, m.workflow_fixture_simulated_turn(), m.workflow_fixture_copy_simulated_turn())}
		{/if}
		{#if copyResult}<p role="status">{copyResult === 'copied' ? m.common_copied() : m.workflow_fixture_copy_failed()}</p>{/if}
		<label class="block">
			<span class="text-muted-foreground">{m.workflow_fixture_workspace_result()}</span>
			<textarea class="workflow-input mt-1 block min-h-12 w-full font-mono" bind:value={workspaceResult}></textarea>
		</label>
	{:else}
		<label class="block">
			<span class="text-muted-foreground">{m.workflow_fixture_message()}</span>
			<input class="workflow-input mt-1 block w-full" bind:value={message} />
		</label>
	{/if}
	{#if error}<p role="alert" class="text-destructive">{error}</p>{/if}
	<div class="flex gap-2">
		<button type="submit" class={['workflow-button workflow-button-primary', liveDecision && 'min-h-11 w-full justify-center']} disabled={submitDisabled}>{submitLabel}</button>
		{#if oncancel}
			<button type="button" class="workflow-button" onclick={oncancel}>{m.workflow_cancel()}</button>
		{/if}
	</div>
</form>

{#snippet simulatedAddress(value: string, label: string, copyLabel: string)}
	<div class="flex min-w-0 flex-wrap items-center gap-1.5">
		<span class="text-muted-foreground">{label}</span>
		<code class="min-w-0 select-text break-all">{value}</code>
		<button type="button" class="workflow-button" aria-label={copyLabel} title={copyLabel} onclick={() => void copyAddress(value)}>
			<Copy class="size-3.5" aria-hidden="true" />
		</button>
	</div>
{/snippet}
