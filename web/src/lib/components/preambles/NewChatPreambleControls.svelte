<script lang="ts">
	import { untrack } from 'svelte';
	import type { NewChatPreambleSelectionState } from '$lib/preambles/new-chat-preamble-selection-state.svelte.js';
	import { getPreambles } from '$lib/context';
	import NewChatPreamblePicker from './NewChatPreamblePicker.svelte';
	import NewChatPreambleSummary from './NewChatPreambleSummary.svelte';

	interface Props {
		selection: NewChatPreambleSelectionState;
		scheduled?: boolean;
		onClear?: () => void;
		pickerOpen?: boolean;
		onPickerSettled?: (applied: boolean) => void;
	}

	let {
		selection,
		scheduled = false,
		onClear,
		pickerOpen = $bindable(false),
		onPickerSettled,
	}: Props = $props();
	const preamblesCatalog = getPreambles();
	let observedSelection: NewChatPreambleSelectionState | null = null;
	let observedPreambleCatalogRevision: number | null = null;
	let refreshedPreambleCatalogRevision: number | null = null;
	let observedPreambleInvalidationVersion: number | null = null;

	$effect(() => {
		const activeSelection = selection;
		untrack(() => {
			if (activeSelection === observedSelection) return;
			observedSelection = activeSelection;
			observedPreambleCatalogRevision = null;
			refreshedPreambleCatalogRevision = null;
			observedPreambleInvalidationVersion = preamblesCatalog.invalidationVersion;
			pickerOpen = false;
		});
	});

	$effect(() => {
		const activeSelection = selection;
		const revision = preamblesCatalog.snapshot?.revision;
		const previewRevision = activeSelection.preview?.catalogRevision;
		if (revision === undefined) return;

		const revisionChanged =
			observedPreambleCatalogRevision !== null && revision !== observedPreambleCatalogRevision;
		observedPreambleCatalogRevision = revision;
		const previewIsStale = previewRevision !== undefined && previewRevision < revision;
		if (!revisionChanged && !previewIsStale) return;
		if (refreshedPreambleCatalogRevision === revision) return;
		refreshedPreambleCatalogRevision = revision;
		untrack(() => activeSelection.catalogChanged());
	});

	$effect(() => {
		const activeSelection = selection;
		const invalidationVersion = preamblesCatalog.invalidationVersion;
		if (observedPreambleInvalidationVersion === null) {
			observedPreambleInvalidationVersion = invalidationVersion;
			return;
		}
		if (invalidationVersion === observedPreambleInvalidationVersion) return;
		observedPreambleInvalidationVersion = invalidationVersion;
		if (preamblesCatalog.hasLoaded) return;
		untrack(() => activeSelection.catalogChanged());
	});
</script>

<div data-slot="new-chat-preamble-controls">
	<NewChatPreambleSummary
		preview={selection.preview}
		loading={selection.summaryLoading}
		configurable={selection.configurable}
		retryable={selection.canLoadAutomaticPreview}
		labelled={!scheduled}
		onEdit={() => {
			pickerOpen = true;
		}}
		{onClear}
		onRetry={() => void selection.refreshPreview()}
	/>

	<NewChatPreamblePicker
		open={pickerOpen}
		choice={selection.choice}
		previewLoading={selection.previewLoading}
		canLoadAutomaticPreview={selection.canLoadAutomaticPreview}
		projection={selection.preview}
		{scheduled}
		onClose={(applied) => {
			pickerOpen = false;
			onPickerSettled?.(applied);
		}}
		onApplyExplicit={(ids) => selection.setExplicit(ids)}
		onApplyDefaults={() => selection.resetToDefaults()}
		onLoadAutomaticPreview={() => selection.loadAutomaticPreview()}
		onRefreshPreview={() => selection.refreshPreview()}
	/>
</div>
