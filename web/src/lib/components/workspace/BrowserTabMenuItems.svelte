<script lang="ts">
	import { getBrowserTabs } from '$lib/context';
	import { DropdownMenuItem, DropdownMenuLabel } from '$lib/components/ui/dropdown-menu';
	import { browserTabLabel } from '$lib/browser/tabs/browser-tab-display.js';
	import { browserTabKey, type BrowserTabRef } from '$lib/browser/tabs/browser-tab-reference.js';
	import type { BrowserTabEntry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkspaceSurfaceIcon from './WorkspaceSurfaceIcon.svelte';

	let { entries, onopen }: {
		entries: readonly BrowserTabEntry[];
		onopen: (ref: BrowserTabRef) => void;
	} = $props();
	const browserTabs = getBrowserTabs();
</script>

<DropdownMenuLabel>{m.browser_open_tabs()}</DropdownMenuLabel>
{#each entries as entry (browserTabKey(entry.ref))}
	<svelte:boundary>
		<DropdownMenuItem onSelect={() => onopen(entry.ref)}>
			<WorkspaceSurfaceIcon kind="browser" />
			<span class="min-w-0 flex-1 truncate">{browserTabLabel(entry.tab)}</span>
			<span class="max-w-28 shrink-0 truncate text-xs text-muted-foreground"
				>{entry.tab.openedBy === 'agent'
					? m.browser_tab_menu_agent_detail({
							executor: browserTabs.executorLabel(entry.ref.executorId),
						})
					: browserTabs.executorLabel(entry.ref.executorId)}</span
			>
		</DropdownMenuItem>
		{#snippet failed()}
			<DropdownMenuItem disabled>{m.workspace_surface_browser()}</DropdownMenuItem>
		{/snippet}
	</svelte:boundary>
{/each}
