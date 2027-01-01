<script lang="ts">
	import ComposerSnippetPalette from '../ComposerSnippetPalette.svelte';
	import { onDestroy, untrack } from 'svelte';
	import { setAppShell, setLocalSettings, setPreambles, setTransientLayers } from '$lib/context';
	import { AppShellStore } from '$lib/stores/app-shell.svelte.js';
	import { createPreamblesStore } from '$lib/preambles/preambles-store.svelte.js';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte.js';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
	import type { Preamble } from '$shared/preambles';
	import type { PaletteItem } from '$lib/snippets/selectable-snippet.js';
	import type { SnippetInsertionResult } from '$lib/chat/composer/snippet-insertion.js';
	import { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';

	interface Props {
		count?: number;
		failLoads?: boolean;
		deferLoad?: boolean;
		firstTemplate?: string;
		firstDefaultArguments?: string;
		refreshedDefaultArguments?: string;
		extraPreambles?: Preamble[];
		initialQuery?: string;
		words?: string;
		contextHint?: string | null;
		insertionResult?: SnippetInsertionResult;
		onInsertOverride?: (item: PaletteItem, args: string) => Promise<SnippetInsertionResult>;
		mobile?: boolean;
		keyboardHeight?: number;
		onlyPrompts?: boolean;
		inChatIds?: string[];
		showThisChat?: boolean;
		onStores?: (stores: { preambles: ReturnType<typeof createPreamblesStore> }) => void;
	}

	let {
		count = 12,
		failLoads = false,
		deferLoad = false,
		firstTemplate,
		firstDefaultArguments = '',
		refreshedDefaultArguments,
		extraPreambles = [],
		initialQuery = '',
		words,
		contextHint = null,
		insertionResult = 'inserted',
		onInsertOverride,
		mobile = false,
		keyboardHeight = 0,
		onlyPrompts = false,
		inChatIds = [],
		showThisChat = false,
		onStores,
	}: Props = $props();

	let open = $state(true);
	let interactionKey = $state('chat-a');
	let selectedId = $state('');
	let selectedArguments = $state('');
	let cancelCount = $state(0);
	let libraryCount = $state(0);
	let editId = $state('');
	let thisChatClicks = $state(0);
	let attachedIds = $state<string[]>([]);
	let loadCount = $state(0);
	let composerInput = $state<HTMLInputElement>();
	let resolveLoad = $state<(() => void) | null>(null);

	const basePrompts: Preamble[] = Array.from({ length: untrack(() => count) }, (_, index) => ({
		id: `00000000-0000-4000-8000-${String(index + 100).padStart(12, '0')}`,
		enabled: false,
		title: `Title item ${index}`,
		snippetShortName: `item-${index}`,
		content:
			index === 0 && firstTemplate !== undefined
				? firstTemplate
				: index % 2 === 0
					? `Review item ${index}`
					: `Summarize item ${index}`,
		...(index === 0 && firstDefaultArguments ? { defaultArguments: firstDefaultArguments } : {}),
		scope: { type: 'global' },
		agentIds: [],
		tagFilter: { mode: 'any', tags: [] },
		createdAt: '2026-01-01T00:00:00.000Z',
		updatedAt: '2026-01-01T00:00:00.000Z',
	}));

	const allPreambles = [...untrack(() => extraPreambles), ...basePrompts];

	const appShell = new AppShellStore();
	appShell.isMobile = untrack(() => mobile);
	appShell.keyboardHeight = untrack(() => keyboardHeight);
	const transientLayers = new TransientLayerRegistry(new WorkspaceInteractionGate());
	const localSettings = new LocalSettingsStore();
	localSettings.set('snippetTrigger', ';;');
	setAppShell(appShell);
	setTransientLayers(transientLayers);
	setLocalSettings(localSettings);
	onDestroy(() => localSettings.destroy());

	let preambleLoadCount = 0;
	const preambleStore = createPreamblesStore({
		get: async () => {
			loadCount += 1;
			preambleLoadCount += 1;
			if (failLoads) throw new Error('offline');
			if (deferLoad && preambleLoadCount === 1) {
				await new Promise<void>((resolve) => {
					resolveLoad = resolve;
				});
			}
			return {
				revision: 1,
				preambles: allPreambles,
			};
		},
	});
	setPreambles(preambleStore);
	untrack(() => onStores?.({ preambles: preambleStore }));
	const mainInert = $derived(transientLayers.makesMainInert);
</script>

<svelte:window onkeydowncapture={(event) => transientLayers.handleEscape(event)} />
<div inert={mainInert}>
	<input bind:this={composerInput} aria-label="Composer prompt" />

	<ComposerSnippetPalette
		{open}
		onOpenChange={(nextOpen) => (open = nextOpen)}
		{initialQuery}
		{words}
		{interactionKey}
		{contextHint}
		{onlyPrompts}
		thisChatCount={showThisChat ? inChatIds.length : undefined}
		scriptAttach={{
			onAttach: (item: PaletteItem) => {
				attachedIds = [...attachedIds, item.id];
			},
			inSelection: (id) => inChatIds.includes(id),
		}}
		onThisChat={showThisChat ? () => (thisChatClicks += 1) : undefined}
		onInsert={(item, argumentsText) => {
			if (onInsertOverride) return onInsertOverride(item, argumentsText);
			selectedId = item.id;
			selectedArguments = argumentsText;
			return insertionResult;
		}}
		onCancelled={() => {
			cancelCount += 1;
		}}
		onReturnFocus={() => composerInput?.focus({ preventScroll: true })}
		onOpenLibrary={() => (libraryCount += 1)}
		onEditItem={(item) => (editId = item.id)}
	/>
</div>

<button type="button" data-testid="resolve-load" onclick={() => resolveLoad?.()}
	>Resolve load</button
>
<button
	type="button"
	data-testid="change-interaction-key"
	onclick={() => (interactionKey = 'chat-b')}>Change interaction key</button
>
<button
	type="button"
	data-testid="refresh-snapshot"
	onclick={() =>
		preambleStore.applySnapshot({
			revision: 2,
			preambles: [
				...untrack(() => extraPreambles),
				...basePrompts.map((entry, index) =>
					index === 0
						? { ...entry, defaultArguments: refreshedDefaultArguments ?? entry.defaultArguments }
						: entry,
				),
			],
		})}>Refresh snapshot</button
>

<output data-testid="palette-open">{String(open)}</output>
<output data-testid="main-inert">{String(mainInert)}</output>
<output data-testid="selected-id">{selectedId}</output>
<output data-testid="selected-arguments">{selectedArguments}</output>
<output data-testid="cancel-count">{cancelCount}</output>
<output data-testid="library-count">{libraryCount}</output>
<output data-testid="edit-id">{editId}</output>
<output data-testid="this-chat-count">{thisChatClicks}</output>
<output data-testid="attached-ids">{attachedIds.join(',')}</output>
<div data-testid="load-count">{loadCount}</div>
