import { cleanup, render, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
import * as runtime from '$lib/workflows/source/workflow-editor-runtime.js';
import { WorkflowSourceBuffer } from '$lib/workflows/source/workflow-source-buffer.svelte.js';
import { WorkflowSourceView } from '$lib/workflows/source/workflow-source-view.svelte.js';
import WorkflowSourceEditorTestHost from './WorkflowSourceEditorTestHost.svelte';
import { stubNarrowLayout } from './workflow-narrow-layout-stub.js';

afterEach(() => {
	cleanup();
	vi.restoreAllMocks();
});

it('keeps captured text assets in their own file mode', () => {
	expect(new WorkflowSourceBuffer('helper.py', '').language).toBe('python');
	expect(new WorkflowSourceBuffer('prompt.md', '').language).toBeUndefined();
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
				expect(rendered.container.querySelector('.cm-content')?.textContent).toContain('start_chat_blocking');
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

describe('WorkflowSourceEditor narrow layout wrapping', () => {
	async function attachEditor(wrapNarrow: boolean, wordWrap = false) {
		const { view } = createView(false, [], wordWrap);
		const host = new CompositeRendererProvider();
		const rendered = render(WorkflowSourceEditorTestHost, {
			view,
			host,
			settings: createLocalSettingsStore(),
			wrapNarrow,
		});
		await host.attach();
		await waitFor(() => expect(view.editor?.isAttached).toBe(true));
		const wraps = () =>
			Boolean(
				rendered.container.querySelector('.cm-content')?.classList.contains('cm-lineWrapping'),
			);
		return {
			view,
			wraps,
			close: () => {
				rendered.unmount();
				view.dispose();
			},
		};
	}

	it('wraps lines on a narrow layout only when the editor opts in', async () => {
		stubNarrowLayout(true);
		const authoring = await attachEditor(true);
		try {
			expect(authoring.wraps()).toBe(true);
		} finally {
			authoring.close();
		}
		const pinned = await attachEditor(false);
		try {
			expect(pinned.wraps()).toBe(false);
		} finally {
			pinned.close();
		}
	});

	it('does not wrap on a wide layout unless wrapping is configured', async () => {
		stubNarrowLayout(false);
		const authoring = await attachEditor(true);
		try {
			expect(authoring.wraps()).toBe(false);
		} finally {
			authoring.close();
		}
		const configured = await attachEditor(true, true);
		try {
			expect(configured.wraps()).toBe(true);
		} finally {
			configured.close();
		}
	});

	it('follows layout changes while attached and stops listening when unmounted', async () => {
		const layout = stubNarrowLayout(false);
		const authoring = await attachEditor(true);
		try {
			expect(authoring.wraps()).toBe(false);
			expect(layout.listeners()).toBe(1);
			layout.set(true);
			await waitFor(() => expect(authoring.wraps()).toBe(true));
			layout.set(false);
			await waitFor(() => expect(authoring.wraps()).toBe(false));
		} finally {
			authoring.close();
		}
		expect(layout.listeners()).toBe(0);
	});
});
