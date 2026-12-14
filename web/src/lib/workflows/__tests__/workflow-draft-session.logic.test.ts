import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
	WorkflowPublishRequest,
	WorkflowSimulateRequest,
	WorkflowSimulateResponse,
	WorkflowValidateRequest,
	WorkflowValidateResponse,
} from '$shared/workflow-types';
import { ApiError } from '$lib/api/client.js';
import { WorkflowDraftSession, type WorkflowDraftSessionDeps } from '../drafts/workflow-draft-session.svelte.js';
import {
	WORKFLOW_PERSISTED_CAPTURE_BYTES,
	boundedDraft,
	parsePersistedWorkflowDraft,
	type PersistedWorkflowDraft,
	type WorkflowDraftStorage,
} from '../drafts/workflow-draft-storage.js';
import { WORKFLOW_REVIEW_STARTER, workflowPreset } from '../simulation/workflow-presets.js';
import { simulateResponse, validateResponse } from './workflow-fixtures.js';
import { MemoryIntentReceiptStorage } from './workflow-receipt-storage.js';

function memoryStorage(): WorkflowDraftStorage & { records: Map<string, string> } {
	const records = new Map<string, string>();
	return {
		records,
		read: (draftId) => parsePersistedWorkflowDraft(draftId, records.get(draftId) ?? null),
		write: (draft) => {
			records.set(draft.draftId, JSON.stringify(draft));
			return 'saved';
		},
		remove: (draftId) => records.delete(draftId),
		removeAll: () => records.clear(),
	};
}

function record(overrides: Partial<PersistedWorkflowDraft> = {}): PersistedWorkflowDraft {
	const preset = workflowPreset('request-changes-twice')!;
	return {
		version: 1,
		draftId: 'draft-synthetic',
		ownerKey: 'owner-synthetic',
		title: '',
		semanticsVersion: WORKFLOW_SEMANTICS,
		entry: 'workflow.py',
		helpers: {},
		content: WORKFLOW_REVIEW_STARTER,
		baseline: WORKFLOW_REVIEW_STARTER,
		scenario: { presetId: preset.id, inputs: preset.inputs, fixtures: preset.fixtures },
		trace: { view: 'graph', selectedId: null, camera: null },
		pane: 'source',
		sourceRatio: 0.5,
		published: null,
		manifest: null,
		...overrides,
	};
}

type Deferred<T> = { promise: Promise<T>; resolve: (value: T) => void; reject: (error: unknown) => void };

function harness() {
	const validations: { request: WorkflowValidateRequest; signal: AbortSignal; reply: Deferred<WorkflowValidateResponse> }[] = [];
	const simulations: { request: WorkflowSimulateRequest; signal: AbortSignal; reply: Deferred<WorkflowSimulateResponse> }[] = [];
	const storage = memoryStorage();
	const receiptStorage = new MemoryIntentReceiptStorage();
	const deps: WorkflowDraftSessionDeps = {
		validate: (request, signal) => {
			const reply = Promise.withResolvers<WorkflowValidateResponse>();
			validations.push({ request, signal, reply });
			return reply.promise;
		},
		simulate: (request, signal) => {
			const reply = Promise.withResolvers<WorkflowSimulateResponse>();
			signal.addEventListener('abort', () => reply.reject(new DOMException('aborted', 'AbortError')));
			simulations.push({ request, signal, reply });
			return reply.promise;
		},
		storage,
		receiptStorage,
		editorSettings: () => ({
			editorThemeId: 'standard-light',
			wordWrap: false,
			showLineNumbers: true,
			fontSize: 12,
		}),
		loadEditorRuntime: () => new Promise(() => undefined),
		validationDelayMs: 0,
		persistDelayMs: 0,
	};
	return { deps, storage, receiptStorage, validations, simulations };
}

const sessions: WorkflowDraftSession[] = [];
function create(deps: WorkflowDraftSessionDeps, overrides: Partial<PersistedWorkflowDraft> = {}) {
	const session = new WorkflowDraftSession(record(overrides), deps);
	sessions.push(session);
	return session;
}

afterEach(() => {
	for (const session of sessions.splice(0)) session.dispose();
	vi.useRealTimers();
});

