<script lang="ts">
	import { MergeView } from '@codemirror/merge';
	import { EditorState } from '@codemirror/state';
	import { EditorView, lineNumbers } from '@codemirror/view';
	import { editorFont } from '$lib/theme/editor-font.js';
	import * as m from '$lib/paraglide/messages.js';

	let { previous, current }: { previous: string; current: string } = $props();
	let host = $state<HTMLDivElement | null>(null);

	function side(doc: string, label: string) {
		return { doc, extensions: [
			editorFont('monospace', 'code-diff'),
			lineNumbers(), EditorState.readOnly.of(true), EditorView.editable.of(false),
			EditorView.contentAttributes.of({ 'aria-label': label, tabindex: '0' }),
		] };
	}

	$effect(() => {
		if (!host) return;
		const view = new MergeView({
			a: side(previous, m.workflow_compare_before()),
			b: side(current, m.workflow_compare_after()),
			parent: host,
			collapseUnchanged: { margin: 3, minSize: 8 },
			diffConfig: { scanLimit: 500 },
		});
		return () => view.destroy();
	});
</script>

<div bind:this={host} class="max-h-56 min-w-0 overflow-auto rounded border border-border [&_.cm-editor]:min-w-0"
	role="group" aria-label={m.workflow_source_diff()}></div>
