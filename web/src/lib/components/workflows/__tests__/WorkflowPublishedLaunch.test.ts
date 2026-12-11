import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
	WorkflowPreviewRequest,
	WorkflowPreviewResponse,
	WorkflowRun,
	WorkflowStartRequest,
} from '$shared/workflow-types';
import { ApiError } from '$lib/api/client.js';
import { WorkflowIntentReceipt } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
import WorkflowPublishedLaunchTestHost from './WorkflowPublishedLaunchTestHost.svelte';

const server = vi.hoisted(() => ({
	previews: [] as WorkflowPreviewRequest[],
	starts: [] as WorkflowStartRequest[],
	runs: new Map<string, string>(),
	failures: [] as unknown[],
}));

vi.mock('$lib/api/workflows.js', () => ({
	previewWorkflow: async (request: WorkflowPreviewRequest): Promise<WorkflowPreviewResponse> => {
		server.previews.push(request);
		const source = request.source as { published: { definitionId: string; revision: number } };
		return {
			previewDigest: `sha256:preview-${source.published.revision}`,
			bundleDigest: `sha256:bundle-${source.published.revision}`,
			inputsDigest: 'sha256:inputs',
			semanticsVersion: 'synthetic-1',
			actions: [],
			forkPairs: [],
			requiresBypassConfirmation: false,
			budget: request.budget,
			diagnostics: [],
		};
	},
	startWorkflow: async (request: WorkflowStartRequest): Promise<{ run: WorkflowRun }> => {
		server.starts.push(request);
		if (!server.runs.has(request.requestId)) server.runs.set(request.requestId, `run-${server.runs.size + 1}`);
		const failure = server.failures.shift();
		if (failure) throw failure;
		return {
			run: {
				runId: server.runs.get(request.requestId)!,
				name: 'Synthetic choice',
				status: 'awaiting-decision',
				archived: false,
				bundleDigest: 'sha256:bundle-1',
				journalVersion: 1,
				isDraftTest: false,
				createdAt: '2026-12-11T00:00:00Z',
				updatedAt: '2026-12-11T00:00:00Z',
			},
		};
	},
}));

afterEach(cleanup);

async function previewAndStart(): Promise<void> {
	await fireEvent.input(screen.getByRole('textbox', { name: /topic/ }), { target: { value: 'Synthetic topic' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Preview' }));
	const start = screen.getByRole('button', { name: 'Start live run' });
	await waitFor(() => expect(start).toHaveProperty('disabled', false));
	await fireEvent.click(start);
}

describe('published revision launch', () => {
	it('previews and starts the exact revision and reuses its receipt after an ambiguous reply and reopen', async () => {
		server.failures.push(new ApiError(503, 'Store unavailable', 'WORKFLOW_STORE_UNAVAILABLE'));
		const receipt = new WorkflowIntentReceipt(null);
		const onstarted = vi.fn();
		const props = { receipt, revision: 1, inputSchema: { topic: 'text' as const }, onstarted };
		const first = render(WorkflowPublishedLaunchTestHost, props);
		await previewAndStart();
		await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('may have started'));
		expect(server.previews[0]).toMatchObject({
			source: { published: { definitionId: 'definition-synthetic', revision: 1 } },
			inputs: { topic: 'Synthetic topic' },
			target: { executorId: 'local', projectPath: '/synthetic/project', agentId: 'shell' },
		});
		expect(onstarted).not.toHaveBeenCalled();
		first.unmount();

		render(WorkflowPublishedLaunchTestHost, props);
		expect(screen.getByRole('alert').textContent).toContain('may have started');
		await previewAndStart();
		await waitFor(() => expect(onstarted).toHaveBeenCalledWith(expect.objectContaining({ runId: 'run-1' })));
		expect(server.starts).toHaveLength(2);
		expect(server.starts[1].requestId).toBe(server.starts[0].requestId);
		expect(server.starts[1]).toMatchObject({
			source: { published: { definitionId: 'definition-synthetic', revision: 1 } },
			previewDigest: 'sha256:preview-1',
		});
		expect(server.runs.size).toBe(1);
	});
});
