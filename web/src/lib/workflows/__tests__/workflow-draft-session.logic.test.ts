import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { scriptPreset } from '$shared/script-permissions';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
	WorkflowDefinition,
	WorkflowPublishRequest,
	WorkflowSimulateRequest,
	WorkflowSimulateResponse,
	WorkflowValidateRequest,
	WorkflowValidateResponse,
} from '$shared/workflow-types';
import type { WorkflowCaptureRequest, WorkflowCaptureResponse } from '$shared/workflow-capture';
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
import { SYNTHETIC_DIGEST, simulateResponse, validateResponse } from './workflow-fixtures.js';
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
	it('keeps provider and Script defaults with the validated draft across reloads', () => {
		const { deps } = harness();
		const session = create(deps);
		const revision = session.revision;
		const defaults = {
			inputDefaults: {
				reviewer: {
					kind: 'model',
					executorId: 'local',
					apiProviderId: null,
					modelEndpointId: null,
					thinkingMode: null,
					agentId: 'example',
					model: 'review',
				},
			},
			modelSpec: {
				kind: 'model',
				executorId: 'local',
				agentId: 'example',
				model: 'example-model',
				apiProviderId: null,
				modelEndpointId: null,
				thinkingMode: null,
			},
			permissionMode: 'plan',
			scriptPermissions: 'off',
		} as const;
		session.setRunDefaults(defaults);
		expect(session.revision).toBeGreaterThan(revision);
		expect(session.bundle.runDefaults).toEqual(defaults);
		const saved = session.record();
		expect(parsePersistedWorkflowDraft(saved.draftId, JSON.stringify(saved))?.runDefaults).toEqual(defaults);
		session.setRunDefaults({});
		expect(session.bundle.runDefaults).toBeUndefined();
	});

	it('restores named preset and Custom rule limits and refuses old-form limits', () => {
		const saved = record();
		for (const scriptPermissions of ['read-only', { rules: { read_chats: 'allow' } }]) {
			const valid = JSON.stringify({
				...saved,
				runDefaults: { scriptPermissions },
			});
			expect(parsePersistedWorkflowDraft(saved.draftId, valid)?.runDefaults).toEqual({
				scriptPermissions,
			});
		}
		const earlier = JSON.stringify({
			...saved,
			runDefaults: { scriptPermissions: { mode: 'custom', rules: { ...scriptPreset('read-only'), change_target: 'deny' } } },
		});
		expect(parsePersistedWorkflowDraft(saved.draftId, earlier)).toBeNull();
	});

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
		expect(session.canSave).toBe(false);
	});

	it('submits the current role prefill as ordinary simulation input and pins it across edits', async () => {
		const { deps, validations, simulations } = harness();
		const session = create(deps);
		const reviewer = { kind: 'model', executorId: 'local', apiProviderId: null, modelEndpointId: null, thinkingMode: null, agentId: 'example', model: 'review' };
		session.setRunDefaults({ inputDefaults: { reviewer } });
		await vi.waitFor(() => expect(validations).toHaveLength(1));
		validations[0].reply.resolve(validateResponse({
			draftRevision: session.revision,
			program: { name: 'Review', inputs: { reviewer: 'model' }, actions: [] },
		}));
		await vi.waitFor(() => expect(session.validation.result).not.toBeNull());
		const first = session.simulation.run();
		expect(simulations[0].request.inputs).toEqual({ reviewer });
		simulations[0].reply.resolve(simulateResponse({ draftRevision: session.revision }));
		await first;
		session.setRunDefaults({ inputDefaults: { reviewer: { ...reviewer, model: 'new' } } });
		expect(session.simulation.stale).toBe(true);
		expect(session.simulation.scenarioStale).toBe(false);
		void session.simulation.run({ pinned: true });
		expect(simulations[1].request.inputs).toEqual({ reviewer });
	});

	it('ignores a simulation that resolves after disposal despite abort', async () => {
		const { deps } = harness();
		const reply = Promise.withResolvers<WorkflowSimulateResponse>();
		const simulate = vi.fn<WorkflowDraftSessionDeps['simulate']>().mockReturnValue(reply.promise);
		const session = create({ ...deps, simulate } satisfies WorkflowDraftSessionDeps);
		const pending = session.simulation.run();
		const [request, signal] = simulate.mock.calls[0];
		session.dispose();
		expect(signal.aborted).toBe(true);
		reply.resolve(simulateResponse({ draftRevision: request.draftRevision }));
		await pending;
		expect(session.simulation.result).toBeNull();
		expect(session.simulation.problem).toBeNull();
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
		expect(session.simulation.stale).toBe(true);
		expect(session.simulation.scenarioStale).toBe(false);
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

	it('round-trips the acknowledged saved title and keeps bounded manifests intact', () => {
		const saved = parsePersistedWorkflowDraft(
			'draft-synthetic',
			JSON.stringify(
				record({
					title: 'Current name',
					savedTitle: 'Saved name',
					published: {
						definitionId: 'definition-synthetic',
						revision: 2,
						bundleDigest: SYNTHETIC_DIGEST,
					},
				}),
			),
		);
		expect(saved?.savedTitle).toBe('Saved name');
		expect(boundedDraft(record({ savedTitle: 'Saved name' })).savedTitle).toBe('Saved name');
		expect(parsePersistedWorkflowDraft('draft-synthetic', JSON.stringify(record()))?.savedTitle).toBeNull();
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

	it('tracks pending debounced persistence until the write completes', async () => {
		vi.useFakeTimers();
		const { deps, storage } = harness();
		const session = create({ ...deps, persistDelayMs: 300 });
		session.setTitle('Pending title');
		expect(session.persistPending).toBe(true);
		expect(session.persistFailed).toBe(false);
		vi.advanceTimersByTime(299);
		expect(session.persistPending).toBe(true);
		vi.advanceTimersByTime(1);
		expect(session.persistPending).toBe(false);
		expect(session.persistFailed).toBe(false);
		expect(storage.records.get(session.id)).toContain('Pending title');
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
	async function validated(
		publishDefinition: WorkflowDraftSessionDeps['publishDefinition'],
		overrides: Partial<WorkflowDraftSessionDeps> = {},
	) {
		const { deps, validations } = harness();
		const session = create({ ...deps, ...overrides, publishDefinition });
		await vi.waitFor(() => expect(validations).toHaveLength(1));
		validations[0].reply.resolve(validateResponse({ draftRevision: validations[0].request.draftRevision }));
		await vi.waitFor(() => expect(session.canLaunch).toBe(true));
		return { session, deps, validations };
	}

	function committingPublisher(failures: unknown[], digest = SYNTHETIC_DIGEST) {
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
			return { ...result, name: request.name, bundleDigest: digest };
		});
		return { committed, requests, publish };
	}

	function manualPublisher(digest = SYNTHETIC_DIGEST) {
		const pending: {
			request: WorkflowPublishRequest;
			resolve: () => void;
			reject: (error: unknown) => void;
		}[] = [];
		const publish = vi.fn(
			(request: WorkflowPublishRequest) =>
				new Promise<WorkflowDefinition>((resolve, reject) => {
					pending.push({
						request,
						resolve: () =>
							resolve({
								definitionId: request.definitionId,
								revision: (request.expectedRevision ?? 0) + 1,
								name: request.name,
								bundleDigest: digest,
							}),
						reject,
					});
				}),
		);
		return { pending, publish };
	}

	it('reuses the request and definition after a committed publish loses its reply', async () => {
		const server = committingPublisher([new ApiError(503, 'Store unavailable', 'WORKFLOW_STORE_UNAVAILABLE')]);
		const { session, deps } = await validated(server.publish);
		const failed = await session.saveDefinition('Synthetic review', true);
		expect(failed).toMatchObject({ ok: false, refusal: null });
		expect(session.publishRecovery('Synthetic review', true)).toBe('retry');
		const restored = new WorkflowDraftSession(session.record(), deps);
		sessions.push(restored);
		expect(restored.publishReceipt.pending?.intent).toMatchObject({ name: 'Synthetic review', expectedRevision: null });
		const published = await session.saveDefinition('Synthetic review', true);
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
		await session.saveDefinition('Synthetic review', false);
		await session.saveDefinition('Synthetic review', false);
		expect(server.requests.map((request) => request.expectedRevision)).toEqual([4, 4]);
		expect(server.requests[1].requestId).toBe(server.requests[0].requestId);
		expect(session.published).toMatchObject({ definitionId: 'definition-synthetic', revision: 5 });
	});

	it('starts a new publish request after a definite conflict', async () => {
		const server = committingPublisher([new ApiError(409, 'Revision conflict', 'WORKFLOW_CONFLICT')]);
		const { session } = await validated(server.publish);
		const conflicted = await session.saveDefinition('Synthetic review', true);
		expect(conflicted).toMatchObject({ ok: false, refusal: null, conflict: true });
		expect(session.publishRecovery('Renamed review', true)).toBe('none');
		await session.saveDefinition('Renamed review', true);
		expect(server.requests[1].requestId).not.toBe(server.requests[0].requestId);
		expect(server.requests[1].definitionId).not.toBe(server.requests[0].definitionId);
	});

	it('blocks a different publish while an earlier one is unresolved until it is discarded', async () => {
		const server = committingPublisher([new ApiError(409, 'Request was reused', 'IDEMPOTENCY_CONFLICT')]);
		const { session } = await validated(server.publish);
		await session.saveDefinition('Synthetic review', true);
		expect(session.publishRecovery('Renamed review', true)).toBe('blocked');
		expect(await session.saveDefinition('Renamed review', true)).toMatchObject({ ok: false, refusal: 'unresolved' });
		expect(server.publish).toHaveBeenCalledTimes(1);
		session.publishReceipt.discard();
		expect((await session.saveDefinition('Renamed review', true)).ok).toBe(true);
		expect(server.requests[1].requestId).not.toBe(server.requests[0].requestId);
	});

	it('sends nothing when the publish receipt cannot be recorded', async () => {
		const server = committingPublisher([]);
		const { session, deps } = await validated(server.publish);
		(deps.receiptStorage as MemoryIntentReceiptStorage).refuseWrites = true;
		expect(await session.saveDefinition('Synthetic review', true)).toMatchObject({ ok: false, refusal: 'unrecorded' });
		expect(server.publish).not.toHaveBeenCalled();
	});

	it('saves the first definition, reports current and refreshes the catalog', async () => {
		const server = committingPublisher([]);
		const onDefinitionSaved = vi.fn();
		const { session } = await validated(server.publish, { onDefinitionSaved });
		expect(session.hasUnsavedChanges).toBe(true);
		expect(session.canSave).toBe(true);
		const result = await session.saveDefinition('Synthetic review', false);
		expect(result).toMatchObject({
			ok: true,
			current: true,
			definition: {
				definitionId: server.requests[0].definitionId,
				name: 'Synthetic review',
				revision: 1,
				bundleDigest: SYNTHETIC_DIGEST,
			},
		});
		expect(session.published).toEqual({
			definitionId: server.requests[0].definitionId,
			revision: 1,
			bundleDigest: SYNTHETIC_DIGEST,
		});
		expect(session.title).toBe('Synthetic review');
		expect(session.hasUnsavedChanges).toBe(false);
		expect(server.requests[0].expectedRevision).toBeUndefined();
		expect(onDefinitionSaved).toHaveBeenCalledWith(result.ok ? result.definition : null);
	});

	it('treats a clean linked save as a no-op with proven metadata', async () => {
		const server = committingPublisher([]);
		const onDefinitionSaved = vi.fn();
		const { session } = await validated(server.publish, { onDefinitionSaved });
		await session.saveDefinition('Synthetic review', false);
		onDefinitionSaved.mockClear();
		const noop = await session.saveDefinition('Synthetic review', false);
		expect(noop).toEqual({
			ok: true,
			current: true,
			definition: {
				definitionId: server.requests[0].definitionId,
				name: 'Synthetic review',
				revision: 1,
				bundleDigest: SYNTHETIC_DIGEST,
			},
		});
		expect(server.requests).toHaveLength(1);
		expect(onDefinitionSaved).not.toHaveBeenCalled();
	});

	it('saves a new revision when a clean linked draft is renamed', async () => {
		const server = committingPublisher([]);
		const { session } = await validated(server.publish);
		await session.saveDefinition('Synthetic review', false);
		const renamed = await session.saveDefinition('Renamed review', false);
		expect(renamed).toMatchObject({ ok: true, current: true });
		expect(server.requests).toHaveLength(2);
		expect(server.requests[1]).toMatchObject({ name: 'Renamed review', expectedRevision: 1 });
		expect(session.title).toBe('Renamed review');
		expect(session.hasUnsavedChanges).toBe(false);
	});

	it('tracks title edits and reverts against the acknowledged saved title', async () => {
		const server = committingPublisher([]);
		const { session } = await validated(server.publish);
		await session.saveDefinition('Synthetic review', false);
		expect(session.hasUnsavedChanges).toBe(false);
		session.setTitle('Renamed review');
		expect(session.hasUnsavedChanges).toBe(true);
		session.setTitle('Synthetic review');
		expect(session.hasUnsavedChanges).toBe(false);
	});

	it('refuses a second submit while a save is in flight', async () => {
		const server = manualPublisher();
		const { session } = await validated(server.publish);
		const first = session.saveDefinition('Synthetic review', false);
		expect(session.publishing).toBe(true);
		expect(session.canSave).toBe(false);
		expect(await session.saveDefinition('Synthetic review', false)).toEqual({
			ok: false,
			message: '',
			refusal: null,
		});
		expect(server.publish).toHaveBeenCalledTimes(1);
		server.pending[0].resolve();
		expect(await first).toMatchObject({ ok: true, current: true });
		expect(session.publishing).toBe(false);
		expect(session.canSave).toBe(true);
	});

	it('keeps edits made during a save dirty and reports the stale success as not current', async () => {
		const server = manualPublisher();
		const onDefinitionSaved = vi.fn();
		const { session, validations } = await validated(server.publish, { onDefinitionSaved });
		const first = session.saveDefinition('Synthetic review', false);
		server.pending[0].resolve();
		expect(await first).toMatchObject({ ok: true, current: true });
		session.source.replaceContent(`${WORKFLOW_REVIEW_STARTER}\n# changed`);
		await vi.waitFor(() => expect(validations).toHaveLength(2));
		validations[1].reply.resolve(validateResponse({ draftRevision: validations[1].request.draftRevision }));
		await vi.waitFor(() => expect(session.canLaunch).toBe(true));
		onDefinitionSaved.mockClear();
		const second = session.saveDefinition('Synthetic review', false);
		expect(server.pending).toHaveLength(2);
		session.source.replaceContent(`${WORKFLOW_REVIEW_STARTER}\n# changed again`);
		session.setTitle('Edited during save');
		server.pending[1].resolve();
		const result = await second;
		expect(result).toMatchObject({ ok: true, current: false });
		expect(session.title).toBe('Edited during save');
		expect(session.published).toMatchObject({
			definitionId: server.pending[1].request.definitionId,
			revision: 2,
		});
		expect(session.hasUnsavedChanges).toBe(true);
		expect(session.dirty).toBe(true);
		expect(session.source.baseline).toBe(`${WORKFLOW_REVIEW_STARTER}\n# changed`);
		expect(onDefinitionSaved).toHaveBeenCalledTimes(1);
	});

	it('does not overwrite a title edited during the save or mark it clean', async () => {
		const server = manualPublisher();
		const { session } = await validated(server.publish);
		const first = session.saveDefinition('Synthetic review', false);
		server.pending[0].resolve();
		await first;
		session.setTitle('Title before save');
		const second = session.saveDefinition('Title before save', false);
		expect(server.pending).toHaveLength(2);
		session.setTitle('Title during save');
		server.pending[1].resolve();
		const result = await second;
		expect(result).toMatchObject({ ok: true, current: false });
		expect(session.title).toBe('Title during save');
		expect(session.hasUnsavedChanges).toBe(true);
		expect(session.published).toMatchObject({ revision: 2 });
	});

	it('marks conflict only for a 409 WORKFLOW_CONFLICT and keeps failed edits', async () => {
		const server = committingPublisher([new ApiError(409, 'Changed', 'WORKFLOW_CONFLICT')]);
		const { session, validations } = await validated(server.publish);
		session.source.replaceContent(`${WORKFLOW_REVIEW_STARTER}\n# kept`);
		await vi.waitFor(() => expect(validations).toHaveLength(2));
		validations[1].reply.resolve(validateResponse({ draftRevision: validations[1].request.draftRevision }));
		await vi.waitFor(() => expect(session.canSave).toBe(true));
		const kept = session.source.content;
		const result = await session.saveDefinition('Synthetic review', false);
		expect(result).toMatchObject({ ok: false, conflict: true });
		expect(session.source.content).toBe(kept);
		expect(session.published).toBeNull();
		expect(session.publishReceipt.pending).toBeNull();
	});

	it('omits the conflict flag for non-conflict failures', async () => {
		const server = committingPublisher([
			new ApiError(409, 'Request was reused', 'IDEMPOTENCY_CONFLICT'),
			new ApiError(500, 'Store failed', 'WORKFLOW_STORAGE_UNAVAILABLE'),
		]);
		const { session } = await validated(server.publish);
		const ambiguous = await session.saveDefinition('Synthetic review', true);
		expect(ambiguous).not.toHaveProperty('conflict');
		expect(session.publishReceipt.pending).not.toBeNull();
		session.publishReceipt.discard();
		const failed = await session.saveDefinition('Renamed review', true);
		expect(failed).not.toHaveProperty('conflict');
	});

	it('saves a copy with a fresh definition and no expected revision', async () => {
		const server = committingPublisher([]);
		const { session } = await validated(server.publish);
		await session.saveDefinition('Synthetic review', false);
		const original = session.published;
		const copied = await session.saveDefinition('Synthetic copy', true);
		expect(copied).toMatchObject({ ok: true, current: true });
		expect(server.requests).toHaveLength(2);
		expect(server.requests[1].expectedRevision).toBeUndefined();
		expect(server.requests[1].definitionId).not.toBe(original?.definitionId);
		expect(session.published).toMatchObject({
			definitionId: server.requests[1].definitionId,
			revision: 1,
		});
		expect(session.title).toBe('Synthetic copy');
		expect(session.hasUnsavedChanges).toBe(false);
	});

	it('refuses to start a save when the owner generation is stale', async () => {
		const server = committingPublisher([]);
		let current = false;
		const { session } = await validated(server.publish, { isCurrent: () => current });
		expect(session.canSave).toBe(false);
		expect(await session.saveDefinition('Synthetic review', false)).toEqual({
			ok: false,
			message: '',
			refusal: null,
		});
		expect(server.publish).not.toHaveBeenCalled();
		current = true;
		expect(session.canSave).toBe(true);
	});

	it('retains an owner-fenced save receipt for explicit retry without a new definition', async () => {
		const server = manualPublisher();
		const onDefinitionSaved = vi.fn();
		let current = true;
		const { session } = await validated(server.publish, {
			isCurrent: () => current,
			onDefinitionSaved,
		});
		const saving = session.saveDefinition('Synthetic review', false);
		current = false;
		server.pending[0].resolve();
		const result = await saving;
		expect(result).toMatchObject({ ok: true, current: false });
		expect(session.published).toBeNull();
		expect(session.title).toBe('');
		expect(session.hasUnsavedChanges).toBe(true);
		expect(session.publishReceipt.pending?.intent).toMatchObject({
			definitionId: server.pending[0].request.definitionId,
			expectedRevision: null,
			name: 'Synthetic review',
		});
		expect(onDefinitionSaved).not.toHaveBeenCalled();

		current = true;
		expect(session.publishRecovery('Synthetic review', false)).toBe('retry');
		const retrying = session.saveDefinition('Synthetic review', false);
		expect(server.publish).toHaveBeenCalledTimes(2);
		expect(server.pending[1].request).toEqual(server.pending[0].request);
		server.pending[1].resolve();
		const retried = await retrying;
		expect(retried).toMatchObject({
			ok: true,
			current: true,
			definition: { definitionId: server.pending[0].request.definitionId, revision: 1 },
		});
		expect(session.published).toMatchObject({
			definitionId: server.pending[0].request.definitionId,
			revision: 1,
		});
		expect(session.publishReceipt.pending).toBeNull();
		expect(onDefinitionSaved).toHaveBeenCalledOnce();
	});

	it('retains an exact receipt while keeping newer draft text after a fenced save', async () => {
		const server = manualPublisher();
		let current = true;
		const { session } = await validated(server.publish, { isCurrent: () => current });
		const saving = session.saveDefinition('Synthetic review', true);
		const original = server.pending[0].request;
		session.source.replaceContent(`${WORKFLOW_REVIEW_STARTER}\n# newer`);
		current = false;
		server.pending[0].resolve();
		const result = await saving;
		expect(result).toMatchObject({ ok: true, current: false });
		expect(session.published).toBeNull();
		expect(session.source.content).toContain('# newer');
		expect(session.source.baseline).toBe(WORKFLOW_REVIEW_STARTER);
		expect(session.source.dirty).toBe(true);
		expect(session.publishReceipt.pending?.requestId).toBe(original.requestId);
		expect(session.publishReceipt.pending?.intent.definitionId).toBe(original.definitionId);
		expect(server.publish).toHaveBeenCalledTimes(1);
	});

	it('ignores a late save result after the session is disposed', async () => {
		const server = manualPublisher();
		const onDefinitionSaved = vi.fn();
		const { session } = await validated(server.publish, { onDefinitionSaved });
		const saving = session.saveDefinition('Synthetic review', false);
		session.dispose();
		server.pending[0].resolve();
		const result = await saving;
		expect(result).toMatchObject({ ok: true, current: false });
		expect(session.published).toBeNull();
		expect(session.publishReceipt.pending?.intent).toMatchObject({
			name: 'Synthetic review',
			expectedRevision: null,
		});
		expect(onDefinitionSaved).not.toHaveBeenCalled();
	});

	it('persists local recovery without contacting the server', async () => {
		const server = committingPublisher([]);
		const { session, deps } = await validated(server.publish);
		session.source.replaceContent(`${WORKFLOW_REVIEW_STARTER}\n# local`);
		session.persistNow();
		expect(deps.storage.read(session.id)?.content).toBe(`${WORKFLOW_REVIEW_STARTER}\n# local`);
		expect(server.publish).not.toHaveBeenCalled();
		expect(session.published).toBeNull();
	});

	it('requires proven digest and acknowledged title after reopening a bundle draft', async () => {
		const server = committingPublisher([]);
		const { session, deps, validations } = await validated(server.publish);
		await session.saveDefinition('Synthetic review', false);
		const saved = deps.storage.read(session.id);
		if (!saved) throw new Error('missing saved draft');
		expect(saved.savedTitle).toBe('Synthetic review');
		const restored = new WorkflowDraftSession(saved, deps, saved);
		sessions.push(restored);
		expect(restored.hasUnsavedChanges).toBe(true);
		await vi.waitFor(() => expect(validations).toHaveLength(2));
		validations[1].reply.resolve(validateResponse({ draftRevision: validations[1].request.draftRevision }));
		await vi.waitFor(() => expect(restored.validation.result).not.toBeNull());
		expect(restored.hasUnsavedChanges).toBe(false);
		restored.setTitle('Changed after reopen');
		expect(restored.hasUnsavedChanges).toBe(true);
		restored.setTitle('Synthetic review');
		expect(restored.hasUnsavedChanges).toBe(false);
	});

	it('treats reopened linked drafts without a persisted saved title as dirty', async () => {
		const server = committingPublisher([]);
		const { session, deps, validations } = await validated(server.publish);
		await session.saveDefinition('Synthetic review', false);
		const saved = deps.storage.read(session.id);
		if (!saved) throw new Error('missing saved draft');
		const raw = JSON.parse(JSON.stringify(saved)) as Record<string, unknown>;
		delete raw.savedTitle;
		const older = parsePersistedWorkflowDraft(saved.draftId, JSON.stringify(raw));
		if (!older) throw new Error('missing parsed draft');
		expect(older.savedTitle).toBeNull();
		const restored = new WorkflowDraftSession(older, deps, older);
		sessions.push(restored);
		await vi.waitFor(() => expect(validations).toHaveLength(2));
		validations[1].reply.resolve(validateResponse({ draftRevision: validations[1].request.draftRevision }));
		await vi.waitFor(() => expect(restored.validation.result).not.toBeNull());
		expect(restored.hasUnsavedChanges).toBe(true);
	});

	it('keeps a restore-as-new-save draft dirty when its bundle differs from the linked digest', async () => {
		const server = committingPublisher([]);
		const { deps, validations } = harness();
		const session = create(
			{ ...deps, publishDefinition: server.publish },
			{
				title: 'Head workflow',
				content: 'earlier content',
				baseline: 'earlier content',
				published: {
					definitionId: 'definition-head',
					revision: 3,
					bundleDigest: 'sha256:head',
				},
			},
		);
		await vi.waitFor(() => expect(validations).toHaveLength(1));
		validations[0].reply.resolve(
			validateResponse({
				draftRevision: validations[0].request.draftRevision,
				bundleDigest: 'sha256:earlier',
			}),
		);
		await vi.waitFor(() => expect(session.validation.result).not.toBeNull());
		expect(session.hasUnsavedChanges).toBe(true);
	});

	describe('manifest save acknowledgement', () => {
		function captureResponse(
			request: WorkflowCaptureRequest,
			content: string,
			digest = 'sha256:captured',
		): WorkflowCaptureResponse {
			return {
				executorId: request.executorId,
				rootPath: '/synthetic/root',
				bundleDigest: digest,
				bundle: {
					semanticsVersion: WORKFLOW_SEMANTICS,
					entry: request.entry,
					files: { [request.entry]: content },
				},
				files: request.files.map((file) => ({
					path: file.path,
					revision: 'rev-1',
					origin: file.buffer ? ('buffer' as const) : ('file' as const),
				})),
			};
		}

		function manifestHarness(
			capture: (request: WorkflowCaptureRequest) => Promise<WorkflowCaptureResponse>,
			overrides: Partial<WorkflowDraftSessionDeps> = {},
		) {
			const base = harness();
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
			const deps = {
				...base.deps,
				manifest: {
					resolveRoot: async () => '/synthetic/root',
					documents: () => [editor],
					capture,
				},
				...overrides,
			};
			const session = create(deps, {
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
			});
			return { ...base, deps, session, editor };
		}

		async function readyManifest(
			capture: (request: WorkflowCaptureRequest) => Promise<WorkflowCaptureResponse>,
			overrides: Partial<WorkflowDraftSessionDeps> = {},
		) {
			const result = manifestHarness(capture, overrides);
			await result.session.manifest!.capture();
			await vi.waitFor(() => expect(result.validations).toHaveLength(1));
			const request = result.validations[0].request;
			result.validations[0].reply.resolve(
				validateResponse({ draftRevision: request.draftRevision, bundleDigest: 'sha256:captured' }),
			);
			await vi.waitFor(() => expect(result.session.canLaunch).toBe(true));
			return result;
		}

		it('saves the captured bundle and marks it clean', async () => {
			const server = committingPublisher([], 'sha256:captured');
			const onDefinitionSaved = vi.fn();
			const { session } = await readyManifest(
				async (request) => captureResponse(request, 'captured text'),
				{ publishDefinition: server.publish, onDefinitionSaved },
			);
			const result = await session.saveDefinition('Manifest flow', false);
			expect(result).toMatchObject({ ok: true, current: true });
			expect(server.requests[0].bundle.files['flow.py']).toBe('captured text');
			expect(session.hasUnsavedChanges).toBe(false);
			expect(session.title).toBe('Manifest flow');
			session.setRunDefaults({ permissionMode: 'plan' });
			expect(session.validation.isCurrent(session.bundle)).toBe(false);
			expect(session.hasUnsavedChanges).toBe(true);
			expect(session.canSave).toBe(false);
			expect(onDefinitionSaved).toHaveBeenCalledWith(result.ok ? result.definition : null);
		});

		it('disables saving until the manifest capture is valid', async () => {
			const server = committingPublisher([]);
			let capturedRequest: WorkflowCaptureRequest | null = null;
			const reply = Promise.withResolvers<WorkflowCaptureResponse>();
			const { session, validations } = manifestHarness(
				(request) => {
					capturedRequest = request;
					return reply.promise;
				},
				{ publishDefinition: server.publish },
			);
			expect(session.canSave).toBe(false);
			const capturing = session.manifest!.capture();
			expect(session.manifest!.capturing).toBe(true);
			expect(session.canSave).toBe(false);
			await vi.waitFor(() => expect(capturedRequest).not.toBeNull());
			if (!capturedRequest) throw new Error('missing capture request');
			reply.resolve(captureResponse(capturedRequest, 'captured text'));
			await capturing;
			await vi.waitFor(() => expect(validations).toHaveLength(1));
			expect(session.canSave).toBe(false);
			validations[0].reply.resolve(
				validateResponse({
					draftRevision: validations[0].request.draftRevision,
					bundleDigest: 'sha256:captured',
				}),
			);
			await vi.waitFor(() => expect(session.canSave).toBe(true));
		});

		it('keeps the manifest dirty when an open helper document changes during save', async () => {
			const server = manualPublisher('sha256:captured');
			const { session, editor } = await readyManifest(
				async (request) => captureResponse(request, 'captured text'),
				{ publishDefinition: server.publish },
			);
			const saving = session.saveDefinition('Manifest flow', false);
			expect(server.pending).toHaveLength(1);
			editor.text = 'edited helper';
			expect(session.manifest!.stale).toBe(true);
			server.pending[0].resolve();
			const result = await saving;
			expect(result).toMatchObject({ ok: true, current: false });
			expect(session.hasUnsavedChanges).toBe(true);
			expect(session.canLaunch).toBe(false);
			expect(session.published).toMatchObject({
				definitionId: server.pending[0].request.definitionId,
				revision: 1,
			});
		});

		it('rejects a save success when the manifest is recaptured with the same digest during the save', async () => {
			const server = manualPublisher('sha256:captured');
			const { session } = await readyManifest(
				async (request) => captureResponse(request, 'captured text'),
				{ publishDefinition: server.publish },
			);
			const saving = session.saveDefinition('Manifest flow', false);
			expect(server.pending).toHaveLength(1);
			const epoch = session.manifest!.captureEpoch;
			await session.manifest!.capture();
			expect(session.manifest!.captureEpoch).toBeGreaterThan(epoch);
			expect(session.manifest!.captured?.bundleDigest).toBe('sha256:captured');
			server.pending[0].resolve();
			const result = await saving;
			expect(result).toMatchObject({ ok: true, current: false });
			expect(session.hasUnsavedChanges).toBe(true);
		});

		it('keeps the manifest dirty when a recapture fails during save', async () => {
			let fail = false;
			const server = manualPublisher('sha256:captured');
			const { session } = await readyManifest(
				async (request) => {
					if (fail) throw new ApiError(503, 'Capture unavailable', 'WORKFLOW_STORAGE_UNAVAILABLE');
					return captureResponse(request, 'captured text');
				},
				{ publishDefinition: server.publish },
			);
			const saving = session.saveDefinition('Manifest flow', false);
			expect(server.pending).toHaveLength(1);
			fail = true;
			expect(await session.manifest!.capture()).toBe(false);
			expect(session.manifest!.failure).not.toBeNull();
			server.pending[0].resolve();
			const result = await saving;
			expect(result).toMatchObject({ ok: true, current: false });
			expect(session.hasUnsavedChanges).toBe(true);
		});

		it('keeps the manifest dirty when a recapture changes the digest without typing', async () => {
			let digest = 'sha256:captured';
			const server = manualPublisher('sha256:captured');
			const { session } = await readyManifest(
				async (request) => captureResponse(request, 'captured text', digest),
				{ publishDefinition: server.publish },
			);
			const saving = session.saveDefinition('Manifest flow', false);
			expect(server.pending).toHaveLength(1);
			digest = 'sha256:changed';
			await session.manifest!.capture();
			expect(session.manifest!.captured?.bundleDigest).toBe('sha256:changed');
			server.pending[0].resolve();
			const result = await saving;
			expect(result).toMatchObject({ ok: true, current: false });
			expect(session.hasUnsavedChanges).toBe(true);
		});

		it('does not mark a save current while a recapture is still in flight', async () => {
			let calls = 0;
			let pendingRequest: WorkflowCaptureRequest | null = null;
			const reply = Promise.withResolvers<WorkflowCaptureResponse>();
			const server = manualPublisher('sha256:captured');
			const { session } = await readyManifest(
				(request) => {
					calls += 1;
					if (calls === 1) return Promise.resolve(captureResponse(request, 'captured text'));
					pendingRequest = request;
					return reply.promise;
				},
				{ publishDefinition: server.publish },
			);
			const saving = session.saveDefinition('Manifest flow', false);
			expect(server.pending).toHaveLength(1);
			const recapturing = session.manifest!.capture();
			expect(session.manifest!.capturing).toBe(true);
			server.pending[0].resolve();
			const result = await saving;
			expect(result).toMatchObject({ ok: true, current: false });
			expect(session.hasUnsavedChanges).toBe(true);
			if (!pendingRequest) throw new Error('missing recapture request');
			reply.resolve(captureResponse(pendingRequest, 'captured text'));
			await recapturing;
		});

		it('proves a reopened manifest save clean only when digest and saved title match', async () => {
			const server = committingPublisher([], 'sha256:captured');
			const { session, deps } = await readyManifest(
				async (request) => captureResponse(request, 'captured text'),
				{ publishDefinition: server.publish },
			);
			await session.saveDefinition('Manifest flow', false);
			expect(session.hasUnsavedChanges).toBe(false);
			const saved = deps.storage.read(session.id);
			if (!saved) throw new Error('missing saved draft');
			expect(saved.savedTitle).toBe('Manifest flow');
			const restored = new WorkflowDraftSession(saved, deps, saved);
			sessions.push(restored);
			expect(restored.hasUnsavedChanges).toBe(false);
			restored.setTitle('Changed title');
			expect(restored.hasUnsavedChanges).toBe(true);
			restored.setTitle('Manifest flow');
			expect(restored.hasUnsavedChanges).toBe(false);
		});
	});
});
