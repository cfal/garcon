import { describe, expect, it, vi } from 'vitest';
import { workflowWorkspaceHarness } from './workflow-workspace-harness.js';

describe('WorkflowWorkspace invalidation', () => {
	it('marks save heads stale without resetting drafts or owner state', () => {
		const { workspace } = workflowWorkspaceHarness();
		workspace.setOwner('owner-a');
		const draft = workspace.createDraft();
		draft.source.replaceContent('workflow(name="Kept draft", run=run)');
		const ownerEpoch = workspace.ownerEpoch;
		const saveEpoch = workspace.saveEpoch;
		const invalidateHeads = vi.spyOn(workspace.saveHeads, 'invalidate');
		const markStale = vi.spyOn(workspace.saveHeads, 'markStale');

		workspace.invalidate();
		workspace.invalidate();

		expect(workspace.draft(draft.id)).toBe(draft);
		expect(draft.source.content).toBe('workflow(name="Kept draft", run=run)');
		expect(workspace.ownerEpoch).toBe(ownerEpoch);
		expect(workspace.saveEpoch).toBe(saveEpoch);
		expect(invalidateHeads).not.toHaveBeenCalled();
		expect(markStale).toHaveBeenCalledTimes(2);
		workspace.destroy();
	});
});
