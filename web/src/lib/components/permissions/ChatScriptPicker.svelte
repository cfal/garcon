<script lang="ts">
	import { untrack } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as Popover from '$lib/components/ui/popover';
	import * as m from '$lib/paraglide/messages.js';
	import type { EffectiveScriptPolicy, ScriptPermissions } from '$shared/script-permissions';
	import ChatScriptIcon from './ChatScriptIcon.svelte';
	import ChatScriptPickerChoices from './ChatScriptPickerChoices.svelte';
	import ChatScriptRuleDialog from './ChatScriptRuleDialog.svelte';
	import ChatScriptRetryNotice from './ChatScriptRetryNotice.svelte';
	import {
		chatScriptPickerChoice,
			chatScriptTone,
		sameChatScriptPermissions,
		sameEffectiveScriptPolicy,
		type ChatScriptPickerChoice,
	} from './chat-script-picker';
	import { chatScriptChoiceLabel } from './chat-script-picker-labels';

	interface CustomSource {
		value: ScriptPermissions;
		ceiling: EffectiveScriptPolicy;
	}

	let {
		value,
		ceiling,
		disabled = false,
		onChange,
		variant = 'icon',
		open,
		onOpenChange,
		anchor = null,
		align = 'end',
		side = 'top',
		resetKey,
		limitsLoading = false,
		onRetryLimits,
		error = null,
		onOpen,
		presetsRequireLimits = true,
	}: {
		value: ScriptPermissions;
		ceiling?: EffectiveScriptPolicy;
		disabled?: boolean;
		onChange: (value: ScriptPermissions) => void;
		variant?: 'icon' | 'menu';
		open?: boolean;
		onOpenChange?: (open: boolean) => void;
		anchor?: HTMLElement | null;
		align?: 'start' | 'center' | 'end';
		side?: 'top' | 'right' | 'bottom' | 'left';
		resetKey?: string | number;
		limitsLoading?: boolean;
		onRetryLimits?: () => void;
		error?: string | null;
		onOpen?: () => void;
		presetsRequireLimits?: boolean;
	} = $props();

	const narrowViewport = new MediaQuery('(max-width: 640px)');
	const choice = $derived(chatScriptPickerChoice(value));
	const selectionLabel = $derived(chatScriptChoiceLabel(choice));
	const currentLabel = $derived(m.chat_script_picker_current({ selection: selectionLabel }));
	const contentId = $props.id();
	let internalOpen = $state(false);
	let customOpen = $state(false);
	let customSource = $state.raw<CustomSource | null>(null);
	let customRequest = 0;
	let pendingChange: { commit: () => void; custom: boolean } | null = null;
	let trigger = $state<HTMLElement | null>(null);
	let previousResetKey = untrack(() => resetKey);
	const pickerOpen = $derived(open ?? internalOpen);
	const pickerAnchor = $derived(anchor ?? trigger);

	function updateOpen(next: boolean): void {
		if (next) {
			if (disabled) return;
			onOpen?.();
		}
		if (open === undefined) internalOpen = next;
		onOpenChange?.(next);
	}

	export function openPicker(): void {
		updateOpen(true);
	}

	export function dismissPicker(): void {
		updateOpen(false);
	}

	export function menuSelection(): { summary: string; title: string } {
		return { summary: selectionLabel, title: currentLabel };
	}

	function select(next: ChatScriptPickerChoice): void {
		if (disabled) return;
		if (next === 'custom') {
			if (!ceiling || limitsLoading) return;
			const request = ++customRequest;
			updateOpen(false);
			queueMicrotask(() => {
				if (request !== customRequest || disabled || !ceiling || limitsLoading) return;
				customSource = { value, ceiling };
				customOpen = true;
			});
			return;
		}
		if (presetsRequireLimits && next !== 'executor' && next !== 'off' && (!ceiling || limitsLoading)) {
			return;
		}
		pendingChange = {
			commit: () => onChange(next === 'executor' ? 'executor' : next),
			custom: false,
		};
		updateOpen(false);
	}

	function applyCustom(next: ScriptPermissions): void {
		if (limitsLoading) return;
		pendingChange = { commit: () => onChange(next), custom: true };
	}

	function closeCustom(): void {
		customOpen = false;
	}

	function restoreFocus(event: Event): void {
		event.preventDefault();
		const target = pickerAnchor;
		if (target?.isConnected) target.focus({ preventScroll: true });
		const change = pendingChange;
		pendingChange = null;
		customSource = null;
		if (!change?.custom || !limitsLoading) change?.commit();
	}

	function discardCustom(): void {
		customRequest += 1;
		customOpen = false;
		customSource = null;
		pendingChange = null;
	}

	$effect.pre(() => {
		const source = customSource;
		if (!source || (!customOpen && !pendingChange)) return;
		if (
			!sameChatScriptPermissions(value, source.value) ||
			!sameEffectiveScriptPolicy(ceiling, source.ceiling)
		) {
			discardCustom();
		}
	});

	$effect.pre(() => {
		const nextKey = resetKey;
		if (nextKey === previousResetKey) return;
		previousResetKey = nextKey;
		discardCustom();
		internalOpen = false;
		onOpenChange?.(false);
	});
