<script lang="ts">
	import { Switch } from '$lib/components/ui/switch';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuSeparator,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import { PREAMBLE_FILE_CONTEXT_SEPARATOR, type Preamble } from '$shared/preambles';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import * as m from '$lib/paraglide/messages.js';
	import {
		firstContentLine,
		isManualOnly,
		isScriptPreamble,
		scriptDescription,
	} from '$lib/preambles/preamble-filter.js';
	import { downloadPreamble } from './preamble-kind.js';
	import PreambleKindIcon from './PreambleKindIcon.svelte';
	interface Props {
		preamble: Preamble;
		reorder: boolean;
		canMoveUp: boolean;
		canMoveDown: boolean;
		textError?: string;
		scriptError?: string;
		busy: boolean;
		readOnly: boolean;
		onEdit: () => void;
		onOpenStorage: () => void;
		onRemove: () => void;
		onMove: (direction: 'up' | 'down') => void;
		onEnabledChange: (enabled: boolean) => void;
	}

	let {
		preamble,
		reorder,
		canMoveUp,
		canMoveDown,
		textError,
		scriptError,
		busy,
		readOnly,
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
			? m.preambles_scope_global()
			: preamble.scope.rules.map((rule) => rule.projectPath).join(', '),
	);
	const shortScope = $derived.by(() => {
		if (preamble.scope.type === 'global') return scope;
		const { rules } = preamble.scope;
		const path = rules[0]?.projectPath ?? '';
		const label = path.split(/[\\/]/u).filter(Boolean).slice(-2).join('/') || path;
		return rules.length > 1 ? label + ' +' + (rules.length - 1) : label;
	});
	const reserved = $derived(preamble.content.includes(PREAMBLE_FILE_CONTEXT_SEPARATOR));
	const error = $derived(textError ?? scriptError);
	const warning = $derived(error ?? (reserved ? m.preambles_content_reserved_separator() : null));
	const script = $derived(isScriptPreamble(preamble));
	const first = $derived(
		script ? scriptDescription(preamble.script ?? '') : firstContentLine(preamble.content),
	);
	const phoneDetails = $derived(
		[
			preamble.snippetShortName ? '/s ' + preamble.snippetShortName : '',
			active && preamble.scope.type !== 'global' ? shortScope : '',
		].filter(Boolean).join(' · '),
	);
</script>

<article
	data-slot="preamble-row"
	class="row border-b border-border/65 px-4 hover:bg-muted/40 sm:px-5"
>
	<button
		id={'preamble-' + preamble.id}
		class="flex min-w-0 items-center gap-2 py-2.5 text-start sm:gap-3"
		disabled={busy}
		aria-label={m.preambles_edit_named({ title: preamble.title })}
		aria-describedby={warning ? `${descriptionId} ${descriptionId}-warning` : descriptionId}
		onclick={onEdit}
	>
		<PreambleKindIcon id={preamble.id} {script} class="size-4 text-muted-foreground" />
		<span class="min-w-0">
			<span
				data-slot="preamble-row-title"
				class="block truncate text-sm font-medium"
				title={preamble.title}>{preamble.title}</span
			>
			<span class="block truncate text-xs text-muted-foreground">
				{#if phoneDetails}<span class="sm:hidden">{phoneDetails}{first ? ' · ' : ''}</span>{/if}{first.slice(0, 256)}
			</span>
			{#if warning}<span
					class="block text-xs break-words text-destructive"
					id={`${descriptionId}-warning`}
					data-slot="preamble-row-error"
					>{warning} {scriptError ? m.preambles_script_outdated() : ''}</span
				>{/if}
		</span>
	</button>
	<span class="hidden min-w-0 truncate text-xs sm:block"
		>{#if preamble.snippetShortName}<span class="rounded bg-muted px-1.5 py-1 font-mono"
				>/s {preamble.snippetShortName}</span
			>{/if}</span
	>
	<div class="flex min-w-0 items-center justify-end gap-2 text-xs text-muted-foreground">
		{#if active}<span class="hidden truncate sm:block" title={scope}>{shortScope}</span
			>{/if}
		{#if isManualOnly(preamble)}<span class="text-xs text-muted-foreground"
				>{m.preambles_manual()}</span
			>
		{:else}<Switch
				bind:checked={() => active, onEnabledChange}
				disabled={readOnly || !!error || reserved}
				aria-disabled={busy || undefined}
				class="aria-disabled:opacity-50"
				aria-label={active
					? m.preambles_exclude_from_defaults_toggle({ title: preamble.title })
					: m.preambles_include_by_default_toggle({ title: preamble.title })}
			/>{/if}
	</div>
	<DropdownMenu>
		<DropdownMenuTrigger
			class="grid h-9 place-items-center rounded hover:bg-accent"
			aria-label={m.preambles_more({ title: preamble.title })}
			><Ellipsis class="size-4" /></DropdownMenuTrigger
		>
		<DropdownMenuContent align="end">
			<DropdownMenuItem disabled={busy} onSelect={onEdit}
				>{m.preambles_edit_named({ title: preamble.title })}</DropdownMenuItem
			>
			<DropdownMenuItem
				disabled={!!error}
				onSelect={() =>
					downloadPreamble(
						preamble.title,
						preamble.script ?? preamble.content,
						preamble.script !== undefined,
					)}>{m.preambles_script_export()}</DropdownMenuItem
			>
			{#if reorder}<DropdownMenuItem disabled={busy || readOnly || !canMoveUp} onSelect={() => onMove('up')}
					>{m.sidebar_move_up()}</DropdownMenuItem
				>
				<DropdownMenuItem disabled={busy || readOnly || !canMoveDown} onSelect={() => onMove('down')}
					>{m.sidebar_move_down()}</DropdownMenuItem
				>
			{/if}{#if preamble.script !== undefined}<DropdownMenuItem disabled={busy} onSelect={onOpenStorage}
					>{m.preamble_storage_open()}</DropdownMenuItem
				>{/if}
			<DropdownMenuSeparator />
			<DropdownMenuItem
				class="text-destructive"
				disabled={busy || readOnly}
				aria-label={m.preambles_delete_named({ title: preamble.title })}
				onSelect={onRemove}>{m.preambles_remove()}</DropdownMenuItem
			>
		</DropdownMenuContent></DropdownMenu
	>
	<span id={descriptionId} class="sr-only">
		{preamble.builtIn ? m.preambles_built_in_badge() : m.preambles_yours()}{#if active}
			· {scope}{/if}
		{#if preamble.snippetShortName}/s {preamble.snippetShortName}{/if}
	</span>
</article>
