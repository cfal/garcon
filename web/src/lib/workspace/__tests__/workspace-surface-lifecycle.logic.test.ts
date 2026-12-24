import { describe, expect, it, vi } from 'vitest';
import { workflowEditorSurface, workflowRunSurface } from '../surface-types.js';
import { disposeClosedSurface, prepareSurfaceClose } from '../workspace-surface-lifecycle.js';
import type { WorkspaceWorkflows } from '../workspace-resource-ports.js';

function deps(dirtyDraftIds: readonly string[], confirmed: boolean) {
	const workflows: WorkspaceWorkflows = {
		showLibrary: () => {},
		needsCloseConfirmation: (surface) =>
			surface.type === 'workflow-editor' && dirtyDraftIds.includes(surface.draftId),
		captureDraftClose: (displayName) => ({ displayName, isCurrent: () => true }),
		disposeSurface: vi.fn(),
		reconcileRunSessions: vi.fn(),
		draft: () => null,
		run: () => null,
	};
	return {
		workflows,
		files: { destroy: vi.fn(), prepareDestructiveViews: vi.fn(), get: () => null },
		singletons: {
			tickets: vi.fn(),
			ticketsIfPresent: () => null,
			disposeSurface: vi.fn(),
			setPresentationVisible: vi.fn(),
			commitIfPresent: () => null,
			chatCanvasIfPresent: () => null,
		},
		confirmClose: vi.fn(async () => confirmed),
		clearAttachmentError: vi.fn(),
	};
}

describe('workflow surface close lifecycle', () => {
	it('asks before discarding an unpublished draft and cancels when declined', async () => {
		const declined = deps(['draft-dirty'], false);
		const preparation = await prepareSurfaceClose(declined, [workflowEditorSurface('draft-dirty')]);
		expect(declined.confirmClose).toHaveBeenCalledTimes(1);
		expect(preparation).toBeNull();
		const accepted = deps(['draft-dirty'], true);
		expect(
			await prepareSurfaceClose(accepted, [workflowEditorSurface('draft-dirty')]),
		).not.toBeNull();
	});

	it('closes clean drafts and live run viewers without a prompt', async () => {
		const clean = deps([], false);
		const preparation = prepareSurfaceClose(clean, [
			workflowEditorSurface('draft-clean'),
			workflowRunSurface('run-synthetic'),
		]);
		expect(preparation).not.toBeNull();
		expect(preparation).not.toBeInstanceOf(Promise);
		expect(clean.confirmClose).not.toHaveBeenCalled();
	});

	it('disposes workflow sessions when their surface closes', () => {
		const lifecycle = deps([], true);
		const run = workflowRunSurface('run-synthetic');
		disposeClosedSurface(lifecycle, run);
		expect(lifecycle.workflows.disposeSurface).toHaveBeenCalledWith(run);
		expect(lifecycle.clearAttachmentError).toHaveBeenCalledWith(run.id);
	});
});
