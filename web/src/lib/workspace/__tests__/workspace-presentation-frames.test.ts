import { describe, expect, it, vi } from 'vitest';
import { SurfaceFrameRegistry } from '../surface-frame-registry';
import { WorkspacePresentationFrames } from '../workspace-presentation-frames.svelte';

describe('WorkspacePresentationFrames', () => {
	it('releases versions and registrations after repeated permanent removals', async () => {
		const frames = new SurfaceFrameRegistry();
		const presentation = new WorkspacePresentationFrames({
			frames,
			files: { get: () => null },
			workflows: { draft: () => null, run: () => null },
			terminals: { prepareRendererTransfer: () => {} },
		});
		for (let index = 0; index < 100; index += 1) {
			const surfaceId = `file:${index}`;
			const retry = presentation.retry(surfaceId, 'window-main');
			frames.register(surfaceId, 'window-main', {
				element: document.createElement('div'),
				attachRetainedRenderer: () => {},
				focusPrimary: () => {},
			});
			await expect(retry).resolves.toBe(true);
			expect(presentation.version(surfaceId)).toBe(1);
			presentation.release(surfaceId);
			expect(frames.focus(surfaceId, 'window-main')).toBe(false);
		}
		expect(presentation.versions).toEqual({});
		expect(presentation.errors).toEqual({});
		frames.destroy();
	});

	it('does not recreate errors after a released renderer fails to attach', async () => {
		const frames = new SurfaceFrameRegistry();
		const presentation = new WorkspacePresentationFrames({
			frames,
			files: { get: () => null },
			workflows: { draft: () => null, run: () => null },
			terminals: { prepareRendererTransfer: () => {} },
		});
		const attachment = Promise.withResolvers<void>();
		const attach = vi.fn(() => attachment.promise);
		const retry = presentation.retry('file:1', 'window-main');
		frames.register('file:1', 'window-main', {
			element: document.createElement('div'),
			attachRetainedRenderer: attach,
			focusPrimary: () => {},
		});
		await vi.waitFor(() => expect(attach).toHaveBeenCalledOnce());
		presentation.release('file:1');
		attachment.reject(new Error('Late attachment failure'));
		await expect(retry).resolves.toBe(false);
		expect(presentation.errors).toEqual({});
		expect(presentation.versions).toEqual({});
		frames.destroy();
	});
});

describe('WorkspacePresentationFrames workflow renderers', () => {
	it('detaches workflow editor and pinned run source renderers before they leave a host', async () => {
		const { canonicalWorkspaceSnapshot } = await import('../canonical-layout');
		const { reduceWorkspaceLayout } = await import('../workspace-layout.svelte');
		const { workflowEditorSurface, workflowRunSurface } = await import('../surface-types');
		const editor = { prepareRendererTransfer: vi.fn() };
		const pinned = { prepareRendererTransfer: vi.fn() };
		const frames = new SurfaceFrameRegistry();
		const presentation = new WorkspacePresentationFrames({
			frames,
			files: { get: () => null },
			workflows: {
				draft: (draftId) => (draftId === 'draft-a' ? { editor } : null),
				run: (runId) => (runId === 'run-a' ? { sourceView: { editor: pinned } } : null),
			},
			terminals: { prepareRendererTransfer: () => {} },
		});
		const base = canonicalWorkspaceSnapshot();
		const windowId = base.desktopRoot.type === 'window' ? base.desktopRoot.id : 'window-main';
		const draft = workflowEditorSurface('draft-a');
		const run = workflowRunSurface('run-a');
		const withDraft = reduceWorkspaceLayout(base, [
			{ type: 'register-surface', surface: draft, windowId },
			{ type: 'register-surface', surface: run, windowId },
			{ type: 'activate-window-tab', windowId, surfaceId: draft.id },
		]);
		const withRun = reduceWorkspaceLayout(withDraft, [
			{ type: 'activate-window-tab', windowId, surfaceId: run.id },
		]);
		presentation.cancel(presentation.prepare(withDraft, withRun, 'desktop', 'desktop'));
		expect(editor.prepareRendererTransfer).toHaveBeenCalledTimes(1);
		presentation.cancel(presentation.prepare(withRun, withDraft, 'desktop', 'desktop'));
		expect(pinned.prepareRendererTransfer).toHaveBeenCalledTimes(1);
		frames.destroy();
	});
});
