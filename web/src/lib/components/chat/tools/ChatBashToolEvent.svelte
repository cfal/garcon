<script lang="ts">
	import ChatEventCard from '../transcript/rows/ChatEventCard.svelte';
	import HighlightedCodeText from '$lib/components/rich-text/HighlightedCodeText.svelte';

	interface Props {
		command: string;
		anchorId?: string;
	}

	let { command, anchorId }: Props = $props();
</script>

<div class="group my-0.5">
	<ChatEventCard variant="bash" compact>
		{#snippet body()}
			<!-- eslint-disable svelte/no-useless-mustaches -- The expression preserves the trailing ASCII space before the highlighted command. -->
			<code
				id={anchorId}
				class="typography-chat-code code-highlight scroll-mt-16 block whitespace-pre-wrap break-all wrap-anywhere font-mono text-xs leading-[1.25] text-foreground"
				data-chat-bash-command
				><span class="inline-block w-5 text-center text-muted-foreground">{'$ '}</span
				><HighlightedCodeText text={command} language="bash" /></code
			>
			<!-- eslint-enable svelte/no-useless-mustaches -->
		{/snippet}
	</ChatEventCard>
</div>
