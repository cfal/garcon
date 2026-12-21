<script lang="ts">
	import icon from '$lib/assets/favicon.svg';

	let { class: className = '' }: { class?: string } = $props();
</script>

<svg class={className} aria-hidden="true" viewBox="0 0 100 100">
	<image href={icon} width="100" height="100" />
</svg>
