<script lang="ts">
	import { getLocalSettings } from '$lib/context';
	import { Switch } from '$lib/components/ui/switch';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuSeparator,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import type { Preamble } from '$shared/preambles';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import Code from '@lucide/svelte/icons/code';
	import FileText from '@lucide/svelte/icons/file-text';
	import Scissors from '@lucide/svelte/icons/scissors';
	import Folder from '@lucide/svelte/icons/folder';
	import * as m from '$lib/paraglide/messages.js';
	import { isManualOnly } from './preamble-form-state.svelte.js';
	const settings = getLocalSettings();
	interface Props {
		preamble: Preamble;
		canMoveUp: boolean;
		canMoveDown: boolean;
		textError?: string;
		scriptError?: string;
		disabled: boolean;
		onEdit: () => void;
		onOpenStorage: () => void;
		onRemove: () => void;
		onMove: (direction: 'up' | 'down') => void;
		onEnabledChange: (enabled: boolean) => void;
	}

	let {
		preamble,
		canMoveUp,
		canMoveDown,
		textError,
		scriptError,
		disabled,
		onEdit,
		onOpenStorage,
		onRemove,
		onMove,
		onEnabledChange,
	}: Props = $props();

	const descriptionId = $props.id();
	const active = $derived(preamble.enabled && !textError && !scriptError);

	const scope = $derived(
		preamble.scope.type === 'global'
			? m.preambles_global_badge()
			: preamble.scope.rules.map((rule) => rule.projectPath).join(', '),
	);
	const shortScope = $derived.by(() => {
		if (preamble.scope.type === 'global') return scope;
		const { rules } = preamble.scope;
		const path = rules[0]?.projectPath ?? '';
		const label = path.split(/[\\/]/u).filter(Boolean).slice(-2).join('/') || path;
		return rules.length > 1 ? label + ' +' + (rules.length - 1) : label;
	});
	const error = $derived(textError ?? scriptError);
</script>

<article
	data-slot="preamble-row"
	class="row border-b border-border/65 px-4 hover:bg-muted/40 sm:px-5"
>
	<button
		id={'preamble-' + preamble.id}
		class="row col-span-1 min-w-0 py-2 text-start sm:col-span-2 sm:grid-cols-subgrid"
		{disabled}
		aria-label={m.preambles_edit_named({ title: preamble.title })}
		aria-describedby={descriptionId}
		onclick={onEdit}
	>
		<span
			class="grid min-h-11 min-w-0 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-2 sm:flex sm:min-h-8 sm:gap-3"
		>
			{#if preamble.script !== undefined}<Code
					class="row-span-2 size-4 shrink-0 text-muted-foreground"
				/>{:else}<FileText class="row-span-2 size-4 shrink-0 text-muted-foreground" />{/if}
			<span class="min-w-0 max-sm:contents">
				<span class="contents sm:flex sm:items-center sm:gap-2">
					<span
						data-slot="preamble-row-title"
						class="col-span-2 block truncate text-sm font-medium"
						title={preamble.title}>{preamble.title}</span
					>
					<span
						class={[
							'col-start-2 block shrink-0 max-sm:truncate text-xs text-muted-foreground',
							!preamble.builtIn && 'sm:hidden',
						]}
					>
						{#if preamble.builtIn}<span
								data-slot="preamble-built-in"
								class="rounded-full bg-tag-purple px-2 py-0.5 text-tag-purple-foreground"
								>{m.preambles_built_in_badge()}</span
							>{:else}{m.preambles_yours()}{/if}<span class="sm:hidden">&nbsp;· {shortScope}</span>
					</span>
				</span>
				{#if error}<span
						class="col-span-2 col-start-2 block text-xs break-words text-destructive"
						data-slot="preamble-row-error">{error}</span
					>{#if scriptError}<span class="col-span-2 col-start-2 block text-xs text-destructive"
							>{m.preambles_script_outdated()}</span
						>{/if}{/if}
			</span>
			{#if preamble.snippetShortName}
				{@const name = preamble.snippetShortName}
				<span
					class="col-start-3 row-start-2 flex max-w-20 items-center sm:max-w-1/3 gap-1 rounded bg-muted px-1.5 py-0.5 font-mono text-xs text-muted-foreground"
					title={m.preambles_snippet_short_name_help({ name, trigger: settings.snippetTrigger })}
					><Scissors class="size-3 shrink-0" /><span class="truncate">{name}</span></span
				>
			{/if}
		</span>
		<span
			title={scope}
			class="hidden min-w-0 items-center gap-2 text-xs text-muted-foreground sm:flex"
			>{#if preamble.scope.type !== 'global'}<Folder class="size-4 shrink-0" />{/if}<span
				class="truncate">{shortScope}</span
			></span
		>
	</button>
	<div class="flex justify-center">
		{#if isManualOnly(preamble)}<span class="text-xs text-muted-foreground"
				>{m.preambles_manual()}</span
			>
		{:else}<Switch
				checked={active}
				disabled={disabled || !!error}
				onCheckedChange={onEnabledChange}
				aria-label={active
					? m.preambles_exclude_from_defaults_toggle({ title: preamble.title })
					: m.preambles_include_by_default_toggle({ title: preamble.title })}
			/>{/if}
	</div>
	<DropdownMenu>
		<DropdownMenuTrigger
			{disabled}
			class="grid h-9 place-items-center rounded hover:bg-accent"
			aria-label={m.preambles_more({ title: preamble.title })}
			><Ellipsis class="size-4" /></DropdownMenuTrigger
		>
		<DropdownMenuContent align="end">
			<DropdownMenuItem disabled={!canMoveUp} onSelect={() => onMove('up')}
				>{m.sidebar_move_up()}</DropdownMenuItem
			>
			<DropdownMenuItem disabled={!canMoveDown} onSelect={() => onMove('down')}
				>{m.sidebar_move_down()}</DropdownMenuItem
			>
			{#if preamble.script !== undefined}<DropdownMenuItem onSelect={onOpenStorage}
					>{m.preamble_storage_open()}</DropdownMenuItem
				>{/if}
			<DropdownMenuSeparator />
			<DropdownMenuItem class="text-destructive" onSelect={onRemove}
				>{m.preambles_remove()}</DropdownMenuItem
			>
		</DropdownMenuContent></DropdownMenu
	>
	<span id={descriptionId} class="sr-only">
		{preamble.builtIn ? m.preambles_built_in_badge() : m.preambles_yours()} · {scope}
		{#if preamble.snippetShortName}{m.preambles_snippet_short_name_help({
				name: preamble.snippetShortName,
				trigger: settings.snippetTrigger,
			})}{/if}
		{error ?? ''}
	</span>
</article>

<style>
	button.row {
		display: grid;
		align-items: center;
	}
</style>
