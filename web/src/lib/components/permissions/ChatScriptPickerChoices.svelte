<script lang="ts">
	import Check from '@lucide/svelte/icons/check';
	import * as m from '$lib/paraglide/messages.js';
	import ChatScriptIcon from './ChatScriptIcon.svelte';
	import type { ChatScriptPickerChoice } from './chat-script-picker';
	import { chatScriptChoiceDescription, chatScriptChoiceLabel } from './chat-script-picker-labels';

	let {
		selected,
		disabled = false,
		limitsAvailable = true,
		presetsRequireLimits = true,
		onSelect,
	}: {
		selected: ChatScriptPickerChoice;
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

<div class="grid gap-1" role="group" aria-label={m.chat_script_picker_label()}>
	{#each choices as choice (choice)}
		{@const active = selected === choice}
		{@const requiresLimits = presetsRequireLimits ? choice !== 'executor' && choice !== 'off' : choice === 'custom'}
		<button
			type="button"
			class="relative flex min-h-12 w-full min-w-0 items-start gap-2 rounded-(--menu-item-radius) py-2 ps-2 pe-8 text-left transition-colors hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50 {active
				? 'bg-accent/60'
				: ''}"
			aria-pressed={active}
			data-script-permission-choice={choice}
			disabled={disabled || (requiresLimits && !limitsAvailable)}
			onclick={() => onSelect(choice)}
		>
			<ChatScriptIcon {choice} class="mt-0.5 size-4 shrink-0" />
			<span class="min-w-0 flex-1">
				<span class="block text-sm font-medium">{chatScriptChoiceLabel(choice)}</span>
				<span class="block text-xs wrap-anywhere text-muted-foreground">
					{chatScriptChoiceDescription(choice)}
				</span>
			</span>
			{#if active}<Check class="absolute end-2 mt-0.5 size-4" aria-hidden="true" />{/if}
		</button>
	{/each}
</div>
