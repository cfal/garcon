import { cleanup, render, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';

const scrollRegions = vi.hoisted(() => ({ registered: 0, released: 0 }));
vi.mock('$lib/workspace/workspace-scroll-region.js', () => ({
	registerNativeWorkspaceScrollRegion: () => {
		scrollRegions.registered += 1;
		return () => {
			scrollRegions.released += 1;
		};
	},
}));
import { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { SurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';
import { parsePersistedWorkflowDraft, type WorkflowDraftStorage } from '$lib/workflows/drafts/workflow-draft-storage.js';
import { memoryRunReceiptStorage } from '$lib/workflows/runs/workflow-run-receipts.js';
import { MemoryIntentReceiptStorage } from '$lib/workflows/__tests__/workflow-receipt-storage.js';
import { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import WorkflowEditorSurfaceTestHost from './WorkflowEditorSurfaceTestHost.svelte';

afterEach(cleanup);

function workspace(
	loadEditorRuntime: () => Promise<typeof import('$lib/workflows/source/workflow-editor-runtime.js')> = () =>
		import('$lib/workflows/source/workflow-editor-runtime.js'),
): WorkflowWorkspace {
	const drafts = new Map<string, string>();
	const storage: WorkflowDraftStorage = {
		read: (id) => parsePersistedWorkflowDraft(id, drafts.get(id) ?? null),
		write: (draft) => {
			drafts.set(draft.draftId, JSON.stringify(draft));
			return true;
		},
		remove: (id) => drafts.delete(id),
		removeAll: () => drafts.clear(),
	};
	const never = () => new Promise<never>(() => undefined);
	const result = new WorkflowWorkspace({
		validate: never,
		simulate: never,
		loadEditorRuntime,
		draftStorage: storage,
		runViewStorage: { read: () => null, write: () => undefined, remove: () => undefined, removeAll: () => undefined },
		receiptStorage: new MemoryIntentReceiptStorage(),
		runReceiptStorage: memoryRunReceiptStorage(),
		runApi: {
			getRun: never, getBundle: never, decide: never, addItem: never, addOperation: never, stop: never, retry: never,
			abandon: never, archive: never, previewBudget: never, extendBudget: never,
		},
		listRuns: never,
		editorSettings: () => ({ wordWrap: false, showLineNumbers: true, fontSize: 12 }),
	});
	result.setOwner('owner');
	return result;
}

describe('WorkflowEditorSurface', () => {
	it('inserts editable Lua at the caret and undoes it in one step', async () => {
		const workflows = workspace();
		const draft = workflows.createDraft();
		const original = draft.source.content;
		const bridge = new SurfaceFrameBridge();
		render(WorkflowEditorSurfaceTestHost, { workflows, settings: createLocalSettingsStore(), bridge, draftId: draft.id });
		await waitFor(() => expect(draft.editor?.isAttached).toBe(true));
		expect(draft.editor?.insertAtSelection('local note = "sample"\n')).toBe(true);
		expect(draft.source.content).toBe(`local note = "sample"\n${original}`);
		expect(draft.editor?.run('undo')).toBe(true);
		expect(draft.source.content).toBe(original);
		workflows.destroy();
	});

	it.each([true, false])('attaches the source editor through the frame bridge (activate first: %s)', async (activateFirst) => {
		const workflows = workspace();
		const draft = workflows.createDraft();
		const bridge = new SurfaceFrameBridge();
		if (activateFirst) await bridge.activate(false);
		const rendered = render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings: createLocalSettingsStore(),
			bridge,
			draftId: draft.id,
		});
		const detach = vi.spyOn(CompositeRendererProvider.prototype, 'detach');
		if (!activateFirst) await bridge.activate(false);
		await waitFor(() => expect(rendered.container.querySelector('.cm-content')).not.toBeNull(), { timeout: 3000 });
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(detach).not.toHaveBeenCalled();
		expect(draft.editor?.isAttached).toBe(true);
		bridge.deactivate();
		expect(detach).toHaveBeenCalledTimes(1);
		detach.mockRestore();
		expect(draft.editor?.isAttached).toBe(false);
		workflows.destroy();
	});
});

describe('WorkflowEditorSurface restored presentation', () => {
	it('attaches a visible restored editor even when the frame bridge is never activated', async () => {
		const workflows = workspace();
		const draft = workflows.createDraft();
		const bridge = new SurfaceFrameBridge();
		const rendered = render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings: createLocalSettingsStore(),
			bridge,
			draftId: draft.id,
		});
		await waitFor(() => expect(rendered.container.querySelector('.cm-content')).not.toBeNull(), {
			timeout: 3000,
		});
		expect(draft.editor?.isAttached).toBe(true);
		expect(bridge.active).toBe(true);
		expect(bridge.focusPrimary()).toBe(true);
		await waitFor(() =>
			expect(rendered.container.querySelector('.cm-editor')?.contains(document.activeElement)).toBe(true),
		);
		workflows.destroy();
	});

	it('keeps a hidden restored editor detached', async () => {
		const workflows = workspace();
		const draft = workflows.createDraft();
		const rendered = render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings: createLocalSettingsStore(),
			bridge: new SurfaceFrameBridge(),
			draftId: draft.id,
			visible: false,
		});
		await new Promise((resolve) => setTimeout(resolve, 100));
		expect(rendered.container.querySelector('.cm-content')).toBeNull();
		expect(draft.editor?.isAttached ?? false).toBe(false);
		workflows.destroy();
	});
});

