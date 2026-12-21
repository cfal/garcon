import { workflowSnippet } from '$lib/workflows/source/workflow-source-snippets.js';
import { cleanup, fireEvent, render, waitFor } from '@testing-library/svelte';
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
import { WORKFLOW_MAX_BUNDLE_BYTES } from '$shared/workflow-types';
import { workflowDraftStorageKey } from '$lib/utils/local-persistence.js';
import { browserWorkflowDraftStorage, parsePersistedWorkflowDraft, type WorkflowDraftStorage } from '$lib/workflows/drafts/workflow-draft-storage.js';
import { memoryRunReceiptStorage } from '$lib/workflows/runs/workflow-run-receipts.js';
import { MemoryIntentReceiptStorage } from '$lib/workflows/__tests__/workflow-receipt-storage.js';
import { validateResponse } from '$lib/workflows/__tests__/workflow-fixtures.js';
import { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import { workflowEditorSurface } from '$lib/workspace/surface-types.js';
import WorkflowEditorSurfaceTestHost from './WorkflowEditorSurfaceTestHost.svelte';

afterEach(cleanup);

function workspace(
	loadEditorRuntime: () => Promise<typeof import('$lib/workflows/source/workflow-editor-runtime.js')> = () =>
		import('$lib/workflows/source/workflow-editor-runtime.js'),
	storage?: WorkflowDraftStorage,
	overrides: Partial<ConstructorParameters<typeof WorkflowWorkspace>[0]> = {},
): WorkflowWorkspace {
	const drafts = new Map<string, string>();
	const draftStorage: WorkflowDraftStorage = storage ?? {
		read: (id) => parsePersistedWorkflowDraft(id, drafts.get(id) ?? null),
		write: (draft) => {
			drafts.set(draft.draftId, JSON.stringify(draft));
			return 'saved';
		},
		remove: (id) => drafts.delete(id),
		removeAll: () => drafts.clear(),
	};
	const never = () => new Promise<never>(() => undefined);
	const result = new WorkflowWorkspace({
		validate: never,
		simulate: never,
		loadEditorRuntime,
		draftStorage,
		runViewStorage: { read: () => null, write: () => undefined, remove: () => undefined, removeAll: () => undefined },
		receiptStorage: new MemoryIntentReceiptStorage(),
		runReceiptStorage: memoryRunReceiptStorage(),
		runApi: {
			getRun: never, getBundle: never, decide: never, addItem: never, addOperation: never, stop: never, retry: never,
			abandon: never, archive: never, previewBudget: never, extendBudget: never,
		},
		listRuns: never,
		editorSettings: () => ({ wordWrap: false, showLineNumbers: true, fontSize: 12 }),
		...overrides,
	});
	result.setOwner('owner');
	return result;
}

describe('WorkflowEditorSurface', () => {
	it('inserts editable Python at the caret and undoes it in one step', async () => {
		const workflows = workspace();
		const draft = workflows.createDraft();
		const original = draft.source.content;
		const bridge = new SurfaceFrameBridge();
		render(WorkflowEditorSurfaceTestHost, { workflows, settings: createLocalSettingsStore(), bridge, draftId: draft.id });
		await waitFor(() => expect(draft.editor?.isAttached).toBe(true), { timeout: 3000 });
		expect(draft.editor?.insertAtSelection(workflowSnippet('agent') + '\n')).toBe(true);
		expect(draft.source.content).toBe(`step = agent(name="step", prompt="Write a summary.")\n${original}`);
		expect(draft.editor?.run('undo')).toBe(true);
		expect(draft.source.content).toBe(original);
		workflows.destroy();
	});

	it('keeps the source editor keyboard save local to this device', async () => {
		const publishDefinition = vi.fn(async () => {
			throw new Error('Synthetic workspace save must not run');
		});
		const workflows = workspace(undefined, undefined, {
			validate: async (request) => validateResponse({ draftRevision: request.draftRevision }),
			publishDefinition,
		});
		const draft = workflows.createDraft();
		draft.setTitle('Synthetic draft');
		const rendered = render(WorkflowEditorSurfaceTestHost, {
			workflows,
			settings: createLocalSettingsStore(),
			bridge: new SurfaceFrameBridge(),
			draftId: draft.id,
		});
		await waitFor(() => expect(draft.editor?.isAttached).toBe(true), { timeout: 3000 });
		await waitFor(() => expect(draft.canLaunch).toBe(true));
		const persist = vi.spyOn(draft, 'persistNow');
		const saveDefinition = vi.spyOn(draft, 'saveDefinition');
		const content = rendered.container.querySelector('.cm-content');
		if (!content) throw new Error('missing editor content');
		draft.editor?.focus();
		await fireEvent.keyDown(content, { key: 's', code: 'KeyS', keyCode: 83, ctrlKey: true });
		await waitFor(() => expect(persist).toHaveBeenCalled());
		expect(saveDefinition).not.toHaveBeenCalled();
		expect(publishDefinition).not.toHaveBeenCalled();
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

describe('workflow draft browser storage', () => {
	afterEach(() => localStorage.clear());

	it('isolates Python draft reads, writes and cleanup from previously stored drafts', () => {
		const storage = browserWorkflowDraftStorage;
		const workflows = workspace(undefined, storage);
		const draft = workflows.createDraft();
		workflows.persistAll();
		const saved = storage.read(draft.id);
		if (!saved) throw new Error('Expected a saved draft');
		workflows.destroy();
		const priorKey = 'workflow_draft_v1_' + draft.id;
		const priorValue = JSON.stringify({ ...saved, title: 'Previous draft' });
		storage.remove(draft.id);
		localStorage.setItem(priorKey, priorValue);
		expect(storage.listIds?.()).toEqual([]);
		expect(storage.read(draft.id)).toBeNull();
		expect(storage.write(saved, null)).toBe('saved');
		expect(storage.read(draft.id)).toEqual(saved);
		expect(localStorage.getItem(priorKey)).toBe(priorValue);
		storage.removeAll();
		expect(storage.read(draft.id)).toBeNull();
		expect(localStorage.getItem(priorKey)).toBe(priorValue);
	});

	it('does not write from a stale unedited tab on close', () => {
		const first = workspace(undefined, browserWorkflowDraftStorage);
		const second = workspace(undefined, browserWorkflowDraftStorage);
		const draft = first.createDraft();
		const surface = workflowEditorSurface(draft.id);
		second.restoreSurfaces([surface]);
		expect(second.draft(draft.id)?.source.content).toBe(draft.source.content);
		draft.source.replaceContent('latest = True');
		first.persistAll();
		const key = workflowDraftStorageKey(draft.id);
		const latest = localStorage.getItem(key);
		const write = vi.spyOn(Storage.prototype, 'setItem');
		try {
			expect(second.needsCloseConfirmation(surface)).toBe(false);
			second.disposeSurface(surface);
			expect(write).not.toHaveBeenCalled();
		} finally {
			write.mockRestore();
		}
		expect(localStorage.getItem(key)).toBe(latest);
		expect(browserWorkflowDraftStorage.read(draft.id)?.content).toBe('latest = True');
		first.destroy();
		second.destroy();
	});

	it('keeps conflicting edits in both tabs and permits an explicit independent copy', () => {
		const first = workspace(undefined, browserWorkflowDraftStorage);
		const second = workspace(undefined, browserWorkflowDraftStorage);
		const draft = first.createDraft();
		const surface = workflowEditorSurface(draft.id);
		const stale = second.openDraft(draft.id)!;
		draft.scenario.setInput('topic', 'first tab');
		first.persistAll();
		stale.source.replaceContent('other = True');
		expect(second.needsCloseConfirmation(surface)).toBe(true);
		expect(stale.persistResult).toBe('conflict');
		expect(stale.source.content).toBe('other = True');
		const copy = second.duplicateDraft(draft.id)!;
		expect(browserWorkflowDraftStorage.read(copy.id)?.content).toBe(stale.source.content);
		second.disposeSurface(surface);
		expect(browserWorkflowDraftStorage.read(draft.id)?.scenario.inputs.topic).toBe('first tab');
		expect(browserWorkflowDraftStorage.read(draft.id)?.content).toBe(draft.source.content);
		first.destroy();
		second.destroy();
	});

	it('preserves the last restorable draft and asks before closing a MAX+1 edit', () => {
		const workflows = workspace(undefined, browserWorkflowDraftStorage);
		const draft = workflows.createDraft();
		const latest = 'x'.repeat(WORKFLOW_MAX_BUNDLE_BYTES);
		draft.source.replaceContent(latest);
		workflows.persistAll();
		expect(draft.persistFailed).toBe(false);
		expect(browserWorkflowDraftStorage.read(draft.id)?.content.length).toBe(WORKFLOW_MAX_BUNDLE_BYTES);
		draft.source.replaceContent(`${latest}x`);
		const surface = workflowEditorSurface(draft.id);
		expect(workflows.needsCloseConfirmation(surface)).toBe(true);
		expect(draft.persistResult).toBe('failed');
		workflows.disposeSurface(surface);
		expect(browserWorkflowDraftStorage.read(draft.id)?.content).toBe(latest);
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
