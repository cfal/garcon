<script lang="ts" generics="Decision extends string">
	import type { snippetPresentation } from './snippet-approval.js';
	import WorkflowSaveVersion from '../../workflows/WorkflowSaveVersion.svelte';
	import { lazyRenderer } from '$lib/utils/lazy-renderer.js';
	const diffView = lazyRenderer(() => import('../../workflows/WorkflowSourceDiffView.svelte'));
	import type { WorkflowApproval } from '$shared/script-permissions';
	import { buildPermissionOptions } from '$lib/chat/composer/composer-controls.js';
	import GarconMark from '$lib/components/shared/GarconMark.svelte';
	import { Button } from '$lib/components/ui/button';
	import { formatLocale } from '$lib/utils/format-locale';
	import * as m from '$lib/paraglide/messages.js';
	import ChatEventCard from './rows/ChatEventCard.svelte';

	let {
		operation,
		requestedAt,
		details,
		workflow,
		snippet,
		decisions,
		disabled = false,
		error,
		onDecision,
	}: {
		operation: string;
		requestedAt?: string;
		details: readonly string[];
		workflow?: WorkflowApproval;
		snippet?: ReturnType<typeof snippetPresentation>;
		decisions: readonly { value: Decision; label: string; deny?: boolean }[];
		disabled?: boolean;
		error?: string;
		onDecision: (decision: Decision) => void;
	} = $props();
	let shown = $state<HTMLElement>();
	const change = $derived(snippet ?? workflow);
	const waiting = $derived(change?.previousSource !== undefined && !shown);
	type Step = WorkflowApproval['steps'][number];
	const steps = $derived(workflow?.steps ?? []);
	const chats = $derived(steps.filter((step) => !step.command));
	function shared(items: Step[], key: 'folder' | 'executor' | 'agent' | 'model') {
		const value = items[0]?.[key];
		return value && items.every((s) => s[key] === value) ? value : null;
	}
	const executorLabel = (name: string) => name === 'local' ? m.executors_local() : name;
	const folder = $derived(shared(steps, 'folder'));
	const executor = $derived(shared(steps, 'executor'));
	const agent = $derived(shared(chats, 'agent'));
	const model = $derived(shared(chats, 'model'));
	const common = $derived.by(() => {
		if (folder && executor) return m.script_approval_steps_in_on({ folder, executor: executorLabel(executor) });
		if (folder) return m.script_approval_steps_in({ folder });
		return executor ? m.script_approval_steps_on({ executor: executorLabel(executor) }) : '';
	});
	const route = $derived([agent, model].filter(Boolean).join(' '));
</script>

