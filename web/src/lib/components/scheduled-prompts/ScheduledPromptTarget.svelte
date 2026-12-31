<script lang="ts">
	import { scheduledPromptExecutorId } from '$lib/scheduling/scheduled-prompt-executor.js';
	import { getExecutors, getModelCatalog } from '$lib/context';
	import type { ScheduledPromptView } from './scheduled-prompt-view';
	import { shortProjectPath } from './scheduled-prompt-view';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import Folder from '@lucide/svelte/icons/folder';
	import MessageSquare from '@lucide/svelte/icons/message-square';
	import Network from '@lucide/svelte/icons/network';
	import Workflow from '@lucide/svelte/icons/workflow';
	import * as m from '$lib/paraglide/messages.js';

	let { view, detail = false }: { view: ScheduledPromptView; detail?: boolean } = $props();
	const executors = getExecutors();
	const executorId = $derived(scheduledPromptExecutorId(view.prompt, view.chat));
	const catalog = getModelCatalog();
	const target = $derived(view.prompt.target);
	const offline = $derived(
		view.offlineExecutor &&
			m.scheduled_prompts_executor_offline({ executor: view.offlineExecutor }),
	);
	const missing = $derived(target.type === 'existing-chat' && !view.chat);
	const Icon = $derived.by(() => {
		if (target.type === 'new-chat') return Folder;
		if (target.type === 'published-workflow') return Workflow;
		return missing ? CircleAlert : MessageSquare;
	});
	const label = $derived.by(() => {
		if (target.type === 'new-chat') return shortProjectPath(target.projectPath);
		if (target.type === 'published-workflow') return m.scheduled_prompts_workflow_badge();
		return view.chat?.title ?? m.scheduled_prompts_chat_gone();
	});
	const more = $derived.by(() => {
		if (target.type === 'new-chat') {
			const agent = catalog.forExecutor(target.executorId).getAgentLabel(target.agentId);
			return `${m.scheduled_prompts_new_chat()} · ${agent}`;
		}
		if (target.type === 'published-workflow') {
			return target.remainingFirings
				? m.scheduled_prompts_runs_left({ count: target.remainingFirings })
				: m.scheduled_prompts_no_runs_left();
		}
		if (missing) return m.scheduled_prompts_choose_other_chat();
		return target.busyBehavior === 'queue'
			? m.scheduled_prompts_waits_if_busy()
			: m.scheduled_prompts_skipped_if_busy();
	});
	const title = $derived.by(() => {
		if (target.type !== 'new-chat') return label;
		const choice = target.preambleChoice;
		return [
			target.projectPath,
			target.model,
			...target.tags,
			choice.mode === 'explicit'
				? m.preambles_title() + ' · ' + choice.orderedPreambleIds.length
				: m.scheduled_prompts_preamble_defaults_hint(),
		]
			.filter(Boolean)
			.join(' · ');
	});
</script>

<span
	data-executor={executorId ? executors.label(executorId) : undefined}
	class="flex min-w-0 items-center gap-2"
	{title}
>
	<Icon
		class={[
			'size-4 shrink-0',
			missing ? 'text-destructive' : 'text-muted-foreground',
			!detail && 'max-sm:size-3.5',
		]}
	/>
	<span class={['min-w-0', !detail && 'flex items-center gap-2']}>
		<span
			class={['flex min-w-0 text-xs', missing ? 'text-destructive' : detail && 'text-foreground']}
			><span class="truncate">{label}</span>{#if executorId}<span
					class="max-w-[55%] shrink-0 truncate">&nbsp;· {executors.label(executorId)}</span
				>{/if}</span
		>
		{#if detail}
			{#if offline}
				<span class="flex items-center gap-1 text-xs text-status-warning-muted-foreground"
					><Network class="size-3 shrink-0" /><span class="truncate">{offline}</span></span
				>
			{:else}<span class="block truncate text-xs text-muted-foreground">{more}</span>{/if}
		{:else if offline}<span class="shrink-0 text-status-warning-muted-foreground" title={offline}
				><Network class="size-3.5" aria-label={offline} /></span
			>{/if}
	</span>
</span>
