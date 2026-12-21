<script lang="ts">
	import { Input } from '$lib/components/ui/input';
	import { Textarea } from '$lib/components/ui/textarea';
	import type { WorkflowSchema } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';

	import WorkflowLaunchRole from './WorkflowLaunchRole.svelte';
	import WorkflowProjectField from './WorkflowProjectField.svelte';
	import { modelValue, projectValue } from './workflow-launch-inputs.js';

	let {
		executorId = 'local',
		simulation = false,
		schema,
		values,
		disabled = false,
		invalidField = undefined,
		onchange,
	}: {
		executorId?: string;
		simulation?: boolean;
		schema: WorkflowSchema;
		values: Record<string, string>;
		disabled: boolean;
		invalidField?: string;
		onchange: (name: string, value: string) => void;
	} = $props();

	const uid = $props.id();
	const fields = $derived(Object.entries(schema));
	const hasSelections = $derived(
		fields.some(([, type]) => type === 'model' || type === 'project' || typeof type === 'object'),
	);
</script>

{#if fields.length > 0}
	<fieldset {disabled} class="min-w-0" data-workflow-launch-inputs>
		<legend class="mb-2 text-sm font-medium">{m.workflow_scenario_inputs()}</legend>
		<div class="grid min-w-0 gap-y-3">
			{#if hasSelections && !simulation}
				<p class="text-xs text-muted-foreground">{m.workflow_selection_reuse()}</p>
			{/if}
			{#each fields as [name, type], index (name)}
				{@const id = `${uid}-${index}`}
				{@const invalid = invalidField === name}
				{#if type === 'model'}
					<WorkflowLaunchRole
						{name}
						{executorId}
						{disabled}
						value={modelValue(values[name])}
						onchange={(value) => onchange(name, value ? JSON.stringify(value) : '')}
					/>
					{#if simulation}
						<details class="text-xs">
							<summary>{name} (JSON)</summary>
							<Textarea
								aria-invalid={values[name] && !modelValue(values[name]) ? 'true' : undefined}
								aria-label={name + ' (JSON)'}
								class="font-mono"
								value={values[name] ?? ''}
								oninput={(event) => onchange(name, event.currentTarget.value)}
							/>
						</details>
					{/if}
				{:else if type === 'project' || typeof type === 'object'}
					<WorkflowProjectField
						{name}
						{executorId}
						{disabled}
						value={projectValue(values[name])}
						allowNew={typeof type === 'object' && type.allowNew}
						onchange={(value) => onchange(name, value.projectPath ? JSON.stringify(value) : '')}
					/>
				{:else}
					{@const label = m.workflow_fixture_field({ name, type })}
					{@const compact = type === 'number' || type === 'boolean'}
					<div
						class={[
							'grid min-w-0 gap-y-1.5',
							compact && 'gap-x-4 sm:grid-cols-[10rem_minmax(0,1fr)]',
						]}
					>
						<label
							for={id}
							class={['min-w-0 text-sm [overflow-wrap:anywhere]', compact && 'sm:pt-2']}
						>
							<span class="font-medium text-foreground">{name}</span><span
								class="text-xs text-muted-foreground"
								>{label.startsWith(name) ? label.slice(name.length) : ` (${type})`}</span
							>
						</label>
						<div class="min-w-0">
							{#if type === 'boolean'}
								<input
									{id}
									type="checkbox"
									checked={values[name] === 'true'}
									data-workflow-launch-input={name}
									onchange={(event) => onchange(name, String(event.currentTarget.checked))}
								/>
							{:else if type === 'number'}
								<Input
									{id}
									type="number"
									step="any"
									inputmode="decimal"
									class="sm:max-w-[12rem]"
									value={values[name] ?? ''}
									data-workflow-launch-input={name}
									aria-invalid={invalid ? 'true' : undefined}
									aria-describedby={invalid ? `${id}-invalid` : undefined}
									oninput={(event) => onchange(name, event.currentTarget.value)}
								/>
							{:else}
								<Textarea
									{id}
									class={[
										'max-h-[min(40dvh,12.5rem)] min-h-[4.875rem]',
										type === 'json' && 'font-mono',
									]}
									value={values[name] ?? ''}
									spellcheck={type === 'json' ? 'false' : undefined}
									autocapitalize={type === 'json' ? 'off' : undefined}
									data-workflow-launch-input={name}
									aria-invalid={invalid ? 'true' : undefined}
									aria-describedby={invalid ? `${id}-invalid` : undefined}
									oninput={(event) => onchange(name, event.currentTarget.value)}
								/>
							{/if}
							{#if invalid}
								<p
									id={`${id}-invalid`}
									role="alert"
									class="mt-1.5 text-xs text-destructive"
									data-workflow-launch-input-invalid={name}
								>
									{m.workflow_launch_inputs_invalid({ field: name })}
								</p>
							{/if}
						</div>
					</div>
				{/if}
			{/each}
		</div>
	</fieldset>
{/if}
