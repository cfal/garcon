<script lang="ts">
	import type { SearchResultSelection } from '$lib/sidebar/search/search-result-navigation-controller.js';
	let {
		onSelectResult,
		onSelectRun,
	}: {
		onSelectResult(selection: SearchResultSelection): void;
		onSelectRun(runId: string): void;
	} = $props();
</script>

<button onclick={() => onSelectResult({ chatId: 'first', target: null })}
	>First search result</button
>
<button onclick={() => onSelectResult({ chatId: 'second', target: null })}
	>Second search result</button
>
<button onclick={() => onSelectRun('run-a')}>Workflow search result</button>
