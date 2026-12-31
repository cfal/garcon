<script lang="ts">
	import { untrack } from 'svelte';
	import { getOptionalWorkspaceShortcuts } from '$lib/context';
	import type { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
	import { registerNativeWorkspaceScrollRegion } from '$lib/workspace/workspace-scroll-region.js';
	import type { CodeEditorController } from '$lib/files/editor/code-editor-controller.svelte.js';
	import type { WorkflowSourceView } from '$lib/workflows/source/workflow-source-view.svelte.js';
	import VimNotices from '$lib/components/files/VimNotices.svelte';
	import * as m from '$lib/paraglide/messages.js';

	let {
		view,
		host,
		label,
		describedBy,
		primary = false,
		id,
		textbox = $bindable(null),
	}: {
		view: WorkflowSourceView;
		host: CompositeRendererProvider;
		label: string;
		describedBy?: string;
		primary?: boolean;
		id?: string;
		textbox?: HTMLElement | null;
	} = $props();
	let vimEscape: KeyboardEvent | undefined;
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
			textbox = null;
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
					textbox = controller.contentElement;
					textbox?.setAttribute('aria-label', label);
					if (id && textbox) textbox.id = id;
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
			const owns = editor?.vim.ownsKey(event, primary) ?? false;
			if (event.key !== 'Escape') return owns;
			const panel = event.target instanceof Element && event.target.closest('.cm-vim-panel');
			if (!(panel && owns) && (editor?.closeDialog() || editor?.closeSearch())) {
				event.preventDefault();
				event.stopImmediatePropagation();
				return true;
			}
			if (owns) vimEscape = event;
			return owns;
		});
	});

	$effect(() => {
		view.trackSettings();
		const controller = view.editor;
		untrack(() => controller?.reconfigure());
	});

	function editorShortcut(event: KeyboardEvent) {
		if (event === vimEscape) {
			event.stopImmediatePropagation();
			return;
		}
		if (event.defaultPrevented || event.isComposing) return;
		const editor = view.editor;
		if (!primary || !editor) return;

		if (shortcuts?.matchesGlobalShortcut('editor-find', event)) {
			event.preventDefault();
			editor.run('find');
		} else if (shortcuts?.matchesGlobalShortcut('editor-replace', event)) {
			event.preventDefault();
			editor.run('replace');
		}
	}
</script>

<section class="flex h-full min-h-0 flex-col overflow-hidden" aria-label={label}>
	{#if view.loadError}
		<p role="alert" class="shrink-0 border-b border-border px-3 py-2 text-xs text-destructive">
			{m.workflow_editor_load_failed({ detail: view.loadError })}
		</p>
	{/if}
	{#if primary}<VimNotices editor={view.editor} />{/if}
	<!-- svelte-ignore a11y_no_static_element_interactions -->
	<div
		onkeydown={editorShortcut}
		bind:this={container}
		data-workflow-source-editor
		class="min-h-0 flex-1 [&_.cm-editor]:h-full [&_.cm-scroller]:overflow-auto"
	></div>
</section>
