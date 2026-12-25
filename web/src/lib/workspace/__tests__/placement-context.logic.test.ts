import { describe, expect, it } from 'vitest';
import { canonicalWorkspaceSnapshot } from '../canonical-layout.js';
import { createPlacementContext } from '../placement/placement-context.js';
import { openWorkflowEditor } from '../placement/workflow-editor-placement.js';
import { workflowEditorSurface } from '../surface-types.js';
import { windowIdOfSurface } from '../window-tree.js';
import { createPlacementHarness } from './placement-test-harness.js';

describe.each([
	{ method: 'resolveWindow', fallback: 'window-files' },
	{ method: 'resolveWindowOrDefault', fallback: 'window-main' },
] as const)('$method', ({ method, fallback }) => {
	it('tries the preferred, fallback and first available windows against live reservations', () => {
		const harness = createPlacementHarness({ initial: canonicalWorkspaceSnapshot() });
		harness.publish([
			{
				type: 'open-chat-in-new-window',
				chatId: 'other',
				targetWindowId: 'window-main',
				edge: 'left',
				newWindowId: 'window-other',
				partitionId: 'partition-other',
			},
		]);
		const context = createPlacementContext({
			...harness.deps,
			layout: { ...harness.deps.layout, defaultWindowId: 'window-main' },
			lastFocusedWindowId: () => 'window-files',
		});
		const resolve = () => context[method](harness.snapshot, 'window-other');
		const reserved = harness.deps.windowReservations;
		expect(resolve()).toBe('window-other');
		expect(context[method](harness.snapshot, 'window-gone')).toBe(fallback);
		reserved.add('window-other');
		expect(resolve()).toBe(fallback);
		reserved.add(fallback);
		const last = fallback === 'window-main' ? 'window-files' : 'window-main';
		expect(resolve()).toBe(last);
		reserved.add(last);
		expect(resolve).toThrow('Workspace has no destination window');
	});
});

describe('workflow editor placement', () => {
	const editor = workflowEditorSurface('draft');

	it('promotes a phone-only editor into the requested desktop window', async () => {
		const harness = createPlacementHarness({ initial: canonicalWorkspaceSnapshot() });
		harness.publish([{ type: 'register-surface', surface: editor }]);
		expect(harness.snapshot.mobileOnlySurfaceIds).toContain(editor.id);
		await openWorkflowEditor(harness.deps, editor, 'window-files');
		expect(harness.snapshot.mobileOnlySurfaceIds).not.toContain(editor.id);
		expect(windowIdOfSurface(harness.snapshot.desktopRoot, editor.id)).toBe('window-files');
		expect(harness.deps.focusSurface).not.toHaveBeenCalled();
		expect(harness.present).toHaveBeenCalledWith(editor.id);
	});

	it('refuses a reserved editor before cancelling drag or changing presentation', async () => {
		const initial = canonicalWorkspaceSnapshot();
		const harness = createPlacementHarness({ initial });
		harness.deps.surfaceReservations.add(editor.id);
		await openWorkflowEditor(harness.deps, editor, 'window-files');
		expect(harness.snapshot).toBe(initial);
		expect(harness.deps.cancelDrag).not.toHaveBeenCalled();
		expect(harness.present).not.toHaveBeenCalled();
	});
});
