<script lang="ts">
	import { MediaQuery } from 'svelte/reactivity';
	import { MergeView, unifiedMergeView } from '@codemirror/merge';
	import { EditorState } from '@codemirror/state';
	import { EditorView, lineNumbers } from '@codemirror/view';
	import { editorFont } from '$lib/theme/editor-font.js';
	import * as m from '$lib/paraglide/messages.js';

	let { previous, current, label }: { previous: string; current: string; label?: string } = $props();
	const narrow = new MediaQuery('(max-width: 640px)');
	let host = $state<HTMLDivElement | null>(null);

	function side(doc: string, label: string) {
		return { doc, extensions: [
			editorFont('monospace', 'code-diff'),
			EditorView.theme({
				'.cm-gutters': {
					color: 'hsl(var(--muted-foreground))',
					backgroundColor: 'hsl(var(--background))',
					borderRightColor: 'hsl(var(--border))',
				},
			}),
			lineNumbers(), EditorView.lineWrapping, EditorState.readOnly.of(true), EditorView.editable.of(false),
			EditorView.contentAttributes.of({ 'aria-label': label, tabindex: '0' }),
		] };
	}

	$effect(() => {
		if (!host) return;
		const options = {
			collapseUnchanged: { margin: 3, minSize: 8 },
			diffConfig: { scanLimit: 500 },
		};
		const after = side(current, m.workflow_compare_after());
		const view = narrow.current
			? new EditorView({
					doc: current,
					parent: host,
					extensions: [
						...after.extensions,
						unifiedMergeView({ ...options, original: previous, mergeControls: false }),
					],
				})
			: new MergeView({
					...options,
					a: side(previous, m.workflow_compare_before()),
					b: after,
					parent: host,
				});
		return () => view.destroy();
	});
</script>

<div bind:this={host} class="max-h-56 min-w-0 overflow-auto rounded border border-border bg-background text-foreground [&_.cm-editor]:min-w-0"
	role="group" aria-label={label ?? m.workflow_source_diff()}></div>
