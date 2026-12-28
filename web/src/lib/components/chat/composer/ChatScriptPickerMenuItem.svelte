<script lang="ts">
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import ChatScriptIcon from '$lib/components/permissions/ChatScriptIcon.svelte';
	import ChatScriptPickerChoices from '$lib/components/permissions/ChatScriptPickerChoices.svelte';
	import { chatScriptPickerChoice } from '$lib/components/permissions/chat-script-picker';
	import { chatScriptChoiceLabel } from '$lib/components/permissions/chat-script-picker-labels';
	import ComposerSettingSubmenu from '$lib/components/shared/ComposerSettingSubmenu.svelte';
	import { DropdownMenuItem } from '$lib/components/ui/dropdown-menu';
	import * as m from '$lib/paraglide/messages.js';
	import type { ComposerScriptPermissionSelection } from './composer-toolbar-types';

	let {
		settings,
		retryLabel,
		align,
		side,
		disabled = false,
		onCustom,
	}: {
		settings: ComposerScriptPermissionSelection;
		retryLabel?: string;
		align: 'start' | 'end';
		side: 'top' | 'bottom';
		disabled?: boolean;
		onCustom: () => void;
	} = $props();
	const choice = $derived(chatScriptPickerChoice(settings.value));
	const selection = $derived(chatScriptChoiceLabel(choice));
</script>

{#if retryLabel}
	<DropdownMenuItem
		{disabled}
		onSelect={settings.onRefresh}
		textValue={retryLabel}
		data-composer-control="script-permission"
	>
		<TriangleAlert class="size-4 text-status-error-foreground" aria-hidden="true" />
		<span class="min-w-0 flex-1 text-start font-medium wrap-anywhere">{retryLabel}</span>
	</DropdownMenuItem>
{:else}
	<ComposerSettingSubmenu
		id="script-permission"
		name={m.chat_script_picker_current({ selection })}
		label={m.chat_script_picker_label()}
		value={selection}
		{disabled} {align} {side}
		contentClass="w-96"
		onOpenChange={(open) => {
			if (open) settings.onRefresh?.();
		}}
	>
		{#snippet icon()}<ChatScriptIcon {choice} />{/snippet}
		{#if !settings.ceiling}
			<DropdownMenuItem
				disabled={disabled || settings.limitsLoading || !settings.onRetryLimits}
				onSelect={settings.onRetryLimits}
			>
				{#if settings.limitsLoading}
					{m.chat_script_picker_limits_loading()}
				{:else}
					{m.chat_script_picker_limits_unavailable()}
					{#if settings.onRetryLimits}<span class="underline">{m.common_retry()}</span>{/if}
				{/if}
			</DropdownMenuItem>
		{:else if !settings.ceiling.enabled}
			<DropdownMenuItem disabled>{m.script_permissions_ceiling_off_notice()}</DropdownMenuItem>
		{/if}
		<ChatScriptPickerChoices
			menu
			selected={choice}
			{disabled}
			limitsAvailable={!!settings.ceiling && !settings.limitsLoading}
			presetsRequireLimits={settings.presetsRequireLimits}
			onSelect={(next) => next === 'custom' ? onCustom() : settings.onChange(next)}
		/>
	</ComposerSettingSubmenu>
{/if}
