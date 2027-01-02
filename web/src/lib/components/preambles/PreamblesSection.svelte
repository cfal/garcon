<script lang="ts">
	import { MediaQuery } from 'svelte/reactivity';
	import LibraryDialogContent from '../shared/LibraryDialogContent.svelte';
	import PreambleRow from './PreambleRow.svelte';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import { onMount, tick } from 'svelte';
	import { ApiError } from '$lib/api/client.js';
	import { gotoChat } from '$lib/chat/actions/chat-navigation.js';
	import { getAppShell, getPreambles } from '$lib/context';
	import { filterPreambles } from '$lib/preambles/preamble-filter.js';
	import {
		PREAMBLE_ERROR_CODES,
		type Preamble,
		type PreamblesSnapshot,
		type PreambleDefinitionInput,
		type RestorablePreamble,
	} from '$shared/preambles';
	import FileText from '@lucide/svelte/icons/file-text';
	import Loader2 from '@lucide/svelte/icons/loader-2';
	import Plus from '@lucide/svelte/icons/plus';
	import LibraryTable from '../shared/LibraryTable.svelte';
	import SortHeader from '../shared/SortHeader.svelte';
	import { createPreambleSort } from './preamble-sort';
	import LibraryFilter from '../shared/LibraryFilter.svelte';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import Code from '@lucide/svelte/icons/code';
	import FileUp from '@lucide/svelte/icons/file-up';
	import RotateCcw from '@lucide/svelte/icons/rotate-ccw';
	import * as Dialog from '$lib/components/ui/dialog';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuSeparator,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import * as m from '$lib/paraglide/messages.js';
	import ConfirmDialog from '$lib/components/shared/ConfirmDialog.svelte';
	import PreambleEditorScreen from './PreambleEditorScreen.svelte';
	import RestoreBuiltInPreamblesDialog from './RestoreBuiltInPreamblesDialog.svelte';

	type PreambleFormTarget =
		| { kind: 'closed' }
		| { kind: 'create'; format: 'text' | 'python'; file?: File }
		| { kind: 'edit'; preamble: Preamble; data?: boolean };

	const appShell = getAppShell();
	const preambles = getPreambles();
	let query = $state('');
	let form = $state<PreambleFormTarget>({ kind: 'closed' });
	let removeTarget = $state<{ preamble: Preamble; revision: number } | null>(null);
	let restoreTarget = $state<{ entries: readonly RestorablePreamble[]; revision: number } | null>(
		null,
	);
	let restoreGeneration = $state(0);
	let restoreError = $state<string | null>(null);
	let removeError = $state<string | null>(null);
	let catalogMutationBusy = $state(false);
	let operationError = $state<string | null>(null);
	const reason = $derived(preambles.snapshot?.readOnlyReason);
	const readOnly = $derived(reason !== undefined);
	const operationLocked = $derived(catalogMutationBusy || readOnly);
	let filter = $state<keyof typeof matches>('all');
	const catalog = $derived(preambles.snapshot?.preambles ?? []);
	const matches = $derived(filterPreambles(catalog, query));
	const narrow = new MediaQuery('(max-width: 639px)');
	const filters = $derived(
		(
			[
				{ value: 'all', label: m.preambles_all_filter() },
				{ value: 'builtin', label: m.preambles_built_in_badge() },
				{ value: 'prompt', label: m.preambles_text() },
				{ value: 'script', label: m.preambles_scripts() },
				{ value: 'automatic', label: m.preambles_new_chats() },
			] as const
		).map((option) => ({
			...option,
			label: narrow.current ? option.label : option.label + ' ' + matches[option.value].length,
		})),
	);
	const filtered = $derived(Boolean(query.trim()) || filter !== 'all');
	let importer = $state<HTMLInputElement>();
	const visiblePreambles = $derived(matches[filter]);
	const pSort = createPreambleSort(() => preambles.snapshot);
	let titleWidths = $state<Record<string, number>>({});
	const appliedSort = $derived($pSort && (titleWidths[$pSort.key] ?? 0) > 0 ? $pSort : null);
	const sortedPreambles = $derived(pSort.sort(visiblePreambles, appliedSort));
	const formIsStale = $derived.by(() => {
		if (form.kind !== 'edit') return false;
		const { preamble } = form;
		const current = catalog.find((entry) => entry.id === preamble.id);
		return JSON.stringify(current) !== JSON.stringify(preamble);
	});

	onMount(() => {
		const id = appShell.preambleEditId;
		const initialForm = form;
		let active = true;
		const loaded = id && preambles.isRefreshing
			? preambles.refreshInBackground()
			: preambles.loadInBackground();
		void loaded.then(() => {
			if (!active || !id || form !== initialForm || removeTarget || restoreTarget) return;
			const entry = preambles.snapshot?.preambles.find((p) => p.id === id);
			if (entry) openEdit(entry);
			else if (!preambles.error) operationError = m.preambles_missing_entry();
		});
		return () => { active = false; };
	});

	function openCreate(format: 'text' | 'python', file?: File): void {
		if (operationLocked) return;
		form = { kind: 'create', format, file };
		operationError = null;
	}

	function openEdit(preamble: Preamble, data = false): void {
		if (catalogMutationBusy) return;
		form = { kind: 'edit', preamble, data };
		operationError = null;
	}

	function closeForm(): void {
		focusRow(form.kind === 'edit' ? form.preamble.id : undefined);
		form = { kind: 'closed' };
	}

	function focusRow(id?: string): void {
		void tick().then(() =>
			(
				document.getElementById('preamble-' + id) ?? document.getElementById('new-preamble')
			)?.focus(),
		);
	}

	function openRemove(preamble: Preamble): void {
		const revision = preambles.snapshot?.revision;
		if (operationLocked || revision === undefined) return;
		operationError = null;
		removeError = null;
		removeTarget = { preamble, revision };
	}

	function closeRemove(): void {
		removeTarget = null;
		removeError = null;
	}

	function reportAlreadyRemoved(title: string): void {
		closeRemove();
		focusRow();
		operationError = m.preambles_already_removed({ title });
	}

	async function save(
		definition: PreambleDefinitionInput,
		id: string | undefined,
	): Promise<Preamble | undefined> {
		if (formIsStale || (form.kind === 'edit' ? form.preamble.id : undefined) !== id) {
			throw new Error(m.preambles_edit_stale());
		}
		if (operationLocked) {
			throw new Error(m.preambles_changed_before_write());
		}
		catalogMutationBusy = true;
		try {
			if (id !== undefined) {
				const saved = await preambles.update(id, definition);
				return showSaved(saved, id);
			} else if (form.kind === 'create') {
				const existing = new Set(preambles.snapshot?.preambles.map((p) => p.id));
				const saved = await preambles.create(definition);
				return showSaved(saved, saved.preambles.find((p) => !existing.has(p.id))?.id);
			}
		} catch (error) {
			const code = error instanceof ApiError ? error.errorCode : null;
			const removed = code === PREAMBLE_ERROR_CODES.notFound;
			if (form.kind !== 'edit' || !(removed || code === PREAMBLE_ERROR_CODES.revisionConflict))
				throw error;
			const { title } = form.preamble;
			const detail = removed
				? m.preambles_already_removed({ title })
				: formIsStale
					? m.preambles_edit_stale()
					: m.preambles_changed_before_write();
			throw new Error(detail, { cause: error });
		} finally {
			catalogMutationBusy = false;
		}
	}

	async function confirmRemove(): Promise<void> {
		if (!removeTarget || operationLocked) return;
		const target = removeTarget;
		catalogMutationBusy = true;
		removeError = null;
		try {
			await preambles.remove(target.preamble.id, target.revision);
			closeRemove();
			focusRow();
		} catch (error) {
			if (error instanceof ApiError && error.errorCode === PREAMBLE_ERROR_CODES.notFound) {
				reportAlreadyRemoved(target.preamble.title);
				return;
			}
			if (
				removeTarget &&
				error instanceof ApiError &&
				error.errorCode === PREAMBLE_ERROR_CODES.revisionConflict &&
				preambles.snapshot !== null
			) {
				const refreshed = preambles.snapshot.preambles.find(
					(entry) => entry.id === target.preamble.id,
				);
				if (!refreshed) {
					reportAlreadyRemoved(target.preamble.title);
					return;
				}
				removeTarget = { preamble: refreshed, revision: preambles.snapshot.revision };
			}
			removeError = error instanceof Error ? error.message : m.preambles_remove_error();
		} finally {
			catalogMutationBusy = false;
		}
	}

	async function move(preamble: Preamble, direction: 'up' | 'down'): Promise<void> {
		if (operationLocked) return;
		await changeRow(() => preambles.move(preamble.id, direction), m.preambles_reorder_error);
	}

	async function changeRow(run: () => Promise<unknown>, failure: () => string): Promise<void> {
		catalogMutationBusy = true;
		operationError = null;
		try {
			await run();
		} catch (error) {
			operationError = error instanceof Error ? error.message : failure();
		} finally {
			catalogMutationBusy = false;
		}
	}

	async function setEnabled(preamble: Preamble, enabled: boolean): Promise<void> {
		if (operationLocked || preamble.enabled === enabled) return;
		const { id, builtIn: _1, createdAt: _2, updatedAt: _3, ...definition } = preamble;
		await changeRow(
			() => preambles.update(id, { ...definition, enabled }),
			m.preambles_toggle_error,
		);
	}

	function showSaved(snapshot: PreamblesSnapshot, id?: string) {
		const preamble = snapshot.preambles.find((p) => p.id === id);
		if (preamble) {
			form = { kind: 'edit', preamble };
		} else closeForm();
		return preamble;
	}

	async function refresh(): Promise<void> {
		if (catalogMutationBusy) return;
		operationError = null;
		await preambles.refreshInBackground();
	}

	function openRestore(id?: string): void {
		const revision = preambles.snapshot?.revision;
		const entries = (preambles.snapshot?.restorablePreambles ?? []).filter(
			(p) => !id || p.id === id,
		);
		if (operationLocked || revision === undefined || entries.length === 0) return;
		restoreTarget = { entries, revision };
		restoreError = null;
	}

	async function restoreBuiltIns(ids: readonly string[]): Promise<void> {
		if (!restoreTarget || operationLocked) return;
		catalogMutationBusy = true;
		restoreError = null;
		try {
			const saved = await preambles.restore(ids, restoreTarget.revision);
			if (form.kind === 'edit') {
				restoreGeneration++;
				showSaved(saved, form.preamble.id);
			}
			restoreTarget = null;
		} catch (error) {
			restoreError = error instanceof Error ? error.message : m.preambles_restore_error();
		} finally {
			catalogMutationBusy = false;
		}
	}

	let screen = $state<ReturnType<typeof PreambleEditorScreen>>();
	let pendingLeave = $state<(() => void) | null>(null);
	function requestLeave(leave: () => void) {
		if (catalogMutationBusy || screen?.writing()) return;
		if (screen?.hasChanges()) pendingLeave = leave;
		else leave();
	}
