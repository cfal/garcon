<script lang="ts">
	import { previewScriptPreamble } from '$lib/api/preambles.js';
	import * as m from '$lib/paraglide/messages.js';
	import { preambleCatalogId, type ScriptPreamblePreview } from '$shared/preambles';

	let { script, selection, disabled, onSelect }: {
		script: string;
		selection: string;
		disabled: boolean;
		onSelect: (selection: string) => void;
	} = $props();
	const group = $derived(selection.split(':')[1] ?? 'default');
	let result = $state.raw<ScriptPreamblePreview | 'error' | null>(null);

	$effect(() => {
		const controller = new AbortController();
		const { signal } = controller;
		result = null;
		void previewScriptPreamble(script, signal).then(
			(preview) => {
				if (!signal.aborted) result = preview;
			},
			() => {
				if (!signal.aborted) result = 'error';
			},
		);
		return () => controller.abort();
	});
</script>

{#if result === 'error'}
	<span role="alert">{group} · {m.preamble_selection_preview_unavailable()}</span>
{:else if !result}
	<span>{group}</span>
{:else}
	<label class="block text-xs">
		{m.preambles_script_group()}
		<select class="max-w-full rounded border bg-background p-1" {disabled}
			value={group}
			onchange={(event) => {
				const next = event.currentTarget.value;
				onSelect(preambleCatalogId(selection) + (next === 'default' ? '' : ':' + next));
			}}>
			{#if !Object.hasOwn(result.groups, group)}
				<option disabled value={group}>{group} ({m.preamble_selection_status_missing()})</option>
			{/if}
			{#each Object.keys(result.groups) as name (name)}
				<option value={name}>{name}</option>
			{/each}
		</select>
	</label>
	{#if Object.hasOwn(result.groups, group)}
		<details class="text-xs">
			<summary>{m.preambles_script_preview()}</summary>
			<pre class="whitespace-pre-wrap break-words">{result.groups[group]?.guidance}</pre>
			<code>{result.groups[group]?.signatures.join(', ')}</code>
		</details>
	{/if}
{/if}
