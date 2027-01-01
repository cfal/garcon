<script lang="ts">
	import ScriptGroupPicker from './ScriptGroupPicker.svelte';
	import ArrowDown from '@lucide/svelte/icons/arrow-down';
	import ArrowUp from '@lucide/svelte/icons/arrow-up';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import { Button } from '$lib/components/ui/button';
	import { Switch } from '$lib/components/ui/switch';
	import { getPreambles } from '$lib/context';
	import { projectDraftSelection } from '$lib/preambles/selection-projection.js';
	import PreambleKindIcon from './PreambleKindIcon.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import {
		firstContentLine,
		hasInsertableContent,
		isScriptPreamble,
		scriptDescription,
	} from '$lib/preambles/preamble-filter.js';
	import {
		PREAMBLE_FILE_CONTEXT_SEPARATOR,
		preambleCatalogId,
		PREAMBLE_MAX_COUNT,
		type Preamble,
		type PreambleId,
		type PreambleSelectionProjection,
	} from '$shared/preambles';

	interface Props {
		draftIds: readonly PreambleId[];
		projection: PreambleSelectionProjection | null;
		disabled?: boolean;
		onMove: (id: PreambleId, direction: 'up' | 'down') => void;
		onRemove: (id: PreambleId) => void;
		onAdd: (id: PreambleId) => void;
	}

	let { draftIds, projection, disabled = false, onMove, onRemove, onAdd }: Props = $props();

	const catalog = getPreambles();
	const componentId = $props.id();
	let query = $state('');
	$effect(() => {
		void catalog.loadInBackground();
	});

	const normalizedQuery = $derived(query.trim().toLowerCase());

	const entries = $derived(
		new Map(
			catalog.preambles.map((preamble) => {
				const script = isScriptPreamble(preamble);
				const preview = script
					? scriptDescription(preamble.script ?? '')
					: firstContentLine(preamble.content);
				const reserved = preamble.content.includes(PREAMBLE_FILE_CONTEXT_SEPARATOR);
				const searchText = [
					preamble.title,
					preamble.snippetShortName,
					script && preview,
					preamble.content,
				]
					.filter(Boolean)
					.join('\n')
					.toLowerCase();
				return [preamble.id, { preamble, script, preview, reserved, searchText }];
			}),
		),
	);
	type Entry = NonNullable<ReturnType<(typeof entries)['get']>>;

	const draftRows = $derived(
		projectDraftSelection({
			draftIds,
			savedProjection: projection,
			catalog: { preambles: catalog.preambles, revision: catalog.snapshot?.revision ?? 0 },
		}).map((row, index) => ({ ...row, index, entry: entries.get(preambleCatalogId(row.id)) })),
	);
	type Row = (typeof draftRows)[number];
	const shownRows = $derived(
		draftRows.filter(({ id, title, entry }) =>
			(entry?.searchText ?? (title ?? id).toLowerCase()).includes(normalizedQuery),
		),
	);
	const missingRows = $derived(shownRows.filter((row) => !row.entry));
	const addEntries = $derived.by(() => {
		const selected = new Set(draftRows.map((row) => row.entry));
		return [...entries.values()]
			.filter((entry) => !selected.has(entry) && entry.searchText.includes(normalizedQuery))
			.sort((a, b) => Number(!!a.preamble.builtIn) - Number(!!b.preamble.builtIn));
	});
	const selectionLimitReached = $derived(draftIds.length >= PREAMBLE_MAX_COUNT);
	const selectionLimitDescriptionId = `${componentId}-preamble-selection-limit`;

	function placeLabel(preamble: Preamble): string {
		if (preamble.scope.type === 'global' || preamble.scope.rules.length === 0) {
			return m.prompts_all_projects();
		}
		const first = preamble.scope.rules[0].projectPath;
		const extra = preamble.scope.rules.length - 1;
		return extra > 0 ? `${first} +${extra}` : first;
	}

	function sublineFor({ preamble, preview, reserved }: Entry, selected: boolean): string {
		if (selected && preamble.script) return '';
		if (selected && preamble.enabled && !reserved) {
			return m.prompts_automatic_place({ place: placeLabel(preamble) });
		}
		return preview;
	}
</script>