describe('workflow draft session', () => {
	it('sends the exact draft bundle and applies only current validation results', async () => {
		const { deps, validations } = harness();
		const session = create(deps);
		await vi.waitFor(() => expect(validations).toHaveLength(1));
		expect(validations[0].request.bundle).toEqual({
			semanticsVersion: WORKFLOW_SEMANTICS,
			entry: 'workflow.py',
			files: { 'workflow.py': WORKFLOW_REVIEW_STARTER },
		});
		session.source.replaceContent(`${WORKFLOW_REVIEW_STARTER}\n# edited`);
		await vi.waitFor(() => expect(validations).toHaveLength(2));
		expect(validations[0].signal.aborted).toBe(true);
		validations[0].reply.resolve(validateResponse({ draftRevision: validations[0].request.draftRevision }));
		await Promise.resolve();
		expect(session.validation.result).toBeNull();
		validations[1].reply.resolve(
			validateResponse({
				draftRevision: validations[1].request.draftRevision,
				diagnostics: [{ severity: 'error', code: 'synthetic', message: 'Synthetic problem' }],
			}),
		);
		await vi.waitFor(() => expect(session.validation.result).not.toBeNull());
		expect(session.validation.errorCount).toBe(1);
		expect(session.canLaunch).toBe(false);
	});

	it('marks a simulation stale after an edit and never lets a slower older run overwrite a newer one', async () => {
		const { deps, validations, simulations } = harness();
		const session = create(deps);
		await vi.waitFor(() => expect(validations).toHaveLength(1));
		validations[0].reply.resolve(validateResponse({ draftRevision: validations[0].request.draftRevision }));
		await vi.waitFor(() => expect(session.validation.result).not.toBeNull());

		void session.simulation.run();
		void session.simulation.run();
		expect(simulations).toHaveLength(2);
		simulations[1].reply.resolve(simulateResponse({ status: 'completed' }));
		await vi.waitFor(() => expect(session.simulation.result).not.toBeNull());
		simulations[0].reply.resolve(simulateResponse({ status: 'failed' }));
		await Promise.resolve();
		expect(session.simulation.result?.response.status).toBe('completed');
		expect(session.simulation.stale).toBe(false);
		expect(simulations[1].request.inputs).toEqual({ topic: 'Synthetic release topic' });
		expect(simulations[1].request.scenario).toHaveLength(6);

		session.source.replaceContent(`${WORKFLOW_REVIEW_STARTER}# changed`);
		expect(session.simulation.sourceStale).toBe(true);
	});

	it('continues from the pinned bundle when answering a pending fixture after an edit', async () => {
		const { deps, simulations } = harness();
		const session = create(deps);
		void session.simulation.run();
		const pinnedBundle = simulations[0].request.bundle;
		simulations[0].reply.resolve(simulateResponse({ status: 'awaiting-fixture' }));
		await vi.waitFor(() => expect(session.simulation.result).not.toBeNull());
		session.source.replaceContent('workflow(name="edited", run=run)');
		session.scenario.setInput('topic', 'Edited after simulation');
		session.scenario.appendFixture({
			branchPath: [],
			actionId: 'review',
			occurrence: 3,
			observation: { decision: { choice: 'approved', fields: {} } },
		});
		void session.simulation.run({ pinned: true });
		expect(simulations[1].request.bundle).toEqual(pinnedBundle);
		expect(simulations[1].request.inputs).toEqual(simulations[0].request.inputs);
		expect(simulations[1].request.scenario.at(-1)?.actionId).toBe('review');
	});

	it('reports cancellation separately and ignores the aborted reply', async () => {
		const { deps, simulations } = harness();
		const session = create(deps);
		void session.simulation.run();
		session.simulation.cancel();
		expect(session.simulation.activity).toBe('cancelled');
		expect(simulations[0].signal.aborted).toBe(true);
		await Promise.resolve();
		expect(session.simulation.result).toBeNull();
	});

	it('shows failures instead of using evidence for a different draft revision', async () => {
		const { deps, simulations, validations } = harness();
		const session = create(deps);
		session.checkNow();
		const checking = validations.at(-1)!;
		checking.reply.resolve(validateResponse({ draftRevision: checking.request.draftRevision + 1 }));
		await vi.waitFor(() => expect(session.validation.status).toBe('failed'));
		expect(session.validation.result).toBeNull();
		void session.simulation.run();
		const simulating = simulations[0];
		simulating.reply.resolve(simulateResponse({ draftRevision: simulating.request.draftRevision + 1 }));
		await vi.waitFor(() => expect(session.simulation.activity).toBe('failed'));
		expect(session.simulation.result).toBeNull();
	});

	it('rejects mistyped inputs before contacting the simulator', async () => {
		const { deps, validations, simulations } = harness();
		const session = create(deps);
		await vi.waitFor(() => expect(validations).toHaveLength(1));
		validations[0].reply.resolve(
			validateResponse({
				draftRevision: validations[0].request.draftRevision,
				program: { name: 'Synthetic', inputs: { count: 'number' }, actions: [] },
			}),
		);
		await vi.waitFor(() => expect(session.validation.result).not.toBeNull());
		session.scenario.setInput('count', 'not a number');
		await session.simulation.run();
		expect(simulations).toHaveLength(0);
		expect(session.simulation.problem).toEqual({ kind: 'input', field: 'count' });
	});

	it('persists source, scenario, selection and camera, and restores them', () => {
		const { deps, storage } = harness();
		const session = create(deps);
		session.source.replaceContent('workflow(name="Synthetic", run=run)');
		session.traceView.select('op-fix-1');
		session.traceView.setCamera({ x: 10, y: 20, zoom: 0.75 });
		session.setPane('simulation');
		session.persistNow();
		const restored = storage.read(session.id);
		expect(restored).toMatchObject({
			content: 'workflow(name="Synthetic", run=run)',
			trace: { selectedId: 'op-fix-1', camera: { x: 10, y: 20, zoom: 0.75 } },
			pane: 'simulation',
		});
		expect(restored?.scenario.fixtures).toHaveLength(6);
		expect(session.dirty).toBe(true);
	});

	it('removes persisted state only when discarded', () => {
		const { deps, storage } = harness();
		const session = create(deps);
		session.dispose();
		expect(storage.records.has(session.id)).toBe(true);
		session.discard();
		expect(storage.records.has(session.id)).toBe(false);
	});
});

