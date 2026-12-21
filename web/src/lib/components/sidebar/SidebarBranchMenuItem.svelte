<script lang="ts">
	import ListTree from '@lucide/svelte/icons/list-tree';
	import { DropdownMenuItem, DropdownMenuSeparator } from '$lib/components/ui/dropdown-menu';
	import * as m from '$lib/paraglide/messages.js';
	let {
		delegatedChatsCollapsed,
		onToggleDelegatedChats,
	}: { delegatedChatsCollapsed?: boolean; onToggleDelegatedChats?: () => void } = $props();
</script>

{#if delegatedChatsCollapsed !== undefined}
	<DropdownMenuItem disabled={!onToggleDelegatedChats} onSelect={onToggleDelegatedChats}>
		<ListTree />
		{delegatedChatsCollapsed ? m.sidebar_branch_expand() : m.sidebar_branch_collapse()}
	</DropdownMenuItem>
	<DropdownMenuSeparator />
{/if}
