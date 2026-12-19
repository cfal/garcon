import {
	WORKFLOW_SEMANTICS,
	type WorkflowDefinition,
	type WorkflowDefinitionResponse,
} from '$shared/workflow-types';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { PullRequestConnection } from '$shared/pull-request-browser';
import type {
	EnablePullRequestTriggerRequest,
	PullRequestTriggerPreviewResponse,
	PullRequestTriggerView,
	PullRequestWorkflowPostResponse,
} from '$shared/pull-request-trigger';
import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import { WorkflowIntentReceipt } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
import { parseStartIntent } from '$lib/workflows/launch/workflow-launch.svelte.js';
import { MemoryIntentReceiptStorage } from '$lib/workflows/__tests__/workflow-receipt-storage.js';
import { WorkflowSaveHeads } from '$lib/workflows/triggers/workflow-save-heads.svelte.js';
import type { WorkflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import WorkflowPullRequestTriggerDialog from '../WorkflowPullRequestTriggerDialog.svelte';
import WorkflowPullRequestPostStatus from '../WorkflowPullRequestPostStatus.svelte';
import WorkflowPullRequestTriggerSetup from '../WorkflowPullRequestTriggerSetup.svelte';

const harness = vi.hoisted(() => ({ saveHeads: null as unknown as WorkflowSaveHeads }));

vi.mock('$lib/context', async (original) => {
	const receipts = new MemoryIntentReceiptStorage();
	return {
		...(await original<typeof import('$lib/context')>()),
		getExecutors: () => ({
			executors: [{ id: 'remote-test', label: 'Test executor' }],
			isReady: () => true,
		}),
		getModelCatalog: () => ({
			forExecutor: () => ({
				getSelectableAgents: () => ['shell'],
				getAgentLabel: () => 'Shell',
				refreshIfStale: async () => {},
			}),
		}),
		getWorkspaceContext: () => ({ current: null }),
		getWorkflowWorkspace: () => ({
			saveHeads: harness.saveHeads,
			publishedStartReceipt: () =>
				new WorkflowIntentReceipt(receipts, 'published-test', parseStartIntent),
		}),
	};
});

const endpoint = '/api/v1/pull-requests/triggers';
const prepared: WorkflowPreparedRevision = {
	revision: {
		definitionId: 'definition-test',
		revision: 2,
		name: 'Test workflow',
		bundleDigest: 'sha256:bundle',
	},
	bundle: {
		semanticsVersion: WORKFLOW_SEMANTICS,
		entry: 'main.py',
		files: { 'main.py': 'return {}' },
	},
	program: { name: 'Test workflow', inputs: {}, actions: [] },
	diagnostics: [],
};
const connection: PullRequestConnection = {
	id: 'connection-test',
	executorId: 'remote-test',
	projectPath: '/synthetic/checkout',
	repository: { host: 'github.example.test', nameWithOwner: 'example/project' },
	url: 'https://github.example.test/example/project',
	viewerLogin: 'test-reviewer',
	updatedAt: '2026-12-11T00:00:00Z',
	scan: { status: 'ok', scannedAt: '2026-12-11T00:00:00Z', message: null },
};
const response: PullRequestTriggerPreviewResponse = {
	configDigest: 'sha256:grant-a',
	postingActor: { login: 'test-reviewer', id: 'actor-a' },
	pulls: [],
	preview: {
		previewDigest: 'sha256:plan',
		bundleDigest: 'sha256:bundle',
		inputsDigest: 'sha256:inputs',
		semanticsVersion: 'garcon-workflows/3 monty-1.7.0',
		budget: { maxLaunches: 1 },
		requiresBypassConfirmation: false,
		actions: [],
		diagnostics: [],
	},
};
const fetcher = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();

function createSaveHeads(overrides: Partial<WorkflowDefinitionApi> = {}): WorkflowSaveHeads {
	const head: WorkflowDefinition = {
		definitionId: 'definition-test',
		name: 'Test workflow',
		revision: 2,
		bundleDigest: 'sha256:bundle',
	};
	return new WorkflowSaveHeads({
		list: async () => ({ definitions: [head] }),
		detail: async (id) => ({
			definition: id === head.definitionId ? head : { ...head, definitionId: id },
			revisions: [head],
		}),
		bundle: async (digest) => ({
			bundleDigest: digest,
			bundle: {
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: 'main.py',
				files: { 'main.py': 'return {}' },
			},
		}),
		validate: async () => ({
			draftRevision: 0,
			bundleDigest: 'sha256:any',
			program: { name: 'Test workflow', inputs: {}, actions: [] },
			diagnostics: [],
		}),
		...overrides,
	});
}

interface RecordedCall {
	url: URL;
	method: string;
	body: unknown;
}

function bundleBody(source: string) {
	return { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: { 'main.py': source } };
}

function validationBody(inputs: Record<string, 'text'> = {}) {
	return {
		draftRevision: 0,
		bundleDigest: 'sha256:any',
		program: { name: 'Test workflow', inputs, actions: [] },
		diagnostics: [],
	};
}

function useFetcher(
	handler: (
		call: RecordedCall,
		init: RequestInit,
	) => Promise<Response | undefined> | Response | undefined,
): RecordedCall[] {
	const calls: RecordedCall[] = [];
	fetcher.mockImplementation(async (rawUrl, init) => {
		const url = new URL(rawUrl, 'http://garcon.test');
		const method = init.method ?? 'GET';
		const body = init.body ? JSON.parse(String(init.body)) : undefined;
		const call = { url, method, body };
		calls.push(call);
		const result = await handler(call, init);
		if (!result) throw new Error(`Unhandled fetch ${method} ${rawUrl}`);
		return result;
	});
	return calls;
}

function reviewPrepared(): WorkflowPreparedRevision {
	return {
		revision: {
			definitionId: 'definition-test',
			name: 'Test workflow',
			revision: 2,
			bundleDigest: 'sha256:bundle',
		},
		bundle: bundleBody('print("latest")'),
		program: { name: 'Test workflow', inputs: { topic: 'text', extra: 'text' }, actions: [] },
		diagnostics: [],
	};
}

function earlierPrepared(): WorkflowPreparedRevision {
	return {
		revision: {
			definitionId: 'definition-test',
			name: 'Test workflow',
			revision: 1,
			bundleDigest: 'sha256:bundle-old',
		},
		bundle: bundleBody('print("old")'),
		program: { name: 'Test workflow', inputs: { topic: 'text', extra: 'text' }, actions: [] },
		diagnostics: [],
	};
}

function earlierTrigger(overrides: Partial<PullRequestTriggerView> = {}): PullRequestTriggerView {
	return {
		id: 'trigger-test',
		generation: 4,
		enabled: false,
		baselineEstablished: true,
		pendingClaim: false,
		remainingFirings: 3,
		config: {
			connectionId: connection.id,
			definitionId: 'definition-test',
			revision: 1,
			target: {
				executorId: connection.executorId,
				projectPath: connection.projectPath,
				agentId: 'shell',
			},
			budget: { maxLaunches: 2 },
			fixedInputs: { removed: 'gone' },
			eventInputs: { topic: 'number' },
			filters: { skipDrafts: true, trustedAuthorsOnly: false, onlyWhenReviewRequested: false },
			debounceMinutes: 2,
			dailyLimit: 4,
			maxFirings: 6,
			postToGithub: true,
		},
		...overrides,
	};
}

beforeEach(() => {
	fetcher.mockReset();
	vi.stubGlobal('fetch', fetcher);
	harness.saveHeads = createSaveHeads();
});
afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
});

function headFor(revision: number, digest: string): WorkflowDefinition {
	return { definitionId: 'definition-test', name: 'Test workflow', revision, bundleDigest: digest };
}

function reviewSaveHeads(getHead: () => WorkflowDefinition): WorkflowSaveHeads {
	return createSaveHeads({
		detail: async (id) => {
			const head = getHead();
			return {
				definition: head.definitionId === id ? head : { ...head, definitionId: id },
				revisions: [head],
			};
		},
	});
}

function reviewFetch(
	getHead: () => WorkflowDefinition,
	options: {
		trigger?: () => PullRequestTriggerView;
		enable?: (call: RecordedCall) => Response | Promise<Response>;
	} = {},
): RecordedCall[] {
	return useFetcher((call) => {
		if (
			call.url.pathname === '/api/v1/workflows/definitions/detail' &&
			call.url.searchParams.get('id') === 'definition-test'
		) {
			const rev1: WorkflowDefinition = {
				definitionId: 'definition-test',
				name: 'Test workflow',
				revision: 1,
				bundleDigest: 'sha256:bundle-old',
			};
			return Response.json({ definition: getHead(), revisions: [rev1] });
		}
		if (call.url.pathname === '/api/v1/workflows/bundles') {
			const digest = call.url.searchParams.get('digest');
			if (digest === 'sha256:bundle-old')
				return Response.json({ bundleDigest: digest, bundle: bundleBody('print("old")') });
			if (digest === 'sha256:bundle-v3')
				return Response.json({ bundleDigest: digest, bundle: bundleBody('print("v3")') });
			if (digest === 'sha256:bundle')
				return Response.json({ bundleDigest: digest, bundle: bundleBody('print("latest")') });
		}
		if (call.url.pathname === '/api/v1/workflows/validate')
			return Response.json(validationBody({ topic: 'text', extra: 'text' }));
		if (call.url.pathname === endpoint && call.method === 'GET') {
			return Response.json({ trigger: (options.trigger ?? earlierTrigger)() });
		}
		if (call.url.pathname === `${endpoint}/preview`) return Response.json(response);
		if (call.url.pathname === `${endpoint}/enable`) {
			if (options.enable) return options.enable(call);
			const body = call.body as { config: PullRequestTriggerView['config'] };
			return Response.json({
				trigger: { ...earlierTrigger(), generation: 5, enabled: true, config: body.config },
			});
		}
		return undefined;
	});
}

async function openReview(
	preparedRevision: WorkflowPreparedRevision = reviewPrepared(),
): Promise<void> {
	render(WorkflowPullRequestTriggerDialog, {
		prepared: preparedRevision,
		connections: [connection],
		onclose: vi.fn(),
	});
	await screen.findByText('Uses earlier save');
	await fireEvent.click(screen.getByRole('button', { name: 'Review & update' }));
	await waitFor(() =>
		expect(screen.getByLabelText('Current').textContent).toContain('print("latest")'),
	);
}

async function previewAndApprove(): Promise<void> {
	await fireEvent.click(await previewButton());
	await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ });
	await fireEvent.click(runConsent());
	await fireEvent.click(postConsent());
	await waitFor(() => expect(enable()).toHaveProperty('disabled', false));
}

function reviewHeadStatus(): string | null {
	return (
		document
			.querySelector('[data-workflow-pr-review-head]')
			?.getAttribute('data-workflow-pr-review-head') ?? null
	);
}

function enable() {
	return screen.getByRole('button', { name: 'Enable trigger' });
}
function runConsent() {
	return screen.getByRole('checkbox', { name: /^Approve future eligible heads/ });
}
function postConsent() {
	return screen.getByRole('checkbox', { name: /^Allow this account to post completed results/ });
}

async function previewButton(): Promise<HTMLElement> {
	const preview = screen.getByRole('button', { name: 'Preview' });
	await waitFor(() => expect(preview).toHaveProperty('disabled', false));
	return preview;
}

async function preparePosting(): Promise<HTMLElement> {
	render(WorkflowPullRequestTriggerDialog, {
		prepared,
		connections: [connection],
		onclose: vi.fn(),
	});
	await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), {
		target: { value: 'shell' },
	});
	await fireEvent.click(
		screen.getByRole('checkbox', { name: 'Include GitHub comments in the preview' }),
	);
	const preview = await previewButton();
	await fireEvent.click(preview);
	await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ });
	return preview;
}

