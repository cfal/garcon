<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';
	import type { ScriptResultContent } from '$shared/chat-types';
	import type { ScriptRequestLoadStatus } from '$lib/chat/transcript/transcript-anchor-demand.js';
	import ChatEventCard from './ChatEventCard.svelte';
	import GarconScriptResultSummary from './GarconScriptResultSummary.svelte';

	let {
		content,
		renderedViewId,
		onLoadRequest,
	}: {
		content: ScriptResultContent;
		renderedViewId: string | null;
		onLoadRequest?: () => Promise<ScriptRequestLoadStatus>;
	} = $props();

	const viewMatches = $derived(renderedViewId === content.requestViewId);

	let loading = $state(false);
	let notice = $state<'none' | 'unavailable' | 'cap-reached'>('none');

	function noticeForStatus(status: ScriptRequestLoadStatus): 'none' | 'unavailable' | 'cap-reached' {
		if (status === 'unavailable') return 'unavailable';
		if (status === 'cap-reached') return 'cap-reached';
		return 'none';
	}

	async function loadRequest(): Promise<void> {
		if (loading || !onLoadRequest || !viewMatches) return;
		loading = true;
		notice = 'none';
		try {
			notice = noticeForStatus(await onLoadRequest());
		} catch {
			notice = 'none';
		} finally {
			loading = false;
		}
	}

	const variant = $derived(
		content.status === 'ok' ? 'neutral' : content.status === 'error' ? 'error' : 'warning',
	);
</script>

<ChatEventCard {variant} compact>
	{#snippet body()}
		<div class="min-w-0 space-y-1.5" data-garcon-script-orphan-result={content.status}>
			<GarconScriptResultSummary {content} />
			<div class="flex flex-wrap items-center gap-2">
				{#if viewMatches}
					<Button
						type="button"
						size="sm"
						variant="outline"
						disabled={loading || !onLoadRequest}
						onclick={() => void loadRequest()}
					>
						{m.script_tool_load_request()}
					</Button>
				{/if}
				{#if !viewMatches || notice === 'unavailable'}
					<span class="text-xs text-muted-foreground">{m.script_tool_unavailable()}</span>
				{:else if notice === 'cap-reached'}
					<span class="text-xs text-muted-foreground">{m.script_tool_request_too_far()}</span>
				{/if}
			</div>
		</div>
	{/snippet}
</ChatEventCard>