describe('WorkflowEditorSurface occlusion', () => {
	it('does not attach a late editor while occluded and attaches with focus when shown again', async () => {
		const runtime = Promise.withResolvers<typeof import('$lib/workflows/source/workflow-editor-runtime.js')>();
		const workflows = workspace(() => runtime.promise);
		const draft = workflows.createDraft();
		const bridge = new SurfaceFrameBridge();
		const settings = createLocalSettingsStore();
		const rendered = render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings,
			bridge,
			draftId: draft.id,
		});
		await waitFor(() => expect(bridge.active).toBe(true));
		await rendered.rerender({ workflows, settings, bridge, draftId: draft.id, visible: false });
		expect(bridge.active).toBe(false);
		runtime.resolve(await import('$lib/workflows/source/workflow-editor-runtime.js'));
		await waitFor(() => expect(draft.editor).not.toBeNull());
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(draft.editor?.isAttached).toBe(false);
		expect(rendered.container.querySelector('.cm-editor')).toBeNull();
		await rendered.rerender({ workflows, settings, bridge, draftId: draft.id, visible: true });
		await waitFor(() => expect(draft.editor?.isAttached).toBe(true));
		expect(bridge.focusPrimary()).toBe(true);
		await waitFor(() =>
			expect(rendered.container.querySelector('.cm-editor')?.contains(document.activeElement)).toBe(true),
		);
		workflows.destroy();
	});

	it('detaches the editor and releases its scroll region exactly once when occluded', async () => {
		const workflows = workspace();
		const draft = workflows.createDraft();
		const bridge = new SurfaceFrameBridge();
		const settings = createLocalSettingsStore();
		const before = { ...scrollRegions };
		const rendered = render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings,
			bridge,
			draftId: draft.id,
		});
		await waitFor(() => expect(draft.editor?.isAttached).toBe(true));
		expect(scrollRegions.registered - before.registered).toBe(1);
		await rendered.rerender({ workflows, settings, bridge, draftId: draft.id, visible: false });
		expect(draft.editor?.isAttached).toBe(false);
		expect(scrollRegions.released - before.released).toBe(1);
		rendered.unmount();
		expect(scrollRegions.released - before.released).toBe(1);
		workflows.destroy();
	});

	it('does not reattach a late editor load after a renderer transfer', async () => {
		const runtime = Promise.withResolvers<typeof import('$lib/workflows/source/workflow-editor-runtime.js')>();
		const workflows = workspace(() => runtime.promise);
		const draft = workflows.createDraft();
		const bridge = new SurfaceFrameBridge();
		const rendered = render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings: createLocalSettingsStore(),
			bridge,
			draftId: draft.id,
		});
		await waitFor(() => expect(bridge.active).toBe(true));
		draft.view.prepareRendererTransfer();
		runtime.resolve(await import('$lib/workflows/source/workflow-editor-runtime.js'));
		await waitFor(() => expect(draft.editor).not.toBeNull());
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(draft.editor?.isAttached).toBe(false);
		rendered.unmount();
		workflows.destroy();
	});
});