describe('file-backed workflow drafts', () => {
	it('validates, simulates and launches only the captured bundle', async () => {
		const { deps, validations, simulations } = harness();
		const openFile = vi.fn();
		const editor = {
			executorId: 'local',
			canonicalFileRootPath: '/synthetic/root',
			relativePath: 'flows/review.py',
			dirty: true,
			loading: false,
			loadedRevision: 'rev-1',
			text: 'workflow(name="Buffer", run=run)',
			currentContent() {
				return this.text;
			},
		};
		const session = create(
			{
				...deps,
				openFile,
				manifest: {
					resolveRoot: async () => '/synthetic/root',
					documents: () => [editor],
					capture: async (request) => ({
						executorId: 'local',
						rootPath: '/synthetic/root',
						bundleDigest: 'sha256:captured',
						bundle: {
							semanticsVersion: WORKFLOW_SEMANTICS,
							entry: request.entry,
							files: { [request.entry]: request.files[0].buffer?.content ?? '' },
						},
						files: [{ path: request.entry, revision: 'rev-1', origin: 'buffer' }],
					}),
				},
			},
			{
				entry: 'flows/review.py',
				content: '',
				baseline: '',
				manifest: {
					executorId: 'local',
					projectPath: '/synthetic/root',
					rootPath: null,
					entry: 'flows/review.py',
					helpers: [],
					captured: null,
				},
			},
		);
		await new Promise((resolve) => setTimeout(resolve, 5));
		expect(validations).toHaveLength(0);
		expect(session.canLaunch).toBe(false);
		await session.manifest!.capture();
		await vi.waitFor(() => expect(validations).toHaveLength(1));
		expect(validations[0].request.bundle).toEqual({
			semanticsVersion: WORKFLOW_SEMANTICS,
			entry: 'flows/review.py',
			files: { 'flows/review.py': 'workflow(name="Buffer", run=run)' },
		});
		validations[0].reply.resolve(validateResponse({ draftRevision: validations[0].request.draftRevision }));
		await vi.waitFor(() => expect(session.canLaunch).toBe(true));
		void session.simulation.run();
		expect(simulations[0].request.bundle.files['flows/review.py']).toBe(
			'workflow(name="Buffer", run=run)',
		);
		editor.text = 'workflow(name="Newer", run=run)';
		expect(session.manifest!.stale).toBe(true);
		expect(session.canLaunch).toBe(false);
		expect(session.bundle.files['flows/review.py']).toBe('workflow(name="Buffer", run=run)');
		expect(
			session.showSource(
				{ bundleDigest: 'sha256:captured', relativeFile: 'flows/review.py', line: 4 },
				'window-main',
			),
		).toBe(true);
		expect(openFile).toHaveBeenCalledWith({
			executorId: 'local',
			projectPath: '/synthetic/root',
			relativePath: 'flows/review.py',
			origin: 'window-main',
			line: 4,
		});
		expect(deps.storage.read(session.id)?.manifest?.captured?.bundleDigest).toBe('sha256:captured');
	});
});

