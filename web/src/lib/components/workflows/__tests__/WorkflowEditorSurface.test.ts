import { cleanup, render, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { SurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';
import { parsePersistedWorkflowDraft, type WorkflowDraftStorage } from '$lib/workflows/drafts/workflow-draft-storage.js';
import { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import WorkflowEditorSurfaceTestHost from './WorkflowEditorSurfaceTestHost.svelte';

afterEach(cleanup);

function workspace(): WorkflowWorkspace {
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
		loadEditorRuntime: () => import('$lib/workflows/source/workflow-editor-runtime.js'),
		draftStorage: storage,
		runViewStorage: { read: () => null, write: () => undefined, remove: () => undefined, removeAll: () => undefined },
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
