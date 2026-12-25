<script lang="ts">
	import { untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';
	import type {
		EffectiveScriptPolicy,
		ScriptPermissionKey,
		ScriptPermissionValue,
		ScriptPermissions,
	} from '$shared/script-permissions';
	import { scriptGroups, scriptRuleLabels } from './rule-labels';
	import {
		customScriptDraft,
		customScriptSelection,
		effectiveScriptValue,
	} from './chat-script-picker';
	import { chatScriptValueLabel } from './chat-script-picker-labels';
	import ChatScriptRetryNotice from './ChatScriptRetryNotice.svelte';

	let {
		value,
		ceiling,
		disabled = false,
		onApply,
		onClose,
		onCloseAutoFocus,
		error = null,
		limitsLoading = false,
		onRetryLimits,
	}: {
		value: ScriptPermissions;
		ceiling: EffectiveScriptPolicy;
		disabled?: boolean;
		onApply: (value: ScriptPermissions) => void;
		onClose: () => void;
		onCloseAutoFocus: (event: Event) => void;
		error?: string | null;
		limitsLoading?: boolean;
		onRetryLimits?: () => void;
	} = $props();

	const editorId = $props.id();
	let draft = $state<Record<ScriptPermissionKey, ScriptPermissionValue>>(
		untrack(() => customScriptDraft(value, ceiling)),
	);
	const values: readonly ScriptPermissionValue[] = ['allow', 'ask', 'deny'];

	function apply(): void {
		if (disabled) return;
		onApply(customScriptSelection(draft, ceiling));
		onClose();
	}
</script>

<Dialog.Root
	open={true}
	onOpenChange={(next) => {
		if (!next) onClose();
	}}
>
	<Dialog.Content
		data-slot="chat-script-rule-dialog"
		{onCloseAutoFocus}
		class="top-[var(--app-sheet-center-y,50%)] flex h-[var(--app-sheet-height,100dvh)] max-h-[var(--app-sheet-height,100dvh)] w-[var(--app-width,100%)] max-w-none flex-col gap-0 overflow-hidden rounded-none border-0 p-0 sm:pointer-fine:top-[50%] sm:pointer-fine:h-[min(42rem,calc(var(--app-height)-2rem))] sm:pointer-fine:max-h-[42rem] sm:pointer-fine:w-[calc(var(--app-width,100vw)-2rem)] sm:pointer-fine:max-w-4xl sm:pointer-fine:rounded-lg sm:pointer-fine:border"
	>
		<Dialog.Header class="shrink-0 border-b border-border px-5 py-4 sm:px-6">
			<Dialog.Title class="text-lg font-semibold">
				{m.chat_script_picker_custom_title()}
			</Dialog.Title>
			<Dialog.Description class="max-w-2xl text-sm wrap-anywhere">
				{m.chat_script_picker_editor_description()}
			</Dialog.Description>
			{#if error}
				<ChatScriptRetryNotice {error} retrying={limitsLoading} onRetry={onRetryLimits} />
			{/if}
		</Dialog.Header>

		<form
			class="flex min-h-0 flex-1 flex-col"
			onsubmit={(event) => {
				event.preventDefault();
				apply();
			}}
		>
			<fieldset class="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-4 sm:px-6" {disabled}>
				<legend class="sr-only">{m.chat_script_picker_custom_title()}</legend>
				{#if !ceiling.enabled}
					<p role="status" class="text-xs text-status-warning-muted-foreground">
						{m.script_permissions_ceiling_off_notice()}
					</p>
				{/if}
				<div class="space-y-1 text-xs text-muted-foreground">
					<p>{m.script_permissions_value_hint()}</p>
					<p>{m.script_permissions_always_allowed_hint()}</p>
				</div>
				{#each scriptGroups as group (group.id)}
					{@const groupId = `${editorId}-${group.id}`}
					<section class="min-w-0 overflow-hidden rounded-lg border" aria-labelledby={groupId}>
						<h3 id={groupId} class="bg-muted px-3 py-2 text-xs font-medium text-muted-foreground">
							{group.label()}
						</h3>
						<div class="divide-y">
							{#each group.keys as key (key)}
								{@const selectId = `${editorId}-${key}`}
								{@const limit = ceiling.rules[key].value}
								{@const effective = effectiveScriptValue(key, draft[key], ceiling)}
								<div
									class="grid min-w-0 gap-2 px-3 py-3 sm:grid-cols-[minmax(0,1fr)_8.5rem_5.5rem_5.5rem] sm:items-center sm:gap-3"
									data-script-rule={key}
								>
									<label for={selectId} class="min-w-0 text-sm wrap-anywhere"
										>{scriptRuleLabels[key]()}</label
									>
									<select
										id={selectId}
										class="select-native min-h-11 w-full text-base pointer-fine:min-h-9 pointer-fine:text-sm"
										value={draft[key]}
										onchange={(event) => {
											draft[key] = event.currentTarget.value as ScriptPermissionValue;
										}}
									>
										{#each values as choice (choice)}
											<option value={choice}>{chatScriptValueLabel(choice)}</option>
										{/each}
									</select>
									<span class="text-xs text-muted-foreground" data-script-limit={key}>
										{m.chat_script_picker_limit_value({ value: chatScriptValueLabel(limit) })}
									</span>
									<span
										class="text-xs font-medium {effective === 'deny'
											? 'text-status-error-foreground'
											: effective === 'ask'
												? 'text-status-warning-muted-foreground'
												: 'text-status-success-foreground'}"
										data-script-effective={key}
									>
										{m.chat_script_picker_effective_value({
											value: chatScriptValueLabel(effective),
										})}
									</span>
								</div>
							{/each}
						</div>
					</section>
				{/each}
			</fieldset>

			<Dialog.Footer
				class="shrink-0 flex-row justify-end gap-2 border-t border-border px-5 py-3 sm:px-6"
			>
				<Button
					type="button"
					variant="outline"
					class="min-h-11 pointer-fine:min-h-9"
					onclick={onClose}
				>
					{m.common_cancel()}
				</Button>
				<Button type="submit" class="min-h-11 pointer-fine:min-h-9" {disabled}>
					{m.common_save()}
				</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
