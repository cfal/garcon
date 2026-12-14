import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { WorkflowDefinition } from '$shared/workflow-types';
import type { WorkflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import WorkflowDefinitionsDialog from '../WorkflowDefinitionsDialog.svelte';

afterEach(cleanup);

const revision = (number: number): WorkflowDefinition => ({
	definitionId: 'definition-synthetic',
	name: 'Synthetic choice',
	revision: number,
	bundleDigest: `sha256:synthetic-${number}`,
});

function api(): WorkflowDefinitionApi {
	return {
		list: async () => ({ definitions: [revision(2)] }),
		detail: async () => ({ definition: revision(2), revisions: [revision(2), revision(1)] }),
		bundle: async (digest) => ({
			bundleDigest: digest,
			bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: { 'main.py': `# ${digest}` } },
		}),
		validate: async () => ({
			draftRevision: 0,
			bundleDigest: 'sha256:any',
			program: { name: 'Synthetic choice', inputs: { topic: 'text' }, actions: [] },
			diagnostics: [],
		}),
	};
}

describe('WorkflowDefinitionsDialog', () => {
	it('selects an exact revision for recurring consent without invoking ordinary Start', async () => {
		const onstart = vi.fn();
		const onconfigureschedule = vi.fn();
		render(WorkflowDefinitionsDialog, {
			api: api(), initialDefinitionId: 'definition-synthetic', onstart, onconfigureschedule,
			onopendraft: vi.fn(), onclose: vi.fn(),
		});
		const schedule = await screen.findByRole('button', { name: 'Schedule revision' });
		expect(schedule).toHaveProperty('disabled', true);
		await fireEvent.click(await screen.findByRole('radio', { name: /Revision 1/ }));
		await waitFor(() => expect(schedule).toHaveProperty('disabled', false));
		await fireEvent.click(schedule);
		expect(onconfigureschedule).toHaveBeenCalledWith(expect.objectContaining({ revision: revision(1) }));
		expect(onstart).not.toHaveBeenCalled();
	});

	it('compares pinned revision bytes without changing the launch selection', async () => {
		const onstart = vi.fn();
		render(WorkflowDefinitionsDialog, {
			api: api(), initialDefinitionId: 'definition-synthetic', onstart,
			onopendraft: () => undefined, onclose: () => undefined,
		});
		await fireEvent.click(await screen.findByRole('radio', { name: /Revision 2/ }));
		await fireEvent.change(await screen.findByRole('combobox', { name: 'Compare with revision' }), { target: { value: '1' } });
		await waitFor(() => {
			expect(screen.getByLabelText('Previous').textContent).toContain('sha256:synthetic-1');
			expect(screen.getByLabelText('Current').textContent).toContain('sha256:synthetic-2');
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Start revision 2' }));
		expect(onstart).toHaveBeenCalledWith(expect.objectContaining({ revision: revision(2) }));
	});

	it('starts or opens exactly the selected published revision through distinct commands', async () => {
		const onstart = vi.fn();
		const onopendraft = vi.fn();
		render(WorkflowDefinitionsDialog, { api: api(), onstart, onopendraft, onclose: () => undefined });
		const start = await screen.findByRole('button', { name: 'Start revision' });
		expect(start).toHaveProperty('disabled', true);
		await fireEvent.click(await screen.findByRole('button', { name: /Synthetic choice/ }));
		await fireEvent.click(await screen.findByRole('radio', { name: /Revision 1/ }));
		const startOne = await screen.findByRole('button', { name: 'Start revision 1' });
		await waitFor(() => expect(startOne).toHaveProperty('disabled', false));
		await fireEvent.click(startOne);
		expect(onstart).toHaveBeenCalledWith(
			expect.objectContaining({
				revision: revision(1),
				bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: { 'main.py': '# sha256:synthetic-1' } },
				program: expect.objectContaining({ inputs: { topic: 'text' } }),
			}),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Open as draft' }));
		expect(onopendraft).toHaveBeenCalledWith(expect.objectContaining({ revision: revision(1) }));
		await fireEvent.click(screen.getByRole('radio', { name: /Revision 2/ }));
		await waitFor(() => expect(screen.getByRole('button', { name: 'Start revision 2' })).toBeTruthy());
	});
});
