<script lang="ts">
	import * as m from '$lib/paraglide/messages.js';
	import type { ScriptOutcomeNoticeDetail } from '$shared/transcript-notice-details';
	import ChatEventCard from './ChatEventCard.svelte';

	let { detail, content }: {
		detail: ScriptOutcomeNoticeDetail;
		content: string;
	} = $props();
	const { status, code, line, effectCount } = $derived(detail);

	const title = $derived(
		status === 'ok'
			? m.script_notice_completed()
			: status === 'error'
				? m.script_notice_failed()
				: m.script_notice_unknown(),
	);
</script>

<ChatEventCard
	compact
	variant={status === 'ok' ? 'neutral' : status === 'error' ? 'error' : 'warning'}
>
	{#snippet body()}
		<div data-script-outcome={status} class="min-w-0 space-y-1">
			<p class="text-sm font-medium">{title}</p>
			<p class="wrap-anywhere whitespace-pre-wrap text-sm">{content}</p>
			{#if code || line !== undefined || effectCount > 0}
				<ul class="flex flex-wrap gap-x-3 gap-y-1 text-xs">
					{#if code}<li class="wrap-anywhere font-mono">{code}</li>{/if}
					{#if line !== undefined}<li>{m.script_notice_line({ line })}</li>{/if}
					{#if effectCount > 0}<li>{m.script_notice_effects({ count: effectCount })}</li>{/if}
				</ul>
			{/if}
		</div>
	{/snippet}
</ChatEventCard>
