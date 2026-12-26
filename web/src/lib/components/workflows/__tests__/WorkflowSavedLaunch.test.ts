import { nativeCatalogAgent } from '../../../../test/model-catalog';
import * as files from '$lib/api/files';
import { createRemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
import { makeRemoteSettingsSnapshot } from '$lib/stores/__tests__/remote-settings-snapshot-fixture.js';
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

vi.mock('$lib/api/files', () => ({ browseDirectory: vi.fn(), createDirectory: vi.fn() }));

const server = vi.hoisted(() => ({
	previews: [] as WorkflowPreviewRequest[],
	holdPreview: vi.fn<(signal: AbortSignal) => Promise<void> | undefined>(),
	previewDigest: undefined as string | undefined,
	bypass: false,
	starts: [] as WorkflowStartRequest[],
	holdStart: vi.fn<() => Promise<void> | undefined>(),
	runs: new Map<string, string>(),
	failures: [] as unknown[],
}));

vi.mock('$lib/api/workflows.js', () => ({
	previewWorkflow: async (request: WorkflowPreviewRequest, signal: AbortSignal): Promise<WorkflowPreviewResponse> => {
		server.previews.push(request);
		const pending = server.holdPreview(signal);
		if (pending) await pending;
		const published = 'published' in request.source ? request.source.published : null;
		const revision = published?.revision ?? 0;
		return {
			previewDigest: server.previewDigest ?? `sha256:preview-${revision}`,
			bundleDigest: `sha256:bundle-${revision}`,
			inputsDigest: 'sha256:inputs',
			semanticsVersion: 'garcon-workflows/5 monty-1.7.0',
			actions: [],
			controllerActions: { scope: 'workspace', capabilities: [] },
			requiresBypassConfirmation: server.bypass || revision === 99,
			budget: request.budget,
			diagnostics: [],
		};
	},
	startWorkflow: async (request: WorkflowStartRequest): Promise<{ run: WorkflowRun }> => {
		server.starts.push(request);
		const pending = server.holdStart();
		if (pending) await pending;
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
				isUnsaved: false,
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
	server.holdPreview.mockReset();
	server.previewDigest = undefined;
	server.bypass = false;
	server.holdStart.mockReset();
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
	return screen.getByRole('textbox', { name: 'Project Path' }) as HTMLInputElement;
}

const CHANGED_PREVIEW = 'The launch settings changed since they were previewed. Review the new preview.';

function changedPreview(): ApiError {
	return new ApiError(409, CHANGED_PREVIEW, 'WORKFLOW_PREVIEW_CHANGED');
}

async function refuseNextStart(bypass: boolean, replacement: Promise<void>): Promise<number> {
	server.previewDigest = 'sha256:preview-moved';
	server.bypass = bypass;
	server.failures.push(changedPreview());
	server.holdPreview.mockReturnValueOnce(replacement);
	const previews = server.previews.length;
	const start = element('[data-workflow-start]');
	await waitFor(() => expect(start).toHaveProperty('disabled', false));
	await fireEvent.click(start);
	return previews;
}

describe('saved launch', () => {
	function modelTarget() {
		const executors = new ExecutorsStore();
		executors.applySnapshot([localExecutor]);
		const catalog = new ModelCatalogStore();
		catalog.reconcileExecutors([localExecutor]);
		catalog.agentModels = {
			claude: [{ value: 'opus', label: 'Opus' }],
			codex: [{ value: 'gpt-5.5', label: 'GPT-5.5' }],
		};
		catalog.agentMetadata = {
			claude: { ...nativeCatalogAgent('claude', catalog.agentModels.claude), label: 'Claude' },
			codex: { ...nativeCatalogAgent('codex', catalog.agentModels.codex), label: 'Codex', supportedThinkingModes: ['none', 'high'] },
		};
		catalog.lastValidatedAt = Date.now();
		return { executors, catalog };
	}

	it.each(['unchanged', 'executor', 'input'])('preserves a pending preview only for equivalent requests after an executor refresh (%s)', async (change) => {
		const targetContext = modelTarget();
		const pending = Promise.withResolvers<void>();
		server.holdPreview.mockReturnValueOnce(pending.promise);
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext,
			inputSchema: { topic: 'text' },
			actions: [{ id: 'review', kind: 'agent', choices: [], signals: {}, settings: { agentId: 'codex', inheritsProject: true } }],
		});
		expect(screen.getByRole('link', { name: '1000000000000001' }).getAttribute('href')).toContain('/chat/1000000000000001');
		await fireEvent.click(screen.getByText('Workflow source'));
		expect(screen.getByText('return {}')).toBeTruthy();
		await fireEvent.click(screen.getByText('Run defaults'));
		const topic = screen.getByRole('textbox', { name: /topic/ });
		await fireEvent.input(topic, { target: { value: 'Original' } });
		await fireEvent.click(element('[data-workflow-preview]'));
		expect(server.previews).toHaveLength(1);
		const [signal] = server.holdPreview.mock.calls[0];
		await act(() => targetContext.executors.applySnapshot([localExecutor, remoteExecutor]));
		const executor = element('[data-workflow-launch-executor]');
		expect(executor).toHaveProperty('value', 'local');
		expect(signal.aborted).toBe(false);

		if (change === 'executor') {
			await fireEvent.change(executor, { target: { value: remoteExecutor.id } });
			expect(executor).toHaveProperty('value', remoteExecutor.id);
		} else if (change === 'input') {
			await fireEvent.input(topic, { target: { value: 'Changed' } });
		}
		expect(signal.aborted).toBe(change !== 'unchanged');
		await act(async () => {
			pending.resolve();
			await pending.promise;
		});
		expect(server.previews).toHaveLength(1);
		expect(element('[data-workflow-start]')).toHaveProperty('disabled', change !== 'unchanged');
		expect(document.querySelector('[data-workflow-preview-summary]') !== null).toBe(change === 'unchanged');
	});

	const codex = { kind: 'model', executorId: 'local', agentId: 'codex', model: 'gpt-5.5', thinkingMode: 'none', apiProviderId: null, modelEndpointId: null } as const;
	const claude = { ...codex, agentId: 'claude', model: 'opus', thinkingMode: null };

	it('submits one shared role prefill as ordinary input and invalidates approval when cleared', async () => {
		const reviewer = { ...codex, thinkingMode: 'high' } as const;
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: modelTarget(),
			inputSchema: { reviewer: 'model' }, runDefaults: { inputDefaults: { reviewer } },
			actions: [
				{ id: 'first', kind: 'agent', settings: { dynamicModel: true, }, choices: [], signals: {} },
				{ id: 'second', kind: 'agent', settings: { dynamicModel: true,  agentId: 'codex' }, choices: [], signals: {} },
			],
		});
		expect(document.querySelectorAll('[data-workflow-model-input]')).toHaveLength(1);
		expect(document.querySelector('[data-workflow-launch-model]')).toBeNull();
		const run = element('[data-workflow-start]');
		await waitFor(() => expect(run).toHaveProperty('disabled', false));
		expect(server.previews[0].inputs).toEqual({ reviewer });
		await fireEvent.click(run);
		await waitFor(() => expect(server.starts[0].inputs).toEqual({ reviewer }));
		await fireEvent.click(screen.getByRole('button', { name: 'Clear' }));
		expect(run).toHaveProperty('disabled', true);
		expect(element('[data-workflow-preview]')).toHaveProperty('disabled', true);
		expect(document.querySelector('[data-workflow-preview-summary]')).toBeNull();
	});

	it('prefills Run again from previous inputs ahead of defaults and omits undeclared fields', async () => {
		const reviewer = codex;
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: modelTarget(),
			inputSchema: { reviewer: 'model', task: 'text' },
			runDefaults: { inputDefaults: { reviewer: claude } },
			previousInputs: { reviewer, task: 'Check this', removed: true },
		});
		expect(screen.getByRole('textbox', { name: /task/ })).toHaveProperty('value', 'Check this');
		await waitFor(() => expect(server.previews[0]?.inputs).toEqual({ reviewer, task: 'Check this' }));
	});

	it('revalidates the original remote Run again target and budget before allowing a new start', async () => {
		const { executors, catalog } = offlineWorkerTarget();
		const executorId = remoteExecutor.id;
		const projectPath = '/worker/previous';
		const previousTarget = {
			executorId, projectPath, agentId: 'codex',
			projectSpec: { kind: 'project', executorId, projectPath },
			modelSpec: { ...codex, executorId, model: 'worker-model', thinkingMode: null },
		} as const;
		const previousBudget = { maxLaunches: 4 };
		const discovery = Promise.withResolvers<Response>();
		vi.stubGlobal('fetch', vi.fn().mockReturnValue(discovery.promise));
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: { executors, catalog },
			project: { executorId: 'local', projectPath: '/other/workspace' },
			runDefaults: {
				modelSpec: claude,
				projectSpec: { kind: 'project', executorId: 'local', projectPath: '/saved' },
			},
			actions: [{
				id: 'review', kind: 'agent', choices: [], signals: {},
				settings: { inheritsProject: true, inheritsModel: true, agentId: 'claude' },
			}],
			previousTarget, previousBudget,
		});
		const run = element('[data-workflow-start]');
		expect(element('[data-workflow-launch-executor]')).toHaveProperty('value', executorId);
		expect(folder().value).toBe(projectPath);
		expect(screen.getByRole('spinbutton', { name: 'Launch budget' })).toHaveProperty('value', '4');
		const model = within(screen.getByRole('group', { name: 'Default model for this run' }));
		expect(model.getByRole('combobox')).toHaveProperty('value', executorId);
		expect(model.getByRole('button', { name: /worker-model/ })).toHaveProperty('disabled', true);
		expect(element('[data-workflow-preview]')).toHaveProperty('disabled', true);
		expect(server.previews).toEqual([]);

		const inventory = [localExecutor, remoteExecutor];
		await act(() => {
			executors.applySnapshot(inventory);
			catalog.reconcileExecutors(inventory);
		});
		expect(run).toHaveProperty('disabled', true);
		discovery.resolve(Response.json({
			catalog: { agents: [nativeCatalogAgent('codex', [{ value: 'worker-model', label: 'Worker model' }])] },
		}, { headers: { [CATALOG_INSTANCE_HEADER]: remoteExecutor.instanceId } }));
		await waitFor(() => expect(run).toHaveProperty('disabled', false));
		expect(server.previews.at(-1)).toMatchObject({ target: previousTarget, budget: previousBudget });
		expect(server.starts).toEqual([]);
		await fireEvent.click(run);
		expect(server.starts[0].target).toEqual(previousTarget);
		expect(server.starts[0].budget).toEqual(previousBudget);
	});

	it('keeps a missing executor visible and blocks the stale model', () => {
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: modelTarget(),
			inputSchema: { reviewer: 'model' },
			previousInputs: { reviewer: { ...claude, executorId: 'missing' } },
		});
		expect(screen.getByRole('option', {name: 'missing'})).toHaveProperty('disabled', true);
		expect(element('[data-workflow-preview]')).toHaveProperty('disabled', true);
	});

	it('requires an explicit model for an empty role and allows choosing its agent', async () => {
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: modelTarget(),
			inputSchema: { reviewer: 'model' },
			actions: [{ id: 'review', kind: 'agent', settings: { dynamicModel: true,  agentId: 'codex' }, choices: [], signals: {} }],
		});
		expect(element('[data-workflow-preview]')).toHaveProperty('disabled', true);
		await fireEvent.click(element('[data-slot="model-selector-trigger"]'));
		await fireEvent.click(await screen.findByRole('button', { name: /^Codex\b/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /GPT-5.5/ }));
		await fireEvent.click(screen.getByRole('button', { name: /^Default Provider default effort/ }));
		await waitFor(() => expect(server.previews[0]?.inputs).toEqual({ reviewer: codex }));
	});

	it('starts a question without a placeholder model or folder', async () => {
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(),
			project: {executorId: 'local', projectPath: ''},
			actions: [{id: 'ask', kind: 'user_decision', choices: [], settings: {}, signals: {}}],
		});
		expect(document.querySelector('[data-workflow-launch-folder]')).toBeNull();
		await waitFor(() => expect(server.previews[0]?.inputs).toEqual({}));
		expect(server.previews[0]?.target).toEqual({ executorId: 'local', projectPath: '', agentId: '' });
	});

	it.each([false, true])('allows choosing the target agent for a fixed route without an agent (mixed roles: %s)', async (mixed) => {
		const reviewer = claude;
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: modelTarget(),
			inputSchema: mixed ? { reviewer: 'model' } : {},
			runDefaults: mixed ? { inputDefaults: { reviewer } } : undefined,
			actions: [
				{
					id: 'write', kind: 'agent', choices: [], signals: {},
					settings: { inheritsProject: true, model: 'fixed-model', apiProviderId: 'provider', modelEndpointId: 'endpoint' },
				},
				...(mixed ? [{ id: 'review', kind: 'agent' as const, settings: { dynamicModel: true, }, choices: [], signals: {} }] : []),
			],
		});
		expect(document.querySelector('[data-workflow-launch-model]')).toBeNull();
		await fireEvent.click(screen.getByText('Run defaults'));
		await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), { target: { value: 'codex' } });
		await fireEvent.click(element('[data-workflow-preview]'));
		expect(server.previews[0].target).toEqual({ executorId: 'local', projectPath: '/synthetic/project', agentId: 'codex' });
		expect(server.previews[0].inputs).toEqual(mixed ? { reviewer } : {});
	});

	it.each([
		{ inheritsModel: undefined, inheritsProject: undefined },
		{ inheritsModel: true, inheritsProject: false },
		{ inheritsModel: false, inheritsProject: true },
	])('uses inheritance flags when literal values equal saved defaults: %o', (flags) => {
		const projectSpec = { kind: 'project', executorId: 'local', projectPath: '/saved' } as const;
		const settings = { agentId: 'claude', model: 'opus', executorId: 'local', projectPath: '/saved', ...flags };
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: modelTarget(),
			runDefaults: { modelSpec: claude, projectSpec },
			actions: [{ id: 'review', kind: 'agent', settings, choices: [], signals: {} }],
		});
		expect(!!document.querySelector('[data-workflow-launch-model]')).toBe(!!flags.inheritsModel);
		expect(!!document.querySelector('[data-workflow-launch-folder]')).toBe(!!flags.inheritsProject);
	});

	it('offers a model for a named agent while ignoring an incompatible saved default', () => {
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: modelTarget(),
			runDefaults: { modelSpec: { ...claude, executorId: 'missing' } },
			actions: [{ id: 'review', kind: 'agent', settings: { agentId: 'codex', inheritsModel: true }, choices: [], signals: {} }],
		});
		expect(within(element('[data-workflow-launch-model]')).getByRole('button', { name: 'Choose a model' })).toBeTruthy();
		expect(element('[data-workflow-preview]')).toHaveProperty('disabled', false);
		expect(document.querySelector('[data-workflow-launch-folder]')).toBeNull();
	});

	it('omits conversational defaults for Shell', () => {
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: modelTarget(),
			actions: [{ id: 'tests', kind: 'shell', settings: { inheritsProject: true }, choices: [], signals: {} }],
		});
		expect(document.querySelector('[data-workflow-launch-model]')).toBeNull();
	});

	it('commits the first run-wide model with default effort without saved defaults', async () => {
		render(WorkflowSavedLaunchTestHost, {
			revision: 1,
			receipt: receiptFor(),
			onstarted: vi.fn(),
			targetContext: modelTarget(),
			actions: [
				{
					id: 'review',
					kind: 'agent',
					settings: { inheritsModel: true, inheritsProject: true },
					choices: [],
					signals: {},
				},
			],
		});
		await fireEvent.click(screen.getByText('Run defaults'));
		await fireEvent.click(element('[data-slot="model-selector-trigger"]'));
		await fireEvent.click(await screen.findByRole('button', { name: /^Codex\b/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /GPT-5.5/ }));
		await fireEvent.click(screen.getByRole('button', { name: /^Default Provider default effort/ }));
		await waitFor(() =>
			expect(server.previews.at(-1)?.target).toMatchObject({
				modelSpec: codex,
			}),
		);
	});

	function offlineWorkerTarget() {
		const { executors, catalog } = modelTarget();
		const inventory = [localExecutor, { ...remoteExecutor, availability: 'offline' as const }];
		executors.applySnapshot(inventory);
		catalog.reconcileExecutors(inventory);
		return { executors, catalog };
	}

	it('prefills a shared project executor without copying the workspace path or overriding later choices', async () => {
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: offlineWorkerTarget(),
			runDefaults: { modelSpec: { ...claude, executorId: remoteExecutor.id } },
			actions: [{ id: 'review', kind: 'agent', settings: { inheritsModel: true, inheritsProject: true, agentId: 'claude' }, choices: [], signals: {} }],
		});
		await fireEvent.click(screen.getByText('Run defaults'));
		const executor = element('[data-workflow-launch-executor]');
		expect(executor).toHaveProperty('value', remoteExecutor.id);
		expect(folder().value).toBe('');
		await fireEvent.input(folder(), { target: { value: '/worker/review' } });
		await fireEvent.change(executor, { target: { value: 'local' } });
		expect(folder().value).toBe('');
		const model = within(screen.getByRole('group', { name: 'Default model for this run' }));
		expect(model.getByRole('combobox')).toHaveProperty('value', remoteExecutor.id);
		await fireEvent.input(folder(), { target: { value: '/local/review' } });
		await fireEvent.change(executor, { target: { value: remoteExecutor.id } });
		expect(folder().value).toBe('/worker/review');
		await fireEvent.change(executor, { target: { value: 'local' } });
		expect(folder().value).toBe('/local/review');
	});

	it('keeps the workspace project when only a different step can use the saved model', () => {
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: offlineWorkerTarget(),
			runDefaults: { modelSpec: { ...claude, executorId: remoteExecutor.id } },
			actions: [
				{ id: 'review', kind: 'agent', settings: { inheritsModel: true, dynamicProject: true }, choices: [], signals: {} },
				{ id: 'write', kind: 'agent', settings: { inheritsModel: true, inheritsProject: true, agentId: 'codex' }, choices: [], signals: {} },
			],
		});
		expect(element('[data-workflow-launch-executor]')).toHaveProperty('value', 'local');
		expect(folder().value).toBe('/synthetic/project');
	});

	it('offers temporary overrides for resolved saved specs and blocks an unfinished executor change', async () => {
		const { executors, catalog } = modelTarget();
		const inventory = [localExecutor, { ...remoteExecutor, availability: 'offline' as const }];
		executors.applySnapshot(inventory);
		catalog.reconcileExecutors(inventory);
		const projectSpec = { kind: 'project', executorId: 'local', projectPath: '/saved' } as const;
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: { executors, catalog },
			runDefaults: { modelSpec: claude, projectSpec },
			actions: [{ id: 'review', kind: 'agent', settings: { inheritsModel: true, inheritsProject: true, agentId: 'claude', model: 'opus', executorId: 'local', projectPath: '/saved' }, choices: [], signals: {} }],
		});
		await fireEvent.click(screen.getByText('Run defaults'));
		expect(folder().value).toBe('/saved');
		const model = within(screen.getByRole('group', { name: 'Default model for this run' }));
		const previewButton = element('[data-workflow-preview]');
		expect(previewButton).toHaveProperty('disabled', false);
		await fireEvent.change(model.getByRole('combobox'), {target: {value: remoteExecutor.id}});
		expect(previewButton).toHaveProperty('disabled', true);
		expect(folder().value).toBe('/saved');
		await fireEvent.click(model.getByRole('button', {name: 'Clear'}));
		expect(previewButton).toHaveProperty('disabled', false);
		expect(model.getByRole('combobox')).toHaveProperty('value', 'local');
	});

	it('shows saved defaults without sending an override until the Settings picker commits a choice', async () => {
		const { executors, catalog } = modelTarget();
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), targetContext: { executors, catalog },
			runDefaults: { modelSpec: claude },
			actions: [{ id: 'review', kind: 'agent', settings: { inheritsModel: true, inheritsProject: true }, choices: [], signals: {} }],
		});
		const run = screen.getByRole('button', { name: 'Run' });
		await waitFor(() => expect(run).toHaveProperty('disabled', false));
		expect(server.previews[0].target).not.toHaveProperty('modelSpec');
		await fireEvent.click(screen.getByText('Run defaults'));
		expect(screen.getByRole('group', { name: 'Default model for this run' })).toBeTruthy();
		expect(screen.getByText('Applies to steps without a model. Your saved workflow stays unchanged.')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Use defaults' })).toBeNull();
		expect(screen.queryByRole('combobox', { name: 'Agent' })).toBeNull();
		expect(element('[data-workflow-launch-model]').textContent).toContain('Opus');
		await fireEvent.click(element('[data-slot="model-selector-trigger"]'));
		await fireEvent.click(await screen.findByRole('button', { name: /^Codex\b/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /GPT-5.5/ }));
		await fireEvent.click(screen.getByRole('button', { name: /^Default Provider default effort/ }));
		expect(run).toHaveProperty('disabled', true);
		await waitFor(() => expect(run).toHaveProperty('disabled', false));
		expect(server.previews.at(-1)?.target).toMatchObject({ modelSpec: codex });
		await fireEvent.click(run);
		expect(server.starts[0].target).toEqual(server.previews.at(-1)?.target);
		await fireEvent.click(screen.getByRole('button', { name: 'Clear' }));
		expect(element('[data-workflow-launch-model]').textContent).toContain('Opus');
	});

	it('shows a pin failure and rolls back without changing the selected path', async () => {
		const remoteSettings = createRemoteSettingsStore();
		remoteSettings.snapshot = makeRemoteSettingsSnapshot();
		vi.spyOn(remoteSettings, 'update').mockRejectedValue(new Error('offline'));
		render(WorkflowSavedLaunchTestHost, { revision: 1, receipt: receiptFor(), remoteSettings, onstarted: vi.fn() });
		await fireEvent.click(screen.getByRole('button', { name: 'Pin project path' }));
		expect((await screen.findByRole('alert')).textContent).toContain('Could not update pinned project paths');
		expect(remoteSettings.snapshot.paths.pinnedProjectPaths).toEqual([]);
		expect(folder().value).toBe('/synthetic/project');
	});

	it('keeps project fields accessible and hides only redundant legends', () => {
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(), actions: [],
			inputSchema: { project: 'project', project_path: 'project', output_project: 'project' },
		});
		for (const name of ['project', 'project_path', 'output_project']) {
			const group = screen.getByRole('group', { name });
			expect(group.querySelector('legend')?.classList.contains('sr-only')).toBe(name !== 'output_project');
			expect(within(group).getByRole('textbox', { name: 'Project Path' })).toBeTruthy();
		}
	});

	it('pairs a cross-executor pin with its field and keeps a prospective path independent', async () => {
		const remoteSettings = createRemoteSettingsStore();
		remoteSettings.snapshot = makeRemoteSettingsSnapshot({
			paths: { byExecutor: { 'remote-default': { pinnedPaths: ['/worker/app'], recentPaths: [] } } },
		});
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), remoteSettings, onstarted: vi.fn(), actions: [],
			inputSchema: { source: 'project', destination: { type: 'project', allowNew: true } },
		});
		const destination = within(screen.getByRole('group', { name: 'destination' }));
		expect(destination.getByRole('button', {name: 'Browse folders'})).toHaveProperty('disabled', true);
		await fireEvent.input(destination.getByRole('textbox'), {target: {value: '/new/folder'}});
		const source = within(screen.getByRole('group', {name: 'source'}));
		await fireEvent.click(source.getByRole('button', { name: 'Other executors…' }));
		await fireEvent.click(await screen.findByRole('button', { name: /Other executor: \/worker\/app/ }));
		await waitFor(() => expect(server.previews[0]?.inputs).toEqual({
			source: {kind: 'project', executorId: 'remote-default', projectPath: '/worker/app'},
			destination: {kind: 'project', executorId: 'local', projectPath: '/new/folder'},
		}));
		expect(source.getByRole('button', {name: 'Browse folders'})).toHaveProperty('disabled', false);
		expect(files.browseDirectory).not.toHaveBeenCalled();
	});

	it('applies another executor’s pin and replaces the previous preview before starting', async () => {
		const remoteSettings = createRemoteSettingsStore();
		remoteSettings.snapshot = makeRemoteSettingsSnapshot({
			paths: { byExecutor: { 'remote-default': { pinnedPaths: ['/worker/app'], recentPaths: [] } } },
		});
		render(WorkflowSavedLaunchTestHost, { revision: 1, receipt: receiptFor(), remoteSettings, onstarted: vi.fn() });
		const run = screen.getByRole('button', { name: 'Run' });
		await waitFor(() => expect(run).toHaveProperty('disabled', false));
		expect(screen.getByRole('button', { name: 'Browse folders' })).toHaveProperty('disabled', true);
		await fireEvent.click(screen.getByRole('button', { name: 'Other executors…' }));
		await fireEvent.click(await screen.findByRole('button', { name: /Other executor: \/worker\/app/ }));
		expect(run).toHaveProperty('disabled', true);
		expect(folder().value).toBe('/worker/app');
		await waitFor(() => expect(run).toHaveProperty('disabled', false));
		await fireEvent.click(run);
		const target = { executorId: 'remote-default', projectPath: '/worker/app', agentId: 'synthetic-default', projectSpec: {kind: 'project', executorId: 'remote-default', projectPath: '/worker/app'} };
		expect(server.previews.at(-1)?.target).toEqual(target);
		expect(server.starts[0].target).toEqual(target);
	});

	it('keeps the mobile Project Path editable on tap and browses only from the button', async () => {
		const browse = vi.mocked(files.browseDirectory).mockResolvedValue([]);
		try {
			render(WorkflowSavedLaunchTestHost, {
				revision: 1, receipt: receiptFor(), isMobile: true, onstarted: vi.fn(),
				project: { executorId: 'remote-default', projectPath: '' },
			});
			const field = folder();
			const browser = screen.getByRole('button', { name: 'Browse folders' });
			expect(browser).toHaveProperty('disabled', false);
			await fireEvent.pointerDown(field, { pointerType: 'touch' });
			field.focus();
			await fireEvent.pointerUp(field, { pointerType: 'touch' });
			await fireEvent.click(field);
			expect(field.getAttribute('inputmode')).not.toBe('none');
			expect(document.activeElement).toBe(field);
			expect(field.readOnly).toBe(false);
			await fireEvent.input(field, { target: { value: '/worker/typed' } });
			expect(browse).not.toHaveBeenCalled();
			await fireEvent.click(element('[data-workflow-preview]'));
			expect(server.previews[0].target.projectPath).toBe('/worker/typed');
			await fireEvent.click(browser);
			await waitFor(() => expect(browse).toHaveBeenCalledWith('/worker/typed', expect.anything(), 'remote-default'));
		} finally {
			browse.mockRestore();
		}
	});

	it('pins and unpins only on the selected executor and browses there', async () => {
		const remoteSettings = createRemoteSettingsStore();
		remoteSettings.snapshot = makeRemoteSettingsSnapshot({ paths: { pinnedProjectPaths: ['/local'] } });
		const update = vi.spyOn(remoteSettings, 'update').mockImplementation(async () => remoteSettings.snapshot!);
		const browse = vi.mocked(files.browseDirectory).mockResolvedValue([]);
		try {
			render(WorkflowSavedLaunchTestHost, {
				revision: 1, receipt: receiptFor(), remoteSettings, onstarted: vi.fn(),
				project: { executorId: 'remote-default', projectPath: '/worker/app' },
			});
			await fireEvent.click(screen.getByRole('button', { name: 'Pin project path' }));
			const pin = await screen.findByRole('button', { name: '/worker/app' });
			expect(update).toHaveBeenCalledWith({ paths: { byExecutor: { 'remote-default': { pinnedPaths: ['/worker/app'] } } } });
			await fireEvent.input(folder(), { target: { value: '/other' } });
			await fireEvent.click(pin);
			expect(folder().value).toBe('/worker/app');
			await fireEvent.click(screen.getByRole('button', { name: 'Unpin project path' }));
			await waitFor(() => expect(update).toHaveBeenLastCalledWith({ paths: { byExecutor: { 'remote-default': { pinnedPaths: [] } } } }));
			expect(remoteSettings.snapshot.paths.pinnedProjectPaths).toEqual(['/local']);
			const browser = screen.getByRole('button', { name: 'Browse folders' });
			await waitFor(() => expect(browser).toHaveProperty('disabled', false));
			await fireEvent.click(browser);
			await waitFor(() => expect(browse).toHaveBeenCalledWith('/worker', expect.anything(), 'remote-default'));
		} finally {
			browse.mockRestore();
		}
	});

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
		expect(element('[data-workflow-launch-folder]').closest('details')).toBeTruthy();
		expect(folder().value).toBe('/synthetic/project');
		await fireEvent.input(folder(), { target: { value: '/local/edit' } });
		expect(folder().value).toBe('/local/edit');
	});

	it('asks for a missing folder in run defaults on the selected executor', async () => {
		render(WorkflowSavedLaunchTestHost, {
			revision: 1, receipt: receiptFor(), onstarted: vi.fn(),
			project: { executorId: 'remote-shared', projectPath: '' },
		});
		expect(element('[data-workflow-launch-context]').textContent?.trim()).toBe('Revision 1');
		expect(element('[data-workflow-launch-executor]').closest('details')).toBeTruthy();
		expect(element('[data-workflow-launch-executor]')).toHaveProperty('value', 'remote-shared');
		expect(screen.getByRole('option', { name: 'Shared executor' })).toBeTruthy();
		expect(folder().closest('details')).toBeTruthy();
		expect(element('[data-workflow-launch] details')).toHaveProperty('open', false);
		expect(element('[data-workflow-start]')).toHaveProperty('disabled', true);
		await fireEvent.input(folder(), { target: { value: '/remote/work' } });
		await waitFor(() => expect(server.previews[0]?.target).toEqual({
			executorId: 'remote-shared', projectPath: '/remote/work', agentId: 'synthetic-other', projectSpec: { kind: 'project', executorId: 'remote-shared', projectPath: '/remote/work' },
		}));
	});

	it.each(['initial launch', 'Run again'])(
		'allows explicit recovery from an offline agent-only executor on %s',
		async (mode) => {
			const rerun = mode === 'Run again';
			render(WorkflowSavedLaunchTestHost, {
				project: { executorId: rerun ? 'local' : remoteExecutor.id, projectPath: '/workspace' },
				previousTarget: rerun
					? { executorId: remoteExecutor.id, projectPath: '', agentId: 'codex' }
					: undefined,
				actions: [
					{
						id: 'review',
						kind: 'agent',
						choices: [],
						signals: {},
						settings: { inheritsModel: true, dynamicProject: true },
					},
				],
				targetContext: offlineWorkerTarget(),
				receipt: receiptFor(),
				revision: 1,
				onstarted: vi.fn(),
			});
			expect(screen.getByText('Run defaults').closest('details')?.open).toBe(true);
			const executor = screen.getByRole('combobox', { name: 'Executor' });
			expect(executor).toHaveProperty('value', remoteExecutor.id);
			expect(element('[data-workflow-launch-model]').contains(executor)).toBe(true);
			const reason = screen.getByText(`${remoteExecutor.label} is unavailable.`);
			expect(element('[data-workflow-start]')).toHaveProperty('disabled', true);
			expect(server.previews).toEqual([]);
			await fireEvent.change(executor, { target: { value: 'local' } });
			expect(reason.isConnected).toBe(false);
			await waitFor(() => expect(server.previews.at(-1)?.target.executorId).toBe('local'));
			const target = server.previews.at(-1)?.target;
			expect(target?.projectPath).toBe('');
			expect(target).not.toHaveProperty('modelSpec');
			expect(target?.agentId).toEqual(rerun ? 'codex' : expect.stringMatching(/^(claude|codex)$/));
		},
	);

	it.each([remoteExecutor.id, 'removed'])(
		'opens Run defaults for an unavailable Run again executor %s without a budget',
		async (executorId) => {
			render(WorkflowSavedLaunchTestHost, {
				previousTarget: { executorId, projectPath: '/worker', agentId: 'claude' },
				targetContext: offlineWorkerTarget(),
				receipt: receiptFor(),
				revision: 1,
				onstarted: vi.fn(),
			});
			expect(screen.getByText('Run defaults').closest('details')?.open).toBe(true);
			const label = executorId === remoteExecutor.id ? remoteExecutor.label : executorId;
			const reason = screen.getByText(`${label} is unavailable.`);
			const executor = screen.getByRole('combobox', { name: 'Executor' });
			expect(executor).toHaveProperty('value', executorId);
			expect(element('[data-workflow-start]')).toHaveProperty('disabled', true);
			expect(server.previews).toEqual([]);
			await fireEvent.change(executor, { target: { value: 'local' } });
			expect(reason.isConnected).toBe(false);
			expect(folder().value).toBe('');
		},
	);

	it('keeps a stale Run again agent until the user selects a replacement', async () => {
		render(WorkflowSavedLaunchTestHost, {
			previousTarget: { executorId: 'local', projectPath: '/app', agentId: 'removed' },
			targetContext: modelTarget(),
			receipt: receiptFor(),
			revision: 1,
			onstarted: vi.fn(),
		});
		expect(screen.getByText('Run defaults').closest('details')?.open).toBe(true);
		const reason = screen.getByText('The selected agent is not available for new chats.');
		const agent = screen.getByRole('combobox', { name: 'Agent' });
		expect(agent).toHaveProperty('value', 'removed');
		expect(element('[data-workflow-start]')).toHaveProperty('disabled', true);
		expect(server.previews).toEqual([]);
		await fireEvent.change(agent, { target: { value: 'codex' } });
		expect(reason.isConnected).toBe(false);
		await waitFor(() => expect(server.previews.at(-1)?.target.agentId).toBe('codex'));
	});

	it('keeps unavailable pending receipt choices ahead of Run again target and budget', () => {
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
			previousTarget: { executorId: 'local', projectPath: '/another', agentId: 'shell' },
			previousBudget: { maxLaunches: 2 },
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

	it.each(['roles', 'fixed', 'unavailable'])('handles delayed worker discovery for %s without retargeting', async (kind) => {
		const { executors, catalog } = modelTarget();
		const inventory = [localExecutor, remoteExecutor];
		executors.applySnapshot(inventory);
		catalog.reconcileExecutors(inventory);
		const pending = Promise.withResolvers<Response>();
		vi.stubGlobal('fetch', vi.fn().mockReturnValue(pending.promise));
		const reviewer = { ...codex, executorId: remoteExecutor.id, model: 'worker-model', thinkingMode: null };
		const roles = kind === 'roles';
		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(),
			revision: 1,
			onstarted: vi.fn(),
			targetContext: { catalog, executors },
			inputSchema: roles ? { reviewer: 'model', task: 'text' } : {},
			runDefaults: roles ? { inputDefaults: { reviewer } } : undefined,
			previousTarget:
				kind === 'unavailable'
					? { executorId: remoteExecutor.id, projectPath: '/worker/project', agentId: 'claude' }
					: undefined,
			actions: [
				{
					id: 'review',
					kind: 'agent',
					choices: [],
					signals: {},
					settings: {
						inheritsProject: true,
						...(roles ? { dynamicModel: true } : { model: reviewer.model }),
					},
				},
			],
		});
		await fireEvent.change(element('[data-workflow-launch-executor]'), { target: { value: remoteExecutor.id } });
		await fireEvent.input(folder(), { target: { value: '/worker/project' } });
		if (roles) await fireEvent.input(screen.getByRole('textbox', { name: /task/ }), { target: { value: 'Review' } });
		const run = element('[data-workflow-start]');
		expect(run).toHaveProperty('disabled', true);
		if (kind !== 'roles') expect(element('[data-workflow-preview]')).toHaveProperty('disabled', true);
		const worker = catalog.forExecutor(remoteExecutor.id);
		const discovery = worker.refreshIfStale();
		pending.resolve(Response.json({
			catalog: { agents: [nativeCatalogAgent('codex', [{ value: reviewer.model, label: 'Worker model' }])] },
		}, { headers: { [CATALOG_INSTANCE_HEADER]: remoteExecutor.instanceId } }));
		await act(() => discovery);
		if (kind === 'unavailable') {
			expect(element('[data-workflow-launch-agent]')).toHaveProperty('value', 'claude');
			expect(element('[data-workflow-preview]')).toHaveProperty('disabled', true);
			expect(server.previews).toHaveLength(0);
			return;
		}
		expect(element('[data-workflow-preview]')).toHaveProperty('disabled', false);
		if (roles) expect(document.querySelector('[data-workflow-launch-agent]')).toBeNull();
		await waitFor(() => expect(run).toHaveProperty('disabled', false));
		if (roles) {
			const agents = worker.agentMetadata;
			await act(() => { worker.agentMetadata = {}; });
			expect(run).toHaveProperty('disabled', true);
			await act(() => { worker.agentMetadata = agents; });
			expect(run).toHaveProperty('disabled', true);
			await waitFor(() => expect(run).toHaveProperty('disabled', false));
			expect(server.previews).toHaveLength(2);
		}
		await fireEvent.click(run);
		expect(server.starts[0].target).toEqual({ executorId: remoteExecutor.id, projectPath: '/worker/project', projectSpec: {kind: 'project', executorId: remoteExecutor.id, projectPath: '/worker/project'}, agentId: roles ? '' : 'codex' });
		expect(server.starts[0].inputs).toEqual(roles ? { reviewer, task: 'Review' } : {});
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
		expect(agent).toHaveProperty('value', 'worker-agent');
		retired.resolve(agentResponse('retired-agent', 'Retired agent', remoteExecutor.instanceId));
		await act(() => retiredDiscovery);
		expect(within(agent).queryByRole('option', { name: 'Retired agent' })).toBeNull();
		expect(executor).toHaveProperty('value', remoteExecutor.id);
		expect(agent).toHaveProperty('value', 'worker-agent');
		await fireEvent.click(previewButton);
		expect(server.previews[0]?.target).toEqual({
			executorId: remoteExecutor.id, projectPath: '/worker/project', projectSpec: {kind: 'project', executorId: remoteExecutor.id, projectPath: '/worker/project'}, agentId: 'worker-agent',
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
		expect(screen.getByText('Run defaults').closest('details')?.open).toBe(false);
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

	it('requires a matching preview digest to retry an earlier save after adding a trailing slash', async () => {
		server.failures.push(new TypeError('Failed to fetch'));
		const storage = new MemoryIntentReceiptStorage();
		const props = {
			revision: 1, onstarted: vi.fn(),
			inputSchema: { run_tests: 'boolean' as const },
			actions: [{ id: 'command', kind: 'shell' as const, settings: { inheritsProject: true }, choices: [], signals: {} }],
		};
		const first = render(WorkflowSavedLaunchTestHost, { ...props, receipt: receiptFor(storage) });
		await fireEvent.input(folder(), { target: { value: '' } });
		await fireEvent.input(folder(), { target: { value: '/synthetic/project' } });
		await fireEvent.click(element('[data-workflow-preview]'));
		const start = element('[data-workflow-start]');
		await waitFor(() => expect(start).toHaveProperty('disabled', false));
		await fireEvent.click(start);
		await waitFor(() => expect(element('[data-workflow-start-uncertain]')).toBeTruthy());
		first.unmount();

		render(WorkflowSavedLaunchTestHost, { ...props, earlier: true, receipt: receiptFor(storage) });
		await fireEvent.input(folder(), { target: { value: '' } });
		await fireEvent.input(folder(), { target: { value: '/synthetic/project/' } });
		server.previewDigest = 'sha256:changed';
		await fireEvent.click(element('[data-workflow-preview]'));
		await waitFor(() => expect(element('[data-workflow-preview-summary]')).toBeTruthy());
		expect(server.previews.at(-1)?.target.projectSpec?.projectPath).toBe('/synthetic/project/');
		expect(element('[data-workflow-start]')).toHaveProperty('disabled', true);
		expect(element('[data-workflow-start-uncertain]').dataset.workflowStartRecovery).toBe('blocked');
		server.previewDigest = server.starts[0].previewDigest;
		await fireEvent.click(element('[data-workflow-preview]'));
		await fireEvent.click(await screen.findByRole('button', { name: 'Retry start' }));
		await waitFor(() => expect(server.starts[1]).toEqual(server.starts[0]));
		expect(server.starts[1].target.projectSpec?.projectPath).toBe('/synthetic/project');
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

	it('rejects malformed JSON and top-level null but accepts nested nulls', async () => {
		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(),
			revision: 1,
			inputSchema: { payload: 'json' as const },
			onstarted: vi.fn(),
		});
		const payload = screen.getByRole('textbox', { name: 'payload (json)' });
		for (const value of ['{"items":[', 'null']) {
			await fireEvent.input(payload, { target: { value } });
			expect(element('[data-workflow-launch-input-invalid]').dataset.workflowLaunchInputInvalid).toBe('payload');
			expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		}
		await fireEvent.input(payload, { target: { value: '{"items":[null]}' } });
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
		expect(screen.getByText('Run defaults').closest('details')?.open).toBe(false);
		expect(server.starts).toHaveLength(0);
		await fireEvent.click(run);
		expect(server.starts[0]).toMatchObject({ source: { published: { revision: 99 } }, confirmBypass: true });
		expect(server.starts[0].budget).toEqual({});
	});

	it.each([
		{ before: false, after: false },
		{ before: false, after: true },
		{ before: true, after: false },
	])('refreshes a refused preview once ($before -> $after) and starts only on the next click', async ({ before, after }) => {
		const replacement = Promise.withResolvers<void>();
		const onstarted = vi.fn();
		server.bypass = before;
		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(), revision: 1, inputSchema: { topic: 'text' }, onstarted,
		});
		await preview('Synthetic topic');
		expect(screen.getByRole('button', { name: before ? 'Run with bypass' : 'Run' })).toBeTruthy();
		const previews = await refuseNextStart(after, replacement.promise);
		await waitFor(() => expect(server.previews).toHaveLength(previews + 1));
		expect(screen.getByRole('alert').textContent).toContain(CHANGED_PREVIEW);
		expect(document.querySelector('[data-workflow-preview-summary]')).toBeNull();
		expect(screen.getByRole('button', { name: 'Run' })).toHaveProperty('disabled', true);
		expect(screen.queryByRole('button', { name: 'Run with bypass' })).toBeNull();
		expect(server.starts).toHaveLength(1);
		expect(onstarted).not.toHaveBeenCalled();

		await act(async () => {
			replacement.resolve();
			await replacement.promise;
		});
		const next = screen.getByRole('button', { name: after ? 'Run with bypass' : 'Run' });
		await waitFor(() => expect(next).toHaveProperty('disabled', false));
		expect(screen.getByText('Run defaults').closest('details')?.open).toBe(false);
		expect(document.querySelectorAll('[data-workflow-bypass-context]')).toHaveLength(after ? 1 : 0);
		expect(screen.getByRole('alert').textContent).toContain(CHANGED_PREVIEW);
		expect(server.starts).toHaveLength(1);
		expect(server.previews).toHaveLength(previews + 1);
		await fireEvent.click(next);
		await waitFor(() => expect(onstarted).toHaveBeenCalledOnce());
		expect(onstarted).toHaveBeenCalledWith(expect.objectContaining({ runId: expect.any(String) }));
		expect(server.starts[0].previewDigest).not.toBe('sha256:preview-moved');
		expect(server.starts[1]).toMatchObject({ previewDigest: 'sha256:preview-moved', confirmBypass: after });
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('aborts the replacement preview when an input changes and previews only the new intent', async () => {
		const replacement = Promise.withResolvers<void>();
		const onstarted = vi.fn();
		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(), revision: 1, inputSchema: { topic: 'text' }, onstarted,
		});
		await preview('Synthetic topic');
		const previews = await refuseNextStart(false, replacement.promise);
		await waitFor(() => expect(server.previews).toHaveLength(previews + 1));
		const [signal] = server.holdPreview.mock.calls.at(-1)!;
		await fireEvent.input(screen.getByRole('textbox', { name: /topic/ }), { target: { value: 'Changed topic' } });
		expect(signal.aborted).toBe(true);
		expect(screen.getByText('Run defaults').closest('details')?.open).toBe(false);
		expect(screen.queryByRole('alert')).toBeNull();
		await act(async () => {
			replacement.resolve();
			await replacement.promise;
		});
		await waitFor(() => expect(server.previews).toHaveLength(previews + 2));
		expect(server.previews.at(-1)?.inputs).toEqual({ topic: 'Changed topic' });
		expect(screen.getByText('Run defaults').closest('details')?.open).toBe(false);
		const run = screen.getByRole('button', { name: 'Run' });
		await waitFor(() => expect(run).toHaveProperty('disabled', false));
		expect(server.starts).toHaveLength(1);
		await fireEvent.click(run);
		await waitFor(() => expect(server.starts).toHaveLength(2));
		expect(server.starts[1].inputs).toEqual({ topic: 'Changed topic' });
		expect(onstarted).toHaveBeenCalledOnce();
	});

	it('opens Run defaults when the replacement preview fails so that Preview can be used again', async () => {
		const replacement = Promise.withResolvers<void>();
		const onstarted = vi.fn();
		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(), revision: 1, inputSchema: { topic: 'text' }, onstarted,
		});
		await preview('Synthetic topic');
		const previews = await refuseNextStart(false, replacement.promise);
		await waitFor(() => expect(server.previews).toHaveLength(previews + 1));
		expect(screen.getByText('Run defaults').closest('details')?.open).toBe(false);
		await act(async () => {
			replacement.reject(new TypeError('Failed to fetch'));
			await replacement.promise.catch(() => undefined);
		});
		await waitFor(() => expect(screen.getByRole('alert').textContent).toBe('Failed to fetch'));
		expect(screen.getByText('Run defaults').closest('details')?.open).toBe(true);
		expect(element('[data-workflow-start]')).toHaveProperty('disabled', true);
		expect(element('[data-workflow-preview]')).toHaveProperty('disabled', false);
		expect(server.starts).toHaveLength(1);
		await fireEvent.click(element('[data-workflow-preview]'));
		await waitFor(() => expect(element('[data-workflow-start]')).toHaveProperty('disabled', false));
		expect(screen.queryByRole('alert')).toBeNull();
		await fireEvent.click(element('[data-workflow-start]'));
		await waitFor(() => expect(onstarted).toHaveBeenCalledOnce());
		expect(server.starts[1].previewDigest).toBe('sha256:preview-moved');
	});

	it.each([
		{ path: 'a failed manual Preview', fails: 'preview', values: ['Synthetic topic'], manual: false },
		{ path: 'a stale Run after a manual Preview', fails: 'start', values: ['Synthetic topic'], manual: true },
		{ path: 'a stale Run after a restored input', fails: 'start', values: ['Changed', ''], manual: false },
	])('keeps the failure from $path past the debounce until Preview is pressed again', async ({ fails, values, manual }) => {
		const held = Promise.withResolvers<void>();
		const onstarted = vi.fn();
		render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(), revision: 1, inputSchema: { topic: 'text' }, onstarted,
		});
		await waitFor(() => expect(element('[data-workflow-start]')).toHaveProperty('disabled', false));
		const topic = screen.getByRole('textbox', { name: /topic/ });
		const previews = server.previews.length;
		let failed = previews + 1;
		if (fails === 'preview') server.holdPreview.mockReturnValueOnce(held.promise);
		for (const value of values) await fireEvent.input(topic, { target: { value } });
		if (fails === 'preview') await fireEvent.click(element('[data-workflow-preview]'));
		else {
			if (manual) await fireEvent.click(element('[data-workflow-preview]'));
			await waitFor(() => expect(element('[data-workflow-start]')).toHaveProperty('disabled', false));
			expect(server.previews).toHaveLength(previews + (manual ? 1 : 0));
			failed = (await refuseNextStart(false, held.promise)) + 1;
		}
		await waitFor(() => expect(server.previews).toHaveLength(failed));
		await act(async () => {
			held.reject(new TypeError('Failed to fetch'));
			await held.promise.catch(() => undefined);
		});
		await waitFor(() => expect(screen.getByRole('alert').textContent).toBe('Failed to fetch'));
		await act(async () => {
			await new Promise((resolve) => setTimeout(resolve, 450));
		});
		expect(server.previews).toHaveLength(failed);
		expect(screen.getByRole('alert').textContent).toBe('Failed to fetch');
		expect(element('[data-workflow-start]')).toHaveProperty('disabled', true);
		expect(screen.getByText('Run defaults').closest('details')?.open).toBe(true);
		await fireEvent.click(element('[data-workflow-preview]'));
		await waitFor(() => expect(server.previews).toHaveLength(failed + 1));
		await waitFor(() => expect(element('[data-workflow-start]')).toHaveProperty('disabled', false));
		expect(screen.queryByRole('alert')).toBeNull();
		expect(server.starts).toHaveLength(fails === 'start' ? 1 : 0);
		expect(onstarted).not.toHaveBeenCalled();
	});

	it('requests no replacement preview after the dialog closed during a refused start', async () => {
		const reply = Promise.withResolvers<void>();
		server.holdStart.mockReturnValueOnce(reply.promise);
		server.failures.push(changedPreview());
		const onstarted = vi.fn();
		const view = render(WorkflowSavedLaunchTestHost, {
			receipt: receiptFor(), revision: 1, inputSchema: { topic: 'text' }, onstarted,
		});
		await previewAndStart();
		await waitFor(() => expect(server.starts).toHaveLength(1));
		const previews = server.previews.length;
		view.unmount();
		await act(async () => {
			reply.resolve();
			await reply.promise;
		});
		expect(server.previews).toHaveLength(previews);
		expect(onstarted).not.toHaveBeenCalled();
	});
});
