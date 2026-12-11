import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it } from 'vitest';
import { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
import { WORKFLOW_REVIEW_STARTER } from '$lib/workflows/simulation/workflow-presets.js';
import { validateResponse } from '$lib/workflows/__tests__/workflow-fixtures.js';
import WorkflowEditorToolbarTestHost from './WorkflowEditorToolbarTestHost.svelte';

afterEach(cleanup);

function session(write: () => boolean = () => true) {
	const never = () => new Promise<never>(() => undefined);
	return new WorkflowDraftSession(
		{
			version: 1,
			draftId: 'draft-toolbar',
			ownerKey: 'owner',
			title: '',
			entry: 'workflow.lua',
			helpers: {},
			content: WORKFLOW_REVIEW_STARTER,
			baseline: WORKFLOW_REVIEW_STARTER,
			scenario: { presetId: null, inputs: { topic: 'Synthetic' }, fixtures: [] },
			trace: { view: 'graph', selectedId: null, camera: null },
			pane: 'source',
			sourceRatio: 0.5,
			published: null,
			manifest: null,
		},
		{
			validate: async (request) => validateResponse({ draftRevision: request.draftRevision }),
			simulate: never,
			storage: { read: () => null, write, remove: () => undefined, removeAll: () => undefined },
			editorSettings: () => ({
				editorThemeId: 'standard-light',
				wordWrap: false,
				showLineNumbers: true,
				fontSize: 12,
			}),
			loadEditorRuntime: never,
			validationDelayMs: 0,
			persistDelayMs: 0,
		},
	);
}

describe('WorkflowEditorToolbar', () => {
	it('closes an open dialog when the surface is hidden and does not reopen it on return', async () => {
		const draft = session();
		const rendered = render(WorkflowEditorToolbarTestHost, { session: draft, visible: true });
		await waitFor(() => expect(draft.canLaunch).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Publish' }));
		expect(await screen.findByRole('dialog', { name: 'Publish workflow' })).toBeTruthy();
		await rendered.rerender({ session: draft, visible: false });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await rendered.rerender({ session: draft, visible: true });
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(screen.queryByRole('dialog')).toBeNull();
		draft.dispose();
	});

	it('surfaces a draft that could not be saved in this browser', async () => {
		const draft = session(() => false);
		render(WorkflowEditorToolbarTestHost, { session: draft, visible: true });
		draft.persistNow();
		expect((await screen.findByRole('alert')).textContent).toContain('could not be saved');
		draft.dispose();
	});
});
