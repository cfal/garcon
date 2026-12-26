import * as m from '$lib/paraglide/messages.js';
import { nativeCatalogAgent } from '../../../../test/model-catalog';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import {
	WORKFLOW_SEMANTICS,
	type WorkflowBundle,
	type WorkflowDefinition,
	type WorkflowDefinitionResponse,
	type WorkflowValidateRequest,
} from '$shared/workflow-types';
import type { JsonObject } from '$shared/json';
import type {
	CreateScheduledPromptResponse,
	ScheduledPrompt,
	ScheduledPromptRunLogEntry,
	WorkflowScheduleConfig,
	WorkflowSchedulePreviewResponse,
} from '$shared/scheduled-prompts';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte.js';
import type { WorkflowDefinitionApi, WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import { WorkflowSaveHeads } from '$lib/workflows/triggers/workflow-save-heads.svelte.js';
import { WorkflowScheduleUpdateState } from '../workflow-schedule-update-state.svelte.js';
import WorkflowScheduleUpdateDialog from '../WorkflowScheduleUpdateDialog.svelte';
import { loadPinnedRevisionBundle, MAX_PINNED_DETAIL_PAGES } from '../workflow-schedule-update.js';

const definitionMocks = vi.hoisted(() => ({
	detail: vi.fn(),
	bundle: vi.fn(),
	validate: vi.fn(),
}));

vi.mock('$lib/workflows/definitions/workflow-definition-api.js', () => ({
	workflowDefinitionApi: {
		list: vi.fn(),
		detail: definitionMocks.detail,
		bundle: definitionMocks.bundle,
		validate: definitionMocks.validate,
	},
}));

let roleCatalog: ModelCatalogStore | undefined;
let prompts: ScheduledPromptsStore;
let head: WorkflowDefinition;
let headApi: WorkflowDefinitionApi;
let heads: WorkflowSaveHeads;
vi.mock('$lib/context', async (original) => ({
	...await original<typeof import('$lib/context')>(),
	getChatSessions: () => ({ byId: {} }),
	getRemoteSettings: () => ({ snapshot: null }),
	getAppShell: () => ({ isMobile: false }),
	getExecutors: () => ({
		get: () => undefined,
		pathContextKey: (id: string) => id,
		filesAvailable: () => false,
		executors: [
			{ id: 'remote-test', label: 'Test executor' },
			{ id: 'local', label: 'Local' },
		],
		isReady: () => true,
	}),
	getModelCatalog: () => ({
		forExecutor: () => roleCatalog ?? ({
			getSelectableAgents: () => ['shell', 'claude'],
			getAgentLabel: (agent: string) => (agent === 'shell' ? 'Shell' : 'Claude'),
			refreshIfStale: async () => undefined,
		}),
	}),
	getScheduledPrompts: () => prompts,
	getWorkflowWorkspace: () => ({ saveHeads: heads }),
}));

const endpoint = '/api/v1/scheduled-prompts';
const headChangedMessage = 'A newer save is available. Choose Reload latest save to review it and keep your edits.';
const reloadUnavailableMessage = 'Could not reload the latest save. Choose Reload latest save to try again and keep your edits.';
const reloadFailedMessage = (detail: string) =>
	`Could not reload the latest save (${detail}). Choose Reload latest save to try again and keep your edits.`;
const storedNextRunAt = '2099-02-02T09:15:00.000Z';
const storedEndAt = '2099-03-01T00:00:00.000Z';
const prepared: WorkflowPreparedRevision = {
	revision: { definitionId: 'definition-test', revision: 3, name: 'Nightly review v3', bundleDigest: 'sha256:bundle-3' },
	bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: { 'main.py': 'return {"ok": True}' } },
	program: { name: 'Nightly review', inputs: { count: 'number', label: 'text' }, actions: [] },
	diagnostics: [],
};

function revision(number: number): WorkflowDefinition {
	return {
		definitionId: 'definition-test',
		name: `Nightly review v${number}`,
		revision: number,
		bundleDigest: `sha256:bundle-${number}`,
	};
}

function bundleFor(digest: string): WorkflowBundle {
	return {
		semanticsVersion: WORKFLOW_SEMANTICS,
		entry: 'main.py',
		files: { 'main.py': digest === 'sha256:bundle-2' ? 'return {}' : 'return {"ok": True}' },
	};
}

function storedPrompt(overrides: {
	remainingFirings?: number;
	nextRunAt?: string;
	revision?: number;
	inputs?: JsonObject;
	modelSpec?: WorkflowScheduleConfig['target']['modelSpec'];
} = {}): ScheduledPrompt {
	return {
		id: 'schedule-test',
		enabled: true,
		name: 'Nightly review',
		prompt: 'Published workflow',
		createdAt: '2030-01-01T00:00:00.000Z',
		updatedAt: '2030-01-01T00:00:00.000Z',
		schedule: { type: 'recurring', nextRunAt: overrides.nextRunAt ?? storedNextRunAt, intervalMinutes: 60, endAt: storedEndAt },
		target: {
			type: 'published-workflow',
			definitionId: 'definition-test',
			revision: overrides.revision ?? 2,
			target: {
				executorId: 'remote-test', projectPath: '/synthetic/project', agentId: overrides.modelSpec ? 'claude' : 'shell',
				...(overrides.modelSpec && {
					modelSpec: overrides.modelSpec,
					projectSpec: { kind: 'project', executorId: 'remote-test', projectPath: '/synthetic/project' },
				}),
			},
			inputs: overrides.inputs ?? { count: 2, obsolete: 'old value' },
			budget: { maxLaunches: 1 },
			remainingFirings: overrides.remainingFirings ?? 3,
		},
	};
}

function updatedPrompt(config: WorkflowScheduleConfig): ScheduledPrompt {
	return {
		...storedPrompt(),
		target: {
			type: 'published-workflow',
			definitionId: config.definitionId,
			revision: config.revision,
			target: config.target,
			inputs: config.inputs,
			budget: config.budget,
			remainingFirings: config.maxFirings,
		},
	};
}

function previewResponse(configDigest = 'sha256:update-config'): WorkflowSchedulePreviewResponse {
	return {
		configDigest,
		preview: {
			previewDigest: 'sha256:plan',
			bundleDigest: 'sha256:bundle-3',
			inputsDigest: 'sha256:inputs',
			semanticsVersion: 'garcon-workflows/5 monty-1.7.0',
			budget: { maxLaunches: 2 },
			controllerActions: { scope: 'workspace', capabilities: [] },
			requiresBypassConfirmation: false,
			actions: [],
			diagnostics: [],
		},
	};
}

