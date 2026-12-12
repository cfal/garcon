<script lang="ts" generics="Pane extends string">
	import { Tabs } from 'bits-ui';
	import type { Snippet } from 'svelte';
	import * as m from '$lib/paraglide/messages.js';

	let { panes, value, onchange, panel }: {
		panes: readonly { id: Pane; label: string }[];
		value: Pane;
		onchange: (pane: Pane) => void;
		panel: Snippet<[Pane]>;
	} = $props();
</script>

<Tabs.Root class="flex min-h-0 flex-1 flex-col" {value}
	onValueChange={(next) => {
		const pane = panes.find(({ id }) => id === next);
		if (pane) onchange(pane.id);
	}}>
	<Tabs.List class="flex shrink-0 border-b border-border" aria-label={m.workflow_panes_label()}>
		{#each panes as pane (pane.id)}
			<Tabs.Trigger value={pane.id} class="min-w-0 flex-1 px-3 py-1.5 text-xs font-medium hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring data-[state=active]:border-b-2 data-[state=active]:border-primary">{pane.label}</Tabs.Trigger>
		{/each}
	</Tabs.List>
	{#each panes as pane (pane.id)}
		<Tabs.Content value={pane.id} class="flex min-h-0 flex-1 flex-col" forceMount={false}>
			{#if value === pane.id}{@render panel(pane.id)}{/if}
		</Tabs.Content>
	{/each}
</Tabs.Root>