describe('capture-gated actions and persistence', () => {
	function manifestDraft(capture: NonNullable<WorkflowDraftSessionDeps['manifest']>['capture']) {
		const { deps, validations, simulations } = harness();
		const editor = {
			executorId: 'local',
			canonicalFileRootPath: '/synthetic/root',
			relativePath: 'flow.py',
			dirty: false,
			loading: false,
			loadedRevision: 'rev-1',
			text: 'captured text',
			currentContent() {
				return this.text;
			},
		};
		const session = create(
			{
				...deps,
				manifest: { resolveRoot: async () => '/synthetic/root', documents: () => [editor], capture },
			},
			{
				entry: 'flow.py',
				content: '',
				baseline: '',
				manifest: {
					executorId: 'local',
					projectPath: '/synthetic/root',
					rootPath: null,
					entry: 'flow.py',
					helpers: [],
					captured: null,
				},
			},
		);
		return { session, validations, simulations, editor };
	}

	it('never checks or simulates an empty, pending or stale capture', async () => {
		const reply = Promise.withResolvers<Awaited<ReturnType<NonNullable<WorkflowDraftSessionDeps['manifest']>['capture']>>>();
		const { session, validations, simulations, editor } = manifestDraft(() => reply.promise);
		expect(session.canCheck).toBe(false);
		expect(session.canSimulate).toBe(false);
		session.checkNow();
		session.simulate();
		const capturing = session.manifest!.capture();
		expect(session.manifest!.capturing).toBe(true);
		expect(session.canSimulate).toBe(false);
		reply.resolve({
			executorId: 'local',
			rootPath: '/synthetic/root',
			bundleDigest: 'sha256:captured',
			bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'flow.py', files: { 'flow.py': 'captured text' } },
			files: [{ path: 'flow.py', revision: 'rev-1', origin: 'file' }],
		});
		await capturing;
		await vi.waitFor(() => expect(validations).toHaveLength(1));
		expect(session.canSimulate).toBe(true);
		editor.text = 'edited after capture';
		expect(session.canCheck).toBe(false);
		expect(session.canSimulate).toBe(false);
		session.checkNow();
		session.simulate();
		expect(validations).toHaveLength(1);
		expect(simulations).toHaveLength(0);
	});

	it('reports a draft that could not be persisted', () => {
		const { deps } = harness();
		const session = create({ ...deps, storage: { ...deps.storage, write: () => 'failed' } });
		session.persistNow();
		expect(session.persistFailed).toBe(true);
	});

	it('drops oversized captured bytes from browser storage but keeps the manifest', () => {
		const large = 'x'.repeat(WORKFLOW_PERSISTED_CAPTURE_BYTES + 1);
		const draft = boundedDraft(
			record({
				manifest: {
					executorId: 'local',
					projectPath: '/p',
					rootPath: '/p',
					entry: 'flow.py',
					helpers: ['lib.py'],
					captured: {
						bundleDigest: 'sha256:large',
						bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'flow.py', files: { 'flow.py': large } },
						files: [],
						capturedAt: '2026-12-11T00:00:00Z',
					},
				},
			}),
		);
		expect(draft.manifest?.captured).toBeNull();
		expect(draft.manifest?.helpers).toEqual(['lib.py']);
	});
});

describe('page lifecycle', () => {
	it('aborts in-flight validation when the page hides and retries it when the page returns', async () => {
		const { deps, validations } = harness();
		const session = create(deps);
		await vi.waitFor(() => expect(validations).toHaveLength(1));
		session.validation.suspend();
		expect(validations[0].signal.aborted).toBe(true);
		expect(session.validation.status).toBe('pending');
		validations[0].reply.resolve(validateResponse({ draftRevision: validations[0].request.draftRevision }));
		await Promise.resolve();
		expect(session.validation.result).toBeNull();
		session.validation.resume();
		await vi.waitFor(() => expect(validations).toHaveLength(2));
	});
});

