<script lang="ts">
	import Check from '@lucide/svelte/icons/check';
	import * as m from '$lib/paraglide/messages.js';
	import { DropdownMenuRadioGroup, DropdownMenuRadioItem } from '$lib/components/ui/dropdown-menu';
	import ChatScriptIcon from './ChatScriptIcon.svelte';
	import type { ChatScriptPickerChoice } from './chat-script-picker';
	import { chatScriptChoiceDescription, chatScriptChoiceLabel } from './chat-script-picker-labels';

	let {
		selected,
		menu = false,
		disabled = false,
		limitsAvailable = true,
		presetsRequireLimits = true,
		onSelect,
	}: {
		selected: ChatScriptPickerChoice;
		menu?: boolean;
		disabled?: boolean;
		limitsAvailable?: boolean;
		presetsRequireLimits?: boolean;
		onSelect: (choice: ChatScriptPickerChoice) => void;
	} = $props();

	const choices: readonly ChatScriptPickerChoice[] = [
		'executor',
		'off',
		'read-only',
		'standard',
		'privileged',
		'custom',
	];
</script>

{#snippet option(choice: ChatScriptPickerChoice)}
	<ChatScriptIcon {choice} class="mt-0.5 size-4 shrink-0" />
	<span class="min-w-0 flex-1">
		<span class="block text-sm font-medium">{chatScriptChoiceLabel(choice)}</span>
		<span class="block text-xs wrap-anywhere text-muted-foreground">
			{chatScriptChoiceDescription(choice)}
		</span>
	</span>
{/snippet}

{#snippet items()}
	{#each choices as choice (choice)}
		{@const active = selected === choice}
		{@const requiresLimits = presetsRequireLimits ? choice !== 'executor' && choice !== 'off' : choice === 'custom'}
		{@const unavailable = disabled || (requiresLimits && !limitsAvailable)}
		{#if menu}
			<DropdownMenuRadioItem
				value={choice}
				class="items-start"
				data-script-permission-choice={choice}
				disabled={unavailable}
				onSelect={() => onSelect(choice)}
			>
				{@render option(choice)}
			</DropdownMenuRadioItem>
		{:else}
			<button
				type="button"
				class="relative flex min-h-12 w-full min-w-0 items-start gap-2 rounded-(--menu-item-radius) py-2 ps-2 pe-8 text-left transition-colors hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50 {active
					? 'bg-accent/60'
					: ''}"
				aria-pressed={active}
				data-script-permission-choice={choice}
				disabled={unavailable}
				onclick={() => onSelect(choice)}
			>
				{@render option(choice)}
				{#if active}<Check class="absolute end-2 mt-0.5 size-4" aria-hidden="true" />{/if}
			</button>
		{/if}
	{/each}
{/snippet}

{#if menu}
	<DropdownMenuRadioGroup value={selected}>{@render items()}</DropdownMenuRadioGroup>
{:else}
	<div class="grid gap-1" role="group" aria-label={m.chat_script_picker_label()}>
		{@render items()}
	</div>
{/if}
