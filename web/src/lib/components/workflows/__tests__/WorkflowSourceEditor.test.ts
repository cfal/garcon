import { cleanup, render, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, onTestFinished } from 'vitest';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
import * as runtime from '$lib/workflows/source/workflow-editor-runtime.js';
import { WorkflowSourceBuffer } from '$lib/workflows/source/workflow-source-buffer.svelte.js';
import { sourceEditorSettings } from '$lib/files/editor/preference-definitions.js';
import { WorkflowSourceView } from '$lib/workflows/source/workflow-source-view.svelte.js';
import WorkflowSourceEditor from '../WorkflowSourceEditor.svelte';

afterEach(cleanup);

it('keeps captured text assets in their own file mode', () => {
	expect(new WorkflowSourceBuffer('helper.py', '').language).toBe('python');
	expect(new WorkflowSourceBuffer('prompt.md', '').language).toBeUndefined();
});

it('keeps wrapping and numbers independent while sharing font size and Vim', () => {
	const settings = createLocalSettingsStore();
	onTestFinished(() => settings.destroy());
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
});

const SOURCE =
	'writer = await wf.start_chat_blocking("Draft")\nworkflow(name="Synthetic", run=run)\n';

function renderSource(readOnly = false, loadEditorRuntime = async () => runtime) {
	const markers: runtime.WorkflowEditorMarker[] = [];
	const buffer = new WorkflowSourceBuffer('workflow.py', SOURCE, readOnly);
	const view = new WorkflowSourceView(buffer, {
		loadEditorRuntime,
		editorSettings: () => ({
			editorThemeId: 'standard-light',
			wordWrap: false,
			showLineNumbers: true,
			fontSize: 13,
		}),
		markers: () => markers,
	});
	onTestFinished(() => view.dispose());
	const host = new CompositeRendererProvider();
	const { container, unmount } = render(WorkflowSourceEditor, {
		view,
		host,
		label: 'Synthetic source',
		primary: true,
	});
	return { view, buffer, host, markers, container, unmount };
}

describe('WorkflowSourceEditor', () => {
	it('bounds replacements and places the caret after normalized text', async () => {
		const { buffer, view, host } = renderSource();
		await host.attach();
		const editor = view.editor!;
		expect(editor.insertAtSelection('', { from: -1, to: 0 })).toBe(false);
		expect(editor.insertAtSelection('one\rtwo\r\n', { from: -1, to: SOURCE.length + 10 })).toBe(
			true,
		);
		expect(buffer.content).toBe('one\ntwo\n');
		expect(editor.selection).toEqual({ from: 8, to: 8 });
	});

	it(
		'attaches a neutral CodeMirror editor through the composite host with Python support',
		{ timeout: 20_000 },
		async () => {
			const { buffer, view, host, container } = renderSource();
			await host.attach();
			expect(view.editor?.isAttached).toBe(true);
			await waitFor(() => expect(view.editor?.status.syntax).toBe('python'), { timeout: 8_000 });
			expect(container.querySelector('.cm-content')?.textContent).toContain('start_chat_blocking');
			host.detach();
			expect(view.editor?.isAttached).toBe(false);
			expect(buffer.editorState).not.toBeNull();
		},
	);

	it('marks the buffer dirty when edited and keeps diagnostics as decorations without moving the caret', async () => {
		const { buffer, view, host, container, markers } = renderSource();
		await host.attach();
		expect(view.editor?.isAttached).toBe(true);
		const before = buffer.editorState?.selection.main.head;
		markers.push({ from: 6, to: 12, kind: 'error', message: 'Synthetic problem' });
		view.syncMarkers();
		await waitFor(() =>
			expect(container.querySelector('[data-workflow-marker="error"]')).not.toBeNull(),
		);
		expect(container.querySelector('.cm-workflow-mark-error')?.getAttribute('title')).toBe(
			'Synthetic problem',
		);
		expect(buffer.editorState?.selection.main.head).toBe(before);
		expect(document.activeElement).not.toBe(container.querySelector('.cm-content'));
		buffer.replaceContent(`${SOURCE}# edit`);
		expect(buffer.dirty).toBe(true);
		expect(view.editor?.currentContent()).toContain('# edit');
	});

	it('refuses edits to pinned read-only sources', async () => {
		const { view, host } = renderSource(true);
		await host.attach();
		expect(view.editor?.isAttached).toBe(true);
		expect(view.editor?.canRun('indent')).toBe(false);
		expect(view.editor?.run('delete-line')).toBe(false);
		expect(view.editor?.currentContent()).toBe(SOURCE);
	});
});

describe('WorkflowSourceEditor attach fencing', () => {
	function deferredView() {
		const runtimeLoad = Promise.withResolvers<typeof runtime>();
		return { ...renderSource(false, () => runtimeLoad.promise), runtimeLoad };
	}

	it('does not attach a late editor after the host was hidden', async () => {
		const { view, host, runtimeLoad, container } = deferredView();
		const attaching = host.attach();
		host.detach();
		runtimeLoad.resolve(runtime);
		await attaching;
		expect(view.editor).not.toBeNull();
		expect(view.editor?.isAttached).toBe(false);
		expect(container.querySelector('.cm-editor')).toBeNull();
	});

	it('does not attach a late editor after the component unmounts', async () => {
		const { view, host, runtimeLoad, unmount } = deferredView();
		const attaching = host.attach();
		unmount();
		runtimeLoad.resolve(runtime);
		await attaching;
		expect(view.editor).not.toBeNull();
		expect(view.editor?.isAttached).toBe(false);
	});

	it('releases the exact editor lease when hidden and reattaches when shown again', async () => {
		const { view, host, runtimeLoad, container } = deferredView();
		runtimeLoad.resolve(runtime);
		await host.attach();
		expect(view.editor?.isAttached).toBe(true);
		host.detach();
		expect(view.editor?.isAttached).toBe(false);
		await host.attach();
		expect(view.editor?.isAttached).toBe(true);
		expect(container.querySelectorAll('.cm-editor')).toHaveLength(1);
	});
});
