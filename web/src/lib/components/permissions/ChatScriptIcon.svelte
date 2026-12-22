<script lang="ts">
	import BookOpen from '@lucide/svelte/icons/book-open';
	import Server from '@lucide/svelte/icons/server';
	import ShieldAlert from '@lucide/svelte/icons/shield-alert';
	import ShieldCheck from '@lucide/svelte/icons/shield-check';
	import ShieldOff from '@lucide/svelte/icons/shield-off';
	import SlidersHorizontal from '@lucide/svelte/icons/sliders-horizontal';
	import type { ChatScriptPickerChoice } from './chat-script-picker';

	let { choice, class: className = 'size-4' }: { choice: ChatScriptPickerChoice; class?: string } =
		$props();
</script>

{#if choice === 'executor'}
	<Server class={className} aria-hidden="true" />
{:else if choice === 'off'}
	<ShieldOff class={className} aria-hidden="true" />
{:else if choice === 'read-only'}
	<BookOpen class={className} aria-hidden="true" />
{:else if choice === 'standard'}
	<ShieldCheck class={className} aria-hidden="true" />
{:else if choice === 'privileged'}
	<ShieldAlert class={className} aria-hidden="true" />
{:else}
	<SlidersHorizontal class={className} aria-hidden="true" />
{/if}