{#snippet moveButtons({ id, index }: Row)}
	{#if draftIds.length > 1 && !normalizedQuery}
		<Button
			variant="ghost"
			size="icon-sm"
			data-slot="chat-preamble-selection-move-up"
			aria-label={m.sidebar_move_up()}
			disabled={disabled || index === 0}
			onclick={() => onMove(id, 'up')}
		>
			<ArrowUp class="h-3.5 w-3.5" />
		</Button>
		<Button
			variant="ghost"
			size="icon-sm"
			data-slot="chat-preamble-selection-move-down"
			aria-label={m.sidebar_move_down()}
			disabled={disabled || index === draftIds.length - 1}
			onclick={() => onMove(id, 'down')}
		>
			<ArrowDown class="h-3.5 w-3.5" />
		</Button>
	{/if}
{/snippet}

{#snippet failed()}
	<div class="rounded-md border border-border px-3 py-2 text-sm text-muted-foreground">
		{m.preamble_selection_row_unavailable()}
	</div>
{/snippet}

{#snippet renderRow(entry: Entry, row?: Row)}
	{@const { preamble, reserved } = entry}
	{@const subline = sublineFor(entry, !!row)}
	{@const reasonId = `${componentId}-preamble-selection-reason-${preamble.id}`}
	<svelte:boundary {failed}>
		<div
			data-slot="chat-preamble-selection-row"
			class="flex min-w-0 items-center gap-2.5 rounded-md border border-border bg-card px-3 py-2.5 text-sm"
		>
			<PreambleKindIcon
				id={preamble.id}
				script={entry.script}
				class="size-4 shrink-0 self-start mt-0.5 text-muted-foreground"
			/>
			<div class="min-w-0 flex-1">
				<span
					class="block break-words font-medium"
					data-slot="chat-preamble-selection-row-title"
					title={row?.missing ? m.preamble_selection_status_missing() : undefined}
				>
					{preamble.title}
				</span>
				{#if subline}
					<span class="block truncate text-xs text-muted-foreground">
						{subline}
					</span>
				{/if}
				{#if row && preamble.script}
					<div class="mt-1">
						<ScriptGroupPicker
							script={preamble.script}
							selection={row.id}
							{disabled}
							onSelect={onAdd}
						/>
					</div>
				{/if}
				{#if row?.missing || reserved}
					<div id={reasonId} class="text-xs text-muted-foreground">
						{#if row?.missing}{m.preamble_selection_status_missing()}{/if}
						{#if reserved}
							<span class="block" data-slot="chat-preamble-selection-reserved-note">
								{m.preambles_content_reserved_separator()}
							</span>
						{/if}
					</div>
				{/if}
			</div>
			<span class="flex shrink-0 items-center gap-1">
				{#if row}{@render moveButtons(row)}{/if}
				<Switch
					data-slot="chat-preamble-selection-checkbox"
					checked={!!row}
					disabled={disabled ||
						(!row && (reserved || selectionLimitReached || !hasInsertableContent(preamble)))}
					aria-label={row
						? m.preamble_selection_remove({ title: preamble.title })
						: m.preamble_selection_add_candidate({ title: preamble.title })}
					aria-describedby={row?.missing || reserved
						? reasonId
						: !row && selectionLimitReached
							? selectionLimitDescriptionId
							: undefined}
					onCheckedChange={() => (row ? onRemove(row.id) : onAdd(preamble.id))}
				/>
			</span>
		</div>
	</svelte:boundary>
{/snippet}

<div class="flex min-w-0 flex-col gap-3" data-slot="chat-preamble-selection-rows">
	<div
		class="sticky -top-4 z-10 -mt-4 bg-(color:--dialog-surface) pt-4 pb-1"
		data-slot="chat-preamble-selection-search"
	>
		<input
			type="search"
			bind:value={query}
			aria-label={m.prompts_search()}
			placeholder={m.prompts_search()}
			autocapitalize="none"
			autocorrect="off"
			class="h-10 w-full rounded-md border border-input bg-background px-3 text-base outline-none focus-visible:ring-2 focus-visible:ring-ring sm:pointer-fine:text-sm"
		/>
	</div>

	{#if !catalog.hasLoaded}
		{#if catalog.status === 'error'}
			<div
				class="flex items-center gap-2"
				role="alert"
				data-slot="chat-preamble-selection-catalog-error"
			>
				<p class="min-w-0 flex-1 text-sm text-destructive">{m.preambles_load_error()}</p>
				<Button
					variant="outline"
					size="sm"
					onclick={() => void catalog.refreshInBackground()}
				>
					<RefreshCw class="h-3.5 w-3.5" />
					{m.preambles_retry()}
				</Button>
			</div>
		{:else}
			<p
				class="text-sm text-muted-foreground"
				role="status"
				data-slot="chat-preamble-selection-catalog-loading"
			>
				{m.preambles_loading()}
			</p>
		{/if}
	{:else}
		{#if draftIds.length === 0 && !normalizedQuery}
			<p class="text-sm text-muted-foreground" data-slot="chat-preamble-selection-empty">
				{m.prompts_nothing_yet()}
			</p>
		{/if}
		{#if selectionLimitReached}
			<p
				id={selectionLimitDescriptionId}
				class="text-xs text-muted-foreground"
				role="status"
				data-slot="chat-preamble-selection-limit"
			>
				{m.preamble_selection_limit_reached({ count: PREAMBLE_MAX_COUNT })}
			</p>
		{/if}

		<div class="flex min-w-0 flex-col gap-2" data-slot="chat-preamble-selection-selected-rows">
			{#each shownRows as row (preambleCatalogId(row.id))}
				{#if row.entry}{@render renderRow(row.entry, row)}{/if}
			{/each}
		</div>

		{#if addEntries.length > 0}
			<h3
				class="pt-2 text-xs font-semibold text-muted-foreground"
				data-slot="chat-preamble-selection-add-heading"
			>
				{m.prompts_add_button()}
			</h3>
			<div class="flex min-w-0 flex-col gap-2" data-slot="chat-preamble-selection-catalog-rows">
				{#each addEntries as entry (entry.preamble.id)}
					{@render renderRow(entry)}
				{/each}
			</div>
		{/if}
		{#if missingRows.length > 0}
			<div class="space-y-2" data-slot="chat-preamble-selection-missing-rows">
				<p class="text-xs font-medium text-muted-foreground">
					{m.preamble_selection_retained_missing()}
				</p>
				{#each missingRows as row (row.id)}
					<svelte:boundary {failed}>
						<div
							class="flex min-w-0 items-center gap-2 rounded-md border border-border bg-muted/20 px-3 py-2 text-sm"
							data-slot="chat-preamble-selection-missing-row"
						>
							<span
								class="min-w-0 flex-1 break-words text-muted-foreground"
								data-slot="chat-preamble-selection-row-title"
							>
								{row.title ?? m.preamble_selection_status_missing()}
							</span>
							{@render moveButtons(row)}
							<Switch
								data-slot="chat-preamble-selection-checkbox"
								checked
								{disabled}
								aria-label={m.preamble_selection_remove({ title: row.title ?? row.id })}
								onCheckedChange={() => onRemove(row.id)}
							/>
						</div>
					</svelte:boundary>
				{/each}
			</div>
		{/if}
	{/if}
</div>
