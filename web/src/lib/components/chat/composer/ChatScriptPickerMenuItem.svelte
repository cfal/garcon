<script lang="ts">
	import MenuValueLabel from '$lib/components/shared/MenuValueLabel.svelte';
	import { DropdownMenuItem } from '$lib/components/ui/dropdown-menu';
	import * as m from '$lib/paraglide/messages.js';
	import ChatScriptIcon from '$lib/components/permissions/ChatScriptIcon.svelte';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import {
		chatScriptPickerChoice,
		chatScriptTone,
	} from '$lib/components/permissions/chat-script-picker';
	import type { EffectiveScriptPolicy, ScriptPermissions } from '$shared/script-permissions';

	let {
		selection,
		value,
		ceiling,
		error,
		disabled,
		onSelect,
	}: {
		selection?: { summary: string; title: string };
		value: ScriptPermissions;
		ceiling?: EffectiveScriptPolicy;
		error?: string | null;
		disabled?: boolean;
		onSelect: () => void;
	} = $props();
	const choice = $derived(chatScriptPickerChoice(value, ceiling));
	const retryLabel = $derived(
		error
			? m.chat_composer_script_policy_retry({
					label: m.chat_script_picker_label(),
					error,
					action: m.common_retry(),
				})
			: undefined,
	);
</script>

<DropdownMenuItem
	{onSelect}
	{disabled}
	title={retryLabel ?? selection?.title}
	textValue={retryLabel ?? m.chat_script_picker_label()}
	data-composer-control="script-permission"
	class="group"
>
	{#if retryLabel}
		<span class="grid size-6 shrink-0 place-items-center rounded-md {chatScriptTone.off}">
			<TriangleAlert class="size-4" aria-hidden="true" />
		</span>
		<span class="min-w-0 flex-1 text-start font-medium wrap-anywhere">{retryLabel}</span>
	{:else}
		<span class="grid size-6 shrink-0 place-items-center rounded-md {chatScriptTone[choice]}">
			<ChatScriptIcon {choice} />
		</span>
		<MenuValueLabel label={m.chat_script_picker_label()} value={selection?.summary ?? ''} wrapValue />
	{/if}
</DropdownMenuItem>
