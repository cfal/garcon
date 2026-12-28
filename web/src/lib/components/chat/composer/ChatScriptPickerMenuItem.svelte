<script lang="ts">
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import ChatScriptIcon from '$lib/components/permissions/ChatScriptIcon.svelte';
	import ChatScriptPickerChoices from '$lib/components/permissions/ChatScriptPickerChoices.svelte';
	import { chatScriptPickerChoice } from '$lib/components/permissions/chat-script-picker';
	import { chatScriptChoiceLabel } from '$lib/components/permissions/chat-script-picker-labels';
	import ComposerSettingSubmenu from '$lib/components/shared/ComposerSettingSubmenu.svelte';
	import { DropdownMenuItem, DropdownMenuSeparator } from '$lib/components/ui/dropdown-menu';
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
	let noticeItem = $state<HTMLElement | null>(null);
	const notice = $derived.by(() => {
		if (settings.error) return settings.error;
		if (!settings.ceiling) {
			return settings.limitsLoading
				? m.chat_script_picker_limits_loading()
				: m.chat_script_picker_limits_unavailable();
		}
		if (!settings.ceiling.enabled) return m.script_permissions_ceiling_off_notice();
	});
	const retry = $derived.by(() => {
		if (retryLabel) return settings.onRefresh;
		if (!settings.ceiling && !settings.limitsLoading) return settings.onRetryLimits;
	});
</script>

<ComposerSettingSubmenu
	id="script-permission"
	resetKey={settings.resetKey}
	name={retryLabel ?? m.chat_script_picker_current({ selection })}
	label={m.chat_script_picker_label()}
	value={settings.error ?? selection}
	{disabled} {align} {side}
	contentClass="w-96"
	onOpenChange={(open) => {
		if (open) settings.onRefresh?.();
	}}
>
	{#snippet icon()}
		{#if retryLabel}
			<TriangleAlert class="size-4 text-status-error-foreground" aria-hidden="true" />
		{:else}
			<ChatScriptIcon {choice} />
		{/if}
	{/snippet}
	{#if notice}
		<DropdownMenuItem
			bind:ref={noticeItem}
			disabled={disabled || !retry}
			closeOnSelect={false}
			onSelect={() => {
				noticeItem?.closest('[role="menu"]')
					?.querySelector<HTMLElement>('[aria-checked="true"]')
					?.focus({ preventScroll: true });
				retry?.();
			}}
		>
			<span class="min-w-0 flex-1 wrap-anywhere">{notice}</span>
			{#if retry}<span class="shrink-0 underline">{m.common_retry()}</span>{/if}
		</DropdownMenuItem>
		<DropdownMenuSeparator />
	{/if}
	<ChatScriptPickerChoices
		menu
		selected={choice}
		disabled={disabled || !!retryLabel}
		limitsAvailable={!!settings.ceiling && !settings.limitsLoading}
		presetsRequireLimits={settings.presetsRequireLimits}
		onSelect={(next) => next === 'custom' ? onCustom() : settings.onChange(next)}
	/>
</ComposerSettingSubmenu>
