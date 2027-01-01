<script lang="ts">
	import { untrack } from 'svelte';
	import {
		getAppShell,
		getLocalSettings,
		getOptionalTransientLayers,
		getOptionalWorkspaceShortcuts,
		hasAppShell,
	} from '$lib/context';
	import { Button } from '$lib/components/ui/button';
	import { Switch } from '$lib/components/ui/switch';
	import * as m from '$lib/paraglide/messages.js';
	import { allocateTransientLayerId } from '$lib/workspace/transient-layer-id.js';
	import {
		isMobileSendKey,
		type MobileSendKey,
	} from '$lib/chat/composer/preference-definitions.js';
	import {
		COMPOSER_SHORTCUTS,
		CONFIGURABLE_SHORTCUTS,
		GLOBAL_SHORTCUTS,
		SLASH_COMMANDS,
		type ShortcutEntry,
	} from './keyboard-shortcut-entries.js';
	import {
		assignGlobalShortcut,
		disableGlobalShortcut,
		formatGlobalShortcut,
		getDefaultGlobalShortcut,
		getEffectiveGlobalShortcut,
		globalShortcutBindingFromEvent,
		isSafeGlobalShortcutBinding,
		resetGlobalShortcut,
		type GlobalShortcutBinding,
		type GlobalShortcutId,
	} from '$lib/workspace/global-shortcuts.js';

	const ls = getLocalSettings();
	const appShell = hasAppShell() ? getAppShell() : null;
	const transientLayers = getOptionalTransientLayers();
	const workspaceShortcuts = getOptionalWorkspaceShortcuts();
	const recordingLayerId = allocateTransientLayerId('shortcut-recording');
	const isMac = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform);
	const mobileSendKeyOptions: Array<{ value: MobileSendKey; label: () => string }> = [
		{ value: 'none', label: m.settings_chat_mobile_send_key_none },
		{ value: 'shift-enter', label: m.settings_chat_mobile_send_key_shift_enter },
		{ value: 'enter', label: m.settings_chat_mobile_send_key_enter },
	];
	const sendMessageKeys = $derived.by(() => {
		if (!appShell?.isMobile) {
			return ls.sendByShiftEnter ? ['Shift', 'Enter'] : ['Enter'];
		}
		if (ls.mobileSendKey === 'enter') return ['Enter'];
		if (ls.mobileSendKey === 'shift-enter') return ['Shift', 'Enter'];
		return isMac ? ['Cmd', 'Enter'] : null;
	});

	function setMobileSendKey(value: string): void {
		if (isMobileSendKey(value)) ls.set('mobileSendKey', value);
	}
	let recordingId = $state<GlobalShortcutId | null>(null);
	let feedback = $state<string | null>(null);
	let sectionElement = $state<HTMLElement | null>(null);

	$effect(() => {
		if (!transientLayers || !recordingId || !sectionElement) return;
		return transientLayers.register({
			id: recordingLayerId,
			kind: 'popover',
			modality: 'nonmodal',
			isOpen: () => true,
			element: () => sectionElement,
			onEscape: () => {
				recordingId = null;
				return true;
			},
			restoreFocus: () => undefined,
		});
	});

	$effect(() => {
		const element = sectionElement;
		if (!recordingId || !element || !workspaceShortcuts) return;
		return untrack(() => workspaceShortcuts.registerLocalShortcutOwner(element, () => true));
	});

	function shortcutLabel(id: GlobalShortcutId): string {
		return CONFIGURABLE_SHORTCUTS.find((entry) => entry.id === id)?.label() ?? id;
	}

	function startRecording(id: GlobalShortcutId): void {
		recordingId = id;
		feedback = null;
	}

	function stopRecording(id: GlobalShortcutId): void {
		if (recordingId === id) recordingId = null;
	}

	function reportAssignment(
		binding: GlobalShortcutBinding,
		unassignedIds: GlobalShortcutId[],
	): void {
		feedback =
			unassignedIds.length > 0
				? m.settings_shortcut_conflict_reassigned({
						shortcut: formatGlobalShortcut(binding, isMac).join('+'),
						command: unassignedIds.map(shortcutLabel).join(', '),
					})
				: null;
	}

	function handleBindingKeydown(event: KeyboardEvent, id: GlobalShortcutId): void {
		if (recordingId !== id) return;
		event.preventDefault();
		event.stopPropagation();

		const binding = globalShortcutBindingFromEvent(event);
		if (!binding) return;
		if (!isSafeGlobalShortcutBinding(binding)) {
			feedback = m.settings_shortcut_modifier_required();
			return;
		}

		const result = assignGlobalShortcut(ls.globalShortcuts, id, binding);
		ls.set('globalShortcuts', result.overrides);
		recordingId = null;
		reportAssignment(binding, result.unassignedIds);
	}

	function removeShortcut(id: GlobalShortcutId): void {
		ls.set('globalShortcuts', disableGlobalShortcut(ls.globalShortcuts, id));
		recordingId = null;
		feedback = null;
	}

	function resetShortcut(id: GlobalShortcutId): void {
		const result = resetGlobalShortcut(ls.globalShortcuts, id);
		ls.set('globalShortcuts', result.overrides);
		recordingId = null;
		const binding = getEffectiveGlobalShortcut(id, result.overrides);
		if (binding) reportAssignment(binding, result.unassignedIds);
	}
