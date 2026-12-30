<script lang="ts">
	import type {
		PreambleApplicationNoticeDetail,
		PreambleSelectionChangedNoticeDetail,
	} from '$shared/transcript-notice-details';
	import * as m from '$lib/paraglide/messages.js';
	import PreambleKindIcon from '$lib/components/preambles/PreambleKindIcon.svelte';
	import ChatEventCard from './ChatEventCard.svelte';

	let {
		detail,
	}: { detail: PreambleApplicationNoticeDetail | PreambleSelectionChangedNoticeDetail } = $props();
</script>

<ChatEventCard variant="info">
	{#snippet body()}
		<div class="flex min-w-0 flex-wrap items-center gap-1.5 text-xs">
			<span data-slot="{detail.type}-label" class="text-muted-foreground">
				{detail.type === 'preamble-application'
					? m.preambles_applied_label()
					: m.preambles_updated_label()}
			</span>
			{#each detail.preambles as preamble (preamble.id)}
				<svelte:boundary>
					<span
						data-slot="{detail.type}-title"
						class="inline-flex max-w-full items-center gap-1 break-words rounded-full bg-accent px-2 py-0.5 text-accent-foreground"
					>
						<PreambleKindIcon id={preamble.id} /><span class="min-w-0 break-words">{preamble.title}</span>
					</span>
					{#snippet failed()}
						<span class="rounded-full bg-muted px-2 py-0.5 text-muted-foreground">…</span>
					{/snippet}
				</svelte:boundary>
			{:else}
				<span data-slot="preamble-selection-changed-none" class="text-muted-foreground">
					{m.preamble_selection_none_applicable()}
				</span>
			{/each}
		</div>
	{/snippet}
</ChatEventCard>