function receipt(config: WorkflowScheduleConfig): CreateScheduledPromptResponse {
	const prompt = updatedPrompt(config);
	return {
		success: true,
		scheduledPrompt: prompt,
		snapshot: { revision: 7, prompts: [prompt], runLog: [] },
	};
}

function snapshot(prompts: ScheduledPrompt[], revisionNumber = 5, runLog: ScheduledPromptRunLogEntry[] = []) {
	return { revision: revisionNumber, prompts, runLog };
}

function details(prompts: ScheduledPrompt[], revisionNumber = 5, runLog: ScheduledPromptRunLogEntry[] = []) {
	return { snapshot: snapshot(prompts, revisionNumber, runLog), workflowPromptIds: [] };
}

const fetcher = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();

beforeEach(() => {
	head = revision(3);
	headApi = {
		list: vi.fn(async () => ({ definitions: [] })),
		detail: vi.fn(async (definitionId: string) => ({
			definition: head.definitionId === definitionId ? head : { ...head, definitionId },
			revisions: [head],
		})),
		bundle: vi.fn(async (digest: string) => ({ bundleDigest: digest, bundle: bundleFor(digest) })),
		validate: vi.fn(async () => ({ draftRevision: 0, bundleDigest: 'sha256:bundle-3', diagnostics: [] })),
	};
	heads = new WorkflowSaveHeads(headApi);
	vi.spyOn(heads, 'refresh');
	prompts = new ScheduledPromptsStore();
	prompts.applySnapshot(snapshot([storedPrompt()]));
	definitionMocks.detail.mockReset();
	definitionMocks.bundle.mockReset();
	definitionMocks.validate.mockReset();
	definitionMocks.detail.mockImplementation(async () => ({
		definition: revision(3),
		revisions: [revision(3), revision(2)],
	}));
	definitionMocks.bundle.mockImplementation(async (digest: string) => ({
		bundleDigest: digest,
		bundle: bundleFor(digest),
	}));
	definitionMocks.validate.mockImplementation(async (request: WorkflowValidateRequest) => ({
		draftRevision: request.draftRevision,
		bundleDigest: `sha256:bundle-${request.draftRevision}`,
		program: prepared.program,
		diagnostics: [],
	}));
	fetcher.mockReset();
	vi.stubGlobal('fetch', fetcher);
});

afterEach(() => {
	roleCatalog = undefined;
	cleanup();
	heads.dispose();
	vi.unstubAllGlobals();
});

async function renderDialog(preparedRevision = prepared) {
	const onviewschedules = vi.fn();
	const onclose = vi.fn();
	const view = render(WorkflowScheduleUpdateDialog, { prepared: preparedRevision, scheduleId: 'schedule-test', onviewschedules, onclose });
	await screen.findByRole('heading', { name: 'Update schedule Nightly review' });
	await waitFor(() => expect(screen.getByLabelText('Previous').textContent).toContain('return {}'), { timeout: 5000 });
	return { onviewschedules, onclose, view };
}

async function approvePreview() {
	await fireEvent.click(screen.getByRole('button', { name: 'Preview update' }));
	await fireEvent.click(await screen.findByRole('checkbox', { name: /^Approve this updated schedule/ }));
}

async function flushMicrotasks(): Promise<void> {
	for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
}

