<script lang="ts" generics="Mode extends string, Rule extends string, Value extends string">
	import { tick, untrack } from 'svelte';
	import { bulkChoices, canRestore, filterRules, type rulePatch } from './permission-rule-patch';
	import * as m from '$lib/paraglide/messages.js';
	import type { PermissionEditorGroup, PermissionSelection } from './permission-editor-types';

	let {
		mode,
		groups,
		baselineGroups,
		resetKey,
		onPatch,
		focusRule,
		reviewRules,
		onReviewRule,
		disabled = false,
		onModeChange,
		onRuleChange,
	}: {
		mode?: PermissionSelection<Mode>;
		groups: readonly PermissionEditorGroup<Rule, Value>[];
		baselineGroups?: readonly PermissionEditorGroup<Rule, Value>[];
		resetKey?: string;
		onPatch?: (patch: Partial<Record<Rule, Value>>) => void;
		focusRule?: Rule;
		reviewRules?: readonly Rule[];
		onReviewRule?: (rule: Rule) => void;
		disabled?: boolean;
		onModeChange?: (value: Mode) => void;
		onRuleChange: (rule: Rule, value: Value) => void;
	} = $props();

	const selectClass = 'select-native min-h-11 w-full min-w-0 text-base disabled:opacity-70';
	const id = $props.id();

	function change<Choice extends string>(
		selection: PermissionSelection<Choice>,
		value: string,
		onChange: (choice: Choice) => void,
	): void {
		if (disabled) return;
		const choice = selection.options.find((option) => option.value === value);
		if (choice) onChange(choice.value);
	}
	type Change = ReturnType<typeof rulePatch<Rule, Value>>;
	let query = $state('');
	let changedOnly = $state(false);
	let openGroups = $state.raw<ReadonlySet<string>>(new Set());
	let search: HTMLInputElement;
	let root: HTMLDivElement;
	let undo = $state.raw<Change>();
	let notice = $state('');
	const filtered = $derived(
		filterRules(groups, baselineGroups, query, !!baselineGroups && changedOnly),
	);
	const expanded = $derived(!!query.trim() || changedOnly);

	const identity = $derived(resetKey);
	const requestedRule = $derived(focusRule);
	$effect(() => {
		identity;
		undo = undefined;
		notice = '';
		query = '';
		changedOnly = false;
		openGroups = new Set();
	});

	$effect(() => {
		filtered;
		const pending = untrack(() => undo);
		if (pending && !canRestore(groups, pending)) {
			undo = undefined;
			notice = '';
		}
	});

	$effect(() => {
		const target = requestedRule;
		if (!target) return;
		query = '';
		changedOnly = false;
		let cancelled = false;
		void tick().then(() => {
			if (cancelled) return;
			const field = Array.from(root.querySelectorAll('fieldset')).find(
				(item) => item.dataset.rule === target,
			);
			if (!field) return;
			const panel = field.closest('details');
			if (panel) {
				panel.open = true;
				const groupId = panel.dataset.group;
				if (groupId) setGroupOpen(groupId, true);
			}
			const control = field.querySelector<HTMLElement>('input:checked:enabled') ?? field;
			control.focus({ preventScroll: true });
			control.scrollIntoView?.({ block: 'nearest' });
		});
		return () => {
			cancelled = true;
		};
	});

	$effect.pre(() => {
		filtered;
		undo;
		const active = document.activeElement;
		if (!active || !root?.contains(active)) return;
		void tick().then(() => {
			if (!active.isConnected && document.activeElement === document.body && search?.isConnected)
				search.focus();
		});
	});

	function apply(change: Change) {
		if (disabled || !onPatch || !change.changed) return;
		undo = change;
		notice = m.settings_permissions_rules_result(change);
		onPatch(change.patch);
	}

	function setGroupOpen(groupId: string, open: boolean): void {
		if (openGroups.has(groupId) === open) return;
		const next = new Set(openGroups);
		if (open) next.add(groupId);
		else next.delete(groupId);
		openGroups = next;
	}

	function toggleGroup(groupId: string, open: boolean): void {
		if (expanded) return;
		setGroupOpen(groupId, open);
	}

	function preventSearchSubmit(event: KeyboardEvent): void {
		if (event.key !== 'Enter' || event.isComposing || event.keyCode === 229) return;
		event.preventDefault();
	}

	function restore() {
		if (disabled || !undo || !onPatch || !canRestore(groups, undo)) return;
		const change = undo;
		undo = undefined;
		notice = m.settings_permissions_rules_restored({ count: change.changed });
		onPatch(change.previous);
	}
</script>

