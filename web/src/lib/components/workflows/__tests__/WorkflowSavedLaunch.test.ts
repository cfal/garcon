import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
	WorkflowPreviewRequest,
	WorkflowPreviewResponse,
	WorkflowRun,
	WorkflowStartRequest,
} from '$shared/workflow-types';
import type { ExecutorSnapshot } from '$shared/executors';
import { CATALOG_INSTANCE_HEADER } from '$shared/model-catalog';
import { ApiError } from '$lib/api/client.js';
import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures.js';
import { WorkflowIntentReceipt } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
import { parseStartIntent } from '$lib/workflows/launch/workflow-launch.svelte.js';
import { MemoryIntentReceiptStorage } from '$lib/workflows/__tests__/workflow-receipt-storage.js';
import WorkflowSavedLaunchTestHost from './WorkflowSavedLaunchTestHost.svelte';

const server = vi.hoisted(() => ({
	previews: [] as WorkflowPreviewRequest[],
	starts: [] as WorkflowStartRequest[],
	runs: new Map<string, string>(),
	failures: [] as unknown[],
}));

vi.mock('$lib/api/workflows.js', () => ({
	getWorkflowSidebar: async () => ({ revision: 0, runs: [], hasMoreTerminal: false }),
	previewWorkflow: async (request: WorkflowPreviewRequest): Promise<WorkflowPreviewResponse> => {
		server.previews.push(request);
		const published = 'published' in request.source ? request.source.published : null;
		const revision = published?.revision ?? 0;
		return {
			previewDigest: `sha256:preview-${revision}`,
			bundleDigest: `sha256:bundle-${revision}`,
			inputsDigest: 'sha256:inputs',
			semanticsVersion: 'garcon-workflows/3 monty-1.7.0',
			actions: [],
			controllerActions: { scope: 'workspace', capabilities: [] },
			requiresBypassConfirmation: revision === 99,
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
				origin: { kind: 'manual' },
				createdAt: '2026-12-11T00:00:00Z',
				updatedAt: '2026-12-11T00:00:00Z',
			},
		};
	},
}));

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
	server.previews.length = 0;
	server.starts.length = 0;
	server.runs.clear();
	server.failures.length = 0;
});

function receiptFor(storage = new MemoryIntentReceiptStorage()) {
	return new WorkflowIntentReceipt(storage, '["owner","published","definition-synthetic",1]', parseStartIntent);
}

function element(selector: string): HTMLElement {
	const found = document.querySelector<HTMLElement>(selector);
	if (!found) throw new Error(`missing ${selector}`);
	return found;
}

async function preview(topic = 'Synthetic topic'): Promise<void> {
	await fireEvent.input(screen.getByRole('textbox', { name: /topic/ }), { target: { value: topic } });
	await fireEvent.click(screen.getByRole('button', { name: 'Preview' }));
	await waitFor(() => expect(document.querySelector('[data-workflow-preview-summary]')).not.toBeNull());
}

async function previewAndStart(label = 'Run', topic?: string): Promise<void> {
	await preview(topic);
	const start = screen.getByRole('button', { name: label });
	await waitFor(() => expect(start).toHaveProperty('disabled', false));
	await fireEvent.click(start);
}

function folder(): HTMLInputElement {
	return screen.getByRole('textbox', { name: 'Folder' }) as HTMLInputElement;
}