describe('workflow schedule update consent', () => {
	it('pins the stored role ahead of new defaults and revokes approval when cleared', async () => {
		roleCatalog = new ModelCatalogStore();
		roleCatalog.agentModels = { claude: [{ value: 'opus', label: 'Opus' }] };
		roleCatalog.agentMetadata = { claude: nativeCatalogAgent('claude', roleCatalog.agentModels.claude) };
		roleCatalog.lastValidatedAt = Date.now();
		const reviewer = { kind: 'model', executorId: 'remote-test', agentId: 'claude', model: 'opus', apiProviderId: null, modelEndpointId: null, thinkingMode: null };
		const prompt = storedPrompt({ inputs: { reviewer } });
		prompts.applySnapshot(snapshot([prompt], 6));
		await renderDialog({
			...prepared,
			revision: { ...prepared.revision, savedByChatId: '1000000000000001' },
			bundle: { ...prepared.bundle, runDefaults: { inputDefaults: { reviewer: { kind: 'model', executorId: 'local', apiProviderId: null, modelEndpointId: null, thinkingMode: null, agentId: 'claude', model: 'other' } } } },
			program: { name: 'Nightly review', inputs: { reviewer: 'model' }, actions: [] },
		});
		expect(screen.getByRole('link', { name: '1000000000000001' }).getAttribute('href')).toContain('/chat/1000000000000001');
		await fireEvent.click(screen.getByText('Workflow source'));
		expect(screen.getByText('Workflow source').closest('details')?.textContent).toContain('return {"ok": True}');
		fetcher
			.mockResolvedValueOnce(Response.json(details([prompt], 6)))
			.mockResolvedValueOnce(Response.json(previewResponse()));
		await approvePreview();
		expect(JSON.parse(String(fetcher.mock.calls[1][1].body)).config.inputs).toEqual({ reviewer });
		await fireEvent.click(screen.getByRole('button', { name: 'Clear' }));
		expect(screen.getByRole('button', { name: 'Update schedule' })).toHaveProperty('disabled', true);
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', true);
	});

	it('initializes from the stored schedule, previews the exact replacement and updates with the reviewed collection revision', async () => {
		const { onviewschedules } = await renderDialog();
		const locked = screen.getByRole('region', { name: 'Locked schedule' });
		expect(locked.textContent).toContain('Hourly');
		expect(locked.textContent).toContain('3');
		expect(locked.textContent).toContain('Enabled');
		expect(within(locked).getAllByText(/2099/)).toHaveLength(4);
		expect((screen.getByLabelText('count (number)') as HTMLInputElement).value).toBe('2');
		expect((screen.getByLabelText('label (text)') as HTMLInputElement).value).toBe('');
		expect(screen.getByText('Current value: 2')).toBeTruthy();
		expect(screen.getByText('New input')).toBeTruthy();
		expect(screen.getByText('Input obsolete is no longer declared and will be removed.')).toBeTruthy();
		expect(definitionMocks.detail).toHaveBeenCalledWith('definition-test', undefined, expect.any(AbortSignal));
		expect(definitionMocks.bundle).toHaveBeenCalledWith('sha256:bundle-2', expect.any(AbortSignal));
		const update = screen.getByRole('button', { name: 'Update schedule' });
		expect(update).toHaveProperty('disabled', true);
		await fireEvent.input(screen.getByLabelText('label (text)'), { target: { value: 'hello' } });
		await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), { target: { value: 'claude' } });
		await fireEvent.input(screen.getByLabelText('Launch budget'), { target: { value: '2' } });
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()))
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(receipt({
				definitionId: 'definition-test', revision: 3, name: 'Nightly review',
				target: { executorId: 'remote-test', projectPath: '/synthetic/project', agentId: 'claude' },
				inputs: { count: 2, label: 'hello' }, budget: { maxLaunches: 2 },
				schedule: { type: 'recurring', firstRunAtUtc: storedNextRunAt, intervalMinutes: 60, endAtUtc: storedEndAt },
				maxFirings: 3,
			})));
		await approvePreview();
		expect(screen.getByText(/^Next slot:/)).toBeTruthy();
		expect(update).toHaveProperty('disabled', false);
		vi.mocked(headApi.detail).mockImplementationOnce(async () => {
			heads.markStale();
			return { definition: head, revisions: [head] };
		});
		await fireEvent.click(update);
		await waitFor(() => expect(onviewschedules).toHaveBeenCalledWith('schedule-test'));
		const config = {
			definitionId: 'definition-test', revision: 3, name: 'Nightly review',
			target: { executorId: 'remote-test', projectPath: '/synthetic/project', agentId: 'claude' },
			inputs: { count: 2, label: 'hello' }, budget: { maxLaunches: 2 },
			schedule: { type: 'recurring', firstRunAtUtc: storedNextRunAt, intervalMinutes: 60, endAtUtc: storedEndAt },
			maxFirings: 3,
		} satisfies WorkflowScheduleConfig;
		expect(fetcher.mock.calls.map(([url, init]) => [url, init.method ?? 'GET'])).toEqual([
			[`${endpoint}/details`, 'GET'], [`${endpoint}/workflows/update-preview`, 'POST'],
			[`${endpoint}/details`, 'GET'], [`${endpoint}/workflows`, 'PUT'],
		]);
		expect(JSON.parse(String(fetcher.mock.calls[1][1].body))).toEqual({
			id: 'schedule-test', expectedRevision: 5, expectedWorkflowRevision: 2, config,
		});
		expect(JSON.parse(String(fetcher.mock.calls[3][1].body))).toEqual({
			id: 'schedule-test', expectedRevision: 5, expectedWorkflowRevision: 2, config,
			configDigest: 'sha256:update-config',
		});
		expect(heads.reviewStatus('definition-test', 3)).toBe('current');
		expect(vi.mocked(heads.refresh)).toHaveBeenCalledTimes(3);
	});

	it('blocks a repeatedly invalidated update and keeps the approved draft', async () => {
		await renderDialog();
		await fireEvent.input(screen.getByLabelText('label (text)'), { target: { value: 'edited' } });
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()));
		await approvePreview();
		vi.mocked(headApi.detail).mockImplementation(async () => {
			heads.markStale();
			return { definition: head, revisions: [head] };
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Update schedule' }));
		await screen.findByText(/^Could not check the latest save/);
		expect(heads.refresh).toHaveBeenCalledTimes(3);
		expect(fetcher).toHaveBeenCalledTimes(2);
		expect(screen.getByRole('checkbox', { name: /^Approve this updated schedule/ })).toHaveProperty('checked', true);
		expect(screen.getByLabelText('label (text)')).toHaveProperty('value', 'edited');
	});

	it('keeps reload blocked when both reads are invalidated', async () => {
		await renderDialog();
		head = revision(4);
		heads.prime([head]);
		await screen.findByText(headChangedMessage);
		vi.mocked(headApi.detail).mockImplementation(async () => {
			heads.markStale();
			return { definition: head, revisions: [head] };
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Reload latest save' }));
		await screen.findByText(reloadUnavailableMessage);
		expect(heads.refresh).toHaveBeenCalledTimes(2);
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', true);
		expect(definitionMocks.bundle).not.toHaveBeenCalledWith('sha256:bundle-4', expect.any(AbortSignal));
	});

	it('requires a fresh preview when the collection revision changes before the update', async () => {
		const { onviewschedules } = await renderDialog();
		await fireEvent.input(screen.getByLabelText('label (text)'), { target: { value: 'hello' } });
		await fireEvent.input(screen.getByLabelText('Launch budget'), { target: { value: '2' } });
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse('sha256:first')));
		await approvePreview();
		const update = screen.getByRole('button', { name: 'Update schedule' });
		expect(update).toHaveProperty('disabled', false);
		fetcher.mockResolvedValueOnce(Response.json(details([storedPrompt()], 6)));
		await fireEvent.click(update);
		expect(await screen.findByText('Scheduled prompts changed elsewhere. Preview again to approve the current schedule.')).toBeTruthy();
		expect(screen.queryByRole('checkbox', { name: /^Approve this updated schedule/ })).toBeNull();
		expect(update).toHaveProperty('disabled', true);
		await waitFor(() => expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', false));
		expect((screen.getByLabelText('label (text)') as HTMLInputElement).value).toBe('hello');
		expect((screen.getByLabelText('Launch budget') as HTMLInputElement).value).toBe('2');
		expect(fetcher.mock.calls.map(([url, init]) => [url, init.method ?? 'GET'])).toEqual([
			[`${endpoint}/details`, 'GET'], [`${endpoint}/workflows/update-preview`, 'POST'],
			[`${endpoint}/details`, 'GET'],
		]);
		const config = {
			definitionId: 'definition-test', revision: 3, name: 'Nightly review',
			target: { executorId: 'remote-test', projectPath: '/synthetic/project', agentId: 'shell' },
			inputs: { count: 2, label: 'hello' }, budget: { maxLaunches: 2 },
			schedule: { type: 'recurring', firstRunAtUtc: storedNextRunAt, intervalMinutes: 60, endAtUtc: storedEndAt },
			maxFirings: 3,
		} satisfies WorkflowScheduleConfig;
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()], 6)))
			.mockResolvedValueOnce(Response.json(previewResponse('sha256:second')))
			.mockResolvedValueOnce(Response.json(details([storedPrompt()], 6)))
			.mockResolvedValueOnce(Response.json(receipt(config)));
		await approvePreview();
		await fireEvent.click(update);
		await waitFor(() => expect(onviewschedules).toHaveBeenCalledWith('schedule-test'));
		expect(JSON.parse(String(fetcher.mock.calls[4][1].body))).toEqual({
			id: 'schedule-test', expectedRevision: 6, expectedWorkflowRevision: 2, config,
		});
		expect(JSON.parse(String(fetcher.mock.calls[6][1].body))).toEqual({
			id: 'schedule-test', expectedRevision: 6, expectedWorkflowRevision: 2, config,
			configDigest: 'sha256:second',
		});
	});

	it('invalidates approval when the collection revision advances while the review is open', async () => {
		await renderDialog();
		await fireEvent.input(screen.getByLabelText('label (text)'), { target: { value: 'hello' } });
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()));
		await approvePreview();
		const update = screen.getByRole('button', { name: 'Update schedule' });
		expect(update).toHaveProperty('disabled', false);
		prompts.applySnapshot(snapshot([storedPrompt()], 6));
		expect(await screen.findByText('Scheduled prompts changed elsewhere. Preview again to approve the current schedule.')).toBeTruthy();
		expect(screen.queryByRole('checkbox', { name: /^Approve this updated schedule/ })).toBeNull();
		expect(update).toHaveProperty('disabled', true);
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', false);
		expect((screen.getByLabelText('label (text)') as HTMLInputElement).value).toBe('hello');
		expect(fetcher).toHaveBeenCalledTimes(2);
	});

	it('does not approve a stale preview response after the collection revision advances', async () => {
		await renderDialog();
		let settle: (response: Response) => void = () => {};
		const pending = new Promise<Response>((resolve) => { settle = resolve; });
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockReturnValueOnce(pending);
		await fireEvent.click(screen.getByRole('button', { name: 'Preview update' }));
		await waitFor(() => expect(fetcher).toHaveBeenCalledTimes(2));
		prompts.applySnapshot(snapshot([storedPrompt()], 6));
		settle(Response.json(previewResponse()));
		expect(await screen.findByText('Scheduled prompts changed elsewhere. Preview again to approve the current schedule.')).toBeTruthy();
		expect(screen.queryByRole('checkbox', { name: /^Approve this updated schedule/ })).toBeNull();
		expect(screen.getByRole('button', { name: 'Update schedule' })).toHaveProperty('disabled', true);
		await waitFor(() => expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', false));
		expect(fetcher.mock.calls.filter(([, init]) => init.method === 'PUT')).toHaveLength(0);
	});

	it('requires a fresh preview when another schedule edit wins before the update request', async () => {
		const { onviewschedules } = await renderDialog();
		await fireEvent.input(screen.getByLabelText('label (text)'), { target: { value: 'hello' } });
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()))
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json({
				error: 'Scheduled prompts changed; refresh and try again',
				errorCode: 'SCHEDULED_PROMPT_REVISION_CONFLICT',
			}, { status: 409 }))
			.mockResolvedValueOnce(Response.json(details([storedPrompt()], 7)));
		await approvePreview();
		await fireEvent.click(screen.getByRole('button', { name: 'Update schedule' }));
		expect(await screen.findByText('Scheduled prompts changed; refresh and try again')).toBeTruthy();
		expect(screen.queryByRole('checkbox', { name: /^Approve this updated schedule/ })).toBeNull();
		expect(screen.getByRole('button', { name: 'Update schedule' })).toHaveProperty('disabled', true);
		await waitFor(() => expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', false));
		expect((screen.getByLabelText('label (text)') as HTMLInputElement).value).toBe('hello');
		expect(fetcher.mock.calls.filter(([, init]) => init.method === 'PUT')).toHaveLength(1);
		expect(onviewschedules).not.toHaveBeenCalled();
	});

	it('invalidates approval when inputs, target or budget change and previews the corrected proposal', async () => {
		await renderDialog();
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse('sha256:first')));
		await approvePreview();
		const update = screen.getByRole('button', { name: 'Update schedule' });
		expect(update).toHaveProperty('disabled', false);
		await fireEvent.input(screen.getByLabelText('label (text)'), { target: { value: 'corrected' } });
		expect(screen.queryByRole('checkbox', { name: /^Approve this updated schedule/ })).toBeNull();
		expect(update).toHaveProperty('disabled', true);
		await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), { target: { value: 'claude' } });
		await fireEvent.input(screen.getByLabelText('Launch budget'), { target: { value: '3' } });
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse('sha256:second')));
		await approvePreview();
		expect(update).toHaveProperty('disabled', false);
		const previewBody = JSON.parse(String(fetcher.mock.calls[3][1].body));
		expect(previewBody.config.inputs).toEqual({ count: 2, label: 'corrected' });
		expect(previewBody.config.target.agentId).toBe('claude');
		expect(previewBody.config.budget).toEqual({ maxLaunches: 3 });
	});

	it('keeps the review stale when a newer save appears before final consent', async () => {
		const { onviewschedules } = await renderDialog();
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()));
		await approvePreview();
		head = revision(4);
		await fireEvent.click(screen.getByRole('button', { name: 'Update schedule' }));
		expect(await screen.findByText(headChangedMessage)).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', true);
		expect(screen.getByRole('button', { name: 'Update schedule' })).toHaveProperty('disabled', true);
		expect(fetcher).toHaveBeenCalledTimes(2);
		expect(onviewschedules).not.toHaveBeenCalled();
	});

	it('clears an approved review when a newer head is observed and reloads the latest save', async () => {
		await renderDialog();
		await fireEvent.input(screen.getByLabelText('label (text)'), { target: { value: 'hello' } });
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse('sha256:first')));
		await approvePreview();
		const update = screen.getByRole('button', { name: 'Update schedule' });
		expect(update).toHaveProperty('disabled', false);
		head = revision(4);
		heads.prime([revision(4)]);
		expect(await screen.findByText(headChangedMessage)).toBeTruthy();
		expect(screen.queryByRole('checkbox', { name: /^Approve this updated schedule/ })).toBeNull();
		expect(update).toHaveProperty('disabled', true);
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', true);
		const reload = screen.getByRole('button', { name: 'Reload latest save' });
		expect(reload).toHaveProperty('disabled', false);
		await fireEvent.click(reload);
		await waitFor(() => expect(screen.queryByText(headChangedMessage)).toBeNull());
		expect(definitionMocks.bundle).toHaveBeenCalledWith('sha256:bundle-4', expect.any(AbortSignal));
		expect(definitionMocks.validate).toHaveBeenCalledWith(
			{ draftRevision: 4, bundle: bundleFor('sha256:bundle-4') },
			expect.any(AbortSignal),
		);
		expect((screen.getByLabelText('label (text)') as HTMLInputElement).value).toBe('hello');
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', false);
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse('sha256:second')));
		await approvePreview();
		const previewBody = JSON.parse(String(fetcher.mock.calls[3][1].body));
		expect(previewBody.expectedWorkflowRevision).toBe(2);
		expect(previewBody.config.revision).toBe(4);
		expect(previewBody.config.inputs).toEqual({ count: 2, label: 'hello' });
	});

	it('latches the stale review when reloading the latest save fails and keeps retry visible', async () => {
		await renderDialog();
		await fireEvent.input(screen.getByLabelText('label (text)'), { target: { value: 'hello' } });
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()));
		await approvePreview();
		head = revision(4);
		heads.prime([revision(4)]);
		expect(await screen.findByText(headChangedMessage)).toBeTruthy();
		vi.mocked(headApi.detail).mockRejectedValueOnce(new Error('Offline'));
		await fireEvent.click(screen.getByRole('button', { name: 'Reload latest save' }));
		expect(await screen.findByText(reloadUnavailableMessage)).toBeTruthy();
		expect(screen.getByText(headChangedMessage)).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Reload latest save' })).toHaveProperty('disabled', false);
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', true);
		expect(screen.getByRole('button', { name: 'Update schedule' })).toHaveProperty('disabled', true);
		expect(screen.queryByRole('checkbox', { name: /^Approve this updated schedule/ })).toBeNull();
		expect((screen.getByLabelText('label (text)') as HTMLInputElement).closest('fieldset')?.disabled).toBe(true);
		expect((screen.getByLabelText('label (text)') as HTMLInputElement).value).toBe('hello');
		expect(definitionMocks.bundle).not.toHaveBeenCalledWith('sha256:bundle-4', expect.any(AbortSignal));
		await fireEvent.click(screen.getByRole('button', { name: 'Reload latest save' }));
		await waitFor(() => expect(screen.queryByText(headChangedMessage)).toBeNull());
		expect(screen.queryByText(reloadUnavailableMessage)).toBeNull();
		expect((screen.getByLabelText('label (text)') as HTMLInputElement).value).toBe('hello');
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', false);
	});

	it('keeps reload retry guidance when loading the newer save fails', async () => {
		await renderDialog();
		await fireEvent.input(screen.getByLabelText('label (text)'), { target: { value: 'hello' } });
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()));
		await approvePreview();
		head = revision(4);
		heads.prime([revision(4)]);
		expect(await screen.findByText(headChangedMessage)).toBeTruthy();
		definitionMocks.bundle.mockRejectedValueOnce(new Error('Offline'));
		await fireEvent.click(screen.getByRole('button', { name: 'Reload latest save' }));
		expect(await screen.findByText(reloadFailedMessage('Offline'))).toBeTruthy();
		expect(screen.getByText(headChangedMessage)).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Reload latest save' })).toHaveProperty('disabled', false);
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', true);
		expect((screen.getByLabelText('label (text)') as HTMLInputElement).value).toBe('hello');
		await fireEvent.click(screen.getByRole('button', { name: 'Reload latest save' }));
		await waitFor(() => expect(screen.queryByText(headChangedMessage)).toBeNull());
		expect((screen.getByLabelText('label (text)') as HTMLInputElement).value).toBe('hello');
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', false);
	});

	it.each(['Agent', 'Executor'])('preserves a scheduled route only until %s changes', async (field) => {
		const modelSpec = { kind: 'model', executorId: 'remote-test', agentId: 'claude', model: 'review-model', apiProviderId: 'provider-one', modelEndpointId: 'route-eu', thinkingMode: 'high' } as const;
		const prompt = storedPrompt({ modelSpec });
		prompts.applySnapshot(snapshot([prompt], 6));
		await renderDialog();
		const row = document.querySelector('[data-workflow-schedule-target-row="model"]')!;
		const current = row.querySelector('[data-workflow-schedule-target-current]')!;
		const proposed = row.querySelector('[data-workflow-schedule-target-proposed]')!;
		await fireEvent.input(screen.getByLabelText('Project Path'), { target: { value: '/updated' } });
		for (const value of [modelSpec.model, modelSpec.apiProviderId, modelSpec.modelEndpointId, modelSpec.thinkingMode]) expect(proposed.textContent).toContain(value);
		await fireEvent.change(screen.getByRole('combobox', { name: field }), { target: { value: field === 'Agent' ? 'shell' : 'local' } });
		expect(current.textContent).toContain('review-model');
		expect(proposed.textContent).toContain('Run defaults (inherited)');
		expect(proposed.textContent).not.toContain('review-model');
	});

	it('retains the complete scheduled model route through a path edit and preview refresh', async () => {
		const modelSpec = { kind: 'model', executorId: 'remote-test', agentId: 'claude', model: 'review-model', apiProviderId: 'provider-one', modelEndpointId: 'route-eu', thinkingMode: 'high' } as const;
		const prompt = storedPrompt({ modelSpec });
		prompts.applySnapshot(snapshot([prompt], 6));
		await renderDialog();
		await fireEvent.input(screen.getByLabelText('Project Path'), { target: { value: '/updated' } });
		fetcher
			.mockResolvedValueOnce(Response.json(details([prompt], 6)))
			.mockResolvedValueOnce(Response.json(previewResponse()));
		await approvePreview();
		expect(JSON.parse(String(fetcher.mock.calls[1][1].body)).config.target).toEqual({
			executorId: 'remote-test', projectPath: '/updated', agentId: 'claude', modelSpec,
			projectSpec: { kind: 'project', executorId: 'remote-test', projectPath: '/updated' },
		});
	});

	it('shows the stored target and budget alongside the proposed values at consent', async () => {
		await renderDialog();
		const cell = (row: string, kind: 'current' | 'proposed') =>
			document.querySelector(`[data-workflow-schedule-target-row="${row}"] [data-workflow-schedule-target-${kind}]`)?.textContent;
		expect(cell('executor', 'current')).toBe('remote-test');
		expect(cell('executor', 'proposed')).toBe('remote-test');
		expect(cell('folder', 'current')).toBe('/synthetic/project');
		expect(cell('folder', 'proposed')).toBe('/synthetic/project');
		expect(cell('agent', 'current')).toBe('shell');
		expect(cell('agent', 'proposed')).toBe('shell');
		expect(cell('budget', 'current')).toBe('1');
		expect(cell('budget', 'proposed')).toBe('1');
		await fireEvent.input(screen.getByLabelText('Project Path'), { target: { value: '/synthetic/updated' } });
		await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), { target: { value: 'claude' } });
		await fireEvent.input(screen.getByLabelText('Launch budget'), { target: { value: '3' } });
		expect(cell('executor', 'current')).toBe('remote-test');
		expect(cell('executor', 'proposed')).toBe('remote-test');
		expect(cell('folder', 'current')).toBe('/synthetic/project');
		expect(cell('folder', 'proposed')).toBe('/synthetic/updated');
		expect(cell('agent', 'current')).toBe('shell');
		expect(cell('agent', 'proposed')).toBe('claude');
		expect(cell('budget', 'current')).toBe('1');
		expect(cell('budget', 'proposed')).toBe('3');
		await fireEvent.change(screen.getByRole('combobox', { name: 'Executor' }), { target: { value: 'local' } });
		expect(cell('executor', 'current')).toBe('remote-test');
		expect(cell('executor', 'proposed')).toBe('local');
		expect(cell('folder', 'current')).toBe('/synthetic/project');
		expect(cell('folder', 'proposed')).toBe('');
		expect(cell('agent', 'current')).toBe('shell');
		expect(cell('agent', 'proposed')).toBe('');
	});

	it('preserves an approved review while checking the same head', async () => {
		await renderDialog();
		await waitFor(() => expect(heads.status('definition-test', 3)).toBe('current'));
		await fireEvent.input(screen.getByLabelText('label (text)'), { target: { value: 'hello' } });
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()));
		await approvePreview();
		const update = screen.getByRole('button', { name: 'Update schedule' });
		expect(update).toHaveProperty('disabled', false);
		const pending = Promise.withResolvers<WorkflowDefinitionResponse>();
		vi.mocked(headApi.detail).mockImplementationOnce(() => pending.promise);
		const checking = heads.refresh('definition-test');
		await waitFor(() => expect(heads.status('definition-test', 3)).toBe('checking'));
		expect(screen.queryByText(headChangedMessage)).toBeNull();
		expect(screen.getByRole('checkbox', { name: /^Approve this updated schedule/ })).toHaveProperty('checked', true);
		expect(update).toHaveProperty('disabled', false);
		expect((screen.getByLabelText('label (text)') as HTMLInputElement).value).toBe('hello');
		pending.resolve({ definition: revision(3), revisions: [revision(3)] });
		await checking;
		expect(screen.queryByText(headChangedMessage)).toBeNull();
		expect(screen.getByRole('checkbox', { name: /^Approve this updated schedule/ })).toHaveProperty('checked', true);
		expect(update).toHaveProperty('disabled', false);
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', false);
		expect(fetcher).toHaveBeenCalledTimes(2);
	});

	it('refuses to preview when the proposed save is no longer the head', async () => {
		await renderDialog();
		head = revision(4);
		await fireEvent.click(screen.getByRole('button', { name: 'Preview update' }));
		expect(await screen.findByText(headChangedMessage)).toBeTruthy();
		expect(fetcher).not.toHaveBeenCalled();
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', true);
	});

	it('allows preview retry after the latest save check is temporarily unavailable', async () => {
		await renderDialog();
		vi.mocked(heads.refresh).mockResolvedValueOnce(null);
		await fireEvent.click(screen.getByRole('button', { name: 'Preview update' }));
		expect(await screen.findByText(/^Could not check the latest save/)).toBeTruthy();
		expect(fetcher).not.toHaveBeenCalled();
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', false);
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()));
		await fireEvent.click(screen.getByRole('button', { name: 'Preview update' }));
		expect(await screen.findByRole('checkbox', { name: /^Approve this updated schedule/ })).toBeTruthy();
	});

	it('reconciles a lost update reply by schedule id without resending', async () => {
		const { onviewschedules } = await renderDialog();
		await fireEvent.input(screen.getByLabelText('label (text)'), { target: { value: 'hello' } });
		const config = {
			definitionId: 'definition-test', revision: 3, name: 'Nightly review',
			target: { executorId: 'remote-test', projectPath: '/synthetic/project', agentId: 'shell' },
			inputs: { count: 2, label: 'hello' }, budget: { maxLaunches: 1 },
			schedule: { type: 'recurring', firstRunAtUtc: storedNextRunAt, intervalMinutes: 60, endAtUtc: storedEndAt },
			maxFirings: 3,
		} satisfies WorkflowScheduleConfig;
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()))
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockRejectedValueOnce(new TypeError('Lost reply'));
		await approvePreview();
		await fireEvent.click(screen.getByRole('button', { name: 'Update schedule' }));
		expect(await screen.findByText(/^The update may have been saved/)).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Update schedule' })).toHaveProperty('disabled', true);
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', true);
		fetcher.mockResolvedValueOnce(Response.json(details([updatedPrompt(config)], 7)));
		await fireEvent.click(screen.getByRole('button', { name: 'Check schedule' }));
		await waitFor(() => expect(onviewschedules).toHaveBeenCalledWith('schedule-test'));
		expect(fetcher.mock.calls.map(([url, init]) => [url, init.method ?? 'GET'])).toEqual([
			[`${endpoint}/details`, 'GET'], [`${endpoint}/workflows/update-preview`, 'POST'],
			[`${endpoint}/details`, 'GET'], [`${endpoint}/workflows`, 'PUT'], [`${endpoint}/details`, 'GET'],
		]);
	});

	it('requires a fresh preview after reconciliation shows the earlier save', async () => {
		const { onviewschedules } = await renderDialog();
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()))
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockRejectedValueOnce(new TypeError('Lost reply'));
		await approvePreview();
		await fireEvent.click(screen.getByRole('button', { name: 'Update schedule' }));
		expect(await screen.findByText(/^The update may have been saved/)).toBeTruthy();
		fetcher.mockResolvedValueOnce(Response.json(details([storedPrompt()], 6)));
		await fireEvent.click(screen.getByRole('button', { name: 'Check schedule' }));
		expect(await screen.findByText(/^The schedule still shows the earlier save/)).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', false);
		expect(screen.getByRole('button', { name: 'Update schedule' })).toHaveProperty('disabled', true);
		expect(onviewschedules).not.toHaveBeenCalled();
		expect(fetcher.mock.calls.filter(([, init]) => init.method === 'PUT')).toHaveLength(1);
	});

	it('refuses to update after a firing changes the locked slot and remaining allowance', async () => {
		const { onviewschedules } = await renderDialog();
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()));
		await approvePreview();
		fetcher.mockResolvedValueOnce(Response.json(details([
			storedPrompt({ remainingFirings: 2, nextRunAt: '2099-02-02T10:15:00.000Z' }),
		], 6)));
		await fireEvent.click(screen.getByRole('button', { name: 'Update schedule' }));
		expect(await screen.findByText(/^A firing or missed slot changed this schedule/)).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Update schedule' })).toHaveProperty('disabled', true);
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', false);
		expect(within(screen.getByRole('region', { name: 'Locked schedule' })).getAllByText('2').length).toBeGreaterThan(0);
		expect(fetcher.mock.calls.filter(([, init]) => init.method === 'PUT')).toHaveLength(0);
		expect(onviewschedules).not.toHaveBeenCalled();
		expect(definitionMocks.detail).toHaveBeenCalledTimes(1);
	});

	it('refetches and requires a fresh preview when a firing wins during the update request', async () => {
		const { onviewschedules } = await renderDialog();
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()))
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json({ error: 'The schedule changed.', errorCode: 'WORKFLOW_SCHEDULE_CONFLICT' }, { status: 409 }))
			.mockResolvedValueOnce(Response.json(details([
				storedPrompt({ remainingFirings: 2, nextRunAt: '2099-02-02T10:15:00.000Z' }),
			], 7)));
		await approvePreview();
		await fireEvent.click(screen.getByRole('button', { name: 'Update schedule' }));
		expect(await screen.findByText(/^A firing or missed slot changed this schedule/)).toBeTruthy();
		expect(screen.getByText('The schedule changed.')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Update schedule' })).toHaveProperty('disabled', true);
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', false);
		expect(within(screen.getByRole('region', { name: 'Locked schedule' })).getAllByText('2').length).toBeGreaterThan(0);
		expect(fetcher.mock.calls.map(([url, init]) => [url, init.method ?? 'GET'])).toEqual([
			[`${endpoint}/details`, 'GET'], [`${endpoint}/workflows/update-preview`, 'POST'],
			[`${endpoint}/details`, 'GET'], [`${endpoint}/workflows`, 'PUT'], [`${endpoint}/details`, 'GET'],
		]);
		expect(onviewschedules).not.toHaveBeenCalled();
	});

	it('shows earlier spent firings, refusals and the in-flight notice', async () => {
		prompts = new ScheduledPromptsStore();
		prompts.applySnapshot(snapshot([storedPrompt()], 5, [
			{ at: '2030-01-01T09:00:00.000Z', scheduledPromptId: 'schedule-test', promptLabel: 'Nightly review', outcome: 'started-workflow', chatId: null, workflowRunId: 'run-1', message: 'Started workflow' },
			{ at: '2030-01-02T09:00:00.000Z', scheduledPromptId: 'schedule-test', promptLabel: 'Nightly review', outcome: 'failed', chatId: null, message: 'Executor refused admission' },
			{ at: '2030-01-03T09:00:00.000Z', scheduledPromptId: 'other-schedule', promptLabel: 'Other', outcome: 'failed', chatId: null, message: 'Other failure' },
		]));
		render(WorkflowScheduleUpdateDialog, { prepared, scheduleId: 'schedule-test', onviewschedules: vi.fn(), onclose: vi.fn() });
		const history = await screen.findByRole('region', { name: 'Earlier firings and refusals' });
		expect(history.textContent).toContain('Started workflow');
		expect(history.textContent).toContain('Failed');
		expect(history.textContent).toContain('Executor refused admission');
		expect(history.textContent).not.toContain('Other failure');
		expect(screen.getByText(/^Earlier accepted work keeps its original schedule/)).toBeTruthy();
	});

	it('shows spent schedule state without offering an update', async () => {
		prompts = new ScheduledPromptsStore();
		prompts.applySnapshot(snapshot([storedPrompt({ remainingFirings: 0 })]));
		render(WorkflowScheduleUpdateDialog, { prepared, scheduleId: 'schedule-test', onviewschedules: vi.fn(), onclose: vi.fn() });
		expect(await screen.findByText(/^This schedule has no firings left to update/)).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', true);
		expect(fetcher).not.toHaveBeenCalled();
		expect(vi.mocked(heads.refresh)).not.toHaveBeenCalled();
	});

	it('loads the schedule details on mount before enabling the form', async () => {
		const loading = Promise.withResolvers<ReturnType<typeof details>>();
		prompts = new ScheduledPromptsStore({ get: () => loading.promise });
		render(WorkflowScheduleUpdateDialog, {
			prepared,
			scheduleId: 'schedule-test',
			onviewschedules: vi.fn(),
			onclose: vi.fn(),
		});

		expect(await screen.findByText('Loading workflow…')).toBeTruthy();
		expect(screen.queryByLabelText('count (number)')).toBeNull();

		loading.resolve(details([storedPrompt()]));

		await waitFor(() => expect(screen.getByLabelText('count (number)')).toHaveProperty('value', '2'));
		await waitFor(() => expect(screen.queryByText('Loading workflow…')).toBeNull());
		expect(screen.getByRole('button', { name: 'Preview update' })).toHaveProperty('disabled', false);
	});

	it('blocks preview for invalid input and restores it when the input is corrected', async () => {
		await renderDialog();
		const preview = screen.getByRole('button', { name: 'Preview update' });

		await fireEvent.input(screen.getByLabelText('count (number)'), { target: { value: 'not-a-number' } });

		expect(preview).toHaveProperty('disabled', true);
		expect(screen.getByRole('button', { name: 'Update schedule' })).toHaveProperty('disabled', true);
		expect(fetcher).not.toHaveBeenCalled();

		await fireEvent.input(screen.getByLabelText('count (number)'), { target: { value: '3' } });

		expect(preview).toHaveProperty('disabled', false);
	});

	it('disables duplicate submission and cancel while pending and ignores a late reply after closing', async () => {
		const { onclose, onviewschedules, view } = await renderDialog();
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockResolvedValueOnce(Response.json(previewResponse()));
		await approvePreview();
		const config = {
			definitionId: 'definition-test', revision: 3, name: 'Nightly review',
			target: { executorId: 'remote-test', projectPath: '/synthetic/project', agentId: 'shell' },
			inputs: { count: 2, label: '' }, budget: { maxLaunches: 1 },
			schedule: { type: 'recurring', firstRunAtUtc: storedNextRunAt, intervalMinutes: 60, endAtUtc: storedEndAt },
			maxFirings: 3,
		} satisfies WorkflowScheduleConfig;
		const updateReply = Promise.withResolvers<Response>();
		fetcher
			.mockResolvedValueOnce(Response.json(details([storedPrompt()])))
			.mockReturnValueOnce(updateReply.promise);
		const update = screen.getByRole('button', { name: 'Update schedule' });

		await fireEvent.click(update);
		await fireEvent.click(update);

		await waitFor(() => expect(fetcher.mock.calls.filter(([, init]) => init.method === 'PUT')).toHaveLength(1));
		const cancel = screen.getByRole('button', { name: 'Cancel' });
		expect(cancel).toHaveProperty('disabled', true);
		await fireEvent.click(cancel);
		expect(onclose).not.toHaveBeenCalled();

		await view.unmount();
		updateReply.resolve(Response.json(receipt(config)));
		await flushMicrotasks();

		expect(onviewschedules).not.toHaveBeenCalled();
		expect(prompts.snapshot?.revision).toBe(5);
		expect(fetcher.mock.calls.filter(([, init]) => init.method === 'PUT')).toHaveLength(1);
	});

	it('closes from Cancel without previewing or updating', async () => {
		const { onclose } = await renderDialog();
		const dialog = screen.getByRole('dialog');
		await waitFor(() => expect(dialog.contains(document.activeElement)).toBe(true));

		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

		expect(onclose).toHaveBeenCalledTimes(1);
		expect(fetcher).not.toHaveBeenCalled();
	});
});