const activeTrigger: PullRequestTriggerView = {
	id: 'trigger-test',
	generation: 3,
	enabled: true,
	baselineEstablished: true,
	pendingClaim: false,
	remainingFirings: 10,
	config: {
		connectionId: connection.id,
		definitionId: prepared.revision.definitionId,
		revision: prepared.revision.revision,
		target: {
			executorId: connection.executorId,
			projectPath: connection.projectPath,
			agentId: 'shell',
		},
		budget: { maxLaunches: 1 },
		fixedInputs: {},
		eventInputs: {},
		filters: { skipDrafts: true, trustedAuthorsOnly: true, onlyWhenReviewRequested: false },
		debounceMinutes: 1,
		dailyLimit: 3,
		maxFirings: 10,
	},
};
const pausedTrigger = { ...activeTrigger, generation: 4, enabled: false };

async function showActiveTrigger(): Promise<HTMLElement> {
	fetcher.mockResolvedValueOnce(Response.json({ trigger: activeTrigger }));
	render(WorkflowPullRequestTriggerDialog, {
		prepared,
		connections: [connection],
		onclose: vi.fn(),
	});
	await screen.findByText(/Enabled, waiting for changes/);
	return screen.getByRole('button', { name: 'Pause trigger' });
}

describe('workflow pull request consent', () => {
	it('previews one manual run with the selected observed head and never enables a trigger or posts', async () => {
		const head = 'a'.repeat(40);
		const onstarted = vi.fn();
		const ready: WorkflowPreparedRevision = {
			...prepared,
			program: {
				name: 'Test workflow',
				inputs: { repository: 'text', number: 'number', observed_head: 'text' },
				actions: [],
			},
		};
		fetcher
			.mockResolvedValueOnce(Response.json({ trigger: null }))
			.mockResolvedValueOnce(
				Response.json({
					connection,
					pulls: [
						{ number: 42, title: 'Synthetic change', state: 'open', headRefOid: head },
						{ number: 43, title: 'Closed change', state: 'closed', headRefOid: head },
					],
				}),
			)
			.mockResolvedValueOnce(Response.json(response.preview))
			.mockResolvedValueOnce(
				Response.json({
					run: {
						runId: 'run-test',
						name: 'Test workflow',
						origin: { kind: 'manual' },
						status: 'running',
						journalVersion: 1,
						archived: false,
						isDraftTest: false,
						bundleDigest: 'sha256:bundle',
						createdAt: connection.updatedAt,
						updatedAt: connection.updatedAt,
					},
				}),
			);
		render(WorkflowPullRequestTriggerDialog, {
			prepared: ready,
			connections: [connection],
			onstarted,
			onclose: vi.fn(),
		});
		expect(screen.getByRole('combobox', { name: 'Executor' })).toHaveProperty('disabled', true);
		expect(screen.getByRole('textbox', { name: 'Folder' })).toHaveProperty('readOnly', true);
		await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), {
			target: { value: 'shell' },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Load open pull requests' }));
		const picker = await screen.findByRole('combobox', { name: 'Pull request' });
		expect(screen.queryByRole('option', { name: /Closed change/ })).toBeNull();
		await fireEvent.change(picker, { target: { value: '42' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Run once' }));
		await screen.findByRole('dialog', { name: /Run Test workflow for example\/project #42/ });
		const start = screen.getByRole('button', { name: 'Start live run' });
		expect(start).toHaveProperty('disabled', true);
		await fireEvent.click(await previewButton());
		await waitFor(() => expect(start).toHaveProperty('disabled', false));
		const launch = {
			source: { published: { definitionId: 'definition-test', revision: 2 } },
			inputs: { repository: connection.repository.nameWithOwner, number: 42, observed_head: head },
			target: {
				executorId: connection.executorId,
				projectPath: connection.projectPath,
				agentId: 'shell',
			},
			budget: { maxLaunches: 1 },
		};
		expect(fetcher.mock.calls[2][0]).toBe('/api/v1/workflows/preview');
		expect(JSON.parse(String(fetcher.mock.calls[2][1].body))).toEqual(launch);
		await fireEvent.click(start);
		await waitFor(() =>
			expect(onstarted).toHaveBeenCalledWith(
				expect.objectContaining({ runId: 'run-test', origin: { kind: 'manual' } }),
			),
		);
		expect(fetcher.mock.calls[3][0]).toBe('/api/v1/workflows/runs');
		expect(JSON.parse(String(fetcher.mock.calls[3][1].body))).toEqual({
			...launch,
			previewDigest: response.preview.previewDigest,
			confirmBypass: false,
			requestId: expect.any(String),
		});
		expect(fetcher).toHaveBeenCalledTimes(4);
	});

	it.each([null, '', '   '])(
		'requires a signed-in viewer and a new confirmation after refresh (%j)',
		async (viewerLogin) => {
			const legacy = { ...connection, legacyReview: true };
			fetcher
				.mockResolvedValueOnce(Response.json({ connections: [{ ...legacy, viewerLogin }] }))
				.mockResolvedValueOnce(Response.json({ connections: [legacy] }));
			render(WorkflowPullRequestTriggerSetup, { prepared, onclose: vi.fn() });
			await screen.findByText(/^Sign in to GitHub on this executor/);
			expect(screen.queryByRole('checkbox', { name: /^Hand over/ })).toBeNull();
			expect(screen.queryByRole('button', { name: 'Hand over connection' })).toBeNull();
			await fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
			expect(await screen.findByRole('checkbox', { name: /^Hand over/ })).toHaveProperty(
				'checked',
				false,
			);
			expect(screen.getByRole('button', { name: 'Hand over connection' })).toHaveProperty(
				'disabled',
				true,
			);
			expect(fetcher.mock.calls.map(([url, init]) => [url, init.method ?? 'GET'])).toEqual([
				['/api/v1/pull-requests', 'GET'],
				['/api/v1/pull-requests', 'GET'],
			]);
		},
	);

	it('invalidates same-revision viewer consent and ignores an old account response while pending', async () => {
		const legacy = { ...connection, legacyReview: true as const };
		const changed = { ...legacy, viewerLogin: 'second-reviewer' };
		const other = { ...legacy, id: 'other-connection' };
		const onconnectionchanged = vi.fn();
		const props = { prepared, connections: [legacy, other], onconnectionchanged, onclose: vi.fn() };
		const view = render(WorkflowPullRequestTriggerDialog, props);
		const checkbox = () => screen.getByRole('checkbox', { name: /^Hand over/ });
		const submit = () => screen.getByRole('button', { name: 'Hand over connection' });
		const picker = () => screen.getByRole('combobox', { name: 'Repository connection' });
		await fireEvent.click(checkbox());
		expect(submit()).toHaveProperty('disabled', false);
		await fireEvent.change(picker(), { target: { value: other.id } });
		expect(checkbox()).toHaveProperty('checked', false);
		await fireEvent.change(picker(), { target: { value: legacy.id } });
		await fireEvent.click(checkbox());
		await view.rerender({ ...props, connections: [changed, other] });
		expect(checkbox()).toHaveProperty('checked', false);
		expect(submit()).toHaveProperty('disabled', true);
		await fireEvent.click(submit());
		expect(fetcher).not.toHaveBeenCalled();

		const reply = Promise.withResolvers<Response>();
		fetcher.mockReturnValueOnce(reply.promise);
		await fireEvent.click(checkbox());
		await fireEvent.click(submit());
		expect(picker()).toHaveProperty('disabled', true);
		expect(JSON.parse(String(fetcher.mock.calls[0][1].body))).toEqual({
			connectionId: changed.id,
			expectedUpdatedAt: changed.updatedAt,
			expectedViewerLogin: changed.viewerLogin,
			confirm: true,
		});
		await view.rerender(props);
		reply.resolve(
			Response.json({ connection: { ...connection, viewerLogin: changed.viewerLogin } }),
		);
		await waitFor(() => expect(picker()).toHaveProperty('disabled', false));
		expect(onconnectionchanged).not.toHaveBeenCalled();
		expect(checkbox()).toHaveProperty('checked', false);
		expect(submit()).toHaveProperty('disabled', true);
		expect(fetcher).toHaveBeenCalledTimes(1);
	});

	it('hands over a legacy connection only on explicit confirmation and uses a read after a lost reply', async () => {
		const legacy = { ...connection, legacyReview: true };
		fetcher
			.mockResolvedValueOnce(Response.json({ connections: [legacy] }))
			.mockRejectedValueOnce(new TypeError('Lost reply'))
			.mockResolvedValueOnce(Response.json({ connections: [connection] }))
			.mockResolvedValueOnce(Response.json({ trigger: null }));
		render(WorkflowPullRequestTriggerSetup, { prepared, onclose: vi.fn() });
		const handover = await screen.findByRole('button', { name: 'Hand over connection' });
		expect(handover).toHaveProperty('disabled', true);
		expect(enable()).toHaveProperty('disabled', true);
		await fireEvent.click(
			screen.getByRole('checkbox', {
				name: 'Hand over this repository connection without enabling a workflow.',
			}),
		);
		await fireEvent.click(handover);
		await screen.findByText(/^The connection may already have been handed over/);
		expect(screen.queryByRole('button', { name: 'Hand over connection' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
		await screen.findByRole('combobox', { name: 'Agent' });
		await waitFor(() => expect(fetcher).toHaveBeenCalledTimes(4));
		expect(fetcher.mock.calls.map(([url, options]) => [url, options.method ?? 'GET'])).toEqual([
			['/api/v1/pull-requests', 'GET'],
			['/api/v1/pull-requests/connections/handover', 'POST'],
			['/api/v1/pull-requests', 'GET'],
			[`${endpoint}?connectionId=${connection.id}`, 'GET'],
		]);
		expect(JSON.parse(String(fetcher.mock.calls[1][1].body))).toEqual({
			connectionId: connection.id,
			expectedUpdatedAt: connection.updatedAt,
			expectedViewerLogin: connection.viewerLogin,
			confirm: true,
		});
		expect(enable()).toHaveProperty('disabled', true);
	});

	it('keeps handover read-only after a failed refresh and requires fresh confirmation if the connection is still legacy', async () => {
		const legacy = { ...connection, legacyReview: true };
		const refreshed = { ...legacy, updatedAt: '2026-12-11T01:00:00Z' };
		const confirmation = 'Hand over this repository connection without enabling a workflow.';
		const handover = () => screen.getByRole('button', { name: 'Hand over connection' });
		const refresh = () => screen.getByRole('button', { name: 'Refresh' });
		const unknown = /^The connection may already have been handed over/;
		fetcher
			.mockResolvedValueOnce(Response.json({ connections: [legacy] }))
			.mockRejectedValueOnce(new TypeError('Lost handover reply'))
			.mockRejectedValueOnce(new TypeError('Refresh unavailable'))
			.mockResolvedValueOnce(Response.json({ connections: [refreshed] }))
			.mockResolvedValueOnce(Response.json({ connection }))
			.mockResolvedValueOnce(Response.json({ trigger: null }));
		render(WorkflowPullRequestTriggerSetup, { prepared, onclose: vi.fn() });
		await screen.findByRole('button', { name: 'Hand over connection' });
		await fireEvent.click(handover());
		expect(fetcher).toHaveBeenCalledTimes(1);
		await fireEvent.click(screen.getByRole('checkbox', { name: confirmation }));
		await fireEvent.click(handover());
		await screen.findByText(unknown);
		await fireEvent.click(refresh());
		await waitFor(() => expect(refresh()).toHaveProperty('disabled', false));
		expect(screen.getByRole('alert').textContent).toMatch(unknown);
		expect(screen.queryByRole('checkbox', { name: confirmation })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Hand over connection' })).toBeNull();
		expect(screen.getByRole('combobox', { name: 'Repository connection' })).toHaveProperty(
			'disabled',
			true,
		);
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		expect(enable()).toHaveProperty('disabled', true);

		await fireEvent.click(refresh());
		const checkbox = await screen.findByRole('checkbox', { name: confirmation });
		expect(checkbox).toHaveProperty('checked', false);
		expect(handover()).toHaveProperty('disabled', true);
		expect(screen.queryByRole('alert')).toBeNull();
		await fireEvent.click(checkbox);
		await fireEvent.click(handover());
		await screen.findByRole('combobox', { name: 'Agent' });
		await waitFor(() => expect(fetcher).toHaveBeenCalledTimes(6));
		expect(fetcher.mock.calls.map(([url, init]) => [url, init.method ?? 'GET'])).toEqual([
			['/api/v1/pull-requests', 'GET'],
			['/api/v1/pull-requests/connections/handover', 'POST'],
			['/api/v1/pull-requests', 'GET'],
			['/api/v1/pull-requests', 'GET'],
			['/api/v1/pull-requests/connections/handover', 'POST'],
			[`${endpoint}?connectionId=${connection.id}`, 'GET'],
		]);
		expect(JSON.parse(String(fetcher.mock.calls[4][1].body))).toEqual({
			connectionId: connection.id,
			expectedUpdatedAt: refreshed.updatedAt,
			expectedViewerLogin: refreshed.viewerLogin,
			confirm: true,
		});
		expect(enable()).toHaveProperty('disabled', true);
	});

	it('sends the exact remote revision and config only after both consents, tied to the newest preview actor', async () => {
		const second = {
			...response,
			configDigest: 'sha256:grant-b',
			postingActor: { login: 'test-reviewer', id: 'actor-b' },
		};
		fetcher
			.mockResolvedValueOnce(Response.json({ trigger: null }))
			.mockResolvedValueOnce(Response.json(response))
			.mockResolvedValueOnce(Response.json(second));
		const preview = await preparePosting();
		await screen.findByText('GitHub account: test-reviewer (ID actor-a)');
		await fireEvent.click(runConsent());
		expect(enable()).toHaveProperty('disabled', true);
		await fireEvent.click(postConsent());
		expect(enable()).toHaveProperty('disabled', false);

		await fireEvent.click(preview);
		await screen.findByText('GitHub account: test-reviewer (ID actor-b)');
		expect(runConsent()).toHaveProperty('checked', false);
		expect(postConsent()).toHaveProperty('checked', false);
		await fireEvent.click(postConsent());
		expect(enable()).toHaveProperty('disabled', true);
		expect(fetcher).toHaveBeenCalledTimes(3);
		await fireEvent.click(runConsent());

		const [previewUrl, previewInit] = fetcher.mock.calls[2];
		expect(previewUrl).toBe(`${endpoint}/preview`);
		const config: EnablePullRequestTriggerRequest['config'] = JSON.parse(String(previewInit.body));
		expect(config).toMatchObject({
			connectionId: connection.id,
			definitionId: prepared.revision.definitionId,
			revision: 2,
			postToGithub: true,
			target: {
				executorId: connection.executorId,
				projectPath: connection.projectPath,
				agentId: 'shell',
			},
		});
		fetcher.mockResolvedValueOnce(
			Response.json({
				trigger: {
					id: 'trigger-test',
					config,
					generation: 1,
					enabled: true,
					baselineEstablished: false,
					pendingClaim: false,
					remainingFirings: 10,
				},
			}),
		);
		await fireEvent.click(enable());
		await screen.findByText(/Setting up the baseline/);
		const [enableUrl, enableInit] = fetcher.mock.calls[3];
		expect(enableUrl).toBe(`${endpoint}/enable`);
		expect(enableInit.method).toBe('POST');
		expect(JSON.parse(String(enableInit.body))).toEqual({
			config,
			configDigest: second.configDigest,
			confirmGithubPosting: true,
		});
	});

	it('uses the current generation to pause and the new generation to replace the trigger', async () => {
		const pause = await showActiveTrigger();
		fetcher
			.mockResolvedValueOnce(Response.json({ trigger: pausedTrigger }))
			.mockResolvedValueOnce(Response.json({ trigger: pausedTrigger }))
			.mockResolvedValueOnce(Response.json(response))
			.mockResolvedValueOnce(Response.json({ trigger: { ...activeTrigger, generation: 5 } }));
		await fireEvent.click(pause);
		await screen.findByText(/^Paused/);
		const [url, init] = fetcher.mock.calls[1];
		expect(url).toBe(`${endpoint}/pause`);
		expect(JSON.parse(String(init.body))).toEqual({
			triggerId: activeTrigger.id,
			expectedGeneration: 3,
		});
		expect(fetcher.mock.calls[2][0]).toBe(`${endpoint}?connectionId=${connection.id}`);

		await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), {
			target: { value: 'shell' },
		});
		await fireEvent.click(await previewButton());
		await fireEvent.click(
			await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ }),
		);
		await fireEvent.click(enable());
		await screen.findByText(/Enabled, waiting for changes/);
		const [enableUrl, enableInit] = fetcher.mock.calls[4];
		expect(enableUrl).toBe(`${endpoint}/enable`);
		expect(JSON.parse(String(enableInit.body))).toEqual({
			config: JSON.parse(String(fetcher.mock.calls[3][1].body)),
			configDigest: response.configDigest,
			expectedGeneration: 4,
		});
	});

	it('locks changes after a lost pause reply until a read-only refresh reconciles the trigger', async () => {
		const pause = await showActiveTrigger();
		fetcher
			.mockRejectedValueOnce(new TypeError('Lost reply'))
			.mockResolvedValueOnce(Response.json({ trigger: pausedTrigger }));
		await fireEvent.click(pause);
		await screen.findByText(/^The change may have been applied/);
		const selector = screen.getByRole('combobox', { name: 'Repository connection' });
		for (const control of [
			selector,
			pause,
			enable(),
			screen.getByRole('button', { name: 'Preview' }),
		]) {
			expect(control).toHaveProperty('disabled', true);
		}
		await fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
		await screen.findByText(/^Paused/);
		expect(selector).toHaveProperty('disabled', false);
		expect(fetcher.mock.calls.map(([url, init]) => [init.method ?? 'GET', url])).toEqual([
			['GET', `${endpoint}?connectionId=${connection.id}`],
			['POST', `${endpoint}/pause`],
			['GET', `${endpoint}?connectionId=${connection.id}`],
		]);
	});

	it('refuses posting without a verified actor and clears both consents after editing the config', async () => {
		fetcher
			.mockResolvedValueOnce(Response.json({ trigger: null }))
			.mockResolvedValueOnce(Response.json({ ...response, postingActor: null }))
			.mockResolvedValueOnce(Response.json(response));
		const preview = await preparePosting();
		await screen.findByText(/No authenticated posting account was confirmed/);
		await fireEvent.click(runConsent());
		expect(enable()).toHaveProperty('disabled', true);
		await fireEvent.click(preview);
		await screen.findByRole('checkbox', { name: /^Allow this account to post completed results/ });
		await fireEvent.click(runConsent());
		await fireEvent.click(postConsent());
		expect(enable()).toHaveProperty('disabled', false);
		await fireEvent.input(screen.getByRole('spinbutton', { name: 'Daily limit' }), {
			target: { value: '3' },
		});
		expect(screen.queryByRole('checkbox', { name: /^Approve future eligible heads/ })).toBeNull();
		expect(
			screen.queryByRole('checkbox', { name: /^Allow this account to post completed results/ }),
		).toBeNull();
		expect(enable()).toHaveProperty('disabled', true);
		expect(fetcher).toHaveBeenCalledTimes(3);
	});

	it('reviews an earlier save with source diff, mapping changes and prior allowance before fresh consent', async () => {
		const latest = reviewPrepared();
		const oldSource = bundleBody('print("old")');
		const earlier = earlierTrigger();
		const preview = { ...response, configDigest: 'sha256:review-grant' };
		const calls = useFetcher((call) => {
			if (
				call.url.pathname === '/api/v1/workflows/definitions/detail' &&
				call.url.searchParams.get('id') === 'definition-test'
			) {
				const cursor = call.url.searchParams.get('cursor');
				const rev1: WorkflowDefinition = {
					definitionId: 'definition-test',
					name: 'Test workflow',
					revision: 1,
					bundleDigest: 'sha256:bundle-old',
				};
				if (!cursor)
					return Response.json({
						definition: latest.revision,
						revisions: [latest.revision],
						nextCursor: 'cursor-1',
					});
				if (cursor === 'cursor-1')
					return Response.json({ definition: latest.revision, revisions: [rev1] });
			}
			if (
				call.url.pathname === '/api/v1/workflows/bundles' &&
				call.url.searchParams.get('digest') === 'sha256:bundle-old'
			) {
				return Response.json({ bundleDigest: 'sha256:bundle-old', bundle: oldSource });
			}
			if (call.url.pathname === endpoint && call.method === 'GET')
				return Response.json({ trigger: earlier });
			if (call.url.pathname === `${endpoint}/preview`) return Response.json(preview);
			if (call.url.pathname === `${endpoint}/enable`) {
				const body = call.body as { config: PullRequestTriggerView['config'] };
				return Response.json({
					trigger: { ...earlier, generation: 5, enabled: true, config: body.config },
				});
			}
			return undefined;
		});
		render(WorkflowPullRequestTriggerDialog, {
			prepared: latest,
			connections: [connection],
			onclose: vi.fn(),
		});
		expect(await screen.findByText('Uses earlier save')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Review & update' }));
		await waitFor(() => {
			expect(screen.getByLabelText('Previous').textContent).toContain('print("old")');
			expect(screen.getByLabelText('Current').textContent).toContain('print("latest")');
		});
		expect(
			calls
				.filter((call) => call.url.pathname === '/api/v1/workflows/definitions/detail')
				.map((call) => call.url.searchParams.get('cursor')),
		).toEqual([null, 'cursor-1']);
		const topic = document.querySelector('[data-workflow-pr-review-input="topic"]');
		expect(topic?.textContent).toContain('Pull request number');
		expect(topic?.textContent).toContain('(empty)');
		const removed = document.querySelector('[data-workflow-pr-review-input="removed"]');
		expect(removed?.textContent).toContain('Fixed: gone');
		expect(removed?.textContent).toContain('Not used');
		const allowance = document.querySelector('[data-workflow-pr-review-row="Remaining firings"]');
		expect(allowance?.textContent).toContain('3');
		expect(allowance?.textContent).toContain('6');
		const posting = document.querySelector('[data-workflow-pr-review-row="GitHub posting"]');
		expect(posting?.textContent).toContain('On');
		expect(screen.getByText(/A replacement starts a fresh firing allowance/)).toBeTruthy();
		expect(screen.getByText(/Automatic posting needs a fresh preview/)).toBeTruthy();

		await fireEvent.click(await previewButton());
		await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ });
		expect(
			screen.getByRole('checkbox', { name: /^Allow this account to post completed results/ }),
		).toHaveProperty('checked', false);
		expect(enable()).toHaveProperty('disabled', true);
		await fireEvent.click(
			screen.getByRole('checkbox', { name: /^Allow this account to post completed results/ }),
		);
		expect(enable()).toHaveProperty('disabled', true);
		await fireEvent.click(screen.getByRole('checkbox', { name: /^Approve future eligible heads/ }));
		expect(enable()).toHaveProperty('disabled', false);
		const previewCall = calls.find((call) => call.url.pathname === `${endpoint}/preview`);
		expect(previewCall?.body).toEqual({
			connectionId: connection.id,
			definitionId: 'definition-test',
			revision: 2,
			target: {
				executorId: connection.executorId,
				projectPath: connection.projectPath,
				agentId: 'shell',
			},
			budget: { maxLaunches: 2 },
			fixedInputs: { topic: '', extra: '' },
			eventInputs: {},
			filters: { skipDrafts: true, trustedAuthorsOnly: false, onlyWhenReviewRequested: false },
			debounceMinutes: 2,
			dailyLimit: 4,
			maxFirings: 6,
			postToGithub: true,
		});

		await fireEvent.input(screen.getByRole('spinbutton', { name: 'Daily limit' }), {
			target: { value: '5' },
		});
		expect(screen.queryByRole('checkbox', { name: /^Approve future eligible heads/ })).toBeNull();
		expect(
			screen.queryByRole('checkbox', { name: /^Allow this account to post completed results/ }),
		).toBeNull();
		expect(enable()).toHaveProperty('disabled', true);
		await fireEvent.click(screen.getByRole('button', { name: 'Preview' }));
		await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ });
		await fireEvent.click(screen.getByRole('checkbox', { name: /^Approve future eligible heads/ }));
		await fireEvent.click(
			screen.getByRole('checkbox', { name: /^Allow this account to post completed results/ }),
		);
		await waitFor(() => expect(enable()).toHaveProperty('disabled', false));
		await fireEvent.click(enable());
		await screen.findByText(/Enabled, waiting for changes/);
		expect(document.querySelector('[data-workflow-pr-review]')).toBeNull();
		const enableCall = calls.find((call) => call.url.pathname === `${endpoint}/enable`);
		expect(enableCall?.body).toEqual({
			config: expect.objectContaining({
				definitionId: 'definition-test',
				revision: 2,
				dailyLimit: 5,
				maxFirings: 6,
				postToGithub: true,
			}),
			configDigest: 'sha256:review-grant',
			confirmGithubPosting: true,
			expectedGeneration: 4,
		});
	});

	it('requires an explicit pause and refetched paused generation before reviewing, and cancel leaves it paused', async () => {
		const enabledEarlier = earlierTrigger({ enabled: true, generation: 3 });
		const pausedEarlier = earlierTrigger({ enabled: false, generation: 4 });
		const onclose = vi.fn();
		let reads = 0;
		const calls = useFetcher((call) => {
			if (call.url.pathname === endpoint && call.method === 'GET') {
				reads += 1;
				return Response.json({ trigger: reads === 1 ? enabledEarlier : pausedEarlier });
			}
			if (call.url.pathname === `${endpoint}/pause`)
				return Response.json({ trigger: pausedEarlier });
			return undefined;
		});
		render(WorkflowPullRequestTriggerDialog, {
			prepared: reviewPrepared(),
			connections: [connection],
			onclose,
		});
		expect(await screen.findByText('Uses earlier save')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Review & update' })).toHaveProperty(
			'disabled',
			true,
		);
		const pause = screen.getByRole('button', { name: 'Pause trigger' });
		expect(pause).toHaveProperty('disabled', false);
		await fireEvent.click(pause);
		await screen.findByText(/^Paused/);
		expect(
			calls.filter((call) => call.url.pathname === `${endpoint}/pause`).map((call) => call.body),
		).toEqual([{ triggerId: 'trigger-test', expectedGeneration: 3 }]);
		expect(reads).toBe(2);
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Review & update' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		expect(onclose).toHaveBeenCalledTimes(1);
		expect(calls.some((call) => call.url.pathname === `${endpoint}/enable`)).toBe(false);
	});

	it('requires explicit replacement review for a different workflow and pins the new save to its own definition', async () => {
		const other: WorkflowDefinition = {
			definitionId: 'definition-other',
			name: 'Other workflow',
			revision: 1,
			bundleDigest: 'sha256:other',
		};
		const otherTrigger = earlierTrigger({
			config: { ...earlierTrigger().config, definitionId: 'definition-other', revision: 1 },
		});
		const base = prepared;
		harness.saveHeads = createSaveHeads({
			detail: async (id) => ({
				definition: id === 'definition-test' ? base.revision : other,
				revisions: [id === 'definition-test' ? base.revision : other],
			}),
		});
		const calls = useFetcher((call) => {
			if (
				call.url.pathname === '/api/v1/workflows/definitions/detail' &&
				call.url.searchParams.get('id') === 'definition-other'
			) {
				return Response.json({ definition: other, revisions: [other] });
			}
			if (
				call.url.pathname === '/api/v1/workflows/bundles' &&
				call.url.searchParams.get('digest') === 'sha256:other'
			) {
				return Response.json({
					bundleDigest: 'sha256:other',
					bundle: bundleBody('return {"other": true}'),
				});
			}
			if (call.url.pathname === endpoint && call.method === 'GET')
				return Response.json({ trigger: otherTrigger });
			if (call.url.pathname === `${endpoint}/preview`) return Response.json(response);
			if (call.url.pathname === `${endpoint}/enable`) {
				const body = call.body as { config: PullRequestTriggerView['config'] };
				return Response.json({
					trigger: { ...otherTrigger, generation: 5, enabled: true, config: body.config },
				});
			}
			return undefined;
		});
		render(WorkflowPullRequestTriggerDialog, {
			prepared: base,
			connections: [connection],
			onclose: vi.fn(),
		});
		expect(await screen.findByText('This connection uses a different workflow')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		expect(enable()).toHaveProperty('disabled', true);
		await fireEvent.click(screen.getByRole('button', { name: 'Review replacement' }));
		await waitFor(() => {
			expect(screen.getByLabelText('Previous').textContent).toContain('other');
			expect(screen.getByLabelText('Current').textContent).toContain('return {}');
		});
		await fireEvent.click(await previewButton());
		await fireEvent.click(
			await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ }),
		);
		await fireEvent.click(
			screen.getByRole('checkbox', { name: /^Allow this account to post completed results/ }),
		);
		await fireEvent.click(enable());
		await screen.findByText(/Enabled, waiting for changes/);
		const previewCall = calls.find((call) => call.url.pathname === `${endpoint}/preview`);
		expect(previewCall?.body).toEqual(
			expect.objectContaining({ definitionId: 'definition-test', revision: 2 }),
		);
		const enableCall = calls.find((call) => call.url.pathname === `${endpoint}/enable`);
		expect(enableCall?.body).toEqual({
			config: expect.objectContaining({ definitionId: 'definition-test', revision: 2 }),
			configDigest: response.configDigest,
			confirmGithubPosting: true,
			expectedGeneration: 4,
		});
	});

	it('invalidates a review preview when the latest save changes and reloads the new save', async () => {
		const latest = reviewPrepared();
		const earlier = earlierTrigger();
		let head: WorkflowDefinition = latest.revision;
		const rev1: WorkflowDefinition = {
			definitionId: 'definition-test',
			name: 'Test workflow',
			revision: 1,
			bundleDigest: 'sha256:bundle-old',
		};
		harness.saveHeads = createSaveHeads({
			detail: async (id) => ({
				definition: id === head.definitionId ? head : { ...head, definitionId: id },
				revisions: [head],
			}),
		});
		const calls = useFetcher((call) => {
			if (
				call.url.pathname === '/api/v1/workflows/definitions/detail' &&
				call.url.searchParams.get('id') === 'definition-test'
			) {
				return Response.json({ definition: head, revisions: [rev1] });
			}
			if (call.url.pathname === '/api/v1/workflows/bundles') {
				const digest = call.url.searchParams.get('digest');
				if (digest === 'sha256:bundle-old')
					return Response.json({ bundleDigest: digest, bundle: bundleBody('print("old")') });
				if (digest === 'sha256:bundle-v3')
					return Response.json({ bundleDigest: digest, bundle: bundleBody('print("v3")') });
			}
			if (call.url.pathname === '/api/v1/workflows/validate')
				return Response.json(validationBody());
			if (call.url.pathname === endpoint && call.method === 'GET')
				return Response.json({ trigger: earlier });
			if (call.url.pathname === `${endpoint}/preview`) return Response.json(response);
			return undefined;
		});
		render(WorkflowPullRequestTriggerDialog, {
			prepared: latest,
			connections: [connection],
			onclose: vi.fn(),
		});
		await screen.findByText('Uses earlier save');
		await fireEvent.click(screen.getByRole('button', { name: 'Review & update' }));
		await waitFor(() =>
			expect(screen.getByLabelText('Current').textContent).toContain('print("latest")'),
		);
		await fireEvent.click(await previewButton());
		await fireEvent.click(
			await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ }),
		);
		await fireEvent.click(
			screen.getByRole('checkbox', { name: /^Allow this account to post completed results/ }),
		);
		expect(enable()).toHaveProperty('disabled', false);

		head = {
			definitionId: 'definition-test',
			name: 'Test workflow',
			revision: 3,
			bundleDigest: 'sha256:bundle-v3',
		};
		await act(async () => {
			await harness.saveHeads.refresh('definition-test');
		});
		await screen.findByText(/The latest save changed during review/);
		expect(screen.queryByRole('checkbox', { name: /^Approve future eligible heads/ })).toBeNull();
		expect(enable()).toHaveProperty('disabled', true);
		await waitFor(() =>
			expect(screen.getByLabelText('Current').textContent).toContain('print("v3")'),
		);
		expect(
			calls.some(
				(call) =>
					call.url.pathname === '/api/v1/workflows/bundles' &&
					call.url.searchParams.get('digest') === 'sha256:bundle-v3',
			),
		).toBe(true);
		expect(
			calls.some(
				(call) => call.url.pathname === '/api/v1/workflows/validate' && call.method === 'POST',
			),
		).toBe(true);
		await fireEvent.click(await previewButton());
		await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ });
		const previewCalls = calls.filter((call) => call.url.pathname === `${endpoint}/preview`);
		expect(previewCalls.at(-1)?.body).toEqual(
			expect.objectContaining({ definitionId: 'definition-test', revision: 3 }),
		);
	});

	it('shows neutral checking and unavailable save states without blocking pause', async () => {
		const pending = Promise.withResolvers<WorkflowDefinitionResponse>();
		harness.saveHeads = createSaveHeads({ detail: () => pending.promise });
		let reads = 0;
		const calls = useFetcher((call) => {
			if (call.url.pathname === endpoint && call.method === 'GET') {
				reads += 1;
				return Response.json({ trigger: reads === 1 ? activeTrigger : pausedTrigger });
			}
			if (call.url.pathname === `${endpoint}/pause`)
				return Response.json({ trigger: pausedTrigger });
			return undefined;
		});
		render(WorkflowPullRequestTriggerDialog, {
			prepared,
			connections: [connection],
			onclose: vi.fn(),
		});
		expect(await screen.findByText('Checking save')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Pause trigger' })).toHaveProperty('disabled', false);
		await act(async () => {
			pending.reject(new Error('Unavailable'));
		});
		expect(await screen.findByText('Save unavailable')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Check save again' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Pause trigger' })).toHaveProperty('disabled', false);
		await fireEvent.click(screen.getByRole('button', { name: 'Pause trigger' }));
		await screen.findByText(/^Paused/);
		expect(calls.some((call) => call.url.pathname === `${endpoint}/pause`)).toBe(true);
	});

	it('requires reconciliation after a lost replacement enable reply', async () => {
		const latest = reviewPrepared();
		const earlier = earlierTrigger();
		const replaced = earlierTrigger({
			generation: 5,
			enabled: true,
			config: { ...earlier.config, revision: 2 },
		});
		let reads = 0;
		const calls = useFetcher((call) => {
			if (
				call.url.pathname === '/api/v1/workflows/definitions/detail' &&
				call.url.searchParams.get('id') === 'definition-test'
			) {
				const rev1: WorkflowDefinition = {
					definitionId: 'definition-test',
					name: 'Test workflow',
					revision: 1,
					bundleDigest: 'sha256:bundle-old',
				};
				return Response.json({ definition: latest.revision, revisions: [rev1] });
			}
			if (
				call.url.pathname === '/api/v1/workflows/bundles' &&
				call.url.searchParams.get('digest') === 'sha256:bundle-old'
			) {
				return Response.json({
					bundleDigest: 'sha256:bundle-old',
					bundle: bundleBody('print("old")'),
				});
			}
			if (call.url.pathname === endpoint && call.method === 'GET') {
				reads += 1;
				return Response.json({ trigger: reads === 1 ? earlier : replaced });
			}
			if (call.url.pathname === `${endpoint}/preview`) return Response.json(response);
			if (call.url.pathname === `${endpoint}/enable`)
				return Promise.reject(new TypeError('Lost reply'));
			return undefined;
		});
		render(WorkflowPullRequestTriggerDialog, {
			prepared: latest,
			connections: [connection],
			onclose: vi.fn(),
		});
		await screen.findByText('Uses earlier save');
		await fireEvent.click(screen.getByRole('button', { name: 'Review & update' }));
		await waitFor(() =>
			expect(screen.getByLabelText('Current').textContent).toContain('print("latest")'),
		);
		await fireEvent.click(await previewButton());
		await fireEvent.click(
			await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ }),
		);
		await fireEvent.click(
			screen.getByRole('checkbox', { name: /^Allow this account to post completed results/ }),
		);
		await fireEvent.click(enable());
		await screen.findByText(/The change may have been applied/);
		expect(document.querySelector('[data-workflow-pr-review]')).toBeNull();
		expect(screen.getByRole('combobox', { name: 'Repository connection' })).toHaveProperty(
			'disabled',
			true,
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
		await screen.findByText(/Enabled, waiting for changes/);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/enable`)).toHaveLength(1);
		expect(reads).toBe(2);
	});

	it('rechecks the latest save before previewing a review and refreshes when it moved without a visibility signal', async () => {
		let head = headFor(2, 'sha256:bundle');
		harness.saveHeads = reviewSaveHeads(() => head);
		const calls = reviewFetch(() => head);
		await openReview();
		head = headFor(3, 'sha256:bundle-v3');
		await fireEvent.click(await previewButton());
		await screen.findByText(/The latest save changed during review/);
		await waitFor(() =>
			expect(screen.getByLabelText('Current').textContent).toContain('print("v3")'),
		);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/preview`)).toHaveLength(0);
		expect(screen.queryByRole('checkbox', { name: /^Approve future eligible heads/ })).toBeNull();
		await fireEvent.click(await previewButton());
		await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ });
		const previewCall = calls.filter((call) => call.url.pathname === `${endpoint}/preview`).at(-1);
		expect(previewCall?.body).toEqual(
			expect.objectContaining({ definitionId: 'definition-test', revision: 3 }),
		);
	});

	it('rechecks the latest save before replacement enable and clears consent when it moved without a visibility signal', async () => {
		let head = headFor(2, 'sha256:bundle');
		harness.saveHeads = reviewSaveHeads(() => head);
		const calls = reviewFetch(() => head);
		await openReview();
		await previewAndApprove();
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/preview`)).toHaveLength(1);
		head = headFor(3, 'sha256:bundle-v3');
		await fireEvent.click(enable());
		await screen.findByText(/The latest save changed during review/);
		await waitFor(() =>
			expect(screen.getByLabelText('Current').textContent).toContain('print("v3")'),
		);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/enable`)).toHaveLength(0);
		expect(screen.queryByRole('checkbox', { name: /^Approve future eligible heads/ })).toBeNull();
		expect(enable()).toHaveProperty('disabled', true);
		await previewAndApprove();
		await fireEvent.click(enable());
		await screen.findByText(/Enabled, waiting for changes/);
		const enableCalls = calls.filter((call) => call.url.pathname === `${endpoint}/enable`);
		expect(enableCalls).toHaveLength(1);
		expect(enableCalls[0].body).toEqual(
			expect.objectContaining({
				config: expect.objectContaining({ definitionId: 'definition-test', revision: 3 }),
				expectedGeneration: 4,
			}),
		);
	});

	it('treats a same-content new save as a changed head during review', async () => {
		let head = headFor(2, 'sha256:bundle');
		harness.saveHeads = reviewSaveHeads(() => head);
		const calls = reviewFetch(() => head);
		await openReview();
		await previewAndApprove();
		head = headFor(3, 'sha256:bundle');
		await fireEvent.click(enable());
		await screen.findByText(/The latest save changed during review/);
		await waitFor(() =>
			expect(
				calls.some(
					(call) =>
						call.url.pathname === '/api/v1/workflows/validate' &&
						(call.body as { draftRevision: number }).draftRevision === 3,
				),
			).toBe(true),
		);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/enable`)).toHaveLength(0);
		expect(screen.queryByRole('checkbox', { name: /^Approve future eligible heads/ })).toBeNull();
		await previewAndApprove();
		const previewCall = calls.filter((call) => call.url.pathname === `${endpoint}/preview`).at(-1);
		expect(previewCall?.body).toEqual(
			expect.objectContaining({ definitionId: 'definition-test', revision: 3 }),
		);
		await fireEvent.click(enable());
		await screen.findByText(/Enabled, waiting for changes/);
		const enableCall = calls.filter((call) => call.url.pathname === `${endpoint}/enable`)[0];
		expect(enableCall.body).toEqual(
			expect.objectContaining({
				config: expect.objectContaining({ definitionId: 'definition-test', revision: 3 }),
			}),
		);
	});

	it('blocks review preview when the latest save cannot be checked and recovers without losing edits', async () => {
		let mode: 'ready' | 'fail' = 'ready';
		const head = headFor(2, 'sha256:bundle');
		harness.saveHeads = createSaveHeads({
			detail: async (id) => {
				if (mode === 'fail') throw new Error('Unavailable');
				return {
					definition: id === head.definitionId ? head : { ...head, definitionId: id },
					revisions: [head],
				};
			},
		});
		const calls = reviewFetch(() => head);
		await openReview();
		await fireEvent.input(screen.getByRole('spinbutton', { name: 'Daily limit' }), {
			target: { value: '5' },
		});
		mode = 'fail';
		await fireEvent.click(await previewButton());
		await waitFor(() => expect(reviewHeadStatus()).toBe('missing'));
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/preview`)).toHaveLength(0);
		expect(screen.getByRole('spinbutton', { name: 'Daily limit' })).toHaveProperty('value', '5');
		expect(screen.getByLabelText('Current').textContent).toContain('print("latest")');
		expect(enable()).toHaveProperty('disabled', true);
		mode = 'ready';
		await fireEvent.click(document.querySelector('[data-workflow-pr-review-check-save]')!);
		await waitFor(() => expect(reviewHeadStatus()).toBeNull());
		expect(screen.getByRole('spinbutton', { name: 'Daily limit' })).toHaveProperty('value', '5');
		expect(enable()).toHaveProperty('disabled', true);
	});

	it('clears review consent when replacement enable finds the latest save unavailable and recovers without losing edits', async () => {
		let mode: 'ready' | 'fail' = 'ready';
		const head = headFor(2, 'sha256:bundle');
		harness.saveHeads = createSaveHeads({
			detail: async (id) => {
				if (mode === 'fail') throw new Error('Unavailable');
				return {
					definition: id === head.definitionId ? head : { ...head, definitionId: id },
					revisions: [head],
				};
			},
		});
		const calls = reviewFetch(() => head);
		await openReview();
		await previewAndApprove();
		mode = 'fail';
		await fireEvent.click(enable());
		await waitFor(() => expect(reviewHeadStatus()).toBe('missing'));
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/enable`)).toHaveLength(0);
		expect(screen.queryByRole('checkbox', { name: /^Approve future eligible heads/ })).toBeNull();
		expect(enable()).toHaveProperty('disabled', true);
		expect(screen.getByLabelText('Current').textContent).toContain('print("latest")');
		mode = 'ready';
		await fireEvent.click(document.querySelector('[data-workflow-pr-review-check-save]')!);
		await waitFor(() => expect(reviewHeadStatus()).toBeNull());
		expect(enable()).toHaveProperty('disabled', true);
		await previewAndApprove();
		await fireEvent.click(enable());
		await screen.findByText(/Enabled, waiting for changes/);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/enable`)).toHaveLength(1);
	});

	it('blocks approval while a visibility refresh checks an unchanged head without losing edits or consent', async () => {
		const head = headFor(2, 'sha256:bundle');
		let pendingLookup: PromiseWithResolvers<WorkflowDefinitionResponse> | null = null;
		let failLookup = false;
		harness.saveHeads = createSaveHeads({
			detail: (id) => {
				if (failLookup) return Promise.reject(new Error('Unavailable'));
				if (pendingLookup) return pendingLookup.promise;
				return Promise.resolve({
					definition: id === head.definitionId ? head : { ...head, definitionId: id },
					revisions: [head],
				});
			},
		});
		reviewFetch(() => head);
		await openReview();
		await fireEvent.input(screen.getByRole('spinbutton', { name: 'Daily limit' }), {
			target: { value: '5' },
		});
		await fireEvent.input(screen.getByRole('textbox', { name: 'topic (text)' }), {
			target: { value: 'edited' },
		});
		await previewAndApprove();
		expect(screen.getByRole('checkbox', { name: 'Skip drafts' })).toHaveProperty('checked', true);
		expect(
			screen.getByRole('checkbox', { name: 'Include GitHub comments in the preview' }),
		).toHaveProperty('checked', true);
		expect(
			screen.getByRole('checkbox', { name: /^Allow this account to post completed results/ }),
		).toHaveProperty('checked', true);
		pendingLookup = Promise.withResolvers<WorkflowDefinitionResponse>();
		await act(async () => {
			harness.saveHeads.invalidate();
		});
		await waitFor(() => expect(reviewHeadStatus()).toBe('checking'));
		expect(enable()).toHaveProperty('disabled', true);
		expect(screen.queryByText(/The latest save changed during review/)).toBeNull();
		expect(screen.getByRole('spinbutton', { name: 'Daily limit' })).toHaveProperty('value', '5');
		expect(screen.getByRole('textbox', { name: 'topic (text)' })).toHaveProperty('value', 'edited');
		expect(
			screen.getByRole('checkbox', { name: /^Allow this account to post completed results/ }),
		).toHaveProperty('checked', true);
		await act(async () => {
			pendingLookup!.resolve({ definition: head, revisions: [head] });
			pendingLookup = null;
		});
		await waitFor(() => expect(reviewHeadStatus()).toBeNull());
		expect(enable()).toHaveProperty('disabled', false);
		expect(screen.getByRole('spinbutton', { name: 'Daily limit' })).toHaveProperty('value', '5');
		expect(screen.getByRole('textbox', { name: 'topic (text)' })).toHaveProperty('value', 'edited');
		expect(screen.queryByText(/The latest save changed during review/)).toBeNull();

		failLookup = true;
		await act(async () => {
			harness.saveHeads.invalidate();
		});
		await waitFor(() => expect(reviewHeadStatus()).toBe('missing'));
		expect(enable()).toHaveProperty('disabled', true);
		expect(screen.queryByRole('checkbox', { name: /^Approve future eligible heads/ })).toBeNull();
		expect(screen.getByRole('spinbutton', { name: 'Daily limit' })).toHaveProperty('value', '5');
		expect(screen.getByRole('textbox', { name: 'topic (text)' })).toHaveProperty('value', 'edited');
		expect(
			screen.getByRole('checkbox', { name: 'Include GitHub comments in the preview' }),
		).toHaveProperty('checked', true);
		failLookup = false;
		await fireEvent.click(document.querySelector('[data-workflow-pr-review-check-save]')!);
		await waitFor(() => expect(reviewHeadStatus()).toBeNull());
		expect(screen.getByRole('spinbutton', { name: 'Daily limit' })).toHaveProperty('value', '5');
		expect(screen.getByRole('textbox', { name: 'topic (text)' })).toHaveProperty('value', 'edited');
		expect(enable()).toHaveProperty('disabled', true);
	});

	it('bounds invalidated enable checks and retains consent for an explicit retry', async () => {
		const head = headFor(2, 'sha256:bundle');
		let hints = 0;
		let reads = 0;
		harness.saveHeads = createSaveHeads({
			detail: async () => {
				reads++;
				if (hints > 0) {
					hints--;
					harness.saveHeads.markStale();
				}
				return { definition: head, revisions: [head] };
			},
		});
		const calls = reviewFetch(() => head);
		await openReview();
		await previewAndApprove();
		const before = reads;
		hints = 2;
		await fireEvent.click(await previewButton());
		await screen.findByText("Couldn't check the latest save");
		expect(reads).toBe(before + 2);
		expect(runConsent()).toHaveProperty('checked', true);
		expect(postConsent()).toHaveProperty('checked', true);
		hints = 3;
		await fireEvent.click(enable());
		await waitFor(() => expect(enable()).toHaveProperty('disabled', false));
		expect(reads).toBe(before + 4);
		expect(runConsent()).toHaveProperty('checked', true);
		expect(postConsent()).toHaveProperty('checked', true);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/enable`)).toHaveLength(0);
		await fireEvent.click(enable());
		await screen.findByText(/Enabled, waiting for changes/);
		expect(reads).toBe(before + 6);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/enable`)).toHaveLength(1);
	});

	it('retains an approved review across an unrelated stale hint and revalidates before enabling', async () => {
		const head = headFor(2, 'sha256:bundle');
		let detailCalls = 0;
		harness.saveHeads = createSaveHeads({
			detail: async (id) => {
				detailCalls += 1;
				return {
					definition: head.definitionId === id ? head : { ...head, definitionId: id },
					revisions: [head],
				};
			},
		});
		const calls = reviewFetch(() => head);
		await openReview();
		await fireEvent.input(screen.getByRole('spinbutton', { name: 'Daily limit' }), {
			target: { value: '5' },
		});
		await fireEvent.input(screen.getByRole('textbox', { name: 'topic (text)' }), {
			target: { value: 'edited' },
		});
		await previewAndApprove();
		const callsBeforeStale = detailCalls;
		await act(async () => {
			harness.saveHeads.markStale();
		});
		expect(detailCalls).toBe(callsBeforeStale);
		expect(reviewHeadStatus()).toBeNull();
		expect(screen.queryByText('Save unavailable')).toBeNull();
		expect(screen.getByRole('spinbutton', { name: 'Daily limit' })).toHaveProperty('value', '5');
		expect(screen.getByRole('textbox', { name: 'topic (text)' })).toHaveProperty('value', 'edited');
		expect(screen.getByRole('checkbox', { name: /^Approve future eligible heads/ })).toHaveProperty(
			'checked',
			true,
		);
		expect(
			screen.getByRole('checkbox', { name: /^Allow this account to post completed results/ }),
		).toHaveProperty('checked', true);
		expect(enable()).toHaveProperty('disabled', false);
		expect(document.querySelector('[data-workflow-preview-summary]')).not.toBeNull();
		await fireEvent.click(enable());
		await screen.findByText(/Enabled, waiting for changes/);
		expect(detailCalls).toBe(callsBeforeStale + 1);
		const enableCall = calls.filter((call) => call.url.pathname === `${endpoint}/enable`)[0];
		expect(enableCall.body).toEqual(
			expect.objectContaining({
				config: expect.objectContaining({
					definitionId: 'definition-test',
					revision: 2,
					dailyLimit: 5,
					fixedInputs: { topic: 'edited', extra: '' },
				}),
				expectedGeneration: 4,
			}),
		);
	});

	it('revalidates a stale head before previewing and rejects a changed head', async () => {
		let head = headFor(2, 'sha256:bundle');
		let detailCalls = 0;
		harness.saveHeads = createSaveHeads({
			detail: async (id) => {
				detailCalls += 1;
				return {
					definition: head.definitionId === id ? head : { ...head, definitionId: id },
					revisions: [head],
				};
			},
		});
		const calls = reviewFetch(() => head);
		await openReview();
		await previewAndApprove();
		const callsBeforeStale = detailCalls;
		await act(async () => {
			harness.saveHeads.markStale();
		});
		expect(detailCalls).toBe(callsBeforeStale);
		head = headFor(3, 'sha256:bundle-v3');
		await fireEvent.click(await previewButton());
		await screen.findByText(/The latest save changed during review/);
		await waitFor(() =>
			expect(screen.getByLabelText('Current').textContent).toContain('print("v3")'),
		);
		expect(detailCalls).toBeGreaterThan(callsBeforeStale);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/preview`)).toHaveLength(1);
		expect(screen.queryByRole('checkbox', { name: /^Approve future eligible heads/ })).toBeNull();
		expect(enable()).toHaveProperty('disabled', true);
	});

	it('revalidates a stale head before enabling and rejects a changed head', async () => {
		let head = headFor(2, 'sha256:bundle');
		let detailCalls = 0;
		harness.saveHeads = createSaveHeads({
			detail: async (id) => {
				detailCalls += 1;
				return {
					definition: head.definitionId === id ? head : { ...head, definitionId: id },
					revisions: [head],
				};
			},
		});
		const calls = reviewFetch(() => head);
		await openReview();
		await previewAndApprove();
		const callsBeforeStale = detailCalls;
		await act(async () => {
			harness.saveHeads.markStale();
		});
		expect(detailCalls).toBe(callsBeforeStale);
		head = headFor(3, 'sha256:bundle-v3');
		await fireEvent.click(enable());
		await screen.findByText(/The latest save changed during review/);
		await waitFor(() =>
			expect(screen.getByLabelText('Current').textContent).toContain('print("v3")'),
		);
		expect(detailCalls).toBeGreaterThan(callsBeforeStale);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/enable`)).toHaveLength(0);
		expect(screen.queryByRole('checkbox', { name: /^Approve future eligible heads/ })).toBeNull();
		expect(enable()).toHaveProperty('disabled', true);
	});

	it('requires a successful read after pause and never treats a failed read as loaded', async () => {
		const enabledEarlier = earlierTrigger({ enabled: true, generation: 3 });
		const pausedEarlier = earlierTrigger({ enabled: false, generation: 4 });
		let reads = 0;
		const calls = useFetcher((call) => {
			if (call.url.pathname === endpoint && call.method === 'GET') {
				reads += 1;
				if (reads === 2) return Promise.reject(new TypeError('Trigger refresh unavailable'));
				return Response.json({ trigger: reads === 1 ? enabledEarlier : pausedEarlier });
			}
			if (call.url.pathname === `${endpoint}/pause`)
				return Response.json({ trigger: pausedEarlier });
			return undefined;
		});
		render(WorkflowPullRequestTriggerDialog, {
			prepared: reviewPrepared(),
			connections: [connection],
			onclose: vi.fn(),
		});
		await screen.findByText(/Enabled, waiting for changes/);
		await fireEvent.click(screen.getByRole('button', { name: 'Pause trigger' }));
		await screen.findByText('Trigger refresh unavailable');
		expect(document.querySelector('[data-workflow-pr-trigger-status]')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Review & update' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Pause trigger' })).toBeNull();
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		expect(enable()).toHaveProperty('disabled', true);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/pause`)).toHaveLength(1);
		await fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
		await screen.findByText(/^Paused/);
		expect(document.querySelector('[data-workflow-pr-trigger-status]')).not.toBeNull();
		expect(await screen.findByRole('button', { name: 'Review & update' })).toHaveProperty(
			'disabled',
			false,
		);
		expect(reads).toBe(3);
	});

	it('clears stale trigger state after a pause conflict and requires a fresh read before retry', async () => {
		let reads = 0;
		const calls = useFetcher((call) => {
			if (call.url.pathname === endpoint && call.method === 'GET') {
				reads += 1;
				return Response.json({
					trigger: reads === 1 ? activeTrigger : { ...activeTrigger, generation: 5 },
				});
			}
			if (call.url.pathname === `${endpoint}/pause`) {
				return Response.json(
					{
						error: 'The connection trigger changed. Refresh before enabling.',
						errorCode: 'PULL_REQUEST_REVIEW_CONFLICT',
					},
					{ status: 409 },
				);
			}
			return undefined;
		});
		render(WorkflowPullRequestTriggerDialog, {
			prepared: reviewPrepared(),
			connections: [connection],
			onclose: vi.fn(),
		});
		await screen.findByText(/Enabled, waiting for changes/);
		await fireEvent.click(screen.getByRole('button', { name: 'Pause trigger' }));
		await screen.findByText('The connection trigger changed. Refresh before enabling.');
		expect(document.querySelector('[data-workflow-pr-trigger-status]')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Pause trigger' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Review & update' })).toBeNull();
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		expect(enable()).toHaveProperty('disabled', true);
		await fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
		await screen.findByText(/Enabled, waiting for changes/);
		expect(screen.getByRole('button', { name: 'Pause trigger' })).toBeTruthy();
		expect(reads).toBe(2);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/pause`)).toHaveLength(1);
	});

	it('invalidates replacement consent and exposes recovery after an enable conflict from a moved head', async () => {
		let head = headFor(2, 'sha256:bundle');
		harness.saveHeads = reviewSaveHeads(() => head);
		const calls = reviewFetch(() => head, {
			enable: () => {
				head = headFor(3, 'sha256:bundle-v3');
				return Response.json(
					{
						error: 'The latest save changed. Review the updated save before enabling.',
						errorCode: 'PULL_REQUEST_REVIEW_CONFLICT',
					},
					{ status: 409 },
				);
			},
		});
		await openReview();
		await previewAndApprove();
		await fireEvent.click(enable());
		await screen.findByText('The latest save changed. Review the updated save before enabling.');
		expect(document.querySelector('[data-workflow-pr-review]')).toBeNull();
		expect(document.querySelector('[data-workflow-pr-trigger-status]')).toBeNull();
		expect(screen.queryByRole('checkbox', { name: /^Approve future eligible heads/ })).toBeNull();
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		expect(enable()).toHaveProperty('disabled', true);
		await fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
		await screen.findByText('Uses earlier save');
		await fireEvent.click(await screen.findByRole('button', { name: 'Review & update' }));
		await waitFor(() =>
			expect(screen.getByLabelText('Current').textContent).toContain('print("v3")'),
		);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/enable`)).toHaveLength(1);
	});

	it('observes the proposed definition for a different-workflow review so visibility refresh rechecks its head', async () => {
		const base = prepared;
		const other: WorkflowDefinition = {
			definitionId: 'definition-other',
			name: 'Other workflow',
			revision: 1,
			bundleDigest: 'sha256:other',
		};
		const otherTrigger = earlierTrigger({
			config: { ...earlierTrigger().config, definitionId: 'definition-other', revision: 1 },
		});
		const detailCalls: string[] = [];
		let pending: PromiseWithResolvers<WorkflowDefinitionResponse> | null = null;
		harness.saveHeads = createSaveHeads({
			detail: (id) => {
				detailCalls.push(id);
				if (pending && id === 'definition-test') return pending.promise;
				const definition = id === 'definition-test' ? base.revision : other;
				return Promise.resolve({ definition, revisions: [definition] });
			},
		});
		useFetcher((call) => {
			if (
				call.url.pathname === '/api/v1/workflows/definitions/detail' &&
				call.url.searchParams.get('id') === 'definition-other'
			) {
				return Response.json({ definition: other, revisions: [other] });
			}
			if (
				call.url.pathname === '/api/v1/workflows/bundles' &&
				call.url.searchParams.get('digest') === 'sha256:other'
			) {
				return Response.json({
					bundleDigest: 'sha256:other',
					bundle: bundleBody('return {"other": true}'),
				});
			}
			if (call.url.pathname === endpoint && call.method === 'GET')
				return Response.json({ trigger: otherTrigger });
			if (call.url.pathname === `${endpoint}/preview`) return Response.json(response);
			return undefined;
		});
		render(WorkflowPullRequestTriggerDialog, {
			prepared: base,
			connections: [connection],
			onclose: vi.fn(),
		});
		expect(await screen.findByText('This connection uses a different workflow')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Review replacement' }));
		await waitFor(() => {
			expect(screen.getByLabelText('Previous').textContent).toContain('other');
			expect(screen.getByLabelText('Current').textContent).toContain('return {}');
		});
		const callsBefore = detailCalls.filter((id) => id === 'definition-test').length;
		pending = Promise.withResolvers<WorkflowDefinitionResponse>();
		await act(async () => {
			harness.saveHeads.invalidate();
		});
		await waitFor(() => expect(reviewHeadStatus()).toBe('checking'));
		expect(detailCalls.filter((id) => id === 'definition-test').length).toBe(callsBefore + 1);
		expect(detailCalls.filter((id) => id === 'definition-other').length).toBeGreaterThan(0);
		await act(async () => {
			pending!.resolve({ definition: base.revision, revisions: [base.revision] });
			pending = null;
		});
		await waitFor(() => expect(reviewHeadStatus()).toBeNull());
		expect(screen.queryByText(/The latest save changed during review/)).toBeNull();
	});

	it('serializes json fields with quotes and compares typed old and new input values', async () => {
		const jsonPrepared: WorkflowPreparedRevision = {
			...reviewPrepared(),
			program: {
				name: 'Test workflow',
				inputs: {
					json_string: 'json',
					json_bool: 'json',
					json_number: 'json',
					json_null: 'json',
					text_value: 'text',
				},
				actions: [],
			},
		};
		const jsonTrigger = earlierTrigger({
			config: {
				...earlierTrigger().config,
				fixedInputs: {
					json_string: 'false',
					json_bool: false,
					json_number: 1,
					json_null: null,
					text_value: 'false',
				},
				eventInputs: {},
			},
		});
		const head = headFor(2, 'sha256:bundle');
		harness.saveHeads = reviewSaveHeads(() => head);
		const calls = reviewFetch(() => head, { trigger: () => jsonTrigger });
		await openReview(jsonPrepared);
		expect(screen.getByLabelText('json_string (json)')).toHaveProperty('value', '"false"');
		expect(screen.getByLabelText('json_bool (json)')).toHaveProperty('value', 'false');
		expect(screen.getByLabelText('json_number (json)')).toHaveProperty('value', '1');
		expect(screen.getByLabelText('json_null (json)')).toHaveProperty('value', 'null');
		expect(screen.getByLabelText('text_value (text)')).toHaveProperty('value', 'false');
		expect(document.querySelector('[data-workflow-pr-review-input]')).toBeNull();
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		await fireEvent.input(screen.getByLabelText('json_null (json)'), {
			target: { value: '"null"' },
		});
		expect(
			document.querySelector('[data-workflow-pr-review-input="json_null"]')?.textContent,
		).toContain('Fixed: null');
		expect(
			document.querySelector('[data-workflow-pr-review-input="json_null"]')?.textContent,
		).toContain('Fixed: "null"');
		await fireEvent.input(screen.getByLabelText('json_string (json)'), {
			target: { value: 'false' },
		});
		expect(
			document.querySelector('[data-workflow-pr-review-input="json_string"]')?.textContent,
		).toContain('Fixed: "false"');
		expect(
			document.querySelector('[data-workflow-pr-review-input="json_string"]')?.textContent,
		).toContain('Fixed: false');
		await fireEvent.input(screen.getByLabelText('json_number (json)'), {
			target: { value: '"1"' },
		});
		expect(
			document.querySelector('[data-workflow-pr-review-input="json_number"]')?.textContent,
		).toContain('Fixed: 1');
		expect(
			document.querySelector('[data-workflow-pr-review-input="json_number"]')?.textContent,
		).toContain('Fixed: "1"');
		await fireEvent.input(screen.getByLabelText('json_bool (json)'), {
			target: { value: '"false"' },
		});
		expect(
			document.querySelector('[data-workflow-pr-review-input="json_bool"]')?.textContent,
		).toContain('Fixed: false');
		expect(
			document.querySelector('[data-workflow-pr-review-input="json_bool"]')?.textContent,
		).toContain('Fixed: "false"');
		expect(document.querySelector('[data-workflow-pr-review-input="text_value"]')).toBeNull();
		await fireEvent.click(await previewButton());
		await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ });
		const previewCall = calls.filter((call) => call.url.pathname === `${endpoint}/preview`).at(-1);
		expect((previewCall?.body as { fixedInputs: unknown }).fixedInputs).toEqual({
			json_string: false,
			json_bool: 'false',
			json_number: '1',
			json_null: 'null',
			text_value: 'false',
		});
	});

	it('requires review for a paused trigger opened on the same earlier save', async () => {
		const earlier = earlierPrepared();
		const paused = earlierTrigger({ enabled: false, generation: 4 });
		const head = headFor(2, 'sha256:bundle');
		harness.saveHeads = reviewSaveHeads(() => head);
		const calls = reviewFetch(() => head, { trigger: () => paused });
		render(WorkflowPullRequestTriggerDialog, {
			prepared: earlier,
			connections: [connection],
			onclose: vi.fn(),
		});
		expect(await screen.findByText('Uses earlier save')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		expect(enable()).toHaveProperty('disabled', true);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/preview`)).toHaveLength(0);
		await fireEvent.click(await screen.findByRole('button', { name: 'Review & update' }));
		await waitFor(() =>
			expect(screen.getByLabelText('Current').textContent).toContain('print("latest")'),
		);
		await previewAndApprove();
		await fireEvent.click(enable());
		await screen.findByText(/Enabled, waiting for changes/);
		const enableCall = calls.filter((call) => call.url.pathname === `${endpoint}/enable`)[0];
		expect(enableCall.body).toEqual(
			expect.objectContaining({
				config: expect.objectContaining({ revision: 2 }),
				expectedGeneration: 4,
			}),
		);
	});

	it('blocks an existing trigger while its save status is checking or unavailable', async () => {
		const earlier = earlierPrepared();
		const paused = earlierTrigger({ enabled: false, generation: 4 });
		const head = earlier.revision;
		let mode: 'pending' | 'fail' | 'ready' = 'pending';
		const pending = Promise.withResolvers<WorkflowDefinitionResponse>();
		harness.saveHeads = createSaveHeads({
			detail: () => {
				if (mode === 'pending') return pending.promise;
				if (mode === 'fail') return Promise.reject(new Error('Unavailable'));
				return Promise.resolve({ definition: head, revisions: [head] });
			},
		});
		useFetcher((call) => {
			if (call.url.pathname === endpoint && call.method === 'GET')
				return Response.json({ trigger: paused });
			if (call.url.pathname === `${endpoint}/preview`) return Response.json(response);
			return undefined;
		});
		render(WorkflowPullRequestTriggerDialog, {
			prepared: earlier,
			connections: [connection],
			onclose: vi.fn(),
		});
		await screen.findByText(/^Paused/);
		await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), {
			target: { value: 'shell' },
		});
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-pr-save-status="checking"]')).not.toBeNull(),
		);
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		expect(enable()).toHaveProperty('disabled', true);
		expect(screen.queryByRole('button', { name: 'Review & update' })).toBeNull();
		mode = 'ready';
		await act(async () => {
			pending.resolve({ definition: head, revisions: [head] });
		});
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', false),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Preview' }));
		await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ });
		await fireEvent.click(runConsent());
		await waitFor(() => expect(enable()).toHaveProperty('disabled', false));
		mode = 'fail';
		await act(async () => {
			harness.saveHeads.invalidate();
		});
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-pr-save-status="unavailable"]')).not.toBeNull(),
		);
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		expect(enable()).toHaveProperty('disabled', true);
		expect(screen.queryByRole('button', { name: 'Review & update' })).toBeNull();
		mode = 'ready';
		await fireEvent.click(screen.getByRole('button', { name: 'Check save again' }));
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', false),
		);
		expect(enable()).toHaveProperty('disabled', false);
	});

	it('reloads a paused trigger review when the head moves during review', async () => {
		const earlier = earlierPrepared();
		const paused = earlierTrigger({ enabled: false, generation: 4 });
		let head = headFor(2, 'sha256:bundle');
		harness.saveHeads = reviewSaveHeads(() => head);
		const calls = reviewFetch(() => head, { trigger: () => paused });
		render(WorkflowPullRequestTriggerDialog, {
			prepared: earlier,
			connections: [connection],
			onclose: vi.fn(),
		});
		expect(await screen.findByText('Uses earlier save')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Review & update' }));
		await waitFor(() =>
			expect(screen.getByLabelText('Current').textContent).toContain('print("latest")'),
		);
		head = headFor(3, 'sha256:bundle-v3');
		await fireEvent.click(await previewButton());
		await screen.findByText(/The latest save changed during review/);
		await waitFor(() =>
			expect(screen.getByLabelText('Current').textContent).toContain('print("v3")'),
		);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/preview`)).toHaveLength(0);
		await previewAndApprove();
		const previewCall = calls.filter((call) => call.url.pathname === `${endpoint}/preview`).at(-1);
		expect(previewCall?.body).toEqual(
			expect.objectContaining({ definitionId: 'definition-test', revision: 3 }),
		);
		await fireEvent.click(enable());
		await screen.findByText(/Enabled, waiting for changes/);
		const enableCall = calls.filter((call) => call.url.pathname === `${endpoint}/enable`)[0];
		expect(enableCall.body).toEqual(
			expect.objectContaining({
				config: expect.objectContaining({ revision: 3 }),
				expectedGeneration: 4,
			}),
		);
	});

	it('rechecks the latest save before enabling an existing trigger without a visibility signal', async () => {
		const earlier = earlierPrepared();
		const paused = earlierTrigger({ enabled: false, generation: 4 });
		let head = earlier.revision;
		harness.saveHeads = reviewSaveHeads(() => head);
		const calls = reviewFetch(() => head, { trigger: () => paused });
		render(WorkflowPullRequestTriggerDialog, {
			prepared: earlier,
			connections: [connection],
			onclose: vi.fn(),
		});
		await screen.findByText(/^Paused/);
		await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), {
			target: { value: 'shell' },
		});
		await fireEvent.click(await previewButton());
		await screen.findByRole('checkbox', { name: /^Approve future eligible heads/ });
		await fireEvent.click(runConsent());
		await waitFor(() => expect(enable()).toHaveProperty('disabled', false));
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/preview`)).toHaveLength(1);
		head = headFor(2, 'sha256:bundle');
		await fireEvent.click(enable());
		await screen.findByText(/The trigger or latest save changed/);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/enable`)).toHaveLength(0);
		expect(screen.queryByRole('checkbox', { name: /^Approve future eligible heads/ })).toBeNull();
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		expect(enable()).toHaveProperty('disabled', true);
		await fireEvent.click(await screen.findByRole('button', { name: 'Review & update' }));
		await waitFor(() =>
			expect(screen.getByLabelText('Current').textContent).toContain('print("latest")'),
		);
		await previewAndApprove();
		await fireEvent.click(enable());
		await screen.findByText(/Enabled, waiting for changes/);
		const enableCall = calls.filter((call) => call.url.pathname === `${endpoint}/enable`)[0];
		expect(enableCall.body).toEqual(
			expect.objectContaining({
				config: expect.objectContaining({ revision: 2 }),
				expectedGeneration: 4,
			}),
		);
	});

	it('rechecks the latest save before previewing an existing trigger without a visibility signal', async () => {
		const earlier = earlierPrepared();
		const paused = earlierTrigger({ enabled: false, generation: 4 });
		let head = earlier.revision;
		harness.saveHeads = reviewSaveHeads(() => head);
		const calls = reviewFetch(() => head, { trigger: () => paused });
		render(WorkflowPullRequestTriggerDialog, {
			prepared: earlier,
			connections: [connection],
			onclose: vi.fn(),
		});
		await screen.findByText(/^Paused/);
		await fireEvent.change(screen.getByRole('combobox', { name: 'Agent' }), {
			target: { value: 'shell' },
		});
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', false),
		);
		head = headFor(2, 'sha256:bundle');
		await fireEvent.click(screen.getByRole('button', { name: 'Preview' }));
		await screen.findByText(/The trigger or latest save changed/);
		expect(calls.filter((call) => call.url.pathname === `${endpoint}/preview`)).toHaveLength(0);
		expect(screen.getByRole('button', { name: 'Preview' })).toHaveProperty('disabled', true);
		expect(enable()).toHaveProperty('disabled', true);
		expect(await screen.findByRole('button', { name: 'Review & update' })).toBeTruthy();
	});

	it('resets the proposal when switching connections after reviewing a paused grant', async () => {
		const otherConnection: PullRequestConnection = {
			...connection,
			id: 'connection-other',
			projectPath: '/synthetic/other',
			repository: { host: 'github.example.test', nameWithOwner: 'example/other' },
		};
		const triggerA = earlierTrigger({
			config: {
				...earlierTrigger().config,
				fixedInputs: { extra: 'from-a' },
				eventInputs: { topic: 'repository' },
			},
		});
		const head = headFor(2, 'sha256:bundle');
		harness.saveHeads = reviewSaveHeads(() => head);
		const calls = useFetcher((call) => {
			if (
				call.url.pathname === '/api/v1/workflows/definitions/detail' &&
				call.url.searchParams.get('id') === 'definition-test'
			) {
				return Response.json({
					definition: head,
					revisions: [headFor(1, 'sha256:bundle-old')],
				});
			}
			if (
				call.url.pathname === '/api/v1/workflows/bundles' &&
				call.url.searchParams.get('digest') === 'sha256:bundle-old'
			) {
				return Response.json({
					bundleDigest: 'sha256:bundle-old',
					bundle: bundleBody('print("old")'),
				});
			}
			if (call.url.pathname === endpoint && call.method === 'GET') {
				return Response.json({
					trigger: call.url.searchParams.get('connectionId') === connection.id ? triggerA : null,
				});
			}
			if (call.url.pathname === `${endpoint}/preview`) return Response.json(response);
			return undefined;
		});
		render(WorkflowPullRequestTriggerDialog, {
			prepared: reviewPrepared(),
			connections: [connection, otherConnection],
			onclose: vi.fn(),
		});
		await screen.findByText('Uses earlier save');
		await fireEvent.click(screen.getByRole('button', { name: 'Review & update' }));
		await waitFor(() =>
			expect(screen.getByLabelText('Current').textContent).toContain('print("latest")'),
		);
		expect(screen.getByRole('combobox', { name: 'Source for topic' })).toHaveProperty(
			'value',
			'repository',
		);
		expect(screen.getByLabelText('extra (text)')).toHaveProperty('value', 'from-a');
		expect(screen.getByRole('spinbutton', { name: 'Daily limit' })).toHaveProperty('value', '4');
		expect(screen.getByRole('spinbutton', { name: 'Debounce (minutes)' })).toHaveProperty(
			'value',
			'2',
		);
		expect(screen.getByRole('spinbutton', { name: 'Maximum firings' })).toHaveProperty(
			'value',
			'6',
		);
		expect(screen.getByRole('spinbutton', { name: 'Launch budget' })).toHaveProperty('value', '2');
		expect(screen.getByRole('checkbox', { name: 'Trusted authors only' })).toHaveProperty(
			'checked',
			false,
		);
		expect(
			screen.getByRole('checkbox', { name: 'Include GitHub comments in the preview' }),
		).toHaveProperty('checked', true);
		await fireEvent.input(screen.getByLabelText('extra (text)'), {
			target: { value: 'edited-a' },
		});
		await fireEvent.input(screen.getByRole('spinbutton', { name: 'Daily limit' }), {
			target: { value: '9' },
		});
		await fireEvent.change(screen.getByRole('combobox', { name: 'Repository connection' }), {
			target: { value: otherConnection.id },
		});
		await waitFor(() =>
			expect(
				calls.some(
					(call) =>
						call.url.pathname === endpoint &&
						call.url.searchParams.get('connectionId') === otherConnection.id,
				),
			).toBe(true),
		);
		await waitFor(() => expect(screen.getByLabelText('extra (text)')).toHaveProperty('value', ''));
		expect(screen.getByLabelText('topic (text)')).toHaveProperty('value', '');
		expect(screen.getByRole('combobox', { name: 'Source for topic' })).toHaveProperty('value', '');
		expect(screen.getByRole('spinbutton', { name: 'Daily limit' })).toHaveProperty('value', '2');
		expect(screen.getByRole('spinbutton', { name: 'Debounce (minutes)' })).toHaveProperty(
			'value',
			'5',
		);
		expect(screen.getByRole('spinbutton', { name: 'Maximum firings' })).toHaveProperty(
			'value',
			'10',
		);
		expect(screen.getByRole('spinbutton', { name: 'Launch budget' })).toHaveProperty('value', '1');
		expect(screen.getByRole('checkbox', { name: 'Skip drafts' })).toHaveProperty('checked', true);
		expect(screen.getByRole('checkbox', { name: 'Trusted authors only' })).toHaveProperty(
			'checked',
			true,
		);
		expect(screen.getByRole('checkbox', { name: 'Only when review is requested' })).toHaveProperty(
			'checked',
			false,
		);
		expect(
			screen.getByRole('checkbox', { name: 'Include GitHub comments in the preview' }),
		).toHaveProperty('checked', false);
		expect(screen.getByRole('combobox', { name: 'Agent' })).toHaveProperty('value', '');
	});

	it('carries the earlier-save warning from historical PR setup into Run once', async () => {
		const head = 'a'.repeat(40);
		const ready: WorkflowPreparedRevision = {
			...prepared,
			program: {
				name: 'Test workflow',
				inputs: { repository: 'text', number: 'number', observed_head: 'text' },
				actions: [],
			},
		};
		fetcher
			.mockResolvedValueOnce(Response.json({ connections: [connection] }))
			.mockResolvedValueOnce(Response.json({ trigger: null }))
			.mockResolvedValueOnce(
				Response.json({
					connection,
					pulls: [{ number: 42, title: 'Synthetic change', state: 'open', headRefOid: head }],
				}),
			);
		render(WorkflowPullRequestTriggerSetup, {
			prepared: ready,
			earlier: true,
			onstarted: vi.fn(),
			onclose: vi.fn(),
		});
		await fireEvent.change(await screen.findByRole('combobox', { name: 'Agent' }), {
			target: { value: 'shell' },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Load open pull requests' }));
		const picker = await screen.findByRole('combobox', { name: 'Pull request' });
		await fireEvent.change(picker, { target: { value: '42' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Run once' }));
		expect(
			await screen.findByRole('dialog', {
				name: /^Run an earlier save of Test workflow for example\/project #42/,
			}),
		).toBeTruthy();
	});
});

describe('workflow pull request posting status', () => {
	const origin = {
		kind: 'pullRequest',
		triggerId: 'trigger-test',
		claimId: 'claim-test',
		repoId: connection.id,
		prNumber: 42,
		observedHead: 'a'.repeat(40),
	} as const;
	const unknown: NonNullable<PullRequestWorkflowPostResponse['post']> = {
		status: 'unknown',
		actor: response.postingActor,
		message: 'Reply lost',
		postedAt: null,
		commentUrl: null,
	};
	const abandoned: NonNullable<PullRequestWorkflowPostResponse['post']> = {
		...unknown,
		status: 'abandoned',
		abandonedAt: '2026-12-11T01:00:00Z',
	};
	const props = { runId: 'run-test', origin, journalVersion: 2 };
	const abandonLabel = 'Abandon unresolved post';
	const statusUrl = `${endpoint}/post-status?runId=${props.runId}`;
	const refreshButton = () => screen.getByRole('button', { name: 'Refresh posting status' });
	const abandonButton = () => screen.getByRole('button', { name: abandonLabel });
	const requests = () => fetcher.mock.calls.map(([url, init]) => [url, init.method ?? 'GET']);

	async function openConfirmation(): Promise<HTMLElement> {
		await fireEvent.click(await screen.findByRole('button', { name: abandonLabel }));
		return screen.findByRole('dialog', { name: abandonLabel });
	}

	it('can read again for an unknown post but cannot resend it', async () => {
		const posted: PullRequestWorkflowPostResponse = {
			post: {
				status: 'posted',
				actor: response.postingActor,
				message: null,
				postedAt: '2026-12-11T00:00:00Z',
				commentUrl: 'https://github.example.test/example/project/pull/42#comment-1',
			},
		};
		fetcher
			.mockResolvedValueOnce(Response.json({ post: unknown }))
			.mockResolvedValueOnce(Response.json(posted));
		render(WorkflowPullRequestPostStatus, props);
		await screen.findByText('Posting outcome unknown; will not resend');
		expect(screen.getAllByRole('button')).toEqual([refreshButton(), abandonButton()]);
		await fireEvent.click(refreshButton());
		const link = await screen.findByRole('link', { name: 'Open GitHub comment' });
		expect(link.getAttribute('href')).toBe(posted.post?.commentUrl);
		expect(requests()).toEqual([
			[statusUrl, 'GET'],
			[statusUrl, 'GET'],
		]);
		expect(screen.queryByRole('button', { name: abandonLabel })).toBeNull();
	});

	it('abandons only the displayed claim after confirmation and preserves the receipt evidence', async () => {
		fetcher
			.mockResolvedValueOnce(Response.json({ post: unknown }))
			.mockResolvedValueOnce(Response.json({ post: abandoned }));
		render(WorkflowPullRequestPostStatus, props);
		let dialog = await openConfirmation();
		expect(dialog.textContent).toContain(`#42 at ${origin.observedHead}`);
		expect(dialog.textContent).toContain('will not delete or resend');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
		expect(requests()).toEqual([[statusUrl, 'GET']]);
		dialog = await openConfirmation();
		await fireEvent.click(within(dialog).getByRole('button', { name: abandonLabel }));
		await screen.findByText('Posting abandoned');
		expect(screen.getByText(abandoned.abandonedAt!)).toBeTruthy();
		expect(screen.getByText('Reply lost')).toBeTruthy();
		expect(screen.getByText('GitHub account: test-reviewer (ID actor-a)')).toBeTruthy();
		expect(JSON.parse(String(fetcher.mock.calls[1][1].body))).toEqual({
			runId: props.runId,
			confirm: true,
		});
		expect(requests()).toEqual([
			[statusUrl, 'GET'],
			[`${endpoint}/post-abandon`, 'POST'],
		]);
		expect(screen.queryByRole('button', { name: abandonLabel })).toBeNull();
	});

	it('reloads posting status on a conflict and does not replay the abandonment', async () => {
		const posted = { ...unknown, status: 'posted', postedAt: '2026-12-11T01:00:00Z' };
		fetcher
			.mockResolvedValueOnce(Response.json({ post: unknown }))
			.mockResolvedValueOnce(Response.json({ error: 'Already settled' }, { status: 409 }))
			.mockResolvedValueOnce(Response.json({ post: posted }));
		render(WorkflowPullRequestPostStatus, props);
		await fireEvent.click(
			within(await openConfirmation()).getByRole('button', { name: abandonLabel }),
		);
		await screen.findByText('Posted');
		expect(requests()).toEqual([
			[statusUrl, 'GET'],
			[`${endpoint}/post-abandon`, 'POST'],
			[statusUrl, 'GET'],
		]);
		expect(screen.queryByRole('button', { name: abandonLabel })).toBeNull();
	});

	it('requires a read-only status check after an unconfirmed abandonment', async () => {
		fetcher
			.mockResolvedValueOnce(Response.json({ post: unknown }))
			.mockRejectedValueOnce(new TypeError('Lost reply'))
			.mockResolvedValueOnce(Response.json({ post: abandoned }));
		render(WorkflowPullRequestPostStatus, props);
		await fireEvent.click(
			within(await openConfirmation()).getByRole('button', { name: abandonLabel }),
		);
		await screen.findByText(/Garcon could not confirm the abandonment/);
		expect(abandonButton()).toHaveProperty('disabled', true);
		expect(fetcher).toHaveBeenCalledTimes(2);
		await fireEvent.click(refreshButton());
		await screen.findByText('Posting abandoned');
		expect(requests()).toEqual([
			[statusUrl, 'GET'],
			[`${endpoint}/post-abandon`, 'POST'],
			[statusUrl, 'GET'],
		]);
	});

	it('does not carry an open confirmation to another run or claim', async () => {
		fetcher
			.mockResolvedValueOnce(Response.json({ post: unknown }))
			.mockResolvedValueOnce(Response.json({ post: unknown }));
		const rendered = render(WorkflowPullRequestPostStatus, props);
		const original = within(await openConfirmation()).getByRole('button', { name: abandonLabel });
		await rendered.rerender({
			...props,
			runId: 'run-other',
			origin: { ...origin, claimId: 'claim-other' },
		});
		await fireEvent.click(original);
		await waitFor(() => expect(screen.queryByRole('dialog', { name: abandonLabel })).toBeNull());
		expect(requests()).toEqual([
			[statusUrl, 'GET'],
			[`${endpoint}/post-status?runId=run-other`, 'GET'],
		]);
	});
});
