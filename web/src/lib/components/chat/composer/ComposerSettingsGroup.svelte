<script lang="ts">
	import { untrack } from 'svelte';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import ShieldAlert from '@lucide/svelte/icons/shield-alert';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import type { ModelTriggerWidths } from '$lib/agents/model-trigger-fit';
	import ModelSelectorMenuItem from '$lib/components/model-selector/ModelSelectorMenuItem.svelte';
	import type {
		ComposerControlPlacement,
		ComposerSettingId,
		ComposerToolbarLayout,
	} from '$lib/chat/composer/composer-toolbar-layout';
	import ComposerModelSelector from '$lib/components/model-selector/ComposerModelSelector.svelte';
	import type ModelSelectorPopover from '$lib/components/model-selector/ModelSelectorPopover.svelte';
	import ExecutorSelector from '$lib/components/shared/ExecutorSelector.svelte';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import AgentSettingControl from './AgentSettingControl.svelte';
	import ComposerModeControl from './ComposerModeControl.svelte';
	import ChatScriptPicker from '$lib/components/permissions/ChatScriptPicker.svelte';
	import ChatScriptPickerMenuItem from './ChatScriptPickerMenuItem.svelte';
	import ChatScriptIcon from '$lib/components/permissions/ChatScriptIcon.svelte';
	import {
		chatScriptPickerChoice,
		chatScriptTone,
	} from '$lib/components/permissions/chat-script-picker';
	import type { ComposerToolbarSettings } from './composer-toolbar-types';
	import { OverflowMenuState } from '$lib/components/shared/overflow-menu-state.svelte';
	import * as m from '$lib/paraglide/messages.js';

	let {
		ids,
		layout,
		executor,
		model,
		onModelMeasure,
		onExecutorMeasure,
		agentSettings,
		permission,
		scriptPermission,
		effort,
		bypass,
		disabled,
		executionSettingsLocked = false,
		align,
		side,
	}: ComposerToolbarSettings & {
		ids: readonly ComposerSettingId[];
		layout: ComposerToolbarLayout;
		onModelMeasure: (widths: ModelTriggerWidths) => void;
		onExecutorMeasure: (width: number) => void;
		bypass: boolean;
		disabled: boolean;
		executionSettingsLocked?: boolean;
		align: 'start' | 'end';
		side: 'top' | 'bottom';
	} = $props();
	let menuTrigger = $state<HTMLElement | null>(null);
	let picker = $state<ModelSelectorPopover>();
	let scriptPicker = $state<ChatScriptPicker>();
	let scriptTrigger = $state<HTMLElement | null>(null);
	let scriptOpen = $state(false);
	const menu = new OverflowMenuState(() => {
		picker?.dismissPicker();
		scriptPicker?.dismissPicker();
	});
	const executionSettingsDisabled = $derived(disabled || executionSettingsLocked);
	export const closeOverflow = menu.closeThen;
	const folded = $derived(layout.foldedSettings);
	const hiddenBypass = $derived(
		bypass && folded.includes('permission')
			? permission.options.find(({ value }) => value === permission.selected)
			: undefined,
	);
	const scriptChoice = $derived(
		scriptPermission ? chatScriptPickerChoice(scriptPermission.value, scriptPermission.ceiling) : undefined,
	);
	const hiddenScriptChoice = $derived(
		scriptChoice && scriptChoice !== 'executor' && folded.includes('script-permission')
			? scriptChoice
			: undefined,
	);
	const hiddenScriptSelection = $derived(
		hiddenScriptChoice ? scriptPicker?.menuSelection() : undefined,
	);
	const menuLabel = $derived.by(() => {
		const label = m.chat_composer_more_settings();
		const firstDetail = hiddenBypass?.label;
		const secondDetail = hiddenScriptSelection?.title;
		if (firstDetail && secondDetail) {
			return m.chat_composer_more_settings_with_details({ label, firstDetail, secondDetail });
		}
		const detail = firstDetail ?? secondDetail;
		return detail ? m.chat_composer_more_settings_with_detail({ label, detail }) : label;
	});
	let scriptWasFolded = untrack(() => folded.includes('script-permission'));
	let previousScriptResetKey = untrack(() => scriptPermission?.resetKey);

	$effect.pre(() => {
		const scriptFolded = folded.includes('script-permission');
		if (scriptWasFolded && !scriptFolded) scriptOpen = false;
		scriptWasFolded = scriptFolded;
		if (!folded.length) menu.open = false;
	});
	$effect.pre(() => {
		const nextResetKey = scriptPermission?.resetKey;
		if (nextResetKey === previousScriptResetKey) return;
		previousScriptResetKey = nextResetKey;
		scriptOpen = false;
	});
