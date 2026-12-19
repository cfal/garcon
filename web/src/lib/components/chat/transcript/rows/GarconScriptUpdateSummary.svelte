<script lang="ts">
	import * as m from '$lib/paraglide/messages.js';
	import type { GarconScriptUpdateMessage } from '$shared/chat-types';

	let { update }: { update: GarconScriptUpdateMessage } = $props();

	const kindLabel = $derived(
		update.kind === 'child' ? m.script_tool_child_update() : m.script_tool_watch_update(),
	);
	const statusLabel = $derived(
		update.status === 'error'
			? m.script_tool_failed()
			: update.status === 'unknown'
				? m.script_tool_unknown()
				: null,
	);
</script>

<div data-garcon-script-update={update.status} class="flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-0.5 text-xs">
	<span class="font-medium text-foreground">{kindLabel}</span>
	{#if statusLabel}<span class="text-muted-foreground">{statusLabel}</span>{/if}
	{#if update.count > 0}<span class="text-muted-foreground">{m.script_tool_count({ count: update.count })}</span>{/if}
	{#if update.code}<span class="wrap-anywhere font-mono text-muted-foreground">{update.code}</span>{/if}
</div>
