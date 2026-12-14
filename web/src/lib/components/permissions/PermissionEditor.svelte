<script lang="ts" generics="Mode extends string, Rule extends string, Value extends string">
	import * as m from '$lib/paraglide/messages.js';
	import type { PermissionEditorGroup, PermissionSelection } from './permission-editor-types';

	let {
		mode,
		groups,
		disabled = false,
		onModeChange,
		onRuleChange,
	}: {
		mode?: PermissionSelection<Mode>;
		groups: readonly PermissionEditorGroup<Rule, Value>[];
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
</script>

<div class="grid min-w-0 gap-4">
	{#if mode && onModeChange}
		{@const selection = mode}
		{@const update = onModeChange}
		<label class="grid min-w-0 items-center gap-1 text-sm font-medium sm:grid-cols-2 sm:gap-4">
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
	{#each groups as group (group.id)}
		<section aria-labelledby={`${id}-${group.id}`} class="min-w-0 border-t border-border pt-3">
			<h3 id={`${id}-${group.id}`} class="text-sm font-semibold">{group.label}</h3>
			<dl class="mt-1 grid gap-1">
				{#each group.rows as row (row.id)}
					{@const rowId = `${id}-${group.id}-${row.id}`}
					<div class="grid min-w-0 items-start gap-1 py-1 text-sm sm:grid-cols-2 sm:gap-x-4">
						<dt id={`${rowId}-label`} class="min-w-0 break-words">{row.label}</dt>
						<dd class="grid min-w-0 gap-1">
							{#if row.selection}
								{@const selection = row.selection}
								<select
									class={selectClass}
									aria-labelledby={`${rowId}-label`}
									aria-describedby={`${rowId}-effective`}
									value={selection.value}
									disabled={disabled || !!row.lockReason}
									onchange={(event) => {
										if (row.lockReason) return;
										change(selection, event.currentTarget.value, (value) => onRuleChange(row.id, value));
									}}
								>
									{#each selection.options as option (option.value)}
										<option value={option.value}>{option.label}</option>
									{/each}
								</select>
							{/if}
							<p id={`${rowId}-effective`} class={row.selection ? 'text-xs' : undefined}>
								{row.selection
									? m.permission_editor_effective({ value: row.effective })
									: row.effective}
								{#if row.lockReason}<span class="block text-xs text-muted-foreground">
									{row.lockReason}
								</span>{/if}
							</p>
						</dd>
					</div>
				{/each}
			</dl>
		</section>
	{/each}
</div>