</script>

{#snippet control(id: ComposerSettingId, placement: ComposerControlPlacement)}
	{#if id === 'executor' && executor}
		<ExecutorSelector
			{...executor}
			{disabled}
			service="agents"
			presentation={placement}
			compact={!layout.fullExecutor}
			onMeasure={onExecutorMeasure}
			{align}
			{side}
		/>
	{:else if id === 'effort'}
		<ComposerModeControl
			{id}
			label={m.chat_composer_thinking_effort()}
			{...effort}
			{placement}
			{align}
			{side}
			disabled={executionSettingsDisabled}
		/>
	{:else if id === 'permission'}
		<ComposerModeControl
			{id}
			label={m.chat_composer_permission_mode()}
			{...permission}
			{placement}
			{align}
			{side}
			disabled={executionSettingsDisabled}
		/>
	{:else if id === 'script-permission' && scriptPermission}
		{@const settings = scriptPermission}
		{@const retryError = settings.onRefresh ? settings.error : null}
		{#if placement === 'menu'}
			<ChatScriptPickerMenuItem
				selection={scriptPicker?.menuSelection()}
				value={settings.value}
				ceiling={settings.ceiling}
				error={retryError}
				disabled={disabled || settings.busy || (settings.disabled && !retryError)}
				onSelect={() => {
					const origin = menuTrigger;
					closeOverflow(() => {
						const current = scriptPermission;
						if (!origin?.isConnected || origin.hidden || current?.resetKey !== settings.resetKey || disabled || current.busy) return;
						if (current.error && current.onRefresh) current.onRefresh();
						else if (!current.disabled) scriptPicker?.openPicker();
					});
				}}
			/>
		{:else}
			{@const choice = chatScriptPickerChoice(settings.value, settings.ceiling)}
			{@const selection = scriptPicker?.menuSelection()}
			{@const retryLabel = retryError
				? m.chat_composer_script_policy_retry({
						label: m.chat_script_picker_label(),
						error: retryError,
						action: m.common_retry(),
					})
				: undefined}
			<button
				bind:this={scriptTrigger}
				type="button"
				hidden={placement === 'hidden'}
				data-composer-control={id}
				data-chat-script-picker={choice}
				class="inline-flex size-9 shrink-0 items-center justify-center rounded-lg border border-border bg-background transition-colors hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50 aria-disabled:cursor-not-allowed aria-disabled:opacity-50"
				aria-label={retryLabel ?? selection?.title ?? m.chat_script_picker_label()}
				title={retryLabel ?? selection?.title ?? m.chat_script_picker_label()}
				aria-haspopup={retryLabel ? undefined : 'dialog'}
				aria-expanded={retryLabel ? undefined : scriptOpen}
				aria-disabled={disabled || (settings.disabled && !retryError) || settings.busy}
				aria-busy={settings.busy}
				disabled={disabled || (settings.disabled && !retryError && !settings.busy)}
				onclick={() => {
					if (disabled || settings.busy) return;
					if (retryError) {
						settings.onRefresh?.();
						return;
					}
					if (settings.disabled) return;
					if (scriptOpen) {
						scriptPicker?.dismissPicker();
						return;
					}
					scriptPicker?.openPicker();
				}}
			>
				{#if retryLabel}
					<span class="grid size-6 place-items-center rounded-md {chatScriptTone.off}">
						<TriangleAlert class="size-4" aria-hidden="true" />
					</span>
				{:else}
					<span class="grid size-6 place-items-center rounded-md {chatScriptTone[choice]}">
						<ChatScriptIcon {choice} />
					</span>
				{/if}
			</button>
			<ChatScriptPicker
				bind:this={scriptPicker}
				value={settings.value}
				ceiling={settings.ceiling}
				resetKey={settings.resetKey}
				onChange={settings.onChange}
				onOpen={settings.onRefresh}
				variant="menu"
				open={scriptOpen}
				onOpenChange={(next) => (scriptOpen = next)}
				anchor={placement === 'hidden' ? menuTrigger : scriptTrigger}
				disabled={disabled || settings.disabled || settings.busy}
				limitsLoading={settings.limitsLoading}
				onRetryLimits={settings.onRetryLimits}
				error={settings.error}
				{align}
				{side}
			/>
		{/if}
	{:else if id === 'model' && model}
		{#if placement === 'menu'}
			<ModelSelectorMenuItem
				onSelect={() => closeOverflow(() => picker?.openPicker())}
				{disabled}
				selection={picker?.menuSelection()}
			/>
		{:else}
			<ComposerModelSelector
				{...model}
				bind:picker
				{disabled}
				{align}
				{side}
				toolbarDisplay={layout.modelDisplay}
				onMeasure={onModelMeasure}
				overflowAnchor={placement === 'hidden' ? menuTrigger : null}
			/>
		{/if}
	{:else if agentSettings}
		{@const descriptor = agentSettings.descriptors.find((item) => `agent:${item.key}` === id)}
		{#if descriptor}
			<svelte:boundary>
				<AgentSettingControl settings={agentSettings} {descriptor} {placement} {align} {side} disabled={executionSettingsDisabled} />
				{#snippet failed()}{/snippet}
			</svelte:boundary>
		{/if}
	{/if}
{/snippet}

{#each ids as id (id)}
	{@render control(id, layout.inline.has(id) ? 'inline' : 'hidden')}
{/each}
<DropdownMenu open={menu.open} onOpenChange={menu.setOpen}>
	<DropdownMenuTrigger
		bind:ref={menuTrigger}
		hidden={!folded.length}
		data-composer-overflow={folded.length ? 'settings' : undefined}
		title={menuLabel}
		aria-label={menuLabel}
		class="inline-flex size-9 shrink-0 items-center justify-center gap-0.5 rounded-lg border focus-visible:ring-2 focus-visible:ring-ring {hiddenBypass?.toneClass ??
			(hiddenScriptChoice
				? 'border-primary/30 bg-primary/10 text-primary'
				: 'border-border bg-background hover:bg-muted')}"
	>
		{#if hiddenBypass}<ShieldAlert class="size-4" aria-hidden="true" />{/if}
		{#if hiddenScriptChoice}
			<span class="grid size-5 place-items-center rounded {chatScriptTone[hiddenScriptChoice]}">
				<ChatScriptIcon choice={hiddenScriptChoice} class="size-3.5" />
			</span>
		{/if}
		{#if !hiddenBypass && !hiddenScriptChoice}<Ellipsis class="size-4" aria-hidden="true" />{/if}
	</DropdownMenuTrigger>
	<DropdownMenuContent
		{align}
		{side}
		sideOffset={8}
		collisionPadding={8}
		class="w-64 max-w-[calc(100vw-1rem)]"
		getFocusReturnTarget={() => menuTrigger}
		onCloseAutoFocus={menu.onCloseAutoFocus}
	>
		{#each folded as id (id)}{@render control(id, 'menu')}{/each}
	</DropdownMenuContent>
</DropdownMenu>
