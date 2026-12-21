<script lang="ts">
	import * as m from '$lib/paraglide/messages.js';
	import { cn } from '$lib/utils/cn';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
	import type { SidebarWorkflowFilter } from '$lib/sidebar/display/sidebar-virtual-chat-list';

	interface SidebarWorkflowFilterChipsProps {
		controls: SidebarWorkflowControls;
	}

	let { controls }: SidebarWorkflowFilterChipsProps = $props();
	const groupName = $props.id();
	const options: readonly { value: SidebarWorkflowFilter; label: () => string }[] = [
		{ value: 'all', label: m.sidebar_workflow_filter_all },
		{ value: 'chats', label: m.sidebar_workflow_filter_chats },
		{ value: 'workflows', label: m.sidebar_workflow_filter_workflows },
	];

	function select(value: SidebarWorkflowFilter): void {
		if (controls.filter !== value) controls.setFilter(value);
	}
</script>

<fieldset
	data-slot="sidebar-workflow-filter"
	data-sidebar-workflow-filter
	class="m-0 min-w-0 border-0 p-0"
>
	<legend class="sr-only">{m.sidebar_workflow_filter_label()}</legend>
	<div class="grid grid-cols-3 gap-1 rounded-lg border border-sidebar-border/70 bg-muted/50 p-1">
		{#each options as option (option.value)}
			<label
				class={cn(
					'relative flex min-h-9 min-w-0 cursor-pointer items-center justify-center rounded-md px-1.5 text-xs font-medium transition-colors has-[input:focus-visible]:ring-2 has-[input:focus-visible]:ring-ring has-[input:focus-visible]:ring-offset-1 has-[input:focus-visible]:ring-offset-card',
					controls.filter === option.value
						? 'bg-background text-foreground shadow-sm'
						: 'text-muted-foreground hover:bg-background/60 hover:text-foreground',
				)}
			>
				<input
					type="radio"
					name={groupName}
					value={option.value}
					checked={controls.filter === option.value}
					onchange={() => select(option.value)}
					class="sr-only"
					data-sidebar-workflow-filter-option={option.value}
				/>
				<span class="truncate">{option.label()}</span>
			</label>
		{/each}
	</div>
</fieldset>
