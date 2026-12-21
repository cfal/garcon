import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import type {
	WorkflowBundle,
	WorkflowDefinition,
	WorkflowDefinitionResponse,
	WorkflowDefinitionsResponse,
	WorkflowBundleResponse,
	WorkflowPreviewRequest,
	WorkflowPreviewResponse,
	WorkflowRun,
	WorkflowRunOriginKind,
	WorkflowRunsResponse,
	WorkflowValidateResponse,
} from '$shared/workflow-types';
import type { ScheduledPrompt } from '$shared/scheduled-prompts';
import type { WorkflowCaptureRequest, WorkflowCaptureResponse } from '$shared/workflow-capture';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import { createChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures.js';
import type { ExecutorSnapshot } from '$shared/executors';
import { createAppShellStore } from '$lib/stores/app-shell.svelte.js';
import { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte.js';
import { MemoryIntentReceiptStorage } from '$lib/workflows/__tests__/workflow-receipt-storage.js';
import { memoryRunReceiptStorage } from '$lib/workflows/runs/workflow-run-receipts.js';
import {
	parsePersistedWorkflowDraft,
	type WorkflowDraftStorage,
} from '$lib/workflows/drafts/workflow-draft-storage.js';
import { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import type { WorkflowManifestDeps } from '$lib/workflows/manifest/workflow-manifest.svelte.js';
import { WorkspaceContextStore } from '$lib/workspace/workspace-context.svelte.js';
import { workflowEditorSurface, workflowRunSurface } from '$lib/workspace/surface-types.js';
import WorkflowLibraryTestHost from './WorkflowLibraryTestHost.svelte';
import { nativeCatalogAgent } from '../../../../test/model-catalog';

const definitionApi = vi.hoisted(() => ({
	list: vi.fn(),
	detail: vi.fn(),
	bundle: vi.fn(),
	validate: vi.fn(),
}));

const workflowApi = vi.hoisted(() => ({
	previewWorkflow: vi.fn(),
	startWorkflow: vi.fn(),
}));

vi.mock('$lib/workflows/definitions/workflow-definition-api.js', () => ({
	workflowDefinitionApi: definitionApi,
}));

vi.mock('$lib/api/workflows.js', async (original) => ({
	...(await original<typeof import('$lib/api/workflows.js')>()),
	previewWorkflow: workflowApi.previewWorkflow,
	startWorkflow: workflowApi.startWorkflow,
}));

vi.mock(
	'../WorkflowScheduleDialog.svelte',
	async () => import('./WorkflowScheduleReviewDialogStub.svelte'),
);

function definition(id: string, revision: number, name = `Synthetic ${id}`): WorkflowDefinition {
	return {
		definitionId: id,
		name,
		revision,
		bundleDigest: `sha256:${id}-${revision}`,
	};
}

function bundleFor(digest: string): WorkflowBundle {
	return {
		semanticsVersion: WORKFLOW_SEMANTICS,
		entry: 'main.py',
		files: { 'main.py': `# ${digest}` },
	};
}

function validationResponse(): WorkflowValidateResponse {
	return {
		draftRevision: 0,
		bundleDigest: 'sha256:any',
		program: { name: 'Synthetic', inputs: {}, actions: [] },
		diagnostics: [],
	};
}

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

function createDraftStorage() {
	const drafts = new Map<string, string>();
	const storage: WorkflowDraftStorage = {
		listIds: () => [...drafts.keys()],
		read: (draftId) => parsePersistedWorkflowDraft(draftId, drafts.get(draftId) ?? null),
		write: (draft) => {
			drafts.set(draft.draftId, JSON.stringify(draft));
			return 'saved';
		},
		remove: (draftId) => {
			drafts.delete(draftId);
		},
		removeAll: () => {
			drafts.clear();
		},
	};
	return { drafts, storage };
}

function createWorkspace(
	options: {
		runs?: WorkflowRun[];
		capture?: WorkflowManifestDeps['capture'];
		owner?: string | null;
	} = {},
) {
	const runs = options.runs ?? [];
	const never = () => new Promise<never>(() => undefined);
	const listRuns = vi.fn(
		async (
			cursor: string | undefined,
			_signal: AbortSignal,
			_origin?: WorkflowRunOriginKind,
		): Promise<WorkflowRunsResponse> => {
			const after = cursor === undefined ? -1 : runs.findIndex((run) => run.runId === cursor);
			const older = runs.filter((run, index) => index > after && !run.archived);
			const page = older.slice(0, 100);
			return { runs: page, ...(older.length > 100 ? { nextCursor: page[99].runId } : {}) };
		},
	);
	const capture =
		options.capture ??
		vi.fn(async (request: WorkflowCaptureRequest): Promise<WorkflowCaptureResponse> => ({
			executorId: request.executorId,
			rootPath: request.projectPath,
			bundleDigest: 'sha256:captured',
			bundle: {
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: request.entry,
				files: { [request.entry]: 'return {}' },
			},
			files: request.files.map((file) => ({
				path: file.path,
				revision: 'rev-1',
				origin: 'file' as const,
			})),
		}));
	const draftStorage = createDraftStorage();
	const workspace = new WorkflowWorkspace({
		validate: never,
		simulate: never,
		loadEditorRuntime: never,
		manifest: {
			capture,
			resolveRoot: async (_executorId, _projectPath, relativePath) =>
				`/synthetic/root/${relativePath}`,
			documents: () => [],
		},
		draftStorage: draftStorage.storage,
		receiptStorage: new MemoryIntentReceiptStorage(),
		runReceiptStorage: memoryRunReceiptStorage(),
		runViewStorage: {
			read: () => null,
			write: () => undefined,
			remove: () => undefined,
			removeAll: () => undefined,
		},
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
	if (options.owner !== null) workspace.setOwner(options.owner ?? 'owner-a');
	return { workspace, listRuns, capture: vi.mocked(capture), draftStorage };
}

function createExecutors(snapshots: readonly ExecutorSnapshot[]): ExecutorsStore {
	const store = new ExecutorsStore(async () => snapshots);
	store.applySnapshot(snapshots);
	return store;
}

function createWorkspaceContext(
	chats: readonly { id: string; executorId: string; projectPath: string }[] = [],
	selectedChatId?: string,
) {
	const sessions = createChatSessionsStore();
	for (const chat of chats) {
		sessions.createDraft({
			id: chat.id,
			projectPath: chat.projectPath,
			startup: {
				executorId: chat.executorId,
				agentId: 'claude',
				model: 'synthetic',
				permissionMode: 'default',
				thinkingMode: 'none',
				agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
				firstMessage: '',
			},
		});
	}
	if (selectedChatId) sessions.setSelectedChatId(selectedChatId);
	const context = new WorkspaceContextStore(sessions, new ModelCatalogStore(), {
		snapshotFor: (target) =>
			target.projectPath
				? { kind: 'available', effectiveProjectKey: target.projectPath }
				: { kind: 'unchecked' },
	});
	return { context, sessions };
}

function mountLibrary(
	options: {
		workspace: WorkflowWorkspace;
		prompts?: ScheduledPrompt[];
		schedules?: ScheduledPromptsStore;
		executors?: ExecutorsStore;
		workspaceContext?: WorkspaceContextStore;
		modelCatalog?: ModelCatalogStore;
		visible?: boolean;
		presentation?: 'mobile' | `window-${string}`;
	} = { workspace: createWorkspace().workspace },
) {
	const notifications = new NotificationsStore();
	const appShell = createAppShellStore();
	const prompts = options.prompts ?? [];
	const schedules =
		options.schedules ??
		(() => {
			const store = new ScheduledPromptsStore({
				get: async () => ({
					snapshot: { revision: 0, prompts, runLog: [] },
					workflowPromptIds: [],
				}),
			});
			store.applySnapshot({ revision: 0, prompts, runLog: [] });
			return store;
		})();
	const executors = options.executors ?? createExecutors([localExecutor]);
	const workspaceContext = options.workspaceContext ?? createWorkspaceContext().context;
	const openWorkflowSurface = vi.fn(async () => undefined);
	const hostProps = {
		workflows: options.workspace,
		workspace: { openWorkflowSurface },
		notifications,
		appShell,
		schedules,
		executors,
		workspaceContext,
		modelCatalog: options.modelCatalog,
		visible: options.visible ?? true,
		presentation: options.presentation ?? 'window-1',
	};
	const view = render(WorkflowLibraryTestHost, hostProps);
	return {
		view,
		hostProps,
		notifications,
		appShell,
		schedules,
		executors,
		workspaceContext,
		openWorkflowSurface,
	};
}

async function flushMicrotasks(): Promise<void> {
	for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
}

function launchModelCatalog(): ModelCatalogStore {
	const catalog = new ModelCatalogStore();
	catalog.agentMetadata = { shell: nativeCatalogAgent('shell') };
	vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
	return catalog;
}

function previewResponse(request: WorkflowPreviewRequest): WorkflowPreviewResponse {
	return {
		previewDigest: 'sha256:preview',
		bundleDigest: 'sha256:saved-a-2',
		inputsDigest: 'sha256:inputs',
		semanticsVersion: 'garcon-workflows/3 monty-1.7.0',
		actions: [],
		requiresBypassConfirmation: false,
		budget: request.budget,
		diagnostics: [],
	};
}

function schedulePrompt(definitionId: string, revision: number): ScheduledPrompt {
	return {
		id: 'schedule-synthetic',
		enabled: true,
		name: 'Synthetic schedule',
		schedule: { type: 'once', nextRunAt: '2099-01-01T09:00:00Z' },
		target: {
			type: 'published-workflow',
			definitionId,
			revision,
			target: { executorId: 'local', projectPath: '/synthetic', agentId: 'shell' },
			inputs: {},
			budget: { maxLaunches: 1 },
			remainingFirings: 1,
		},
		prompt: 'Synthetic workflow',
		createdAt: '2026-12-11T00:00:00Z',
		updatedAt: '2026-12-11T00:00:00Z',
	};
}

async function openSavedDetails(): Promise<void> {
	const row = await waitFor(() => {
		const found = document.querySelector(
			'[data-workflow-library-definition="saved-a"]',
		) as HTMLButtonElement | null;
		if (!found) throw new Error('Missing saved workflow row');
		return found;
	});
	await fireEvent.click(row);
	await waitFor(() =>
		expect(screen.getByRole('button', { name: 'Run latest save' })).toHaveProperty(
			'disabled',
			false,
		),
	);
}

async function openSavedLaunch(): Promise<void> {
	await openSavedDetails();
	await fireEvent.click(screen.getByRole('button', { name: 'Run latest save' }));
	await waitFor(() => expect(document.querySelector('[data-workflow-launch]')).not.toBeNull());
}

async function beginPendingStart(reply: PromiseWithResolvers<{ run: WorkflowRun }>): Promise<void> {
	workflowApi.previewWorkflow.mockImplementation(async (request: WorkflowPreviewRequest) =>
		previewResponse(request),
	);
	workflowApi.startWorkflow.mockImplementation(() => reply.promise);
	const preview = screen.getByRole('button', { name: 'Preview' }) as HTMLButtonElement;
	await waitFor(() => expect(preview.disabled).toBe(false));
	await fireEvent.click(preview);
	await waitFor(() => expect(workflowApi.previewWorkflow).toHaveBeenCalledTimes(1));
	await waitFor(() =>
		expect(document.querySelector('[data-workflow-preview-summary]')).not.toBeNull(),
	);
	const start = screen.getByRole('button', { name: 'Start live run' });
	await waitFor(() => expect(start).toHaveProperty('disabled', false));
	await fireEvent.click(start);
	await waitFor(() => expect(workflowApi.startWorkflow).toHaveBeenCalledTimes(1));
}

beforeEach(() => {
	definitionApi.list.mockReset();
	definitionApi.detail.mockReset();
	definitionApi.bundle.mockReset();
	definitionApi.validate.mockReset();
	workflowApi.previewWorkflow.mockReset();
	workflowApi.startWorkflow.mockReset();
	definitionApi.list.mockResolvedValue({ definitions: [] } satisfies WorkflowDefinitionsResponse);
	definitionApi.detail.mockImplementation(
		async (id: string): Promise<WorkflowDefinitionResponse> => {
			const head = definition(id, 2);
			return { definition: head, revisions: [head, definition(id, 1)] };
		},
	);
	definitionApi.bundle.mockImplementation(
		async (digest: string): Promise<WorkflowBundleResponse> => ({
			bundleDigest: digest,
			bundle: bundleFor(digest),
		}),
	);
	definitionApi.validate.mockResolvedValue(validationResponse());
});

afterEach(() => {
	cleanup();
	vi.clearAllMocks();
});

describe('WorkflowLibrary runs', () => {
	it('reaches and opens an active run older than the newest 100 and returns to newer runs', async () => {
		const runs = Array.from({ length: 150 }, (_, index) =>
			listedRun(index, index === 120 ? { status: 'running' } : {}),
		);
		const { workspace } = createWorkspace({ runs });
		const { openWorkflowSurface } = mountLibrary({ workspace });
		await waitFor(() =>
			expect(document.querySelectorAll('[data-workflow-library-run]')).toHaveLength(100),
		);
		expect(document.querySelector('[data-workflow-library-run="run-120"]')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Newer runs' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Older runs' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-library-run="run-120"]')).not.toBeNull(),
		);
		expect(screen.queryByRole('button', { name: 'Older runs' })).toBeNull();
		await fireEvent.click(
			document.querySelector('[data-workflow-library-run="run-120"]') as HTMLElement,
		);
		expect(workspace.run('run-120')).not.toBeNull();
		expect(openWorkflowSurface).toHaveBeenCalledWith(workflowRunSurface('run-120'), 'window-1');
		await fireEvent.click(screen.getByRole('button', { name: 'Newer runs' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-library-run="run-000"]')).not.toBeNull(),
		);
		expect(screen.queryByRole('button', { name: 'Newer runs' })).toBeNull();
		workspace.destroy();
	});

	it('explains an emptied older page and keeps the way back to newer runs', async () => {
		const runs = Array.from({ length: 101 }, (_, index) => listedRun(index));
		const { workspace } = createWorkspace({ runs });
		mountLibrary({ workspace });
		await waitFor(() => expect(screen.getByRole('button', { name: 'Older runs' })).toBeTruthy());
		await fireEvent.click(screen.getByRole('button', { name: 'Older runs' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-library-run="run-100"]')).not.toBeNull(),
		);
		runs[100] = { ...runs[100], archived: true };
		await workspace.refreshRunList();
		await waitFor(() => expect(screen.getByText('No runs on this page.')).toBeTruthy());
		expect(screen.getByRole('button', { name: 'Newer runs' })).toBeTruthy();
		workspace.destroy();
	});

	it('filters runs by search and origin and opens recent outcomes from saved workflows', async () => {
		definitionApi.list.mockResolvedValue({
			definitions: [definition('saved-a', 2, 'Synthetic saved')],
		} satisfies WorkflowDefinitionsResponse);
		const runs = [
			listedRun(0, {
				name: 'Synthetic manual run',
				published: { definitionId: 'saved-a', revision: 2 },
			}),
			listedRun(1, {
				name: 'Synthetic scheduled run',
				origin: {
					kind: 'schedule',
					scheduleId: 'schedule-synthetic',
					slotUtc: '2026-12-11T00:00:00Z',
				},
				published: { definitionId: 'saved-a', revision: 2 },
			}),
		];
		const { workspace, listRuns } = createWorkspace({ runs });
		const { openWorkflowSurface } = mountLibrary({ workspace });
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-library-definition="saved-a"]')).not.toBeNull(),
		);
		const recent = await screen.findByRole('button', { name: /Recent run: Completed/ });
		await fireEvent.click(recent);
		expect(openWorkflowSurface).toHaveBeenCalledWith(workflowRunSurface('run-000'), 'window-1');
		const search = screen.getByRole('searchbox', { name: 'Search workflows' });
		await fireEvent.input(search, { target: { value: 'scheduled' } });
		await waitFor(() =>
			expect(document.querySelectorAll('[data-workflow-library-run]')).toHaveLength(1),
		);
		expect(document.querySelector('[data-workflow-library-run="run-001"]')).not.toBeNull();
		const filter = screen.getByRole('combobox', { name: 'Run origin' });
		await fireEvent.change(filter, { target: { value: 'schedule' } });
		await waitFor(() =>
			expect(listRuns).toHaveBeenLastCalledWith(undefined, expect.any(AbortSignal), 'schedule'),
		);
		workspace.destroy();
	});

	it('reports Library visibility to the owner lifecycle and cleans up on hide and destroy', async () => {
		const { workspace } = createWorkspace();
		const setLibraryVisible = vi.spyOn(workspace, 'setLibraryVisible');
		const { view, hostProps } = mountLibrary({ workspace, visible: true });
		await waitFor(() => expect(setLibraryVisible).toHaveBeenCalledWith(true));
		await view.rerender({ ...hostProps, visible: false });
		await waitFor(() => expect(setLibraryVisible).toHaveBeenLastCalledWith(false));
		await view.rerender({ ...hostProps, visible: true });
		await waitFor(() => expect(setLibraryVisible).toHaveBeenLastCalledWith(true));
		view.unmount();
		await waitFor(() => expect(setLibraryVisible).toHaveBeenLastCalledWith(false));
		workspace.destroy();
	});

	it('refreshes the visible current page once on reveal and keeps cursor and origin on invalidation', async () => {
		const runs = Array.from({ length: 150 }, (_, index) =>
			listedRun(index, index === 120 ? { status: 'running' } : {}),
		);
		const { workspace, listRuns } = createWorkspace({ runs });
		const { view, hostProps } = mountLibrary({ workspace, visible: false });
		expect(listRuns).not.toHaveBeenCalled();

		workspace.invalidate(2);
		await new Promise((resolve) => setTimeout(resolve, 120));
		expect(listRuns).not.toHaveBeenCalled();

		await view.rerender({ ...hostProps, visible: true });
		await waitFor(() =>
			expect(document.querySelectorAll('[data-workflow-library-run]')).toHaveLength(100),
		);
		await new Promise((resolve) => setTimeout(resolve, 120));
		expect(listRuns).toHaveBeenCalledTimes(1);

		const origin = screen.getByRole('combobox', { name: 'Run origin' });
		await fireEvent.change(origin, { target: { value: 'schedule' } });
		await waitFor(() =>
			expect(listRuns).toHaveBeenLastCalledWith(undefined, expect.any(AbortSignal), 'schedule'),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Older runs' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-library-run="run-120"]')).not.toBeNull(),
		);
		expect(listRuns.mock.calls.at(-1)?.[0]).toBe('run-099');
		expect(listRuns.mock.calls.at(-1)?.[2]).toBe('schedule');
		expect(workspace.hasNewerRuns).toBe(true);
		const definitionLists = definitionApi.list.mock.calls.length;
		const saveEpoch = workspace.saveEpoch;
		listRuns.mockClear();

		workspace.invalidate(5);
		await waitFor(() => expect(listRuns).toHaveBeenCalledTimes(1));
		expect(listRuns.mock.calls[0]?.[0]).toBe('run-099');
		expect(listRuns.mock.calls[0]?.[2]).toBe('schedule');
		expect(workspace.runOrigin).toBe('schedule');
		expect(workspace.hasNewerRuns).toBe(true);
		expect(document.querySelector('[data-workflow-library-run="run-120"]')).not.toBeNull();
		expect(document.querySelector('[data-workflow-library-run="run-000"]')).toBeNull();
		expect(definitionApi.list).toHaveBeenCalledTimes(definitionLists);
		expect(workspace.saveEpoch).toBe(saveEpoch);
		workspace.destroy();
	});

	it('marks cached save indicators unverified on invalidation and refreshes only on explicit retry', async () => {
		const head = definition('saved-a', 2, 'Synthetic saved');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		const prompt: ScheduledPrompt = {
			id: 'schedule-synthetic',
			enabled: true,
			name: 'Synthetic schedule',
			schedule: { type: 'once', nextRunAt: '2099-01-01T09:00:00Z' },
			target: {
				type: 'published-workflow',
				definitionId: head.definitionId,
				revision: 2,
				target: { executorId: 'local', projectPath: '/synthetic', agentId: 'shell' },
				inputs: {},
				budget: { maxLaunches: 1 },
				remainingFirings: 1,
			},
			prompt: 'Synthetic workflow',
			createdAt: '2026-12-11T00:00:00Z',
			updatedAt: '2026-12-11T00:00:00Z',
		};
		const { workspace } = createWorkspace();
		mountLibrary({ workspace, prompts: [prompt] });
		await waitFor(() =>
			expect(document.querySelector('[data-slot="workflow-schedule-review"]')).not.toBeNull(),
		);
		await waitFor(() => expect(screen.getByText('Uses latest save')).toBeTruthy());
		const detailCalls = definitionApi.detail.mock.calls.length;
		const definitionLists = definitionApi.list.mock.calls.length;
		const saveEpoch = workspace.saveEpoch;

		workspace.invalidate(3);
		await waitFor(() =>
			expect(screen.getByText("Couldn't check the latest save")).toBeTruthy(),
		);
		expect(screen.getByRole('button', { name: 'Retry' })).toBeTruthy();
		expect(definitionApi.detail).toHaveBeenCalledTimes(detailCalls);
		expect(definitionApi.list).toHaveBeenCalledTimes(definitionLists);
		expect(workspace.saveEpoch).toBe(saveEpoch);

		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		await waitFor(() => expect(screen.getByText('Uses latest save')).toBeTruthy());
		expect(definitionApi.detail).toHaveBeenCalledTimes(detailCalls + 1);
		expect(workspace.saveEpoch).toBe(saveEpoch);
		workspace.destroy();
	});
});

describe('WorkflowLibrary catalog and details', () => {
	it('loads one saved workflow list and opens shared details without another list fetch', async () => {
		definitionApi.list.mockResolvedValue({
			definitions: [definition('saved-a', 2, 'Synthetic saved')],
		} satisfies WorkflowDefinitionsResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		const row = await screen.findByRole('button', { name: 'Synthetic saved' });
		expect(definitionApi.list).toHaveBeenCalledTimes(1);
		await fireEvent.click(row);
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run latest save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		expect(document.querySelector('[data-workflow-definition-details]')).not.toBeNull();
		expect(definitionApi.list).toHaveBeenCalledTimes(1);
		expect(definitionApi.detail).toHaveBeenCalledWith(
			'saved-a',
			undefined,
			expect.any(AbortSignal),
		);
		await fireEvent.click(
			document.querySelector('[data-workflow-detail-close]') as HTMLButtonElement,
		);
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-definition-details]')).toBeNull(),
		);
		workspace.destroy();
	});

	it('retries failed catalog loads and loads the next catalog page', async () => {
		const head = definition('saved-a', 2, 'Synthetic first');
		const second = definition('saved-b', 1, 'Synthetic second');
		definitionApi.list
			.mockRejectedValueOnce(new Error('Synthetic catalog failure'))
			.mockResolvedValueOnce({
				definitions: [head],
				nextCursor: 'cursor-1',
			} satisfies WorkflowDefinitionsResponse)
			.mockResolvedValueOnce({
				definitions: [second],
			} satisfies WorkflowDefinitionsResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		expect(await screen.findByText('Synthetic catalog failure')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		expect(await screen.findByRole('button', { name: 'Synthetic first' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
		expect(await screen.findByRole('button', { name: 'Synthetic second' })).toBeTruthy();
		expect(definitionApi.list.mock.calls.map(([cursor]) => cursor)).toEqual([
			undefined,
			undefined,
			'cursor-1',
		]);
		workspace.destroy();
	});

	it('refreshes the catalog after a save invalidation', async () => {
		const initial = definition('saved-a', 2, 'Synthetic before');
		const updated = definition('saved-a', 3, 'Synthetic after');
		definitionApi.list
			.mockResolvedValueOnce({ definitions: [initial] } satisfies WorkflowDefinitionsResponse)
			.mockResolvedValueOnce({ definitions: [updated] } satisfies WorkflowDefinitionsResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		expect(await screen.findByRole('button', { name: 'Synthetic before' })).toBeTruthy();
		workspace.noteDefinitionSaved(updated);
		expect(await screen.findByRole('button', { name: 'Synthetic after' })).toBeTruthy();
		expect(definitionApi.list).toHaveBeenCalledTimes(2);
		workspace.destroy();
	});

	it('watches schedule details only while visible and owner ready', async () => {
		const get = vi.fn(async () => ({
			snapshot: { revision: 1, prompts: [], runLog: [] },
			workflowPromptIds: [],
		}));
		const schedules = new ScheduledPromptsStore({ get });
		schedules.applySnapshot({ revision: 1, prompts: [], runLog: [] });
		const { workspace } = createWorkspace();
		const { view, hostProps } = mountLibrary({ workspace, schedules });
		await waitFor(() => expect(get).toHaveBeenCalled());
		await view.rerender({ ...hostProps, visible: false });
		await waitFor(async () => {
			await schedules.refreshIfLoaded();
			expect(schedules.snapshot).toBeNull();
		});
		await view.rerender({ ...hostProps, visible: true });
		await waitFor(() => expect(schedules.snapshot).not.toBeNull());
		workspace.setOwner(null);
		await waitFor(() => expect(workspace.ownerReady).toBe(false));
		await waitFor(async () => {
			await schedules.refreshIfLoaded();
			expect(schedules.snapshot).toBeNull();
		});
		workspace.setOwner('owner-a');
		await waitFor(() => expect(schedules.snapshot).not.toBeNull());
		view.unmount();
		await waitFor(async () => {
			await schedules.refreshIfLoaded();
			expect(schedules.snapshot).toBeNull();
		});
		workspace.destroy();
	});

	it('renders schedule review beside schedules and opens scheduled prompts on selection', async () => {
		const head = definition('saved-a', 2, 'Synthetic scheduled');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		const prompt: ScheduledPrompt = {
			id: 'schedule-synthetic',
			enabled: true,
			name: 'Synthetic schedule',
			schedule: { type: 'once', nextRunAt: '2099-01-01T09:00:00Z' },
			target: {
				type: 'published-workflow',
				definitionId: head.definitionId,
				revision: 2,
				target: { executorId: 'local', projectPath: '/synthetic', agentId: 'shell' },
				inputs: {},
				budget: { maxLaunches: 1 },
				remainingFirings: 1,
			},
			prompt: 'Synthetic workflow',
			createdAt: '2026-12-11T00:00:00Z',
			updatedAt: '2026-12-11T00:00:00Z',
		};
		const { workspace } = createWorkspace();
		const { appShell } = mountLibrary({ workspace, prompts: [prompt] });
		await waitFor(() =>
			expect(
				document.querySelector('[data-workflow-library-schedule="schedule-synthetic"]'),
			).not.toBeNull(),
		);
		const scheduleRow = document.querySelector(
			'[data-workflow-library-schedule="schedule-synthetic"]',
		) as HTMLElement;
		const link = within(scheduleRow).getByRole('button', {
			name: /^Synthetic schedule Next start:/,
		});
		await waitFor(() =>
			expect(document.querySelector('[data-slot="workflow-schedule-review"]')).not.toBeNull(),
		);
		expect(screen.getByText('Uses latest save')).toBeTruthy();
		await fireEvent.click(link);
		expect(appShell.showScheduledPrompts).toBe(true);
		expect(appShell.scheduledPromptFocusId).toBe('schedule-synthetic');
		workspace.destroy();
	});
});

describe('WorkflowLibrary actions', () => {
	it('creates drafts from header and template actions only while the owner is ready', async () => {
		const { workspace } = createWorkspace({ owner: null });
		const { openWorkflowSurface } = mountLibrary({ workspace });
		const newButton = screen.getByRole('button', { name: 'New' }) as HTMLButtonElement;
		expect(newButton.disabled).toBe(true);
		expect(
			(screen.getByRole('button', { name: 'Use Auto-review template' }) as HTMLButtonElement)
				.disabled,
		).toBe(true);
		await fireEvent.click(newButton);
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		workspace.setOwner('owner-a');
		await waitFor(() => expect(newButton.disabled).toBe(false));
		await fireEvent.click(newButton);
		expect(Object.keys(workspace.drafts)).toHaveLength(1);
		const firstId = Object.keys(workspace.drafts)[0];
		expect(openWorkflowSurface).toHaveBeenCalledWith(workflowEditorSurface(firstId), 'window-1');
		await fireEvent.click(screen.getByRole('button', { name: 'Use Auto-review template' }));
		expect(Object.keys(workspace.drafts)).toHaveLength(2);
		workspace.setOwner(null);
		await waitFor(() => expect(newButton.disabled).toBe(true));
		expect(Object.keys(workspace.drafts)).toHaveLength(2);
		await fireEvent.click(newButton);
		expect(Object.keys(workspace.drafts)).toHaveLength(2);
		workspace.setOwner('owner-a');
		await waitFor(() => expect(newButton.disabled).toBe(false));
		expect(Object.keys(workspace.drafts)).toHaveLength(2);
		workspace.destroy();
	});

	it('duplicates an open draft and removes a closed draft after confirmation', async () => {
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		await fireEvent.click(screen.getByRole('button', { name: 'New' }));
		const originalId = Object.keys(workspace.drafts)[0];
		await fireEvent.click(screen.getByRole('button', { name: 'Duplicate draft' }));
		expect(Object.keys(workspace.drafts)).toHaveLength(2);
		const copy = Object.values(workspace.drafts).find((draft) => draft.id !== originalId);
		expect(copy).toBeTruthy();
		workspace.disposeSurface(workflowEditorSurface(originalId));
		workspace.refreshStoredDrafts();
		const deleteButtons = await screen.findAllByRole('button', { name: 'Delete draft' });
		await fireEvent.click(deleteButtons[0]);
		const dialog = await screen.findByRole('dialog');
		expect(dialog.textContent).toContain('Saved workflows and runs are not affected.');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Delete draft' }));
		await waitFor(() =>
			expect(document.querySelector(`[data-workflow-library-draft="${originalId}"]`)).toBeNull(),
		);
		expect(workspace.storedDrafts).toHaveLength(0);
		workspace.destroy();
	});

	it('imports valid source, resets the input on failures and reports read and size errors', async () => {
		const { workspace } = createWorkspace();
		const { notifications, openWorkflowSurface } = mountLibrary({ workspace });
		const input = document.querySelector('[data-workflow-import-input]') as HTMLInputElement;
		const bundle: WorkflowBundle = {
			semanticsVersion: WORKFLOW_SEMANTICS,
			entry: 'main.py',
			files: { 'main.py': 'workflow(name="Synthetic import", run=run)\n' },
		};
		await fireEvent.change(input, {
			target: {
				files: [
					new File([JSON.stringify(bundle)], 'synthetic.workflow.json', {
						type: 'application/json',
					}),
				],
			},
		});
		await waitFor(() => expect(Object.keys(workspace.drafts)).toHaveLength(1));
		expect(input.value).toBe('');
		const draftId = Object.keys(workspace.drafts)[0];
		expect(workspace.drafts[draftId].published).toBeNull();
		expect(workspace.drafts[draftId].source.content).toContain('Synthetic import');
		expect(openWorkflowSurface).toHaveBeenCalledWith(workflowEditorSurface(draftId), 'window-1');

		await fireEvent.change(input, {
			target: { files: [new File(['{'], 'broken.json', { type: 'application/json' })] },
		});
		await waitFor(() =>
			expect(notifications.items.at(-1)?.message).toContain('it is not valid JSON'),
		);
		expect(Object.keys(workspace.drafts)).toHaveLength(1);
		expect(input.value).toBe('');

		const unreadable = new File(['ignored'], 'unreadable.json', { type: 'application/json' });
		Object.defineProperty(unreadable, 'text', {
			value: () => Promise.reject(new Error('Synthetic read failure')),
		});
		await fireEvent.change(input, { target: { files: [unreadable] } });
		await waitFor(() =>
			expect(notifications.items.at(-1)?.message).toBe('This file could not be read.'),
		);
		expect(Object.keys(workspace.drafts)).toHaveLength(1);

		const large = new File(['x'], 'large.json', { type: 'application/json' });
		Object.defineProperty(large, 'size', { value: 64 * 1024 * 1024 + 1 });
		const read = vi.spyOn(large, 'text');
		await fireEvent.change(input, { target: { files: [large] } });
		await waitFor(() =>
			expect(notifications.items.at(-1)?.message).toContain('the file is too large'),
		);
		expect(read).not.toHaveBeenCalled();
		expect(input.value).toBe('');
		workspace.destroy();
	});

	it('drops a stale import completion after the owner changes during file text reading', async () => {
		const { workspace } = createWorkspace();
		const { notifications, openWorkflowSurface } = mountLibrary({ workspace });
		const input = document.querySelector('[data-workflow-import-input]') as HTMLInputElement;
		const reply = Promise.withResolvers<string>();
		const file = new File(['placeholder'], 'late.json', { type: 'application/json' });
		Object.defineProperty(file, 'text', { value: () => reply.promise });
		const change = fireEvent.change(input, { target: { files: [file] } });
		workspace.setOwner('owner-b');
		workspace.setOwner('owner-a');
		reply.resolve(
			JSON.stringify({
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: 'main.py',
				files: { 'main.py': 'workflow(name="Late synthetic", run=run)\n' },
			}),
		);
		await change;
		await Promise.resolve();
		await Promise.resolve();
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		expect(notifications.items).toHaveLength(0);
		workspace.destroy();
	});

	it('drops a stale import completion after the library becomes hidden', async () => {
		const { workspace } = createWorkspace();
		const { view, hostProps, notifications, openWorkflowSurface } = mountLibrary({ workspace });
		const input = document.querySelector('[data-workflow-import-input]') as HTMLInputElement;
		const reply = Promise.withResolvers<string>();
		const file = new File(['placeholder'], 'late.json', { type: 'application/json' });
		Object.defineProperty(file, 'text', { value: () => reply.promise });
		const change = fireEvent.change(input, { target: { files: [file] } });
		await view.rerender({ ...hostProps, visible: false });
		reply.resolve(
			JSON.stringify({
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: 'main.py',
				files: { 'main.py': 'workflow(name="Hidden synthetic", run=run)\n' },
			}),
		);
		await change;
		await Promise.resolve();
		await Promise.resolve();
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		expect(notifications.items).toHaveLength(0);
		workspace.destroy();
	});

	it('drops an import completion after hiding and reopening before file text resolves', async () => {
		const { workspace } = createWorkspace();
		const { view, hostProps, notifications, openWorkflowSurface } = mountLibrary({ workspace });
		const input = document.querySelector('[data-workflow-import-input]') as HTMLInputElement;
		const reply = Promise.withResolvers<string>();
		const file = new File(['placeholder'], 'reopened.json', { type: 'application/json' });
		Object.defineProperty(file, 'text', { value: () => reply.promise });
		const change = fireEvent.change(input, { target: { files: [file] } });
		await view.rerender({ ...hostProps, visible: false });
		await view.rerender({ ...hostProps, visible: true });
		reply.resolve(
			JSON.stringify({
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: 'main.py',
				files: { 'main.py': 'workflow(name="Reopened synthetic", run=run)\n' },
			}),
		);
		await change;
		await flushMicrotasks();
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		expect(notifications.items).toHaveLength(0);
		workspace.destroy();
	});

	it('drops a stale import read failure notification after hiding and reopening', async () => {
		const { workspace } = createWorkspace();
		const { view, hostProps, notifications } = mountLibrary({ workspace });
		const input = document.querySelector('[data-workflow-import-input]') as HTMLInputElement;
		const reply = Promise.withResolvers<string>();
		const file = new File(['placeholder'], 'reopened-failure.json', {
			type: 'application/json',
		});
		Object.defineProperty(file, 'text', { value: () => reply.promise });
		const change = fireEvent.change(input, { target: { files: [file] } });
		await view.rerender({ ...hostProps, visible: false });
		await view.rerender({ ...hostProps, visible: true });
		reply.reject(new Error('Synthetic read failure'));
		await change;
		await flushMicrotasks();
		expect(notifications.items).toHaveLength(0);
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		workspace.destroy();
	});

	it('drops an import completion after the presentation window changes', async () => {
		const { workspace } = createWorkspace();
		const { view, hostProps, notifications, openWorkflowSurface } = mountLibrary({ workspace });
		const input = document.querySelector('[data-workflow-import-input]') as HTMLInputElement;
		const reply = Promise.withResolvers<string>();
		const file = new File(['placeholder'], 'window.json', { type: 'application/json' });
		Object.defineProperty(file, 'text', { value: () => reply.promise });
		const change = fireEvent.change(input, { target: { files: [file] } });
		await view.rerender({ ...hostProps, presentation: 'window-2' });
		reply.resolve(
			JSON.stringify({
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: 'main.py',
				files: { 'main.py': 'workflow(name="Window synthetic", run=run)\n' },
			}),
		);
		await change;
		await flushMicrotasks();
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		expect(notifications.items).toHaveLength(0);
		workspace.destroy();
	});

	it('initializes from files once, preserves a missing remote executor and revalidates readiness', async () => {
		const remoteReady = {
			...remoteExecutor,
			executorServices: { ...remoteExecutor.executorServices, files: true },
		} satisfies ExecutorSnapshot;
		const remoteContext = createWorkspaceContext(
			[
				{ id: 'chat-remote', executorId: remoteExecutor.id, projectPath: '/synthetic/remote' },
				{ id: 'chat-local', executorId: 'local', projectPath: '/synthetic/local' },
			],
			'chat-remote',
		);
		const executors = createExecutors([localExecutor, remoteReady]);
		const { workspace, capture } = createWorkspace();
		mountLibrary({
			workspace,
			executors,
			workspaceContext: remoteContext.context,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'From files' }));
		const form = document.querySelector('[data-workflow-from-files]') as HTMLElement;
		expect(form).not.toBeNull();
		const executorSelect = within(form).getByRole('combobox', {
			name: 'Executor',
		}) as HTMLSelectElement;
		expect(executorSelect.value).toBe(remoteExecutor.id);
		expect((within(form).getByLabelText('Folder') as HTMLInputElement).value).toBe(
			'/synthetic/remote',
		);
		remoteContext.sessions.setSelectedChatId('chat-local');
		await Promise.resolve();
		expect(executorSelect.value).toBe(remoteExecutor.id);
		expect((within(form).getByLabelText('Folder') as HTMLInputElement).value).toBe(
			'/synthetic/remote',
		);
		await fireEvent.input(within(form).getByLabelText('Entry file'), {
			target: { value: 'flows/main.py' },
		});
		await fireEvent.input(within(form).getByLabelText('Helper files (one per line)'), {
			target: { value: 'lib/helper.py\n' },
		});
		executors.applySnapshot([localExecutor, { ...remoteReady, availability: 'offline' }]);
		await waitFor(() =>
			expect(within(form).getByRole('button', { name: 'Create' })).toHaveProperty('disabled', true),
		);
		await fireEvent.submit(form);
		expect(
			await within(form).findByText('Choose an available executor that can read workflow files.'),
		).toBeTruthy();
		expect(capture).not.toHaveBeenCalled();
		executors.applySnapshot([localExecutor, remoteReady]);
		await waitFor(() =>
			expect(within(form).getByRole('button', { name: 'Create' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		await fireEvent.click(within(form).getByRole('button', { name: 'Create' }));
		await waitFor(() => expect(capture).toHaveBeenCalledTimes(1));
		expect(capture).toHaveBeenCalledWith(
			{
				executorId: remoteExecutor.id,
				projectPath: '/synthetic/remote',
				entry: 'flows/main.py',
				files: [{ path: 'flows/main.py' }, { path: 'lib/helper.py' }],
			},
			expect.any(AbortSignal),
		);
		expect(Object.keys(workspace.drafts)).toHaveLength(1);
		const draft = Object.values(workspace.drafts)[0];
		expect(draft.manifest?.executorId).toBe(remoteExecutor.id);
		expect(draft.manifest?.projectPath).toBe('/synthetic/remote');
		workspace.destroy();
	});

	it('preserves an explicit remote executor missing from the executor list', async () => {
		const remoteContext = createWorkspaceContext(
			[
				{
					id: 'chat-remote',
					executorId: remoteExecutor.id,
					projectPath: '/synthetic/remote',
				},
			],
			'chat-remote',
		);
		const { workspace } = createWorkspace();
		mountLibrary({
			workspace,
			executors: createExecutors([localExecutor]),
			workspaceContext: remoteContext.context,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'From files' }));
		const form = document.querySelector('[data-workflow-from-files]') as HTMLElement;
		const executorSelect = within(form).getByRole('combobox', {
			name: 'Executor',
		}) as HTMLSelectElement;
		expect(executorSelect.value).toBe(remoteExecutor.id);
		expect(
			(within(executorSelect).getByRole('option', { name: remoteExecutor.id }) as HTMLOptionElement)
				.disabled,
		).toBe(true);
		expect(within(form).getByText('Executor unavailable')).toBeTruthy();
		await fireEvent.input(within(form).getByLabelText('Entry file'), {
			target: { value: 'flows/main.py' },
		});
		expect(within(form).getByRole('button', { name: 'Create' })).toHaveProperty('disabled', true);
		workspace.destroy();
	});
});

describe('WorkflowLibrary saved actions', () => {
	it('runs latest and earlier saves, opens linked or copied drafts and restores into a dirty draft', async () => {
		const head = definition('saved-a', 2, 'Synthetic choice');
		const older = definition('saved-a', 1, 'Synthetic choice');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		definitionApi.detail.mockResolvedValue({
			definition: head,
			revisions: [head, older],
		} satisfies WorkflowDefinitionResponse);
		const { workspace } = createWorkspace();
		const offlineLocal = { ...localExecutor, availability: 'offline' } satisfies ExecutorSnapshot;
		const { openWorkflowSurface } = mountLibrary({
			workspace,
			executors: createExecutors([offlineLocal]),
		});
		const openSaved = async () => {
			const row = await waitFor(() => {
				const found = document.querySelector(
					'[data-workflow-library-definition="saved-a"]',
				) as HTMLButtonElement | null;
				if (!found) throw new Error('Missing saved workflow row');
				return found;
			});
			await fireEvent.click(row);
			await waitFor(() =>
				expect(screen.getByRole('button', { name: 'Run latest save' })).toHaveProperty(
					'disabled',
					false,
				),
			);
		};
		await openSaved();
		await fireEvent.click(screen.getByRole('button', { name: 'Run latest save' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-launch-context]')).not.toBeNull(),
		);
		expect(
			document
				.querySelector('[data-workflow-launch-context]')
				?.getAttribute('data-workflow-launch-context'),
		).toBe('saved');
		expect(screen.getByRole('button', { name: 'Start live run' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

		await openSaved();
		await fireEvent.click(screen.getByRole('button', { name: 'History' }));
		await fireEvent.click(
			document.querySelector('[data-workflow-revision="1"]') as HTMLInputElement,
		);
		const runEarlier = await screen.findByRole('button', { name: 'Run this earlier save' });
		await waitFor(() => expect(runEarlier).toHaveProperty('disabled', false));
		await fireEvent.click(runEarlier);
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-launch-context]')).not.toBeNull(),
		);
		expect(
			document
				.querySelector('[data-workflow-launch-context]')
				?.getAttribute('data-workflow-launch-context'),
		).toBe('earlier');
		expect(screen.getByRole('button', { name: 'Start earlier save' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

		await openSaved();
		await fireEvent.click(screen.getByRole('button', { name: 'History' }));
		await fireEvent.click(
			document.querySelector('[data-workflow-revision="1"]') as HTMLInputElement,
		);
		const editCopy = await screen.findByRole('button', { name: 'Edit as copy' });
		await waitFor(() => expect(editCopy).toHaveProperty('disabled', false));
		await fireEvent.click(editCopy);
		await waitFor(() => expect(Object.keys(workspace.drafts)).toHaveLength(1));
		const copy = Object.values(workspace.drafts)[0];
		expect(copy.published).toBeNull();
		expect(copy.source.content).toContain('sha256:saved-a-1');
		expect(openWorkflowSurface).toHaveBeenCalledWith(workflowEditorSurface(copy.id), 'window-1');

		await openSaved();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit latest save' }));
		await waitFor(() => expect(Object.keys(workspace.drafts)).toHaveLength(2));
		const linked = Object.values(workspace.drafts).find((draft) => draft.id !== copy.id)!;
		expect(linked.published).toEqual({
			definitionId: 'saved-a',
			revision: 2,
			bundleDigest: 'sha256:saved-a-2',
		});

		await openSaved();
		await fireEvent.click(screen.getByRole('button', { name: 'History' }));
		await fireEvent.click(
			document.querySelector('[data-workflow-revision="1"]') as HTMLInputElement,
		);
		const restore = await screen.findByRole('button', { name: /Restore this save/ });
		await waitFor(() => expect(restore).toHaveProperty('disabled', false));
		await fireEvent.click(restore);
		const confirm = await screen.findByRole('button', { name: 'Restore into draft' });
		await waitFor(() => expect(confirm).toHaveProperty('disabled', false));
		await fireEvent.click(confirm);
		await waitFor(() => expect(Object.keys(workspace.drafts)).toHaveLength(3));
		const restored = Object.values(workspace.drafts).find(
			(draft) => draft.id !== copy.id && draft.id !== linked.id,
		)!;
		expect(restored.published).toEqual({
			definitionId: 'saved-a',
			revision: 2,
			bundleDigest: 'sha256:saved-a-2',
		});
		expect(restored.source.content).toBe('# sha256:saved-a-1');
		expect(restored.dirty).toBe(true);
		expect(openWorkflowSurface).toHaveBeenCalledWith(
			workflowEditorSurface(restored.id),
			'window-1',
		);
		workspace.destroy();
	});
});

describe('WorkflowLibrary dialog fencing', () => {
	it('clears transient dialogs when the owner changes directly', async () => {
		definitionApi.list.mockResolvedValue({
			definitions: [definition('saved-a', 2, 'Synthetic choice')],
		} satisfies WorkflowDefinitionsResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		await fireEvent.click(screen.getByRole('button', { name: 'From files' }));
		expect(document.querySelector('[data-workflow-from-files]')).not.toBeNull();
		workspace.setOwner('owner-b');
		await waitFor(() => expect(document.querySelector('[data-workflow-from-files]')).toBeNull());
		await openSavedLaunch();
		workspace.setOwner('owner-a');
		await waitFor(() => expect(document.querySelector('[data-workflow-launch]')).toBeNull());
		workspace.destroy();
	});

	it('unmounts schedule reviews on hide and ignores late review results', async () => {
		const head = definition('saved-a', 2, 'Synthetic scheduled');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		const prompt: ScheduledPrompt = {
			id: 'schedule-synthetic',
			enabled: true,
			name: 'Synthetic schedule',
			schedule: { type: 'once', nextRunAt: '2099-01-01T09:00:00Z' },
			target: {
				type: 'published-workflow',
				definitionId: head.definitionId,
				revision: 1,
				target: { executorId: 'local', projectPath: '/synthetic', agentId: 'shell' },
				inputs: {},
				budget: { maxLaunches: 1 },
				remainingFirings: 1,
			},
			prompt: 'Synthetic workflow',
			createdAt: '2026-12-11T00:00:00Z',
			updatedAt: '2026-12-11T00:00:00Z',
		};
		const bundleReply = Promise.withResolvers<WorkflowBundleResponse>();
		definitionApi.bundle.mockReturnValue(bundleReply.promise);
		const { workspace } = createWorkspace();
		const { view, hostProps } = mountLibrary({ workspace, prompts: [prompt] });
		const review = await screen.findByRole('button', { name: 'Review & update' });
		await waitFor(() =>
			expect(document.querySelector('[data-slot="workflow-schedule-review"]')).not.toBeNull(),
		);
		await fireEvent.click(review);
		await waitFor(() => expect(definitionApi.bundle).toHaveBeenCalled());
		await view.rerender({ ...hostProps, visible: false });
		await waitFor(() =>
			expect(document.querySelector('[data-slot="workflow-schedule-review"]')).toBeNull(),
		);
		bundleReply.resolve({ bundleDigest: head.bundleDigest, bundle: bundleFor(head.bundleDigest) });
		await flushMicrotasks();
		expect(document.querySelector('[data-slot="schedule-dialog-stub"]')).toBeNull();
		expect(definitionApi.validate).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('ignores a stale start after hiding and opening another launch', async () => {
		const head = definition('saved-a', 2, 'Synthetic choice');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		const { workspace } = createWorkspace();
		const workspaceContext = createWorkspaceContext(
			[{ id: 'chat-local', executorId: 'local', projectPath: '/synthetic/project' }],
			'chat-local',
		).context;
		const { view, hostProps, openWorkflowSurface } = mountLibrary({
			workspace,
			workspaceContext,
			modelCatalog: launchModelCatalog(),
		});
		const firstReply = Promise.withResolvers<{ run: WorkflowRun }>();
		await openSavedLaunch();
		await beginPendingStart(firstReply);
		await view.rerender({ ...hostProps, visible: false });
		await view.rerender({ ...hostProps, visible: true });
		await openSavedLaunch();
		firstReply.resolve({ run: listedRun(900, { runId: 'run-stale-start' }) });
		await flushMicrotasks();
		expect(document.querySelector('[data-workflow-launch]')).not.toBeNull();
		expect(workspace.run('run-stale-start')).toBeNull();
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('does not navigate a start into a different window after presentation changes', async () => {
		const head = definition('saved-a', 2, 'Synthetic choice');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		const { workspace } = createWorkspace();
		const workspaceContext = createWorkspaceContext(
			[{ id: 'chat-local', executorId: 'local', projectPath: '/synthetic/project' }],
			'chat-local',
		).context;
		const { view, hostProps, openWorkflowSurface } = mountLibrary({
			workspace,
			workspaceContext,
			modelCatalog: launchModelCatalog(),
		});
		const reply = Promise.withResolvers<{ run: WorkflowRun }>();
		await openSavedLaunch();
		await beginPendingStart(reply);
		await view.rerender({ ...hostProps, presentation: 'window-2' });
		reply.resolve({ run: listedRun(901, { runId: 'run-window-start' }) });
		await flushMicrotasks();
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		expect(workspace.run('run-window-start')).toBeNull();
		workspace.destroy();
	});

	it('does not navigate when the library hides while a start refreshes the run list', async () => {
		const head = definition('saved-a', 2, 'Synthetic choice');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		const { workspace } = createWorkspace();
		const workspaceContext = createWorkspaceContext(
			[{ id: 'chat-local', executorId: 'local', projectPath: '/synthetic/project' }],
			'chat-local',
		).context;
		const { view, hostProps, openWorkflowSurface } = mountLibrary({
			workspace,
			workspaceContext,
			modelCatalog: launchModelCatalog(),
		});
		const reply = Promise.withResolvers<{ run: WorkflowRun }>();
		await openSavedLaunch();
		await beginPendingStart(reply);
		const latestRuns = Promise.withResolvers<void>();
		const showLatestRuns = vi
			.spyOn(workspace, 'showLatestRuns')
			.mockReturnValue(latestRuns.promise);
		reply.resolve({ run: listedRun(902, { runId: 'run-hidden-start' }) });
		await waitFor(() => expect(showLatestRuns).toHaveBeenCalled());
		await view.rerender({ ...hostProps, visible: false });
		latestRuns.resolve();
		await flushMicrotasks();
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		expect(workspace.run('run-hidden-start')).toBeNull();
		showLatestRuns.mockRestore();
		workspace.destroy();
	});
});

describe('WorkflowLibrary refresh stability', () => {
	it('preserves the selected earlier save and restore review across a refresh', async () => {
		const head = definition('saved-a', 2, 'Synthetic choice');
		const older = definition('saved-a', 1, 'Synthetic choice');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		definitionApi.detail.mockResolvedValue({
			definition: head,
			revisions: [head, older],
		} satisfies WorkflowDefinitionResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		await openSavedDetails();
		await fireEvent.click(screen.getByRole('button', { name: 'History' }));
		await fireEvent.click(
			document.querySelector('[data-workflow-revision="1"]') as HTMLInputElement,
		);
		const runEarlier = await screen.findByRole('button', { name: 'Run this earlier save' });
		await waitFor(() => expect(runEarlier).toHaveProperty('disabled', false));
		await fireEvent.click(
			document.querySelector('[data-workflow-restore-save]') as HTMLButtonElement,
		);
		const confirm = await screen.findByRole('button', { name: 'Restore into draft' });
		await waitFor(() => expect(confirm).toHaveProperty('disabled', false));
		const priorDigest = () =>
			document.querySelector('[data-workflow-restore-prior] code')?.getAttribute('title');
		expect(priorDigest()).toBe('sha256:saved-a-1');
		const refresh = document.querySelector('[data-workflow-library-refresh]') as HTMLButtonElement;
		await waitFor(() => expect(refresh.disabled).toBe(false));
		await fireEvent.click(refresh);
		await waitFor(() => expect(definitionApi.list).toHaveBeenCalledTimes(2));
		await waitFor(() => expect(definitionApi.detail).toHaveBeenCalledTimes(2));
		await flushMicrotasks();
		expect(document.querySelector('[data-workflow-restore-confirm]')).not.toBeNull();
		expect(priorDigest()).toBe('sha256:saved-a-1');
		expect(screen.getByRole('button', { name: 'Restore into draft' })).toHaveProperty(
			'disabled',
			false,
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-selected-earlier]')).not.toBeNull(),
		);
		expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
			'disabled',
			false,
		);
		expect(screen.queryByRole('button', { name: 'Run latest save' })).toBeNull();
		expect(definitionApi.validate).toHaveBeenCalledTimes(2);
		expect(definitionApi.validate).toHaveBeenLastCalledWith(
			expect.objectContaining({ draftRevision: 1 }),
			expect.any(AbortSignal),
		);
		workspace.destroy();
	});

	it('keeps selection and restore review stable when a refresh supersedes a catalog page load', async () => {
		const head = definition('saved-a', 2, 'Synthetic choice');
		const older = definition('saved-a', 1, 'Synthetic choice');
		const late = definition('saved-b', 1, 'Synthetic late');
		const moreReply = Promise.withResolvers<WorkflowDefinitionsResponse>();
		const refreshReply = Promise.withResolvers<WorkflowDefinitionsResponse>();
		const signals: AbortSignal[] = [];
		definitionApi.list.mockImplementation((cursor, signal) => {
			signals.push(signal);
			if (cursor === 'c1') return moreReply.promise;
			if (signals.length === 1) {
				return Promise.resolve({
					definitions: [head],
					nextCursor: 'c1',
				} satisfies WorkflowDefinitionsResponse);
			}
			return refreshReply.promise;
		});
		definitionApi.detail.mockResolvedValue({
			definition: head,
			revisions: [head, older],
		} satisfies WorkflowDefinitionResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		await openSavedDetails();
		await fireEvent.click(screen.getByRole('button', { name: 'History' }));
		await fireEvent.click(
			document.querySelector('[data-workflow-revision="1"]') as HTMLInputElement,
		);
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		await fireEvent.click(
			document.querySelector('[data-workflow-restore-save]') as HTMLButtonElement,
		);
		const confirm = await screen.findByRole('button', { name: 'Restore into draft' });
		await waitFor(() => expect(confirm).toHaveProperty('disabled', false));
		await fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
		await waitFor(() => expect(definitionApi.list).toHaveBeenCalledTimes(2));
		expect(signals[1].aborted).toBe(false);
		workspace.noteDefinitionSaved(head);
		await waitFor(() => expect(definitionApi.list).toHaveBeenCalledTimes(3));
		expect(signals[1].aborted).toBe(true);
		moreReply.resolve({ definitions: [late], nextCursor: 'c2' });
		refreshReply.resolve({ definitions: [head] } satisfies WorkflowDefinitionsResponse);
		await flushMicrotasks();
		expect(document.querySelector('[data-workflow-restore-confirm]')).not.toBeNull();
		expect(
			document.querySelector('[data-workflow-restore-prior] code')?.getAttribute('title'),
		).toBe('sha256:saved-a-1');
		expect(document.querySelector('[data-workflow-library-definition="saved-b"]')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Load more' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-selected-earlier]')).not.toBeNull(),
		);
		expect(definitionApi.validate).toHaveBeenCalledTimes(2);
		expect(definitionApi.validate).toHaveBeenLastCalledWith(
			expect.objectContaining({ draftRevision: 1 }),
			expect.any(AbortSignal),
		);
		workspace.destroy();
	});

	it('keeps a delayed catalog page unverified after a save hint', async () => {
		const head = definition('saved-a', 2, 'Synthetic scheduled');
		const page = Promise.withResolvers<WorkflowDefinitionsResponse>();
		definitionApi.list
			.mockResolvedValueOnce({ definitions: [head], nextCursor: 'c1' })
			.mockReturnValueOnce(page.promise);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace, prompts: [schedulePrompt(head.definitionId, 2)] });
		await screen.findByText('Uses latest save');
		await fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
		await waitFor(() => expect(definitionApi.list).toHaveBeenCalledTimes(2));
		workspace.saveHeads.markStale();
		page.resolve({ definitions: [head] });
		await flushMicrotasks();
		expect(workspace.saveHeads.reviewStatus(head.definitionId, 2)).toBe('stale');
		expect(screen.queryByText('Uses latest save')).toBeNull();
		workspace.destroy();
	});

	it('does not relabel a failed head as current when loading a later catalog page', async () => {
		const head = definition('saved-a', 2, 'Synthetic scheduled');
		const later = definition('saved-b', 1, 'Synthetic later');
		definitionApi.list
			.mockResolvedValueOnce({
				definitions: [head],
				nextCursor: 'c1',
			} satisfies WorkflowDefinitionsResponse)
			.mockRejectedValueOnce(new Error('Synthetic page failure'))
			.mockResolvedValueOnce({ definitions: [later] } satisfies WorkflowDefinitionsResponse);
		definitionApi.detail.mockRejectedValue(new Error('Synthetic head failure'));
		const { workspace } = createWorkspace();
		mountLibrary({ workspace, prompts: [schedulePrompt(head.definitionId, 2)] });
		await waitFor(() => expect(screen.getByText('Uses latest save')).toBeTruthy());
		workspace.invalidateDefinitionCatalog();
		await waitFor(() => expect(definitionApi.list).toHaveBeenCalledTimes(2));
		await waitFor(() => expect(screen.getByText("Couldn't check the latest save")).toBeTruthy());
		const loadMore = screen.getByRole('button', { name: 'Load more' }) as HTMLButtonElement;
		await waitFor(() => expect(loadMore.disabled).toBe(false));
		await fireEvent.click(loadMore);
		await waitFor(() => expect(definitionApi.list).toHaveBeenCalledTimes(3));
		await flushMicrotasks();
		expect(screen.getByText("Couldn't check the latest save")).toBeTruthy();
		expect(screen.queryByText('Uses latest save')).toBeNull();
		expect(document.querySelector('[data-workflow-library-definition="saved-b"]')).not.toBeNull();
		workspace.destroy();
	});

	it('refreshes latest save metadata while keeping an earlier save selected', async () => {
		const head = definition('saved-a', 2, 'Synthetic choice');
		const older = definition('saved-a', 1, 'Synthetic choice');
		const nextHead = definition('saved-a', 3, 'Synthetic choice');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		definitionApi.detail.mockResolvedValue({
			definition: head,
			revisions: [head, older],
		} satisfies WorkflowDefinitionResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		await openSavedDetails();
		await fireEvent.click(screen.getByRole('button', { name: 'History' }));
		await fireEvent.click(
			document.querySelector('[data-workflow-revision="1"]') as HTMLInputElement,
		);
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		definitionApi.list.mockResolvedValue({
			definitions: [nextHead],
		} satisfies WorkflowDefinitionsResponse);
		definitionApi.detail.mockResolvedValue({
			definition: nextHead,
			revisions: [nextHead, head, older],
		} satisfies WorkflowDefinitionResponse);
		workspace.noteDefinitionSaved(nextHead);
		await waitFor(() =>
			expect(
				document
					.querySelector('[data-workflow-latest-save]')
					?.getAttribute('data-workflow-latest-save'),
			).toBe('3'),
		);
		await flushMicrotasks();
		expect(document.querySelector('[data-workflow-selected-earlier]')).not.toBeNull();
		expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
			'disabled',
			false,
		);
		expect(screen.queryByRole('button', { name: 'Run latest save' })).toBeNull();
		expect(document.querySelector('[data-workflow-revision="2"]')).not.toBeNull();
		expect(definitionApi.validate).toHaveBeenCalledTimes(2);
		expect(definitionApi.validate).toHaveBeenLastCalledWith(
			expect.objectContaining({ draftRevision: 1 }),
			expect.any(AbortSignal),
		);
		workspace.destroy();
	});
});
