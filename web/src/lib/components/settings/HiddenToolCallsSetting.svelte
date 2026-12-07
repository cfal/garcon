<!-- Hides transcript tool calls with one switch and a dropdown for individual tool types. -->
<script lang="ts">
	import ChevronDownIcon from '@lucide/svelte/icons/chevron-down';
	import { Switch } from '$lib/components/ui/switch/index.js';
	import { buttonVariants } from '$lib/components/ui/button/index.js';
	import {
		DropdownMenu,
		DropdownMenuCheckboxItem,
		DropdownMenuContent,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu/index.js';
	import { HIDEABLE_TOOL_GROUPS } from '$lib/stores/local-settings.svelte.js';
	import { getLocalSettings } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';

	const ls = getLocalSettings();
	const descriptionId = $props.id();
	let trigger = $state<HTMLElement | null>(null);
	const groupLabels = {
		bash: m.settings_chat_hidden_tool_bash,
		exec: m.settings_chat_hidden_tool_exec,
		'file-reads': m.settings_chat_hidden_tool_file_reads,
		'file-changes': m.settings_chat_hidden_tool_file_changes,
		web: m.settings_chat_hidden_tool_web,
		tasks: m.settings_chat_hidden_tool_tasks,
		provider: m.settings_chat_hidden_tool_provider,
	} as const;
	const allToolTypes = HIDEABLE_TOOL_GROUPS.flatMap((group) => group.toolTypes);

	const hiddenGroupCount = $derived(
		HIDEABLE_TOOL_GROUPS.filter((group) => ls.areToolTypesHidden(group.toolTypes)).length,
	);
	const allHidden = $derived(hiddenGroupCount === HIDEABLE_TOOL_GROUPS.length);
	const summary = $derived.by(() => {
		if (hiddenGroupCount === 0) return m.settings_chat_hidden_tools_summary_none();
		if (allHidden) return m.settings_chat_hidden_tools_summary_all();
		return m.settings_chat_hidden_tools_summary_some({
			hidden: hiddenGroupCount,
			total: HIDEABLE_TOOL_GROUPS.length,
		});
	});
</script>

<div class="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 py-2">
	<div class="min-w-0">
		<div class="text-sm font-medium text-foreground">{m.settings_chat_hidden_tools()}</div>
		<div id={descriptionId} class="mt-0.5 text-xs text-muted-foreground">
			{m.settings_chat_hidden_tools_description()}
		</div>
	</div>
	<div class="ms-auto flex shrink-0 items-center gap-3">
		<DropdownMenu>
			<DropdownMenuTrigger
				bind:ref={trigger}
				class={buttonVariants({ variant: 'outline', size: 'sm', class: 'tabular-nums' })}
			>
				<span class="sr-only">{m.settings_chat_hidden_tools_choose()}:</span>
				{summary}
				<ChevronDownIcon class="size-3.5 text-muted-foreground" aria-hidden="true" />
			</DropdownMenuTrigger>
			<DropdownMenuContent
				align="end"
				collisionPadding={8}
				getFocusReturnTarget={() => trigger}
				class="min-w-56"
			>
				{#each HIDEABLE_TOOL_GROUPS as group (group.id)}
					<DropdownMenuCheckboxItem
						checked={ls.areToolTypesHidden(group.toolTypes)}
						closeOnSelect={false}
						onCheckedChange={(hidden) => ls.setToolTypesHidden(group.toolTypes, hidden)}
					>
						{groupLabels[group.id]()}
					</DropdownMenuCheckboxItem>
				{/each}
			</DropdownMenuContent>
		</DropdownMenu>
		<Switch
			checked={allHidden}
			onCheckedChange={(hidden) => ls.setToolTypesHidden(allToolTypes, hidden)}
			aria-label={m.settings_chat_hidden_tools_all()}
			aria-describedby={descriptionId}
		/>
	</div>
</div>