</script>

{#snippet heading()}
	<div class="border-b px-3 py-2.5">
		<h2 class="text-sm font-semibold">{m.chat_script_picker_label()}</h2>
		<p class="mt-0.5 text-xs wrap-anywhere text-muted-foreground">{currentLabel}</p>
		{#if ceiling && !ceiling.enabled}
			<p role="status" class="mt-1 text-xs wrap-anywhere text-status-warning-muted-foreground">
				{m.script_permissions_ceiling_off_notice()}
			</p>
		{/if}
		{#if error}
			<ChatScriptRetryNotice {error} retrying={limitsLoading} onRetry={onRetryLimits} />
		{:else if !ceiling}
			<div class="mt-2 flex flex-wrap items-center gap-2" role="status">
				<span class="min-w-0 flex-1 text-xs wrap-anywhere text-status-warning-muted-foreground">
					{limitsLoading
						? m.chat_script_picker_limits_loading()
						: m.chat_script_picker_limits_unavailable()}
				</span>
				{#if !limitsLoading && onRetryLimits}
					<button
						type="button"
						class="min-h-8 shrink-0 rounded px-2 text-xs font-medium text-foreground underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
						onclick={onRetryLimits}
					>
						{m.common_retry()}
					</button>
				{/if}
			</div>
		{/if}
	</div>
{/snippet}

{#if variant === 'icon'}
	<button
		bind:this={trigger}
		type="button"
		class="inline-flex size-9 shrink-0 items-center justify-center rounded-lg border border-border bg-background transition-colors hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50"
		aria-label={currentLabel}
		title={currentLabel}
		aria-haspopup="dialog"
		aria-expanded={pickerOpen}
		aria-controls={pickerOpen ? contentId : undefined}
		data-chat-script-picker={choice}
		data-composer-control="script-permission"
		{disabled}
		onclick={() => updateOpen(!pickerOpen)}
	>
		<span class="grid size-6 place-items-center rounded-md {chatScriptTone[choice]}">
			<ChatScriptIcon {choice} />
		</span>
	</button>
{/if}

{#if narrowViewport.current}
	<Dialog.Root open={pickerOpen} onOpenChange={updateOpen}>
		<Dialog.Content
			id={contentId}
			data-slot="chat-script-picker-dialog"
			class="top-[var(--app-viewport-center-y)] w-[calc(var(--app-width,100vw)-1rem)] max-w-sm gap-0 overflow-hidden p-0"
			onCloseAutoFocus={restoreFocus}
		>
			<Dialog.Title class="sr-only">{m.chat_script_picker_label()}</Dialog.Title>
			<Dialog.Description class="sr-only">{currentLabel}</Dialog.Description>
			{@render heading()}
			<div class="max-h-[min(34rem,calc(var(--app-height)-6rem))] overflow-y-auto p-2">
				<ChatScriptPickerChoices
					selected={choice}
					{disabled}
					limitsAvailable={!!ceiling && !limitsLoading}
					{presetsRequireLimits}
					onSelect={select}
				/>
			</div>
		</Dialog.Content>
	</Dialog.Root>
{:else}
	<Popover.Root open={pickerOpen} onOpenChange={updateOpen}>
		<Popover.Content
			id={contentId}
			data-slot="chat-script-picker-popover"
			aria-label={m.chat_script_picker_label()}
			customAnchor={pickerAnchor}
			getFocusReturnTarget={() => pickerAnchor}
			onCloseAutoFocus={restoreFocus}
			{align}
			{side}
			sideOffset={8}
			collisionPadding={8}
			class="w-[min(24rem,calc(var(--app-width,100vw)-1rem))] max-h-(--bits-popover-content-available-height) overflow-y-auto p-0"
		>
			{@render heading()}
			<div class="p-2">
				<ChatScriptPickerChoices
					selected={choice}
					{disabled}
					limitsAvailable={!!ceiling && !limitsLoading}
					{presetsRequireLimits}
					onSelect={select}
				/>
			</div>
		</Popover.Content>
	</Popover.Root>
{/if}

{#if customOpen && customSource}
	<ChatScriptRuleDialog
		value={customSource.value}
		ceiling={customSource.ceiling}
		{error}
		{limitsLoading}
		disabled={disabled || limitsLoading}
		{onRetryLimits}
		onApply={applyCustom}
		onClose={closeCustom}
		onCloseAutoFocus={restoreFocus}
	/>
{/if}
