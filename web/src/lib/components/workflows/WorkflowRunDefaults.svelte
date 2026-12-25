<script lang="ts">
	import SlidersHorizontal from '@lucide/svelte/icons/sliders-horizontal';
	import { isPermissionMode, PERMISSION_MODE_VALUES } from '$shared/chat-modes';
	import { SCRIPT_PRESETS, type ScriptPreset } from '$shared/script-permissions';
	import { presetLabels } from '$lib/components/permissions/rule-labels';
	import type { WorkflowProgram, WorkflowRunDefaults } from '$shared/workflow-types';
	import { convertFields } from '$lib/workflows/fields/workflow-field-values.js';
	import WorkflowLaunchInputs from './WorkflowLaunchInputs.svelte';
	import WorkflowProjectField from './WorkflowProjectField.svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowLaunchRole from './WorkflowLaunchRole.svelte';
	import { launchValues } from './workflow-launch-inputs.js';
	import { permissionLabel } from './workflow-permission-label.js';

	let {
		program,
		defaults,
		executorId,
		onchange,
	}: {
		program?: WorkflowProgram;
		defaults?: WorkflowRunDefaults;
		executorId: string;
		onchange: (defaults: WorkflowRunDefaults) => void;
	} = $props();

	let catalogExecutor = $state<string | null>(null);
	const targetId = $derived(catalogExecutor ?? executorId);
	let resetVersion = $state(0);
	let draft = $state.raw<WorkflowRunDefaults>({});
	let values = $state.raw<Record<string, string>>({});
	const schema = $derived(program?.inputs ?? {});
	const selected = $derived(
		Object.fromEntries(Object.entries(schema).filter(([name]) => !!values[name])),
	);
	const converted = $derived(convertFields(selected, values));

	function open() {
		draft = defaults ?? {};
		values = launchValues(schema, defaults);
		catalogExecutor = executorId;
	}

	function save() {
		if (!converted.ok) return;
		const next = { ...draft };
		if (program) {
			if (Object.keys(converted.value).length) next.inputDefaults = converted.value;
			else delete next.inputDefaults;
		}
		onchange(next);
		catalogExecutor = null;
	}

	const restriction = $derived(
		draft.scriptPermissions === undefined
			? 'executor'
			: typeof draft.scriptPermissions === 'string'
				? draft.scriptPermissions
				: 'custom',
	);

	function restrict(value: string): void {
		if (value !== 'executor' && !(SCRIPT_PRESETS as readonly string[]).includes(value)) return;
		const next = { ...draft };
		if (value === 'executor') delete next.scriptPermissions;
		else next.scriptPermissions = value as ScriptPreset;
		draft = next;
	}
</script>

<button type="button" class="workflow-button" onclick={open}>
	<SlidersHorizontal class="size-3.5" aria-hidden="true" />{m.workflow_run_defaults()}
</button>
{#if catalogExecutor !== null}
	<Dialog.Root open requestClose={() => (catalogExecutor = null)}>
		<Dialog.Content class="max-h-[calc(var(--app-height,100dvh)*0.9)] gap-3 overflow-auto p-4 sm:max-w-lg sm:p-6">
			<Dialog.Header>
				<Dialog.Title>{m.workflow_run_defaults()}</Dialog.Title>
				<Dialog.Description>{m.workflow_defaults_help()}</Dialog.Description>
			</Dialog.Header>
			<div class="grid min-w-0 gap-3 text-sm">
				{#key resetVersion}
					<WorkflowLaunchRole
						name={m.workflow_agent_model()}
						executorId={targetId}
						value={draft.modelSpec}
						onchange={(modelSpec) => (draft = { ...draft, modelSpec })}
					/>
					<WorkflowProjectField
						name={m.chat_new_chat_project_path()}
						executorId={targetId}
						value={draft.projectSpec}
						onchange={(project) =>
							(draft = { ...draft, projectSpec: project.projectPath.trim() ? project : undefined })}
					/>
					<WorkflowLaunchInputs
						{schema}
						{values}
						executorId={targetId}
						disabled={false}
						invalidField={converted.ok ? undefined : converted.field}
						onchange={(name, value) => (values = { ...values, [name]: value })}
					/>
				{/key}
				<label class="grid gap-1">
					{m.workflow_provider_tools()}
					<select
						class="workflow-input text-base"
						value={draft.permissionMode ?? ''}
						onchange={(event) => {
							const value = event.currentTarget.value;
							draft = { ...draft, permissionMode: isPermissionMode(value) ? value : undefined };
						}}
					>
						<option value="">{m.workflow_agent_defaults()}</option>
						{#each PERMISSION_MODE_VALUES as mode (mode)}
							<option value={mode}>{permissionLabel(mode)}</option>
						{/each}
					</select>
				</label>
				<label class="grid gap-1">
					{m.workflow_script_limit()}
					<select
						class="workflow-input text-base"
						value={restriction}
						onchange={(event) => restrict(event.currentTarget.value)}
					>
						<option value="executor">{m.workflow_executor_rules()}</option>
						{#each SCRIPT_PRESETS as option (option)}
							<option value={option}>{presetLabels[option]()}</option>
						{/each}
						{#if restriction === 'custom'}
							<option value="custom" disabled>{presetLabels.custom()}</option>
						{/if}
					</select>
				</label>
			</div>
			<Dialog.Footer class="[&>button]:justify-center">
				<button
					type="button"
					class="workflow-button"
					onclick={() => {
						draft = {};
						values = {};
						resetVersion++;
					}}>{m.workflow_defaults_reset()}</button
				>
				<button type="button" class="workflow-button" onclick={() => (catalogExecutor = null)}
					>{m.workflow_cancel()}</button
				>
				<button
					type="button"
					class="workflow-button workflow-button-primary"
					disabled={!converted.ok}
					onclick={save}>{m.model_selector_done()}</button
				>
			</Dialog.Footer>
		</Dialog.Content>
	</Dialog.Root>
{/if}