</script>

{#snippet keyCombo(keys: string[])}
	<span class="flex flex-wrap items-center gap-1">
		{#each keys as key, index (index)}
			{#if index > 0}
				<span class="text-xs text-muted-foreground">+</span>
			{/if}
			<kbd
				class="px-1.5 py-0.5 text-[10px] font-mono text-muted-foreground bg-muted rounded border border-border"
			>
				{key}
			</kbd>
		{/each}
	</span>
{/snippet}

{#snippet shortcutRow(label: string, keys: string[] | null)}
	<div class="flex items-center justify-between gap-4 py-2">
		<div class="text-sm font-medium text-foreground">{label}</div>
		{#if keys}
			{@render keyCombo(keys)}
		{:else}
			<span class="text-xs text-muted-foreground">{m.settings_shortcut_send_button()}</span>
		{/if}
	</div>
{/snippet}

{#snippet preferenceRow(label: string, checked: boolean, onToggle: () => void)}
	<div class="flex items-center justify-between gap-4 py-2">
		<div class="text-sm font-medium text-foreground">{label}</div>
		<Switch {checked} onCheckedChange={onToggle} aria-label={label} />
	</div>
{/snippet}

{#snippet configurableShortcutRow(entry: ShortcutEntry)}
	{@const binding = getEffectiveGlobalShortcut(entry.id, ls.globalShortcuts)}
	{@const hasOverride = Object.hasOwn(ls.globalShortcuts, entry.id)}
	{@const hasDefault = getDefaultGlobalShortcut(entry.id, isMac) !== null}
	{@const unavailable = entry.unavailableReason?.() ?? null}
	<div
		class="flex flex-col gap-3 py-3 sm:flex-row sm:items-center sm:justify-between"
		role="group"
		aria-label={entry.label()}
	>
		<div class="min-w-0">
			<div class="text-sm font-medium text-foreground">{entry.label()}</div>
			<div class="mt-0.5 text-xs text-muted-foreground">
				{#if unavailable}
					{unavailable}
				{:else if binding === null}
					{hasOverride && m.settings_shortcut_disabled()}
				{:else if hasOverride}
					{m.settings_shortcut_custom()}
				{:else if hasDefault}
					{m.settings_shortcut_system_default()}
				{/if}
			</div>
		</div>
		<div class="flex flex-wrap items-center gap-2">
			<Button
				variant={recordingId === entry.id ? 'default' : 'outline'}
				size="sm"
				class="h-auto min-h-8 max-w-full min-w-28 whitespace-normal font-mono"
				disabled={unavailable !== null}
				onclick={() => startRecording(entry.id)}
				onkeydown={(event) => handleBindingKeydown(event, entry.id)}
				onblur={() => stopRecording(entry.id)}
				aria-label={m.settings_shortcut_change_aria({ command: entry.label() })}
			>
				{#if recordingId === entry.id}
					{m.settings_shortcut_press_keys()}
				{:else if binding}
					{@render keyCombo(formatGlobalShortcut(binding, isMac))}
				{:else}
					{m.settings_shortcut_unassigned()}
				{/if}
			</Button>
			<Button
				variant="ghost"
				size="sm"
				disabled={binding === null}
				onclick={() => removeShortcut(entry.id)}
			>
				{m.settings_shortcut_remove()}
			</Button>
			<Button
				variant="ghost"
				size="sm"
				disabled={!hasOverride}
				onclick={() => resetShortcut(entry.id)}
			>
				{m.settings_shortcut_reset()}
			</Button>
		</div>
	</div>
{/snippet}

<div class="space-y-6" bind:this={sectionElement}>
	{#if feedback}
		<div
			class="rounded-md border border-border bg-muted px-3 py-2 text-sm text-foreground"
			role="status"
		>
			{feedback}
		</div>
	{/if}
	<section class="space-y-2">
		<h3 class="text-sm font-semibold text-foreground">
			{m.settings_shortcuts_group_composer()}
		</h3>
		<div class="divide-y divide-border rounded-lg border border-border bg-muted/50 px-4 py-1">
			{@render preferenceRow(m.settings_chat_send_by_shift_enter(), ls.sendByShiftEnter, () =>
				ls.toggle('sendByShiftEnter'),
			)}
			<div class="flex flex-col gap-1.5 py-2">
				<div class="flex items-center justify-between gap-4">
					<label class="text-sm font-medium text-foreground" for="local-mobile-send-key">
						{m.settings_chat_mobile_send_key()}
					</label>
					<select
						id="local-mobile-send-key"
						class="select-native w-full sm:w-auto sm:shrink-0"
						value={ls.mobileSendKey}
						onchange={(event) => setMobileSendKey(event.currentTarget.value)}
					>
						{#each mobileSendKeyOptions as option (option.value)}
							<option value={option.value}>{option.label()}</option>
						{/each}
					</select>
				</div>
				<p class="text-xs text-muted-foreground">
					{m.settings_chat_mobile_send_key_description()}
				</p>
			</div>
			{@render preferenceRow(
				m.settings_shortcut_steer_with_ctrl_enter(),
				ls.steerWithCtrlEnter,
				() => ls.toggle('steerWithCtrlEnter'),
			)}
			{@render shortcutRow(m.settings_shortcut_send_message(), sendMessageKeys)}
			{#each COMPOSER_SHORTCUTS as entry (entry.id)}
				{@render configurableShortcutRow(entry)}
			{/each}
		</div>
	</section>

	<section class="space-y-2">
		<h3 class="text-sm font-semibold text-foreground">
			{m.settings_shortcuts_group_global()}
		</h3>
		<p class="text-xs text-muted-foreground">{m.settings_shortcuts_edit_hint()}</p>
		<div class="divide-y divide-border rounded-lg border border-border bg-muted/50">
			{#each GLOBAL_SHORTCUTS as entry (entry.id)}
				<div class="px-4">
					{@render configurableShortcutRow(entry)}
				</div>
			{/each}
		</div>
	</section>

	<section class="space-y-2">
		<h3 class="text-sm font-semibold text-foreground">
			{m.settings_shortcuts_group_slash_commands()}
		</h3>
		<div class="bg-muted/50 border border-border rounded-lg px-4 py-1">
			{#each SLASH_COMMANDS as entry (entry.command)}
				<div
					class="flex flex-col items-start gap-1.5 py-2 sm:flex-row sm:items-center sm:justify-between sm:gap-4"
				>
					<div class="text-sm text-muted-foreground">{entry.description()}</div>
					<code
						class="max-w-full break-words sm:whitespace-nowrap px-1.5 py-0.5 text-[10px] font-mono text-muted-foreground bg-muted rounded border border-border"
					>
						{entry.command}
					</code>
				</div>
			{/each}
		</div>
	</section>
</div>
