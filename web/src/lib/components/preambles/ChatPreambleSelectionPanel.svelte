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
		void catalog.ensureLoaded().catch(() => undefined);
	});

	const hasQuery = $derived(query.trim().length > 0);
	const normalizedQuery = $derived(query.trim().toLowerCase());

	const catalogMeta = $derived(
		new Map(
			catalog.preambles.map((preamble) => {
				const script = isScriptPreamble(preamble);
				const preview = script
					? scriptDescription(preamble.script ?? '')
					: firstContentLine(preamble.content);
				const searchParts = [
					preamble.title,
					preamble.snippetShortName ?? '',
					script ? preview : preamble.content,
				];
				if (script && preamble.content) searchParts.push(preamble.content);
				return [
					preamble.id,
					{
						script,
						preview,
						searchText: searchParts.filter(Boolean).join('\n').toLowerCase(),
					},
				];
			}),
		),
	);

	function matchesQuery(preamble: Preamble): boolean {
		if (!normalizedQuery) return true;
		return catalogMeta.get(preamble.id)?.searchText.includes(normalizedQuery) ?? false;
	}

	const entryById = $derived(new Map(catalog.preambles.map((entry) => [entry.id, entry])));
	const selectedCatalogIds = $derived(new Set(draftIds.map((id) => preambleCatalogId(id))));
	const selectedEntries = $derived.by(() => {
		const list: Array<{ preamble: Preamble; selection: PreambleId; selectedIndex: number }> = [];
		draftIds.forEach((id, selectedIndex) => {
			const preamble = entryById.get(preambleCatalogId(id));
			if (preamble && matchesQuery(preamble)) {
				list.push({ preamble, selection: id, selectedIndex });
			}
		});
		return list;
	});
	const addEntries = $derived(
		catalog.preambles
			.filter((preamble) => !selectedCatalogIds.has(preamble.id) && matchesQuery(preamble))
			.sort((left, right) => Number(left.builtIn === true) - Number(right.builtIn === true)),
	);

	const draftRows = $derived(
		projectDraftSelection({
			draftIds,
			savedProjection: projection,
			catalog: { preambles: catalog.preambles, revision: catalog.snapshot?.revision ?? 0 },
		}),
	);
	const draftRowsById = $derived(new Map(draftRows.map((row) => [row.id, row])));
	const catalogIds = $derived(new Set(catalog.preambles.map((preamble) => preamble.id)));
	const missingRows = $derived(
		draftRows.filter(
			(row) =>
				!catalogIds.has(preambleCatalogId(row.id)) &&
				(!normalizedQuery || (row.title ?? row.id).toLowerCase().includes(normalizedQuery)),
		),
	);
	const selectionLimitReached = $derived(draftIds.length >= PREAMBLE_MAX_COUNT);
	const selectionLimitDescriptionId = `${componentId}-preamble-selection-limit`;

	function toggleSelection(id: PreambleId, checked: boolean): void {
		if (checked) onAdd(id);
		else onRemove(id);
	}

	function hasSeparator(preamble: Preamble): boolean {
		return preamble.content.includes(PREAMBLE_FILE_CONTEXT_SEPARATOR);
	}

	function placeLabel(preamble: Preamble): string {
		if (preamble.scope.type === 'global' || preamble.scope.rules.length === 0) {
			return m.prompts_all_projects();
		}
		const first = preamble.scope.rules[0].projectPath;
		const extra = preamble.scope.rules.length - 1;
		return extra > 0 ? `${first} +${extra}` : first;
	}

	function sublineFor(preamble: Preamble, selected: boolean): string {
		if (selected && preamble.script) return '';
		if (selected && preamble.enabled && !hasSeparator(preamble)) {
			return m.prompts_automatic_place({ place: placeLabel(preamble) });
		}
		return catalogMeta.get(preamble.id)?.preview ?? '';
	}

	function switchDisabled(preamble: Preamble, selected: boolean): boolean {
		if (disabled) return true;
		if (selected) return false;
		if (hasSeparator(preamble) || selectionLimitReached) return true;
		return !preamble.content && !preamble.script;
	}

	function reasonDescriptionId(preambleId: PreambleId): string {
		return `${componentId}-preamble-selection-reason-${preambleId}`;
	}

	function selectionDescriptionId(
		preamble: Preamble,
		selected: boolean,
		missing: boolean,
	): string | undefined {
		if (hasSeparator(preamble) || missing) return reasonDescriptionId(preamble.id);
		if (!selected && selectionLimitReached) return selectionLimitDescriptionId;
		return undefined;
	}
</script>