describe('workflow schedule original source', () => {
	it('shows the original source when details load after mount', async () => {
		const loading = Promise.withResolvers<ReturnType<typeof details>>();
		prompts = new ScheduledPromptsStore({ get: () => loading.promise });
		render(WorkflowScheduleUpdateDialog, { prepared, scheduleId: 'schedule-test', onviewschedules: vi.fn(), onclose: vi.fn() });
		loading.resolve(details([storedPrompt()]));
		await waitFor(() => expect(screen.getByLabelText('Previous').textContent).toContain('return {}'), { timeout: 5000 });
	});
	it('retries the original source after a failure', async () => {
		definitionMocks.detail.mockRejectedValueOnce(new Error('Unavailable'));
		render(WorkflowScheduleUpdateDialog, { prepared, scheduleId: 'schedule-test', onviewschedules: vi.fn(), onclose: vi.fn() });
		const alert = await screen.findByText(m.workflow_schedule_review_source_unavailable());
		expect(alert).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.workflow_schedule_review_retry_source() }));
		await waitFor(() => expect(screen.getByLabelText('Previous').textContent).toContain('return {}'), { timeout: 5000 });
		expect(screen.queryByText(m.workflow_schedule_review_source_unavailable())).toBeNull();
	});
});

describe('WorkflowScheduleUpdateState', () => {
	function createReview() {
		return new WorkflowScheduleUpdateState({
			prepared,
			scheduleId: 'schedule-test',
			schedules: prompts,
			heads,
			executors: new ExecutorsStore(),
			catalog: new ModelCatalogStore(),
			onviewschedules: vi.fn(),
		});
	}

	it('discards a preview when the proposal changes during the head check', async () => {
		const review = createReview();
		const pending = Promise.withResolvers<WorkflowDefinition | null>();
		vi.spyOn(heads, 'refreshForReview').mockReturnValueOnce(pending.promise);
		const checking = review.previewCurrent();
		expect(review.checking).toBe(true);
		review.changeInput('label', 'Edited during check');
		heads.prime([head]);
		pending.resolve(head);
		await checking;
		expect(heads.isCurrent(head)).toBe(true);
		expect(review.headUnavailable).toBe(false);
		expect(review.checking).toBe(false);
		expect(fetcher).not.toHaveBeenCalled();
		expect(review.inputs.label).toBe('Edited during check');
		review.dispose();
	});

	it('aborts a superseded pinned bundle lookup and the replacement on disposal', () => {
		const review = createReview();
		review.loadOriginalBundle();
		const first = definitionMocks.detail.mock.calls[0][2];
		review.loadOriginalBundle();
		expect(first?.aborted).toBe(true);
		const second = definitionMocks.detail.mock.calls[1][2];
		expect(second?.aborted).toBe(false);
		review.dispose();
		expect(second?.aborted).toBe(true);
	});
});

