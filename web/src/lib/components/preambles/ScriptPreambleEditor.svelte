<script lang="ts">
	import { onMount } from 'svelte';
	import { EditorView, keymap, lineNumbers } from '@codemirror/view';
	import { defaultKeymap, history, historyKeymap } from '@codemirror/commands';
	import { python } from '@codemirror/lang-python';
	import { defaultHighlightStyle, syntaxHighlighting } from '@codemirror/language';
	import { unifiedMergeView } from '@codemirror/merge';
	import { previewScriptPreamble } from '$lib/api/preambles.js';
	import * as m from '$lib/paraglide/messages.js';
	import type { ScriptPreamblePreview } from '$shared/preambles';
	import type { PreambleFormState } from './preamble-form-state.svelte.js';

	let { form, original }: { form: PreambleFormState; original?: string } = $props();
	let container: HTMLDivElement;
	let preview = $state.raw<ScriptPreamblePreview | null>(null);
	let pending = $state(false);
	let failure = $state('');
	const lifetime = new AbortController();

	onMount(() => {
		const editor = new EditorView({
			parent: container,
			doc: form.script,
			extensions: [
				python(), lineNumbers(), history(), syntaxHighlighting(defaultHighlightStyle),
				keymap.of([...defaultKeymap, ...historyKeymap]),
				EditorView.contentAttributes.of({ 'aria-label': m.preambles_script_python() }),
				EditorView.theme({ '&': { height: '100%' }, '.cm-scroller': { overflow: 'auto' } }),
				original === undefined ? [] : unifiedMergeView({ original, mergeControls: false }),
				EditorView.updateListener.of((update) => {
					if (!update.docChanged) return;
					form.script = update.state.doc.toString();
					failure = '';
				}),
			],
		});
		return () => {
			lifetime.abort();
			editor.destroy();
		};
	});

	async function inspect(): Promise<void> {
		const source = form.script;
		if (!source || pending) return;
		pending = true;
		failure = '';
		try {
			const result = await previewScriptPreamble(source, lifetime.signal);
			if (lifetime.signal.aborted || form.script !== source) return;
			preview = result;
			form.previewedSource = source;
			if (!form.title.trim()) form.title = result.name;
		} catch (error) {
			if (!lifetime.signal.aborted && form.script === source) {
				form.previewedSource = undefined;
				failure = error instanceof Error ? error.message : String(error);
			}
		} finally {
			pending = false;
		}
	}

	function download(): void {
		if (!form.script) return;
		const link = document.createElement('a');
		link.href = URL.createObjectURL(new Blob([form.script], { type: 'text/x-python' }));
		link.download = (form.title.trim().replace(/[^a-z0-9_-]+/giu, '-') || 'preamble') + '.py';
		link.click();
		setTimeout(() => URL.revokeObjectURL(link.href), 1000);
	}
</script>

<p class="text-sm">{m.preambles_script_warning()}</p>
{#if original !== undefined}
	<p class="text-xs text-muted-foreground">{m.preambles_script_review()}</p>
{/if}
<div class="h-72 min-w-0 overflow-hidden rounded-md border text-sm" bind:this={container}></div>
<div class="flex gap-3 text-sm">
	<button type="button" class="rounded border px-3 py-2" disabled={pending || !!form.contentError}
		onclick={() => void inspect()}>{m.preambles_script_preview()}</button>
	<button type="button" disabled={!form.script} onclick={download}>{m.preambles_script_export()}</button>
</div>
{#if form.contentError}
	<p role="alert" class="text-destructive">{form.contentError}</p>
{:else if failure}
	<p role="alert" class="text-destructive">{failure}</p>
{:else if preview && form.previewedSource === form.script}
	<section class="space-y-2 text-sm">
		<strong>{preview.name} {preview.version ?? ''}</strong>
		<p>{preview.description ?? ''}</p>
		{#each Object.entries(preview.groups) as [name, group] (name)}
			<div class="space-y-1 rounded border p-2">
				<strong>{name}</strong>
				<pre class="whitespace-pre-wrap break-words">{group.guidance}</pre>
				<pre class="whitespace-pre-wrap break-words">{group.signatures.join('\n')}</pre>
			</div>
		{/each}
	</section>
{/if}