{#snippet renderRow(
	preamble: Preamble,
	selection: PreambleId,
	selected: boolean,
	selectedIndex: number,
)}
	{@const missing = selected && draftRowsById.get(selection)?.missing === true}
	{@const subline = sublineFor(preamble, selected)}
	<svelte:boundary>
		<div
			data-slot="chat-preamble-selection-row"
			class="flex min-w-0 items-center gap-2.5 rounded-md border border-border bg-card px-3 py-2.5 text-sm"
		>
			<PreambleKindIcon
				id={preamble.id}
				script={catalogMeta.get(preamble.id)?.script ?? isScriptPreamble(preamble)}
				class="size-4 shrink-0 self-start mt-0.5 text-muted-foreground"
			/>
			<div class="min-w-0 flex-1">
				<span
					class="block break-words font-medium"
					data-slot="chat-preamble-selection-row-title"
					title={missing ? m.preamble_selection_status_missing() : undefined}
				>
					{preamble.title}
				</span>
				{#if subline}
					<span class="block truncate text-xs text-muted-foreground">
						{subline}
					</span>
				{/if}
				{#if selected && preamble.script}
					<div class="mt-1">
						<ScriptGroupPicker script={preamble.script} {selection} {disabled} onSelect={onAdd} />
					</div>
				{/if}
				{#if missing}
					<span id={reasonDescriptionId(preamble.id)} class="block text-xs text-muted-foreground"
						>{m.preamble_selection_status_missing()}</span
					>
				{/if}
				{#if hasSeparator(preamble)}
					<span
						id={reasonDescriptionId(preamble.id)}
						class="block text-xs text-muted-foreground"
						data-slot="chat-preamble-selection-reserved-note"
					>
						{m.preambles_content_reserved_separator()}
					</span>
				{/if}
			</div>
			<span class="flex shrink-0 items-center gap-1">
				{#if selected && draftIds.length > 1 && !hasQuery}
					<Button
						variant="ghost"
						size="icon-sm"
						data-slot="chat-preamble-selection-move-up"
						aria-label={m.prompts_move_up()}
						disabled={disabled || selectedIndex === 0}
						onclick={() => onMove(selection, 'up')}
					>
						<ArrowUp class="h-3.5 w-3.5" />
					</Button>
					<Button
						variant="ghost"
						size="icon-sm"
						data-slot="chat-preamble-selection-move-down"
						aria-label={m.prompts_move_down()}
						disabled={disabled || selectedIndex === draftIds.length - 1}
						onclick={() => onMove(selection, 'down')}
					>
						<ArrowDown class="h-3.5 w-3.5" />
					</Button>
				{/if}
				<Switch
					data-slot="chat-preamble-selection-checkbox"
					checked={selected}
					disabled={switchDisabled(preamble, selected)}
					aria-label={selected
						? m.preamble_selection_remove({ title: preamble.title })
						: m.preamble_selection_add_candidate({ title: preamble.title })}
					aria-describedby={selectionDescriptionId(preamble, selected, missing)}
					onCheckedChange={(checked) => toggleSelection(selection, checked)}
				/>
			</span>
		</div>
		{#snippet failed()}
			<div class="rounded-md border border-border px-3 py-2 text-sm text-muted-foreground">
				{m.preamble_selection_row_unavailable()}
			</div>
		{/snippet}
	</svelte:boundary>
{/snippet}

<div class="flex min-w-0 flex-col gap-3" data-slot="chat-preamble-selection-rows">
	<div class="sticky -top-4 z-10 -mt-4 bg-(color:--dialog-surface) pt-4 pb-1" data-slot="chat-preamble-selection-search">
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
					onclick={() => void catalog.refresh().catch(() => undefined)}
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
		{#if draftIds.length === 0 && !hasQuery}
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
			{#each selectedEntries as entry (preambleCatalogId(entry.selection))}
				{@render renderRow(entry.preamble, entry.selection, true, entry.selectedIndex)}
			{/each}
		</div>

		{#if addEntries.length > 0}
			<h3
				class="pt-2 text-xs font-semibold text-muted-foreground"
				data-slot="chat-preamble-selection-add-heading"
			>
				{m.prompts_add_heading()}
			</h3>
			<div class="flex min-w-0 flex-col gap-2" data-slot="chat-preamble-selection-catalog-rows">
				{#each addEntries as preamble (preamble.id)}
					{@render renderRow(preamble, preamble.id, false, -1)}
				{/each}
			</div>
		{/if}
		{#if missingRows.length > 0}
			<div class="space-y-2" data-slot="chat-preamble-selection-missing-rows">
				<p class="text-xs font-medium text-muted-foreground">
					{m.preamble_selection_retained_missing()}
				</p>
				{#each missingRows as row (row.id)}
					<svelte:boundary>
						{@const selectedIndex = draftIds.indexOf(row.id)}
						<div
							class="flex min-w-0 items-center gap-2 rounded-md border border-border bg-muted/20 px-3 py-2 text-sm"
							data-slot="chat-preamble-selection-missing-row"
						>
							<div class="min-w-0 flex-1">
								<span
									class="block break-words text-muted-foreground"
									data-slot="chat-preamble-selection-row-title"
								>
									{row.title ?? m.preamble_selection_status_missing()}
								</span>
							</div>
							{#if draftIds.length > 1 && !hasQuery}
								<Button
									variant="ghost"
									size="icon-sm"
									aria-label={m.prompts_move_up()}
									disabled={disabled || selectedIndex === 0}
									onclick={() => onMove(row.id, 'up')}
								>
									<ArrowUp class="h-3.5 w-3.5" />
								</Button>
								<Button
									variant="ghost"
									size="icon-sm"
									aria-label={m.prompts_move_down()}
									disabled={disabled || selectedIndex === draftIds.length - 1}
									onclick={() => onMove(row.id, 'down')}
								>
									<ArrowDown class="h-3.5 w-3.5" />
								</Button>
							{/if}
							<Switch
								data-slot="chat-preamble-selection-checkbox"
								checked
								{disabled}
								aria-label={m.preamble_selection_remove({ title: row.title ?? row.id })}
								onCheckedChange={(checked) => {
									if (!checked) onRemove(row.id);
								}}
							/>
						</div>
						{#snippet failed()}
							<div class="rounded-md border border-border px-3 py-2 text-sm text-muted-foreground">
								{m.preamble_selection_row_unavailable()}
							</div>
						{/snippet}
					</svelte:boundary>
				{/each}
			</div>
		{/if}
	{/if}
</div>
