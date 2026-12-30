<script lang="ts">
	import { untrack } from 'svelte';
	import { getLocalSettings, getOptionalWorkspaceShortcuts } from '$lib/context';
	import type { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
	import { registerNativeWorkspaceScrollRegion } from '$lib/workspace/workspace-scroll-region.js';
	import type { CodeEditorController } from '$lib/files/editor/code-editor-controller.svelte.js';
	import type { WorkflowSourceView } from '$lib/workflows/source/workflow-source-view.svelte.js';
	import * as m from '$lib/paraglide/messages.js';

	const NARROW_LAYOUT_QUERY = '(width < 40rem)';

	let {
		view,
		host,
		label,
		describedBy,
		primary = false,
		wrapNarrow = false,
	}: {
		view: WorkflowSourceView;
		host: CompositeRendererProvider;
		label: string;
		describedBy?: string;
		primary?: boolean;
		wrapNarrow?: boolean;
	} = $props();
	const localSettings = getLocalSettings();
	const shortcuts = getOptionalWorkspaceShortcuts();
	let container = $state<HTMLDivElement | null>(null);

	$effect(() => {
		const element = container;
		const sourceView = view;
		const isPrimary = primary;
		if (!element) return;
		let attached: { controller: CodeEditorController; lease: number } | null = null;
		let unregisterScroll: (() => void) | null = null;
		let generation = 0;
		let disposed = false;
		const release = () => {
			unregisterScroll?.();
			unregisterScroll = null;
			if (attached) attached.controller.detach(attached.lease);
			attached = null;
		};
		const detach = () =>
			untrack(() => {
				generation += 1;
				release();
			});
		const unregister = host.register({
			primary: isPrimary,
			attach: async () => {
				const current = ++generation;
				const transfer = sourceView.transferGeneration;
				await untrack(() => sourceView.ensureEditor());
				if (
					disposed ||
					current !== generation ||
					transfer !== sourceView.transferGeneration ||
					!host.attached ||
					!element.isConnected
				) {
					return;
				}
				untrack(() => {
					release();
					const controller = sourceView.editor;
					if (!controller) return;
					attached = { controller, lease: controller.attach(element) };
					const textbox = controller.contentElement;
					textbox?.setAttribute('aria-label', label);
					if (describedBy) textbox?.setAttribute('aria-describedby', describedBy);
					const scrollElement = controller.scrollElement;
					if (scrollElement) {
						unregisterScroll = registerNativeWorkspaceScrollRegion(scrollElement, 'primary');
					}
				});
			},
			detach,
			focusPrimary: () => sourceView.editor?.focus(),
		});
		return () => {
			disposed = true;
			unregister();
			detach();
		};
	});

	$effect(() => {
		const element = container;
		if (!shortcuts || !element) return;
		return shortcuts.registerLocalShortcutOwner(element, (event) => {
			if (event.isComposing) return false;
			const editor = view.editor;
			if (event.key !== 'Escape') return editor?.vim.ownsKey(event) ?? false;
			if (editor?.closeDialog() || editor?.closeSearch()) {
				event.preventDefault();
				event.stopPropagation();
				return true;
			}
			return editor?.vim.ownsKey(event) ?? false;
		});
	});

	$effect(() => {
		localSettings.codeEditorWordWrap;
		localSettings.codeEditorLineNumbers;
		localSettings.codeEditorFontSize;
		localSettings.codeEditorVimMode;
		const controller = view.editor;
		untrack(() => controller?.reconfigure());
	});

	$effect(() => {
		if (!wrapNarrow || typeof window.matchMedia !== 'function') return;
		const query = window.matchMedia(NARROW_LAYOUT_QUERY);
		const apply = () => view.setNarrowLayout(query.matches);
		apply();
		query.addEventListener('change', apply);
		return () => {
			query.removeEventListener('change', apply);
			view.setNarrowLayout(false);
		};
	});
</script>

<section class="flex h-full min-h-0 flex-col overflow-hidden" aria-label={label}>
	{#if view.loadError}
		<p role="alert" class="shrink-0 border-b border-border px-3 py-2 text-xs text-destructive">
			{m.workflow_editor_load_failed({ detail: view.loadError })}
		</p>
	{/if}
	<div
		bind:this={container}
		data-workflow-source-editor
		class="min-h-0 flex-1 [&_.cm-editor]:h-full [&_.cm-scroller]:overflow-auto"
	></div>
</section>
