<script lang="ts">
	import SlidersHorizontal from '@lucide/svelte/icons/sliders-horizontal';
	import { isPermissionMode, PERMISSION_MODE_VALUES } from '$shared/chat-modes';
	import { SCRIPT_PERMISSION_KEYS, scriptPreset } from '$shared/script-permissions';
	import type { WorkflowRunDefaults } from '$shared/workflow-types';
	import { getExecutors, getModelCatalog } from '$lib/context';
	import ModelSelectorPopover from '$lib/components/model-selector/ModelSelectorPopover.svelte';
	import type { ModelSelectorChange } from '$lib/components/model-selector/model-selector-types';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as m from '$lib/paraglide/messages.js';
	import { permissionLabel } from './workflow-permission-label.js';

	let { defaults, executorId, onchange }: {
		defaults?: WorkflowRunDefaults;
		executorId: string;
		onchange: (defaults: WorkflowRunDefaults) => void;
	} = $props();

	const catalog = getModelCatalog();
	const executors = getExecutors();
	let catalogExecutor = $state<string | null>(null);
	const targetId = $derived(catalogExecutor ?? executorId);
	const executorLabel = $derived(executors.executors.find((entry) => entry.id === targetId)?.label ?? targetId);
	let draft = $state.raw<WorkflowRunDefaults>({});
	const agentId = $derived(draft.agentId ?? catalog.forExecutor(targetId).getSelectableAgents()[0] ?? '');
	const triggerLabel = $derived.by(() => {
		if (draft.agentId && draft.model) return undefined;
		if (draft.agentId) return `${catalog.forExecutor(targetId).getAgentLabel(draft.agentId)} · ${m.workflow_default_model()}`;
		return m.workflow_launch_agent_inherited();
	});
	const selectionDetails = $derived([
		!draft.agentId && draft.model,
		draft.apiProviderId,
		draft.modelEndpointId,
		draft.thinkingMode,
	].filter(Boolean).join(' · '));
	const restriction = $derived.by(() => {
		const permissions = draft.scriptPermissions;
		if (permissions?.mode !== 'custom') return permissions?.mode ?? 'executor';
		const read = scriptPreset('read-only');
		return SCRIPT_PERMISSION_KEYS.every((key) => permissions.rules?.[key] === read[key])
			? 'read-only' : 'custom';
	});

	function selectModel(next: ModelSelectorChange): void {
		if (!catalogExecutor || (next.executorId && next.executorId !== catalogExecutor)) return;
		draft = {
			...draft,
			agentId: next.agentId,
			model: next.model,
			apiProviderId: next.apiProviderId ?? undefined,
			modelEndpointId: next.modelEndpointId ?? undefined,
			thinkingMode: next.thinkingMode,
		};
	}

	function restrict(value: string): void {
		draft = {
			...draft,
			scriptPermissions: value === 'read-only'
				? { mode: 'custom', rules: scriptPreset('read-only') }
				: value === 'off' ? { mode: 'off' } : undefined,
		};
	}
</script>

<button type="button" class="workflow-button" onclick={() => { draft = defaults ?? {}; catalogExecutor = executorId; }}>
	<SlidersHorizontal class="size-3.5" aria-hidden="true" />{m.workflow_run_defaults()}
</button>
{#if catalogExecutor !== null}
	<Dialog.Root open requestClose={() => (catalogExecutor = null)}>
		<Dialog.Content class="max-h-[90dvh] gap-3 overflow-auto p-4 sm:max-w-lg sm:p-6">
			<Dialog.Header>
				<Dialog.Title>{m.workflow_run_defaults()}</Dialog.Title>
				<Dialog.Description>{m.workflow_defaults_help()}</Dialog.Description>
			</Dialog.Header>
			<div class="grid min-w-0 gap-3 text-sm">
				<div class="min-w-0 space-y-1">
					<p class="break-words">{m.workflow_agent_model()} · {m.executors_named_label({ label: executorLabel })}</p>
					<ModelSelectorPopover
						{triggerLabel}
						value={{ ...draft, executorId: targetId, agentId, model: draft.model ?? '' }}
						mode={{ executor: 'fixed', agent: 'select', source: 'select', effort: 'select', surface: 'settings' }}
						onChange={selectModel}
						align="start"
					/>
					{#if selectionDetails}
						<p class="break-words text-xs text-muted-foreground">{selectionDetails}</p>
					{/if}
				</div>
				<label class="grid gap-1">
					{m.workflow_provider_tools()}
					<select class="workflow-input text-base" value={draft.permissionMode ?? ''} onchange={(event) => {
						const value = event.currentTarget.value;
						draft = { ...draft, permissionMode: isPermissionMode(value) ? value : undefined };
					}}>
						<option value="">{m.workflow_agent_defaults()}</option>
						{#each PERMISSION_MODE_VALUES as mode (mode)}
							<option value={mode}>{permissionLabel(mode)}</option>
						{/each}
					</select>
				</label>
				<label class="grid gap-1">
					{m.workflow_script_limit()}
					<select class="workflow-input text-base" value={restriction} onchange={(event) => restrict(event.currentTarget.value)}>
						<option value="executor">{m.workflow_executor_rules()}</option>
						<option value="read-only">{m.workflow_script_read()}</option>
						<option value="off">{m.workflow_script_off()}</option>
						{#if restriction === 'custom'}
							<option value={restriction} disabled>{restriction}</option>
						{/if}
					</select>
				</label>
			</div>
			<Dialog.Footer class="[&>button]:justify-center">
				<button type="button" class="workflow-button" onclick={() => (draft = {})}>{m.workflow_defaults_reset()}</button>
				<button type="button" class="workflow-button" onclick={() => (catalogExecutor = null)}>{m.workflow_cancel()}</button>
				<button type="button" class="workflow-button workflow-button-primary" onclick={() => { onchange(draft); catalogExecutor = null; }}>{m.model_selector_done()}</button>
			</Dialog.Footer>
		</Dialog.Content>
	</Dialog.Root>
{/if}
