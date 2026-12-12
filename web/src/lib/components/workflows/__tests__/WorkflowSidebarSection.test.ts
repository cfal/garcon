import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { WorkflowRun, WorkflowRunsResponse } from '$shared/workflow-types';
import { MemoryIntentReceiptStorage } from '$lib/workflows/__tests__/workflow-receipt-storage.js';
import { memoryRunReceiptStorage } from '$lib/workflows/runs/workflow-run-receipts.js';
import { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import WorkflowSidebarSectionTestHost from './WorkflowSidebarSectionTestHost.svelte';

afterEach(cleanup);

function listedRun(index: number, overrides: Partial<WorkflowRun> = {}): WorkflowRun {
	return {
		runId: `run-${String(index).padStart(3, '0')}`,
		name: `Synthetic run ${index}`,
		status: 'completed',
		archived: false,
		bundleDigest: 'sha256:synthetic-review',
		journalVersion: 3,
		isDraftTest: false,
		origin: { kind: 'manual' },
		createdAt: '2026-12-11T00:00:00Z',
		updatedAt: '2026-12-11T00:00:00Z',
		...overrides,
	};
}

function mount(runs: WorkflowRun[]) {
	const never = () => new Promise<never>(() => undefined);
	const listRuns = vi.fn(async (cursor: string | undefined): Promise<WorkflowRunsResponse> => {
		const after = cursor === undefined ? -1 : runs.findIndex((run) => run.runId === cursor);
		const older = runs.filter((run, index) => index > after && !run.archived);
		const page = older.slice(0, 100);
		return { runs: page, ...(older.length > 100 ? { nextCursor: page[99].runId } : {}) };
	});
	const workflows = new WorkflowWorkspace({
		validate: never,
		simulate: never,
		loadEditorRuntime: never,
		draftStorage: { read: () => null, write: () => 'saved', remove: () => undefined, removeAll: () => undefined },
		receiptStorage: new MemoryIntentReceiptStorage(),
		runReceiptStorage: memoryRunReceiptStorage(),
		runViewStorage: { read: () => null, write: () => undefined, remove: () => undefined, removeAll: () => undefined },
		runApi: {
			getRun: never,
			getBundle: never,
			decide: never,
			addItem: never,
			addOperation: never,
			stop: never,
			retry: never,
			abandon: never,
			archive: never,
			previewBudget: never,
			extendBudget: never,
		},
		listRuns,
		editorSettings: () => ({ wordWrap: false, showLineNumbers: true, fontSize: 12 }),
	});
	workflows.setOwner('owner-a');
	const openWorkflowSurface = vi.fn(async () => undefined);
	render(WorkflowSidebarSectionTestHost, { workflows, workspace: { openWorkflowSurface } });
	return { workflows, listRuns, openWorkflowSurface };
}

async function expand(): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: 'Workflows' }));
}

describe('WorkflowSidebarSection run pages', () => {
	it('reaches and opens an active run older than the newest 100 and returns to newer runs', async () => {
		const runs = Array.from({ length: 150 }, (_, index) =>
			listedRun(index, index === 120 ? { status: 'running' } : {}),
		);
		const { workflows, openWorkflowSurface } = mount(runs);
		await expand();
		await waitFor(() => expect(document.querySelectorAll('[data-workflow-run-link]')).toHaveLength(100));
		expect(document.querySelector('[data-workflow-run-link="run-120"]')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Newer runs' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Older runs' }));
		await waitFor(() => expect(document.querySelector('[data-workflow-run-link="run-120"]')).not.toBeNull());
		expect(screen.queryByRole('button', { name: 'Older runs' })).toBeNull();
		await fireEvent.click(document.querySelector('[data-workflow-run-link="run-120"]') as HTMLElement);
		expect(workflows.run('run-120')).not.toBeNull();
		expect(openWorkflowSurface).toHaveBeenCalledWith(expect.objectContaining({ runId: 'run-120' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Newer runs' }));
		await waitFor(() => expect(document.querySelector('[data-workflow-run-link="run-000"]')).not.toBeNull());
		expect(screen.queryByRole('button', { name: 'Newer runs' })).toBeNull();
		workflows.destroy();
	});

	it('explains an emptied older page and keeps the way back to newer runs', async () => {
		const runs = Array.from({ length: 101 }, (_, index) => listedRun(index));
		const { workflows } = mount(runs);
		await expand();
		await fireEvent.click(await screen.findByRole('button', { name: 'Older runs' }));
		await waitFor(() => expect(document.querySelector('[data-workflow-run-link="run-100"]')).not.toBeNull());
		runs[100] = { ...runs[100], archived: true };
		await workflows.refreshRunList();
		await waitFor(() => expect(screen.getByText('No runs on this page.')).toBeTruthy());
		expect(screen.getByRole('button', { name: 'Newer runs' })).toBeTruthy();
		workflows.destroy();
	});
});