describe('publish receipts', () => {
	async function validated(publishDefinition: WorkflowDraftSessionDeps['publishDefinition']) {
		const { deps, validations } = harness();
		const session = create({ ...deps, publishDefinition });
		await vi.waitFor(() => expect(validations).toHaveLength(1));
		validations[0].reply.resolve(validateResponse({ draftRevision: validations[0].request.draftRevision }));
		await vi.waitFor(() => expect(session.canLaunch).toBe(true));
		return { session, deps };
	}

	function committingPublisher(failures: unknown[]) {
		const committed = new Map<string, { definitionId: string; revision: number }>();
		const requests: WorkflowPublishRequest[] = [];
		const publish = vi.fn(async (request: WorkflowPublishRequest) => {
			requests.push(request);
			if (!committed.has(request.requestId)) {
				committed.set(request.requestId, {
					definitionId: request.definitionId,
					revision: (request.expectedRevision ?? 0) + 1,
				});
			}
			const failure = failures.shift();
			if (failure) throw failure;
			const result = committed.get(request.requestId)!;
			return { ...result, name: request.name, bundleDigest: 'sha256:synthetic-review' };
		});
		return { committed, requests, publish };
	}

	it('reuses the request and definition after a committed publish loses its reply', async () => {
		const server = committingPublisher([new ApiError(503, 'Store unavailable', 'WORKFLOW_STORE_UNAVAILABLE')]);
		const { session, deps } = await validated(server.publish);
		const failed = await session.publish('Synthetic review', true);
		expect(failed).toMatchObject({ ok: false, refusal: null });
		expect(session.publishRecovery('Synthetic review', true)).toBe('retry');
		const restored = new WorkflowDraftSession(session.record(), deps);
		sessions.push(restored);
		expect(restored.publishReceipt.pending?.intent).toMatchObject({ name: 'Synthetic review', expectedRevision: null });
		const published = await session.publish('Synthetic review', true);
		expect(published.ok).toBe(true);
		expect(server.committed.size).toBe(1);
		expect(server.requests[1]).toEqual(server.requests[0]);
		expect(session.published).toMatchObject({ definitionId: server.requests[0].definitionId, revision: 1 });
		expect(session.publishReceipt.pending).toBeNull();
	});

	it('retries a conditional revision publish with the same request after transport loss', async () => {
		const server = committingPublisher([new TypeError('Failed to fetch')]);
		const { session } = await validated(server.publish);
		session.setPublished({ definitionId: 'definition-synthetic', revision: 4 });
		await session.publish('Synthetic review', false);
		await session.publish('Synthetic review', false);
		expect(server.requests.map((request) => request.expectedRevision)).toEqual([4, 4]);
		expect(server.requests[1].requestId).toBe(server.requests[0].requestId);
		expect(session.published).toMatchObject({ definitionId: 'definition-synthetic', revision: 5 });
	});

	it('starts a new publish request after a definite conflict', async () => {
		const server = committingPublisher([new ApiError(409, 'Revision conflict', 'WORKFLOW_REVISION_CONFLICT')]);
		const { session } = await validated(server.publish);
		const conflicted = await session.publish('Synthetic review', true);
		expect(conflicted).toMatchObject({ ok: false, refusal: null });
		expect(session.publishRecovery('Renamed review', true)).toBe('none');
		await session.publish('Renamed review', true);
		expect(server.requests[1].requestId).not.toBe(server.requests[0].requestId);
	});

	it('blocks a different publish while an earlier one is unresolved until it is discarded', async () => {
		const server = committingPublisher([new ApiError(409, 'Request was reused', 'IDEMPOTENCY_CONFLICT')]);
		const { session } = await validated(server.publish);
		await session.publish('Synthetic review', true);
		expect(session.publishRecovery('Renamed review', true)).toBe('blocked');
		expect(await session.publish('Renamed review', true)).toMatchObject({ ok: false, refusal: 'unresolved' });
		expect(server.publish).toHaveBeenCalledTimes(1);
		session.publishReceipt.discard();
		expect((await session.publish('Renamed review', true)).ok).toBe(true);
		expect(server.requests[1].requestId).not.toBe(server.requests[0].requestId);
	});

	it('sends nothing when the publish receipt cannot be recorded', async () => {
		const server = committingPublisher([]);
		const { session, deps } = await validated(server.publish);
		(deps.receiptStorage as MemoryIntentReceiptStorage).refuseWrites = true;
		expect(await session.publish('Synthetic review', true)).toMatchObject({ ok: false, refusal: 'unrecorded' });
		expect(server.publish).not.toHaveBeenCalled();
	});

	it('restores an unresolved start receipt and removes both receipts when the draft is discarded', () => {
		const { deps, receiptStorage } = harness();
		const session = create(deps);
		const claim = session.startReceipt.claim('["sha256:preview",false]', null, () => ({
			target: { executorId: 'local', projectPath: '/synthetic/', agentId: 'shell' },
			maxLaunches: 3,
			previewDigest: 'sha256:preview',
			confirmBypass: false,
		}));
		if (!claim.ok) throw new Error('claim refused');
		session.startReceipt.settle(claim.receipt, new ApiError(503, 'Store unavailable', 'WORKFLOW_STORE_UNAVAILABLE'));
		expect(session.record()).not.toHaveProperty('receipts');
		const restored = new WorkflowDraftSession(session.record(), deps);
		sessions.push(restored);
		expect(restored.startReceipt.pending).toEqual(claim.receipt);
		restored.discard();
		expect(receiptStorage.entries.size).toBe(0);
	});
});
