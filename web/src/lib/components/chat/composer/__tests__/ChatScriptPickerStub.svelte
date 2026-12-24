<script lang="ts">
	import type { ComponentProps } from 'svelte';
	import type ChatScriptPicker from '$lib/components/permissions/ChatScriptPicker.svelte';
	import type { ScriptPermissions } from '$shared/script-permissions';
	import { chatScriptPickerChoice } from '$lib/components/permissions/chat-script-picker';

	type PickerProps = ComponentProps<typeof ChatScriptPicker>;
	type PresentedPickerProps = Pick<
		PickerProps,
		'value' | 'ceiling' | 'disabled' | 'onChange' | 'variant' | 'open' | 'onOpenChange' | 'onOpen'
	>;

	let {
		value,
		onChange,
		disabled = false,
		variant = 'icon',
		open,
		onOpenChange,
		onOpen,
	}: PresentedPickerProps = $props();
	let uncontrolledOpen = $state(false);
	const presented = $derived(open ?? uncontrolledOpen);
	const summary = $derived(chatScriptPickerChoice(value));
	const selection = $derived({
		summary,
		title: `Script permissions: ${summary}`,
	});

	export function openPicker(): void {
		onOpen?.();
		if (onOpenChange) onOpenChange(true);
		else uncontrolledOpen = true;
	}

	export function dismissPicker(): void {
		if (onOpenChange) onOpenChange(false);
		else uncontrolledOpen = false;
	}

	export function menuSelection(): { summary: string; title: string } {
		return selection;
	}

	function choose(next: ScriptPermissions): void {
		onChange(next);
		dismissPicker();
	}
</script>

{#if variant === 'icon'}
	<button
		type="button"
		data-composer-control="script-permission"
		aria-label={selection.title}
		title={selection.title}
		{disabled}
		onclick={openPicker}
	>Script</button>
{/if}
{#if presented}
	<div role="dialog" aria-label="Script permissions">
		<button type="button" onclick={() => choose('off')}>Off</button>
	</div>
{/if}
