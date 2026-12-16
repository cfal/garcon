<script lang="ts">
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import ShieldAlert from '@lucide/svelte/icons/shield-alert';
	import GarconMark from '$lib/components/shared/GarconMark.svelte';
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
		DropdownMenuItem,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import AgentSettingControl from './AgentSettingControl.svelte';
	import ComposerModeControl from './ComposerModeControl.svelte';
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
	const menu = new OverflowMenuState(() => picker?.dismissPicker());
	const executionSettingsDisabled = $derived(disabled || executionSettingsLocked);
	export const closeOverflow = menu.closeThen;
	const folded = $derived(layout.foldedSettings);
	const hiddenBypass = $derived(
		bypass && folded.includes('permission')
			? permission.options.find(({ value }) => value === permission.selected)
			: undefined,
	);
	const scriptLabel = $derived(scriptPermission
		? m.script_permissions_mode_label({ mode: scriptPermission.modeLabel })
		: '');
	const hiddenScriptBypass = $derived(
		scriptPermission?.bypass && folded.includes('script-permission'),
	);
	const menuLabel = $derived(
		[m.chat_composer_more_settings(), hiddenBypass?.label, hiddenScriptBypass && scriptLabel]
			.filter(Boolean)
			.join(': '),
	);

	$effect.pre(() => {
		if (!folded.length) menu.open = false;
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
		{#if placement === 'inline'}
			<button
				type="button"
				data-composer-control={id}
				data-script-bypass={settings.bypass || undefined}
				title={scriptLabel}
				aria-label={scriptLabel}
				{disabled}
				onclick={(event) => settings.onOpen(event.currentTarget)}
				class="inline-flex size-9 shrink-0 items-center justify-center rounded-lg border focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-70 {settings.bypass
					? 'border-status-warning-border bg-status-warning/20'
					: 'border-border bg-background hover:bg-muted'}"
			>
				<GarconMark class="size-4" />
			</button>
		{:else if placement === 'menu'}
			<DropdownMenuItem
				data-composer-control={id}
				data-script-bypass={settings.bypass || undefined}
				{disabled}
				onSelect={() => {
					const origin = menuTrigger;
					closeOverflow(() => {
						if (origin?.isConnected && scriptPermission === settings && !disabled) {
							settings.onOpen(origin);
						}
					});
				}}
			>
				<GarconMark class="size-4 shrink-0" />
				<span class="min-w-0 break-words">{scriptLabel}</span>
			</DropdownMenuItem>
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
			(hiddenScriptBypass ? 'border-status-warning-border bg-status-warning/20' : 'border-border bg-background hover:bg-muted')}"
	>
		{#if hiddenBypass}<ShieldAlert class="size-4" aria-hidden="true" />{/if}
		{#if hiddenScriptBypass}<GarconMark class="size-4" />{/if}
		{#if !hiddenBypass && !hiddenScriptBypass}<Ellipsis class="size-4" aria-hidden="true" />{/if}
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