<div bind:this={root} class="grid min-w-0 gap-2 text-sm">
	{#if mode && onModeChange}
		{@const selection = mode}
		{@const update = onModeChange}
		<label class="grid min-w-0 items-center gap-1 font-medium sm:grid-cols-2 sm:gap-4">
			<span>{m.permission_editor_mode()}</span>
			<select
				class={selectClass}
				value={selection.value}
				{disabled}
				onchange={(event) => change(selection, event.currentTarget.value, update)}
			>
				{#each selection.options as option (option.value)}
					<option value={option.value}>{option.label}</option>
				{/each}
			</select>
		</label>
	{/if}
	<div class="flex flex-wrap items-center gap-2">
		<input
			type="search"
			bind:this={search}
			bind:value={query}
			class="min-h-11 min-w-0 flex-1 basis-36 rounded border border-border bg-transparent px-2 text-base"
			aria-label={m.settings_permissions_rules_search()}
			placeholder={m.settings_permissions_rules_search()}
			onkeydown={preventSearchSubmit}
		/>
		{#if baselineGroups}
			<label class="flex min-h-11 items-center gap-2">
				<input type="checkbox" bind:checked={changedOnly} />
				{m.settings_permissions_rules_changed()}
			</label>
			<span>{m.settings_permissions_rules_count({ count: filtered.count })}</span>
		{/if}
		{#if undo && onPatch}
			<button
				class="min-h-11 rounded border border-border px-2 disabled:opacity-60"
				type="button"
				{disabled}
				onclick={restore}>{m.settings_permissions_rules_undo()}</button
			>
		{/if}
	</div>
	<p role="status" class="text-xs">{notice}</p>
	{#each filtered.visible as group (group.id)}
		<details
			open={expanded || openGroups.has(group.id)}
			data-group={group.id}
			class="min-w-0 border-t border-border"
			ontoggle={(event) => toggleGroup(group.id, event.currentTarget.open)}
		>
			<summary class="min-h-11 cursor-pointer py-3 font-semibold"
				>{group.label} ({group.rows.length})</summary
			>
			{#if onPatch && group.rows.some((row) => row.selection)}
				<fieldset class="flex min-w-0 flex-wrap gap-1">
					<legend>{m.settings_permissions_rules_visible()}</legend>
					{#each bulkChoices(group.rows) as choice (choice.value)}
						<button
							class="min-h-11 rounded border border-border px-2 disabled:opacity-60"
							type="button"
							disabled={disabled || !choice.changed}
							onclick={() => apply(choice)}
						>
							{m.settings_permissions_rules_eligible({
								value: choice.value === 'global' ? m.permission_mode_global() : choice.label,
								count: choice.changed,
							})}
						</button>
					{/each}
				</fieldset>
			{/if}
			{#each group.rows as row (row.id)}
				{@const rowId = `${id}-${group.id}-${row.id}`}
				<fieldset
					data-rule={row.id}
					tabindex="-1"
					aria-describedby={`${rowId}-effective`}
					class="min-w-0 py-2"
				>
					<legend class="max-w-full break-words font-medium">{row.label}</legend>
					{#if row.selection}
						{@const selection = row.selection}
						<div class="flex flex-wrap">
							{#each selection.options as option (option.value)}
								<label
									class="flex min-h-11 min-w-11 cursor-pointer items-center justify-center gap-1 border border-border px-2 has-checked:bg-accent has-checked:font-semibold has-disabled:cursor-default"
								>
									<input
										type="radio"
										name={rowId}
										value={option.value}
										checked={selection.value === option.value}
										disabled={disabled || !!row.lockReason}
										aria-describedby={`${rowId}-effective`}
										onchange={() => {
											if (!disabled && !row.lockReason) onRuleChange(row.id, option.value);
										}}
									/>
									{option.label}
								</label>
							{/each}
						</div>
					{/if}
					<p id={`${rowId}-effective`} class="text-xs">
						{row.selection
							? m.permission_editor_effective({ value: row.effective })
							: row.effective}
						{#if row.lockReason}<span class="block text-muted-foreground">{row.lockReason}</span
							>{/if}
					</p>
					{#if onReviewRule && reviewRules?.includes(row.id)}
						<button
							class="min-h-11 rounded border border-border px-2 disabled:opacity-60"
							type="button"
							onclick={() => onReviewRule?.(row.id)}
							>{m.settings_permissions_rules_review({ rule: row.label })}</button
						>
					{/if}
				</fieldset>
			{/each}
		</details>
	{:else}
		<p>{m.settings_permissions_rules_empty()}</p>
	{/each}
</div>

<style>
	:focus-visible,
	label:has(input:focus-visible) {
		outline: 2px solid currentColor;
		outline-offset: 2px;
	}
	:focus,
	fieldset {
		scroll-margin-block: 6rem;
	}
</style>
