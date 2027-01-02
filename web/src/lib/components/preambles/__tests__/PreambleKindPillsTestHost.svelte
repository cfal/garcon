<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { setLocalSettings, setMinuteClock, setPreambles } from '$lib/context';
	import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
	import { MinuteClockStore } from '$lib/stores/minute-clock.svelte.js';
	import { PreamblesStore } from '$lib/preambles/preambles-store.svelte.js';
	import type { PreamblesSnapshot } from '$shared/preambles';
	import PreambleNoticeRow from '../../chat/transcript/rows/PreambleNoticeRow.svelte';
	import NewChatPreambleSummary from '../NewChatPreambleSummary.svelte';
	import PreambleRow from '../PreambleRow.svelte';

	let {
		items,
		load,
	}: { items: { id: string; title: string }[]; load: () => Promise<PreamblesSnapshot> } = $props();
	export const store = new PreamblesStore({ get: untrack(() => load) });
	setPreambles(store);
	const localSettings = createLocalSettingsStore();
	setLocalSettings(localSettings);
	const clock = new MinuteClockStore();
	setMinuteClock(clock);
	onDestroy(() => {
		clock.destroy();
		localSettings.destroy();
	});
	const noop = () => {};
</script>

{store.error}

<PreambleNoticeRow detail={{ type: 'preamble-application', preambles: items }} />
<PreambleNoticeRow detail={{ type: 'preamble-selection-changed', preambles: items }} />
{#each items as item (item.id)}
	<NewChatPreambleSummary
		preview={{ catalogRevision: 1, eligiblePreambles: [item], unavailable: [] }}
		loading={false}
		configurable={false}
		retryable={false}
		onEdit={noop}
		onRetry={noop}
	/>
{/each}
{#each store.preambles as preamble (preamble.id)}
	<PreambleRow
		{preamble}
		reorder={false}
		canMoveUp={false}
		canMoveDown={false}
		readOnly={false}
		busy={false}
		onEdit={noop}
		onOpenStorage={noop}
		onRemove={noop}
		onMove={noop}
		onEnabledChange={noop}
	/>
{/each}
