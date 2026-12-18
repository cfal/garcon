<script lang="ts">
	import Loader2 from '@lucide/svelte/icons/loader-2';
	import { cn } from '$lib/utils/cn.js';
	import * as m from '$lib/paraglide/messages.js';

	let { title, enabled, toggling, disabled, exhausted = false, workflowPrompt = false, onToggle }: {
		title: string;
		enabled: boolean;
		toggling: boolean;
		disabled: boolean;
		exhausted?: boolean;
		workflowPrompt?: boolean;
		onToggle: () => void;
	} = $props();

	const hint = $derived.by(() => {
		if (workflowPrompt) return m.scheduled_prompts_workflow_restriction();
		if (exhausted) return m.workflow_schedule_exhausted();
		return enabled ? m.scheduled_prompts_pause_hint() : m.scheduled_prompts_resume_hint();
	});
</script>

<button
	type="button"
	role="switch"
	aria-checked={enabled}
	aria-label={m.scheduled_prompts_enabled_label({ title })}
	aria-busy={toggling}
	title={hint}
	disabled={disabled || toggling || exhausted || (workflowPrompt && !enabled)}
	onclick={onToggle}
	class="group inline-flex min-h-11 min-w-11 items-center justify-center rounded-md focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-wait disabled:opacity-60"
>
	<span
		class={cn(
			'relative inline-flex h-5 w-9 items-center rounded-full border transition-colors motion-reduce:transition-none',
			enabled
				? 'border-primary bg-primary group-hover:bg-primary/90'
				: 'border-border bg-input group-hover:bg-muted',
		)}
	>
		<span
			class={cn(
				'flex size-4 items-center justify-center rounded-full shadow-sm transition-transform motion-reduce:transition-none',
				enabled
					? 'translate-x-4 bg-(color:--switch-thumb-checked)'
					: 'translate-x-0.5 bg-(color:--switch-thumb-unchecked)',
			)}
		>
			{#if toggling}
				<Loader2 class="size-2.5 animate-spin text-muted-foreground" aria-hidden="true" />
			{/if}
		</span>
	</span>
</button>