</script>

<Dialog.Root open requestClose={() => requestLeave(() => appShell.closePreambles())}>
	<LibraryDialogContent>
		<Dialog.Description class="sr-only">{m.preambles_description()}</Dialog.Description>
		{#if form.kind !== 'closed'}
			{@const entry = form.kind === 'edit' ? form.preamble : null}
			{#key restoreGeneration}
				<PreambleEditorScreen
					bind:this={screen}
					preamble={entry}
					textError={entry ? preambles.snapshot?.textErrors?.[entry.id] : undefined}
					python={form.kind === 'create' && form.format === 'python'}
					file={form.kind === 'create' ? form.file : undefined}
					data={form.kind === 'edit' && form.data}
					restorable={preambles.snapshot?.restorablePreambles?.some((p) => p.id === entry?.id) ??
						false}
					stale={formIsStale}
					readOnlyReason={reason}
					disabled={operationLocked}
					onBack={() => requestLeave(closeForm)}
					onSave={save}
					onRestore={() => requestLeave(() => openRestore(entry?.id))}
					onOpenChat={(id) =>
						requestLeave(() => {
							appShell.dismissPreambles();
							void gotoChat(id);
						})}
				/>
			{/key}
		{:else}
			<Dialog.Header
				class="min-h-12 shrink-0 flex-row items-center gap-3 border-b py-2 ps-4 pe-12 sm:pe-19"
			>
				<Dialog.Title class="min-w-0 flex-1 truncate text-start text-base"
					>{m.preambles_title()}</Dialog.Title
				>
				<input
					hidden
					type="file"
					accept=".py,.md,.txt"
					disabled={readOnly}
					bind:this={importer}
					onchange={({ currentTarget }) => {
						const file = currentTarget.files?.[0];
						currentTarget.value = '';
						if (file) openCreate(file.name.toLowerCase().endsWith('.py') ? 'python' : 'text', file);
					}}
				/>
				<DropdownMenu>
					<DropdownMenuTrigger
						id="new-preamble"
						class="flex items-center gap-1 rounded-md bg-primary px-3 py-1.5 text-sm font-medium text-primary-foreground disabled:opacity-50"
						disabled={!preambles.hasLoaded || operationLocked}
						><Plus class="size-4" />{m.workflow_library_action_new()}<ChevronDown
							class="size-3"
						/></DropdownMenuTrigger
					>
					<DropdownMenuContent align="end">
						<DropdownMenuItem onSelect={() => openCreate('text')}
							><FileText />{m.prompts_kind_prompt()}</DropdownMenuItem
						>
						<DropdownMenuItem onSelect={() => openCreate('python')}
							><Code />{m.prompts_kind_script()}</DropdownMenuItem
						>
						<DropdownMenuSeparator />
						<DropdownMenuItem onSelect={() => importer?.click()}
							><FileUp />{m.preambles_script_import()}</DropdownMenuItem
						>
					</DropdownMenuContent></DropdownMenu
				>
			</Dialog.Header>
			<LibraryFilter
				compact
				bind:query
				bind:filter
				label={m.preambles_filter_label()}
				placeholder={m.preambles_filter_placeholder()}
				options={filters}
			/>
			{#if reason !== undefined}
				<p class="max-h-[25%] overflow-auto px-4 py-2 text-sm break-words text-destructive" role="alert">
					{m.preambles_read_only({ reason })}
				</p>
			{/if}
			{#if operationError ?? preambles.error}
				<p class="max-h-[25%] overflow-auto px-4 py-2 text-sm break-words text-destructive" role="alert">
					{operationError ?? preambles.error}
				</p>
			{/if}
			<LibraryTable
				bodySlot="preambles-scroll-body"
				columns="[--columns:minmax(0,1fr)_5.5rem_1.5rem] @min-[40rem]/library:[--columns:minmax(0,1fr)_7rem_10rem_2rem] @min-[47rem]/library:[--columns:minmax(0,1fr)_7rem_10rem_9.5rem_2rem] @min-[52rem]/library:[--columns:minmax(0,1fr)_10rem_12rem_10rem_2rem] @min-[64rem]/library:[--columns:minmax(0,1fr)_14rem_16rem_10.5rem_2rem]"
			>
				{#snippet head()}
					<SortHeader
						sortKey="name"
						label={m.filetree_name()}
						sort={appliedSort}
						bind:width={titleWidths.name}
						onToggle={pSort.toggle}
					/>
					<SortHeader
						sortKey="alias"
						label={m.preambles_snippet_short_name_label()}
						sort={appliedSort}
						bind:width={titleWidths.alias}
						class="hidden @min-[40rem]/library:block"
						onToggle={pSort.toggle}
					/>
					<SortHeader
						sortKey="automatic"
						label={m.preambles_new_chats()}
						sort={appliedSort}
						bind:width={titleWidths.automatic}
						align="end"
						onToggle={pSort.toggle}
					/>
					<SortHeader
						sortKey="updatedAt"
						label={m.preambles_last_modified()}
						sort={appliedSort}
						bind:width={titleWidths.updatedAt}
						class="hidden ps-4 text-start @min-[47rem]/library:block @min-[64rem]/library:ps-6"
						onToggle={pSort.toggle}
					/>
					<span></span>
				{/snippet}
				{#if !preambles.hasLoaded && !preambles.error}<p class="flex gap-2 p-4 text-sm">
						<Loader2 class="size-4 animate-spin" />{m.preambles_loading()}
					</p>
				{:else if preambles.hasLoaded && !visiblePreambles.length}<p
						class="p-4 text-sm text-muted-foreground"
					>
						{filtered ? m.preambles_no_matches() : m.preambles_empty()}
					</p>{/if}
				{#if filter === 'automatic' && visiblePreambles.length && !appliedSort}
					<p data-slot="preambles-automatic-order" class="px-4 pt-3 pb-4 text-xs text-muted-foreground sm:px-5">{m.preambles_order()}</p>
				{/if}
				{#each sortedPreambles as preamble, index (preamble.id)}
					<svelte:boundary>
						<PreambleRow
							{preamble}
							reorder={filter === 'automatic' && !query.trim() && !appliedSort}
							canMoveUp={index > 0}
							canMoveDown={index + 1 < sortedPreambles.length}
							textError={preambles.snapshot?.textErrors?.[preamble.id]}
							scriptError={preambles.snapshot?.scriptErrors?.[preamble.id]}
							busy={catalogMutationBusy}
							{readOnly}
							onEdit={() => openEdit(preamble)}
							onOpenStorage={() => openEdit(preamble, true)}
							onRemove={() => openRemove(preamble)}
							onMove={(direction) => void move(preamble, direction)}
							onEnabledChange={(enabled) =>
								void pSort.keepFocus(() => setEnabled(preamble, enabled))}
						/>
						{#snippet failed()}
							<div class="rounded-md border border-destructive/50 p-3 text-sm text-destructive">
								{m.preamble_selection_row_unavailable()}
							</div>
						{/snippet}
					</svelte:boundary>
				{/each}
			</LibraryTable>
			<footer
				class="flex shrink-0 items-center justify-between gap-2 border-t px-4 py-3 text-xs text-muted-foreground"
			>
				<span class="min-w-0 truncate"
					><span class="max-[360px]:hidden"
						>{m.preambles_title()} ·&nbsp;</span>{visiblePreambles.length}</span
				>
				<button
					class="ms-auto flex shrink-0 items-center gap-1 whitespace-nowrap disabled:opacity-60 sm:gap-2"
					disabled={operationLocked || !preambles.snapshot?.restorablePreambles?.length}
					title={preambles.snapshot?.restorablePreambles?.length
						? undefined
						: m.preambles_restore_none()}
					onclick={() => openRestore()}
					><RotateCcw class="size-4" />{narrow.current
						? m.preambles_restore_short()
						: m.preambles_restore_built_in()}</button
				>
				<button
					aria-label={m.preambles_refresh()}
					disabled={catalogMutationBusy || preambles.isRefreshing}
					onclick={() => void refresh()}><RefreshCw class="size-4" /></button
				>
			</footer>
		{/if}
		{#if pendingLeave}
			<ConfirmDialog
				open
				compact
				title={m.preambles_discard_title()}
				description={m.preambles_discard_description()}
				cancelLabel={m.tickets_keep()}
				cancelVariant="secondary"
				confirmLabel={m.preamble_storage_discard()}
				onConfirm={() => {
					const leave = pendingLeave;
					pendingLeave = null;
					leave?.();
				}}
				onCancel={() => (pendingLeave = null)}
			/>
		{/if}
		{#if removeTarget}
			<ConfirmDialog
				open
				compact
				title={m.preambles_remove_title()}
				description={m.preambles_remove_confirmation({ title: removeTarget.preamble.title })}
				cancelLabel={m.preambles_cancel()}
				cancelVariant="secondary"
				confirmLabel={catalogMutationBusy ? m.preambles_removing() : m.preambles_remove()}
				pending={catalogMutationBusy}
				confirmDisabled={operationLocked}
				error={removeError}
				onConfirm={() => void confirmRemove()}
				onCancel={closeRemove}
			/>
		{/if}
		{#if restoreTarget && !readOnly}
			<RestoreBuiltInPreamblesDialog
				preambles={restoreTarget.entries}
				pending={catalogMutationBusy}
				error={restoreError}
				onRestore={(ids) => void restoreBuiltIns(ids)}
				onClose={() => (restoreTarget = null)}
			/>
		{/if}
	</LibraryDialogContent>
</Dialog.Root>