describe('saved launch', () => {
	it('shows the only executor in the heading and keeps its default folder editable', async () => {
		const executors = new ExecutorsStore();
		executors.applySnapshot([localExecutor]);
		const catalog = new ModelCatalogStore();
		catalog.reconcileExecutors([localExecutor]);
		catalog.lastValidatedAt = Date.now();
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: { executors, catalog },
		});
		expect(element('[data-workflow-launch-context]').textContent?.trim()).toBe('Revision 1 · Local');
		expect(document.querySelector('[data-workflow-launch-executor]')).toBeNull();
		expect(element('[data-workflow-launch-folder]').closest('details')).toBeNull();
		expect(folder().value).toBe('/synthetic/project');
		await fireEvent.input(folder(), { target: { value: '/local/edit' } });
		expect(folder().value).toBe('/local/edit');
	});

	it('asks for a missing folder outside advanced options on the selected executor', async () => {
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(),
			project: { executorId: 'remote-shared', projectPath: '' },
		});
		expect(element('[data-workflow-launch-context]').textContent?.trim()).toBe('Revision 1');
		expect(element('[data-workflow-launch-executor]').closest('details')).toBeNull();
		expect(element('[data-workflow-launch-executor]')).toHaveProperty('value', 'remote-shared');
		expect(screen.getByRole('option', { name: 'Shared executor' })).toBeTruthy();
		expect(folder().closest('details')).toBeNull();
		expect(element('[data-workflow-launch] details')).toHaveProperty('open', false);
		expect(element('[data-workflow-start]')).toHaveProperty('disabled', true);
		await fireEvent.input(folder(), { target: { value: '/remote/work' } });
		await waitFor(() => expect(server.previews[0]?.target).toEqual({
			executorId: 'remote-shared', projectPath: '/remote/work', agentId: 'synthetic-other',
		}));
	});

	it('keeps unavailable recovered executor and agent values visible without substituting defaults', () => {
		const storage = new MemoryIntentReceiptStorage();
		const target = { executorId: 'missing-executor', projectPath: '/synthetic/recovery/', agentId: 'missing-agent' };
		const claim = receiptFor(storage).claim('["sha256:preview-1",false]', null, () => ({
			target,
			maxLaunches: 7,
			previewDigest: 'sha256:preview-1',
			confirmBypass: false,
		}));
		expect(claim.ok).toBe(true);
		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(storage), revision: 1, inputSchema: {}, onstarted: vi.fn(),
		});

		const executor = screen.getByRole('combobox', { name: 'Executor' });
		const agent = screen.getByRole('combobox', { name: 'Agent' });
		expect(executor).toHaveProperty('value', target.executorId);
		expect(agent).toHaveProperty('value', target.agentId);
		expect(within(executor).getByRole('option', { name: target.executorId })).toHaveProperty('disabled', true);
		expect(within(agent).getByRole('option', { name: target.agentId })).toHaveProperty('disabled', true);
		expect(folder().value).toBe(target.projectPath);
		expect(screen.getByRole('spinbutton', { name: 'Launch budget' })).toHaveProperty('value', '7');
		expect(screen.getByRole('button', { name: 'Run' })).toHaveProperty('disabled', true);
		expect(server.previews).toEqual([]);
	});

	it('isolates folder and agent drafts by executor and requires a new destination before preview', async () => {
		render(WorkflowSavedLaunchTestHost, { receipt: receiptFor(), revision: 1, inputSchema: {}, onstarted: vi.fn() });
		const executor = screen.getByRole('combobox', { name: 'Executor' });
		const agent = screen.getByRole('combobox', { name: 'Agent' });
		const budget = screen.getByRole('spinbutton', { name: 'Launch budget' });
		const previewButton = screen.getByRole('button', { name: 'Preview' });
		await fireEvent.input(folder(), { target: { value: '/synthetic/custom/' } });
		await fireEvent.change(executor, { target: { value: 'remote-shared' } });
		expect(agent).toHaveProperty('value', 'shell');
		expect(folder().value).toBe('');
		expect(previewButton).toHaveProperty('disabled', true);
		await fireEvent.input(folder(), { target: { value: '/remote/shared' } });
		await fireEvent.change(agent, { target: { value: 'synthetic-other' } });
		await fireEvent.change(executor, { target: { value: 'local' } });
		expect(folder().value).toBe('/synthetic/custom/');
		expect(agent).toHaveProperty('value', 'shell');
		await fireEvent.change(executor, { target: { value: 'remote-shared' } });
		expect(folder().value).toBe('/remote/shared');
		expect(agent).toHaveProperty('value', 'synthetic-other');
		await fireEvent.change(executor, { target: { value: 'remote-default' } });
		expect(agent).toHaveProperty('value', 'synthetic-default');
		expect(folder().value).toBe('');
		await fireEvent.input(folder(), { target: { value: '/other/project' } });
		await fireEvent.input(budget, { target: { value: '' } });
		expect(previewButton).toHaveProperty('disabled', false);
		await fireEvent.input(budget, { target: { value: '7' } });
		await fireEvent.click(previewButton);
		await waitFor(() => expect(server.previews).toHaveLength(1));
		expect(server.previews[0]).toMatchObject({
			target: { executorId: 'remote-default', projectPath: '/other/project', agentId: 'synthetic-default' },
			budget: { maxLaunches: 7 },
		});
	});

	it('loads only the selected ready worker catalog and ignores a reply from its retired instance', async () => {
		const executors = new ExecutorsStore();
		const catalog = new ModelCatalogStore();
		const unselectedWorker = { ...remoteExecutor, id: '33333333-3333-4333-8333-333333333333' };
		const publishInventory = (worker: ExecutorSnapshot) => {
			const snapshots = [localExecutor, worker, unselectedWorker];
			executors.applySnapshot(snapshots);
			catalog.reconcileExecutors(snapshots);
		};
		publishInventory({ ...remoteExecutor, availability: 'offline' });
		catalog.lastValidatedAt = Date.now();
		const retired = Promise.withResolvers<Response>();
		const current = Promise.withResolvers<Response>();
		const fetcher = vi.fn<typeof fetch>()
			.mockReturnValueOnce(retired.promise).mockReturnValueOnce(current.promise);
		vi.stubGlobal('fetch', fetcher);
		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(), revision: 1, inputSchema: {}, onstarted: vi.fn(),
			targetContext: { catalog, executors },
		});
		const executor = screen.getByRole('combobox', { name: 'Executor' });
		const agent = screen.getByRole('combobox', { name: 'Agent' });
		const previewButton = screen.getByRole('button', { name: 'Preview' });
		await fireEvent.change(executor, { target: { value: remoteExecutor.id } });
		expect(folder().value).toBe('');
		await fireEvent.input(folder(), { target: { value: '/worker/project' } });
		expect(fetcher).not.toHaveBeenCalled();
		expect(previewButton).toHaveProperty('disabled', true);
		await act(() => publishInventory(remoteExecutor));
		const catalogUrl = `/api/v1/models?executorId=${remoteExecutor.id}`;
		expect(fetcher.mock.calls.map(([url]) => url)).toEqual([catalogUrl]);
		const workerCatalog = catalog.forExecutor(remoteExecutor.id);
		const retiredDiscovery = workerCatalog.refreshIfStale();

		const replacement = { ...remoteExecutor, instanceId: 'synthetic-replacement' };
		await act(() => publishInventory(replacement));
		expect(fetcher.mock.calls.map(([url]) => url)).toEqual([catalogUrl, catalogUrl]);
		const agentResponse = (id: string, label: string, instanceId: string) => Response.json({
			catalog: { agents: [{
				id, label, executionPolicy: 'conversation', selectionLabel: 'Model', inputFormatByModel: {},
			}] },
		}, { headers: { [CATALOG_INSTANCE_HEADER]: instanceId } });
		const discovery = workerCatalog.refreshIfStale();
		current.resolve(agentResponse('worker-agent', 'Worker agent', replacement.instanceId));
		await act(() => discovery);
		expect(within(agent).getByRole('option', { name: 'Worker agent' })).toBeTruthy();
		expect(previewButton).toHaveProperty('disabled', true);
		await fireEvent.change(agent, { target: { value: 'worker-agent' } });
		retired.resolve(agentResponse('retired-agent', 'Retired agent', remoteExecutor.instanceId));
		await act(() => retiredDiscovery);
		expect(within(agent).queryByRole('option', { name: 'Retired agent' })).toBeNull();
		expect(executor).toHaveProperty('value', remoteExecutor.id);
		expect(agent).toHaveProperty('value', 'worker-agent');
		await fireEvent.click(previewButton);
		expect(server.previews[0]?.target).toEqual({
			executorId: remoteExecutor.id, projectPath: '/worker/project', agentId: 'worker-agent',
		});
		expect(fetcher).toHaveBeenCalledTimes(2);
	});

	it('previews and starts the exact revision and reuses its receipt after an ambiguous reply and reopen', async () => {
		server.failures.push(new ApiError(503, 'Store unavailable', 'WORKFLOW_STORE_UNAVAILABLE'));
		const receipt = receiptFor();
		const onstarted = vi.fn();
		const props = { receipt, revision: 1, inputSchema: { topic: 'text' as const }, onstarted };
		const first = render(WorkflowSavedLaunchTestHost, props);
		await previewAndStart();
		await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('may already have created a run'));
		expect(server.previews[0]).toMatchObject({
			source: { published: { definitionId: 'definition-synthetic', revision: 1 } },
			inputs: { topic: 'Synthetic topic' },
			target: { executorId: 'local', projectPath: '/synthetic/project', agentId: 'shell' },
		});
		expect(onstarted).not.toHaveBeenCalled();
		first.unmount();

		render(WorkflowSavedLaunchTestHost, props);
		expect(element('[data-workflow-start-uncertain]').dataset.workflowStartRecovery).toBe('blocked');
		await previewAndStart('Retry start');
		await waitFor(() => expect(onstarted).toHaveBeenCalledWith(expect.objectContaining({ runId: 'run-1' })));
		expect(server.starts).toHaveLength(2);
		expect(server.starts[1].requestId).toBe(server.starts[0].requestId);
		expect(server.starts[1]).toMatchObject({
			source: { published: { definitionId: 'definition-synthetic', revision: 1 } },
			previewDigest: 'sha256:preview-1',
		});
		expect(server.runs.size).toBe(1);
	});

	it('replays the original folder spelling after an ambiguous start and a reload', async () => {
		server.failures.push(new TypeError('Failed to fetch'));
		const storage = new MemoryIntentReceiptStorage();
		const onstarted = vi.fn();
		const first = render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(storage),
			revision: 1,
			inputSchema: { topic: 'text' as const },
			onstarted,
		});
		await fireEvent.input(folder(), { target: { value: '/synthetic/project/' } });
		await previewAndStart();
		await waitFor(() => expect(document.querySelector('[data-workflow-start-uncertain]')).not.toBeNull());
		first.unmount();

		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(storage),
			revision: 1,
			inputSchema: { topic: 'text' as const },
			onstarted,
		});
		expect(folder().value).toBe('/synthetic/project/');
		await fireEvent.input(folder(), { target: { value: '/synthetic/project' } });
		await preview();
		expect(element('[data-workflow-start-uncertain]').dataset.workflowStartRecovery).toBe('retry');
		await fireEvent.click(screen.getByRole('button', { name: 'Retry start' }));
		await waitFor(() => expect(onstarted).toHaveBeenCalledWith(expect.objectContaining({ runId: 'run-1' })));
		expect(server.starts[1]).toEqual(server.starts[0]);
		expect(server.starts[1].target.projectPath).toBe('/synthetic/project/');
		expect(storage.entries.size).toBe(0);
	});

	it('keeps a retry bound to the original worker even when another preview has the same digest', async () => {
		server.failures.push(new TypeError('Failed to fetch'));
		const onstarted = vi.fn();
		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(), revision: 1, inputSchema: { topic: 'text' }, onstarted,
		});
		await previewAndStart();
		await waitFor(() => expect(element('[data-workflow-start-uncertain]')).toBeTruthy());
		const executor = element('[data-workflow-launch-executor]');
		await fireEvent.change(executor, { target: { value: 'remote-shared' } });
		await fireEvent.input(folder(), { target: { value: '/synthetic/project' } });
		await preview();
		expect(element('[data-workflow-start-uncertain]').dataset.workflowStartRecovery).toBe('blocked');
		expect(element('[data-workflow-start]')).toHaveProperty('disabled', true);
		await fireEvent.change(executor, { target: { value: 'local' } });
		await previewAndStart('Retry start');
		await waitFor(() => expect(server.starts).toHaveLength(2));
		expect(server.starts[1]).toEqual(server.starts[0]);
	});

	it('blocks other inputs until the unknown start is explicitly discarded', async () => {
		server.failures.push(new ApiError(409, 'Request was reused', 'IDEMPOTENCY_CONFLICT'));
		const onstarted = vi.fn();
		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(),
			revision: 1,
			inputSchema: { topic: 'text' as const },
			onstarted,
		});
		await previewAndStart();
		await waitFor(() => expect(document.querySelector('[data-workflow-start-uncertain]')).not.toBeNull());
		await fireEvent.input(screen.getByRole('textbox', { name: /topic/ }), { target: { value: 'Other topic' } });
		await waitFor(() =>
			expect(element('[data-workflow-start-uncertain]').dataset.workflowStartRecovery).toBe('blocked'),
		);
		expect(element('[data-workflow-start]')).toHaveProperty('disabled', true);
		await fireEvent.click(element('[data-workflow-start-discard]'));
		expect(document.querySelector('[data-workflow-start-uncertain]')).toBeNull();
		await previewAndStart('Run', 'Other topic');
		await waitFor(() => expect(onstarted).toHaveBeenCalledWith(expect.objectContaining({ runId: 'run-2' })));
		expect(server.starts[1].requestId).not.toBe(server.starts[0].requestId);
	});

	it('does not send a start that this browser could not record', async () => {
		const storage = new MemoryIntentReceiptStorage();
		storage.refuseWrites = true;
		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(storage),
			revision: 1,
			inputSchema: { topic: 'text' as const },
			onstarted: vi.fn(),
		});
		await previewAndStart();
		await waitFor(() => expect(document.querySelector('[data-workflow-start-refused]')).not.toBeNull());
		expect(server.starts).toHaveLength(0);
	});

	it('refuses a stale retry after another view resolved the original and needs a fresh click to start', async () => {
		server.failures.push(new TypeError('Failed to fetch'));
		const storage = new MemoryIntentReceiptStorage();
		const onstarted = vi.fn();
		const props = () => ({
			receipt: receiptFor(storage),
			revision: 1,
			inputSchema: { topic: 'text' as const },
			onstarted,
		});
		const first = render(WorkflowSavedLaunchTestHost, props());
		await previewAndStart();
		await waitFor(() => expect(document.querySelector('[data-workflow-start-uncertain]')).not.toBeNull());
		first.unmount();

		render(WorkflowSavedLaunchTestHost, props());
		await preview();
		expect(element('[data-workflow-start-uncertain]').dataset.workflowStartRecovery).toBe('retry');
		const otherView = receiptFor(storage);
		const original = otherView.pending!;
		const resolved = otherView.claim(original.key, original.requestId, () => original.intent);
		if (!resolved.ok) throw new Error('other view could not retry');
		otherView.settle(resolved.receipt);
		expect(storage.entries.size).toBe(0);

		await fireEvent.click(screen.getByRole('button', { name: 'Retry start' }));
		await waitFor(() => expect(document.querySelector('[data-workflow-start-changed]')).not.toBeNull());
		expect(server.starts).toHaveLength(1);
		expect(onstarted).not.toHaveBeenCalled();
		expect(document.querySelector('[data-workflow-start-uncertain]')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() => expect(onstarted).toHaveBeenCalledWith(expect.objectContaining({ runId: 'run-2' })));
		expect(server.starts[1].requestId).not.toBe(server.starts[0].requestId);
	});

	it('names a JSON input that contains null and keeps Preview disabled until it is valid', async () => {
		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(),
			revision: 1,
			inputSchema: { payload: 'json' as const },
			onstarted: vi.fn(),
		});
		const payload = screen.getByRole('textbox', { name: 'payload (json)' });
		await fireEvent.input(payload, { target: { value: '{"items":[null]}' } });
		expect(element('[data-workflow-launch-input-invalid]').dataset.workflowLaunchInputInvalid).toBe('payload');
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		await fireEvent.input(payload, { target: { value: '{"items":[1]}' } });
		expect(document.querySelector('[data-workflow-launch-input-invalid]')).toBeNull();
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', false);
	});

	it('shows the frozen revision alongside the saved launch title', () => {
		render(WorkflowSavedLaunchTestHost, { receipt: receiptFor(), revision: 2, inputSchema: {}, onstarted: vi.fn() });
		expect(screen.getByRole('dialog', { name: 'Run Synthetic choice' })).toBeTruthy();
		expect(element('[data-workflow-launch-context]').dataset.workflowLaunchContext).toBe('saved');
		expect(document.querySelector('[role="dialog"]')?.textContent).toContain('Revision 2');
	});

	it('labels an earlier saved launch with explicit context and keeps the exact pinned revision', async () => {
		const onstarted = vi.fn();
		const onReceiptRequest = vi.fn();
		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(),
			revision: 2,
			inputSchema: { topic: 'text' as const },
			earlier: true,
			onstarted,
			onReceiptRequest,
		});
		expect(onReceiptRequest).toHaveBeenCalledWith('definition-synthetic', 2);
		expect(screen.getByRole('dialog', { name: 'Run an earlier save of Synthetic choice' })).toBeTruthy();
		expect(element('[data-workflow-launch-context]').dataset.workflowLaunchContext).toBe('earlier');
		expect(element('[data-workflow-launch-context]').textContent).toContain('earlier save');
		expect(element('[data-workflow-launch-context]').textContent).toContain('latest save is not changed');
		expect(screen.getByRole('button', { name: 'Start earlier save' })).toHaveProperty('disabled', true);
		await previewAndStart('Start earlier save');
		await waitFor(() => expect(onstarted).toHaveBeenCalledWith(expect.objectContaining({ runId: 'run-1' })));
		expect(server.previews[0].source).toEqual({ published: { definitionId: 'definition-synthetic', revision: 2 } });
		expect(server.starts[0].source).toEqual({ published: { definitionId: 'definition-synthetic', revision: 2 } });
	});

	it('drops the previous preview quietly while inputs change', async () => {
		render(WorkflowSavedLaunchTestHost, { receipt: receiptFor(), revision: 99, inputSchema: { topic: 'text' }, onstarted: vi.fn() });
		await preview();
		await fireEvent.input(screen.getByRole('textbox', { name: /topic/ }), { target: { value: 'Changed' } });
		expect(document.querySelector('[data-workflow-preview-summary]')).toBeNull();
		expect(document.querySelector('[data-workflow-bypass-context]')).toBeNull();
		expect(document.querySelector('[data-workflow-start-uncertain]')).toBeNull();
		expect(screen.queryByRole('alert')).toBeNull();
		expect(element('[data-workflow-start]')).toHaveProperty('disabled', true);
	});

	it('starts the pinned bypass revision without a forced limit or checkbox', async () => {
		render(WorkflowSavedLaunchTestHost, { receipt: receiptFor(), revision: 99, inputSchema: { topic: 'text' }, onstarted: vi.fn() });
		await fireEvent.input(screen.getByRole('textbox', { name: /topic/ }), { target: { value: 'Synthetic topic' } });
		const run = await screen.findByRole('button', { name: 'Run with bypass' });
		expect(screen.queryByRole('checkbox')).toBeNull();
		expect(document.querySelectorAll('[data-workflow-bypass-context]')).toHaveLength(1);
		expect(document.querySelector('[data-workflow-launch] [class*="status-warning"]')).toBeNull();
		expect(screen.getByText('Advanced options').closest('details')?.open).toBe(false);
		expect(server.starts).toHaveLength(0);
		await fireEvent.click(run);
		expect(server.starts[0]).toMatchObject({ source: { published: { revision: 99 } }, confirmBypass: true });
		expect(server.starts[0].budget).toEqual({});
	});
});