describe('pinned revision bundle loading', () => {
	const signal = new AbortController().signal;

	function apiFor(detail: WorkflowDefinitionApi['detail']): Pick<WorkflowDefinitionApi, 'detail' | 'bundle'> {
		return {
			detail,
			bundle: vi.fn(async (digest: string) => ({ bundleDigest: digest, bundle: bundleFor(digest) })),
		} satisfies Pick<WorkflowDefinitionApi, 'detail' | 'bundle'>;
	}

	it('finds a save beyond the first hundred revisions', async () => {
		const revisions = Array.from({ length: 150 }, (_, index) => revision(150 - index));
		const detail = vi.fn(async (_definitionId: string, cursor: string | undefined, _signal: AbortSignal) => cursor === undefined
			? { definition: revision(150), revisions: revisions.slice(0, 100), nextCursor: 'page-2' }
			: { definition: revision(150), revisions: revisions.slice(100) });
		const api = apiFor(detail);
		await expect(loadPinnedRevisionBundle(api, 'definition-test', 1, signal)).resolves.toEqual(bundleFor('sha256:bundle-1'));
		expect(detail.mock.calls.map(([, cursor]) => cursor)).toEqual([undefined, 'page-2']);
		expect(api.bundle).toHaveBeenCalledWith('sha256:bundle-1', signal);
	});

	it('stops on a cyclic cursor without looping forever', async () => {
		const detail = vi.fn(async (_definitionId: string, cursor: string | undefined, _signal: AbortSignal) => ({
			definition: revision(3),
			revisions: [revision(3)],
			nextCursor: cursor === undefined ? 'cursor-a' : cursor === 'cursor-a' ? 'cursor-b' : 'cursor-a',
		}));
		const api = apiFor(detail);
		await expect(loadPinnedRevisionBundle(api, 'definition-test', 1, signal)).rejects.toThrow('Workflow save 1 was not found.');
		expect(detail.mock.calls.map(([, cursor]) => cursor)).toEqual([undefined, 'cursor-a', 'cursor-b']);
		expect(api.bundle).not.toHaveBeenCalled();
	});

	it('rejects a malformed empty cursor', async () => {
		const detail = vi.fn(async (_definitionId: string, _cursor: string | undefined, _signal: AbortSignal) => ({
			definition: revision(3),
			revisions: [revision(3)],
			nextCursor: '',
		}));
		const api = apiFor(detail);
		await expect(loadPinnedRevisionBundle(api, 'definition-test', 1, signal)).rejects.toThrow('Workflow save 1 was not found.');
		expect(detail).toHaveBeenCalledTimes(1);
	});

	it('stops at the detail page bound when cursors never repeat', async () => {
		let call = 0;
		const detail = vi.fn(async (_definitionId: string, _cursor: string | undefined, _signal: AbortSignal) => {
			call += 1;
			return { definition: revision(3), revisions: [revision(3)], nextCursor: `cursor-${call}` };
		});
		const api = apiFor(detail);
		await expect(loadPinnedRevisionBundle(api, 'definition-test', 1, signal)).rejects.toThrow('Workflow save 1 was not found.');
		expect(detail).toHaveBeenCalledTimes(MAX_PINNED_DETAIL_PAGES);
	});
});
