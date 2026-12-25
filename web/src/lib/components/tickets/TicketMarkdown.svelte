<script module lang="ts">
	import { lazyRenderer } from '$lib/utils/lazy-renderer.js';
	const markdown = lazyRenderer(() => import('$lib/components/rich-text/Markdown.svelte'));
</script>

<script lang="ts">
	let { text }: { text: string } = $props();
</script>

{#snippet plainText()}
	<p class="whitespace-pre-wrap">{text}</p>
{/snippet}

<div class="ticket-markdown">
	{#await markdown()}
		{@render plainText()}
	{:then Markdown}
		<Markdown source={text} />
	{:catch}
		{@render plainText()}
	{/await}
</div>
