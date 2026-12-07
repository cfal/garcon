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
	import { hideableToolGroupLabel } from './hidden-tool-group-labels.js';

	const ls = getLocalSettings();
	const id = $props.id();
	const descriptionId = `${id}-description`;
	const summaryId = `${id}-summary`;
	let trigger = $state<HTMLElement | null>(null);
	const allToolTypes = HIDEABLE_TOOL_GROUPS.flatMap((group) => group.toolTypes);

	const hiddenGroupIds = $derived(
		new Set(
			HIDEABLE_TOOL_GROUPS.filter((group) => ls.areToolTypesHidden(group.toolTypes)).map(
				(group) => group.id,
			),
		),
	);
	const allHidden = $derived(hiddenGroupIds.size === HIDEABLE_TOOL_GROUPS.length);
	const summary = $derived.by(() => {
		if (hiddenGroupIds.size === 0) return m.settings_chat_hidden_tools_summary_none();
		if (allHidden) return m.settings_chat_hidden_tools_summary_all();
		return m.settings_chat_hidden_tools_summary_some({
			hidden: hiddenGroupIds.size,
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
				<span id={summaryId}>{summary}</span>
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
						checked={hiddenGroupIds.has(group.id)}
						closeOnSelect={false}
						onCheckedChange={(hidden) => ls.setToolTypesHidden(group.toolTypes, hidden)}
					>
						{hideableToolGroupLabel(group.id)}
					</DropdownMenuCheckboxItem>
				{/each}
			</DropdownMenuContent>
		</DropdownMenu>
		<!-- The summary announces a partial selection, which an off switch cannot express. -->
		<Switch
			checked={allHidden}
			onCheckedChange={(hidden) => ls.setToolTypesHidden(allToolTypes, hidden)}
			aria-label={m.settings_chat_hidden_tools_all()}
			aria-describedby={`${summaryId} ${descriptionId}`}
		/>
	</div>
</div>
