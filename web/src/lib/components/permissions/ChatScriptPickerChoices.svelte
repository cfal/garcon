<script lang="ts">
	import Check from '@lucide/svelte/icons/check';
	import * as m from '$lib/paraglide/messages.js';
	import ChatScriptIcon from './ChatScriptIcon.svelte';
	import { chatScriptTone, type ChatScriptPickerChoice } from './chat-script-picker';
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
			class="flex min-h-12 w-full min-w-0 items-center gap-3 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50 {active
				? 'bg-accent/60'
				: ''}"
			aria-pressed={active}
			data-script-permission-choice={choice}
			disabled={disabled || (requiresLimits && !limitsAvailable)}
			onclick={() => onSelect(choice)}
		>
			<span class="grid size-8 shrink-0 place-items-center rounded-md {chatScriptTone[choice]}">
				<ChatScriptIcon {choice} />
			</span>
			<span class="min-w-0 flex-1">
				<span class="block text-sm font-medium">{chatScriptChoiceLabel(choice)}</span>
				<span class="block text-xs wrap-anywhere text-muted-foreground">
					{chatScriptChoiceDescription(choice)}
				</span>
			</span>
			{#if active}<Check class="size-4 shrink-0 text-foreground" aria-hidden="true" />{/if}
		</button>
	{/each}
</div>