<ChatEventCard variant="warning" class="rounded-lg" compact>
	{#snippet header()}
		<div class="flex min-w-0 items-center gap-2">
			<GarconMark class="size-5 shrink-0" />
			<span class="text-sm font-medium">{m.script_approval_title()}</span>
			{#if requestedAt}
				<time class="text-xs text-muted-foreground" datetime={requestedAt}>{new Date(requestedAt).toLocaleString(formatLocale())}</time>
			{/if}
		</div>
	{/snippet}
	{#snippet body()}
		<p class="wrap-anywhere text-sm" class:font-bold={!!snippet} class:font-medium={!snippet}>{operation}</p>
		{#if workflow?.version}
			<WorkflowSaveVersion version={workflow.version} />
		{/if}
		{#if details.length}
			<ul class="mt-1 space-y-1 text-sm">
				{#each details as detail, index (index)}
					<li class="wrap-anywhere whitespace-pre-wrap">{detail}</li>
				{/each}
			</ul>
		{/if}
		{#if workflow}
			<div class="mt-3 min-w-0 space-y-2 text-sm">
				{#if common || route}
					<p class="wrap-anywhere text-foreground">
						{common}
						{#if route}{m.script_approval_chats_use({ route })}{/if}
					</p>
				{/if}
				{#if workflow.inputs !== '{}'}
					<p class="font-medium">{m.workflow_inspector_inputs()}</p>
					<pre class="max-h-32 overflow-auto rounded-md bg-background/70 p-2 font-mono text-xs whitespace-pre-wrap wrap-anywhere">{workflow.inputs}</pre>
				{/if}
				{#if workflow.steps.length}
					<p class="font-medium">{m.workflow_preview_actions()} · {workflow.steps.length}</p>
					<ol class="max-h-[min(38dvh,19rem)] divide-y overflow-y-auto rounded-md border bg-background/90 text-foreground">
						{#each steps as step, index (index)}
							{@const extra = step.mode && step.mode !== 'default' && step.mode !== 'plan'}
							{@const target = [step.agent !== agent && step.agent, step.model !== model && step.model, step.executor && step.executor !== executor && executorLabel(step.executor), step.folder !== folder && step.folder].filter(Boolean).join(' · ')}
							<li class="flex min-w-0 gap-2 p-2">
								<span class="text-xs text-muted-foreground tabular-nums">{index + 1}</span>
								<div class="min-w-0 flex-1 wrap-anywhere">
									<div class="flex flex-wrap items-center gap-1.5 text-xs">
										<span class="font-medium">{step.resume ? m.script_approval_step_resume() : step.command ? m.script_approval_step_command() : m.command_category_chat()}</span>
										{#if step.mode}
											<span class={extra ? 'rounded bg-destructive px-1.5 py-0.5 font-semibold text-destructive-foreground' : 'text-muted-foreground'}>{buildPermissionOptions([step.mode])[0].label}</span>
										{/if}
										<span class="ml-auto text-muted-foreground">{step.location}</span>
									</div>
									{#if step.alternatives?.length}
										<p class="text-xs font-medium">{m.script_approval_uses_one_of()}</p>
										{#each step.alternatives as option, optionIndex (optionIndex)}
											<p class="text-xs">{option}</p>
										{/each}
									{:else if !step.executor && !step.resume}
										<p class="text-xs font-medium">{m.script_approval_target_at_runtime()}</p>
									{/if}
									{#if step.route}<p class="text-xs">{step.route}</p>{/if}
									{#if step.scripts}<p class="text-xs">{m.script_approval_script_permissions({ permissions: step.scripts })}</p>{/if}
									{#if target || step.outside}
										<p class={step.outside ? 'mt-1 rounded border-l-4 border-destructive bg-destructive/10 px-1 font-semibold text-foreground' : 'text-xs text-muted-foreground'}>{[step.outside && m.script_approval_outside_project(), target].filter(Boolean).join(' · ')}</p>
									{/if}
									<p class="mt-1 whitespace-pre-wrap" class:font-mono={step.command}>{step.text}</p>
									{#if step.addsData}<p class="mt-1 text-xs font-medium">{m.script_approval_adds_data()}</p>{/if}
								</div>
							</li>
						{/each}
					</ol>
				{/if}
			</div>
		{/if}
		{#if change && change.source !== null}
			<div class="mt-2 min-w-0 text-sm">
				{#if change.previousSource !== undefined}
					{#await diffView() then WorkflowSourceDiffView}
						<div bind:this={shown}>
							<WorkflowSourceDiffView
								previous={change.previousSource}
								current={change.source}
								label={snippet ? m.script_approval_snippet_changes() : undefined}
							/>
						</div>
					{:catch}
						<div bind:this={shown}>
							<p class="font-medium">{m.tickets_before()}</p>
							<pre class="max-h-56 overflow-auto whitespace-pre-wrap wrap-anywhere">{change.previousSource}</pre>
							<p class="font-medium">{m.tickets_after()}</p>
							<pre class="max-h-56 overflow-auto whitespace-pre-wrap wrap-anywhere">{change.source}</pre>
						</div>
					{/await}
				{:else}
					<details open={workflow?.steps.length === 0}>
						<summary class="cursor-pointer py-1 font-medium">{snippet?.label ?? m.workflow_source_label()}</summary>
						<pre class="max-h-[40dvh] overflow-auto rounded-md bg-background/70 p-2 font-mono text-xs" class:whitespace-pre-wrap={!!snippet} class:wrap-anywhere={!!snippet}>{change.source}</pre>
					</details>
				{/if}
			</div>
		{/if}
		{#if snippet?.previousSource !== undefined}
			<p class="mt-2 text-sm">{m.script_approval_snippet_replaced()}</p>
		{/if}
		{#if error}<p role="alert" class="mt-2 wrap-anywhere text-sm text-destructive">{error}</p>{/if}
	{/snippet}
	{#snippet footer()}
		<div class="flex flex-wrap gap-2">
			{#each decisions as decision (decision.value)}
				<Button
					type="button"
					size="sm"
					variant={decision.deny ? 'outline' : 'default'}
					class="min-h-9 max-w-full whitespace-normal"
					disabled={disabled || (waiting && !decision.deny)}
					onclick={() => {
						if (!disabled && (!waiting || decision.deny)) onDecision(decision.value);
					}}
				>{decision.label}</Button>
			{/each}
		</div>
	{/snippet}
</ChatEventCard>
