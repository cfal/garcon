import { cleanup, render, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
import * as runtime from '$lib/workflows/source/workflow-editor-runtime.js';
import { WorkflowSourceBuffer } from '$lib/workflows/source/workflow-source-buffer.svelte.js';
import {
	sourceEditorSettings,
	WorkflowSourceView,
} from '$lib/workflows/source/workflow-source-view.svelte.js';
import WorkflowSourceEditorTestHost from './WorkflowSourceEditorTestHost.svelte';

afterEach(() => {
	cleanup();
	vi.restoreAllMocks();
});

it('keeps captured text assets in their own file mode', () => {
	expect(new WorkflowSourceBuffer('helper.py', '').language).toBe('python');
	expect(new WorkflowSourceBuffer('prompt.md', '').language).toBeUndefined();
});

it('keeps wrapping and numbers independent while sharing font size and Vim', () => {
	const settings = createLocalSettingsStore();
	try {
		settings.set('textEditorWordWrap', false);
		settings.set('textEditorLineNumbers', true);
		settings.set('codeEditorWordWrap', true);
		settings.set('codeEditorLineNumbers', false);
		settings.set('codeEditorVimMode', true);
		settings.set('codeEditorFontSize', '16');
		const shared = { vimMode: true, fontSize: 16 };
		expect(sourceEditorSettings(settings)).toMatchObject({
			...shared,
			wordWrap: true,
			showLineNumbers: false,
		});
		expect(sourceEditorSettings(settings, true)).toMatchObject({
			...shared,
			wordWrap: false,
			showLineNumbers: true,
		});
	} finally {
		settings.destroy();
	}
});

const SOURCE =
	'writer = await wf.start_chat_blocking("Draft")\nworkflow(name="Synthetic", run=run)\n';

function createView(
	readOnly = false,
	markers: runtime.WorkflowEditorMarker[] = [],
	wordWrap = false,
) {
	let saves = 0;
	const buffer = new WorkflowSourceBuffer('workflow.py', SOURCE, readOnly);
	const view = new WorkflowSourceView(buffer, {
		loadEditorRuntime: async () => runtime,
		editorSettings: () => ({
			editorThemeId: 'standard-light',
			wordWrap,
			showLineNumbers: true,
			fontSize: 13,
		}),
		onSave: () => {
			saves += 1;
		},
		markers: () => markers,
	});
	return { buffer, view, saves: () => saves };
}

describe('WorkflowSourceEditor', () => {
	it('bounds replacements and places the caret after normalized text', async () => {
		const { buffer, view } = createView();
		await view.ensureEditor();
		const editor = view.editor!;
		const lease = editor.attach(document.createElement('div'));
		try {
			expect(editor.insertAtSelection('', { from: -1, to: 0 })).toBe(false);
			expect(editor.insertAtSelection('one\rtwo\r\n', { from: -1, to: SOURCE.length + 10 })).toBe(
				true,
			);
			expect(buffer.content).toBe('one\ntwo\n');
			expect(editor.selection).toEqual({ from: 8, to: 8 });
		} finally {
			editor.detach(lease);
			view.dispose();
		}
	});

	it(
		'attaches a neutral CodeMirror editor through the composite host with Python support',
		{ timeout: 20_000 },
		async () => {
			const { buffer, view } = createView();
			const host = new CompositeRendererProvider();
			const rendered = render(WorkflowSourceEditorTestHost, {
				view,
				host,
				settings: createLocalSettingsStore(),
			});
			try {
				await host.attach();
				await waitFor(() => expect(view.editor?.isAttached).toBe(true));
				await waitFor(() => expect(view.editor?.status.syntax).toBe('python'), { timeout: 8_000 });
				expect(rendered.container.querySelector('.cm-content')?.textContent).toContain(
					'start_chat_blocking',
				);
				host.detach();
				expect(view.editor?.isAttached).toBe(false);
				expect(buffer.editorState).not.toBeNull();
			} finally {
				rendered.unmount();
				view.dispose();
			}
		},
	);

	it('marks the buffer dirty when edited and keeps diagnostics as decorations without moving the caret', async () => {
		const markers: runtime.WorkflowEditorMarker[] = [];
		const { buffer, view } = createView(false, markers);
		const host = new CompositeRendererProvider();
		const rendered = render(WorkflowSourceEditorTestHost, {
			view,
			host,
			settings: createLocalSettingsStore(),
		});
		try {
			await host.attach();
			await waitFor(() => expect(view.editor?.isAttached).toBe(true));
			const before = buffer.editorState?.selection.main.head;
			markers.push({ from: 6, to: 12, kind: 'error', message: 'Synthetic problem' });
			view.syncMarkers();
			await waitFor(() =>
				expect(rendered.container.querySelector('[data-workflow-marker="error"]')).not.toBeNull(),
			);
			expect(
				rendered.container.querySelector('.cm-workflow-mark-error')?.getAttribute('title'),
			).toBe('Synthetic problem');
			expect(buffer.editorState?.selection.main.head).toBe(before);
			expect(document.activeElement).not.toBe(rendered.container.querySelector('.cm-content'));
			buffer.replaceContent(`${SOURCE}# edit`);
			expect(buffer.dirty).toBe(true);
			expect(view.editor?.currentContent()).toContain('# edit');
		} finally {
			rendered.unmount();
			view.dispose();
		}
	});

	it('refuses edits to pinned read-only sources', async () => {
		const { view } = createView(true);
		const host = new CompositeRendererProvider();
		const rendered = render(WorkflowSourceEditorTestHost, {
			view,
			host,
			settings: createLocalSettingsStore(),
		});
		try {
			await host.attach();
			await waitFor(() => expect(view.editor?.isAttached).toBe(true));
			expect(view.editor?.canRun('indent')).toBe(false);
			expect(view.editor?.run('delete-line')).toBe(false);
			expect(view.editor?.currentContent()).toBe(SOURCE);
		} finally {
			rendered.unmount();
			view.dispose();
		}
	});
});

describe('WorkflowSourceEditor attach fencing', () => {
	function deferredView() {
		const runtimeLoad = Promise.withResolvers<typeof runtime>();
		const buffer = new WorkflowSourceBuffer('workflow.py', SOURCE);
		const view = new WorkflowSourceView(buffer, {
			loadEditorRuntime: () => runtimeLoad.promise,
			editorSettings: () => ({
				editorThemeId: 'standard-light',
				wordWrap: false,
				showLineNumbers: true,
				fontSize: 13,
			}),
		});
		return { view, runtimeLoad };
	}

	it('does not attach a late editor after the host was hidden', async () => {
		const { view, runtimeLoad } = deferredView();
		const host = new CompositeRendererProvider();
		const rendered = render(WorkflowSourceEditorTestHost, {
			view,
			host,
			settings: createLocalSettingsStore(),
		});
		try {
			const attaching = host.attach();
			host.detach();
			runtimeLoad.resolve(runtime);
			await attaching;
			await waitFor(() => expect(view.editor).not.toBeNull());
			expect(view.editor?.isAttached).toBe(false);
			expect(rendered.container.querySelector('.cm-editor')).toBeNull();
		} finally {
			rendered.unmount();
			view.dispose();
		}
	});

	it('does not attach a late editor after the component unmounts', async () => {
		const { view, runtimeLoad } = deferredView();
		const host = new CompositeRendererProvider();
		const rendered = render(WorkflowSourceEditorTestHost, {
			view,
			host,
			settings: createLocalSettingsStore(),
		});
		const attaching = host.attach();
		rendered.unmount();
		runtimeLoad.resolve(runtime);
		await attaching;
		await waitFor(() => expect(view.editor).not.toBeNull());
		expect(view.editor?.isAttached).toBe(false);
		view.dispose();
	});

	it('releases the exact editor lease when hidden and reattaches when shown again', async () => {
		const { view, runtimeLoad } = deferredView();
		runtimeLoad.resolve(runtime);
		const host = new CompositeRendererProvider();
		const rendered = render(WorkflowSourceEditorTestHost, {
			view,
			host,
			settings: createLocalSettingsStore(),
		});
		try {
			await host.attach();
			await waitFor(() => expect(view.editor?.isAttached).toBe(true));
			host.detach();
			expect(view.editor?.isAttached).toBe(false);
			await host.attach();
			await waitFor(() => expect(view.editor?.isAttached).toBe(true));
			expect(rendered.container.querySelectorAll('.cm-editor')).toHaveLength(1);
		} finally {
			rendered.unmount();
			view.dispose();
		}
	});
});
