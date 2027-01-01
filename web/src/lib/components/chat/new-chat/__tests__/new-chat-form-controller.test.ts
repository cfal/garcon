import { SvelteMap } from 'svelte/reactivity';
import { cleanup, render, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import { ModelCatalogStore, type ModelOption } from '$lib/agents/model-catalog-store.svelte';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import { makeRemoteSettingsSnapshot } from '$lib/stores/__tests__/remote-settings-snapshot-fixture';
import { getExecutorScriptPolicy, getWorkspaceScriptPolicy } from '$lib/api/script-permissions';
import { nativeCatalogAgent } from '../../../../../test/model-catalog';
import type { ExecutorSnapshot } from '$shared/executors';
import NewChatFormControllerTestHost from './NewChatFormControllerTestHost.svelte';
import type { NewChatFormController } from '../new-chat-form-controller.svelte.js';

vi.mock('$lib/api/script-permissions', () => ({
	getWorkspaceScriptPolicy: vi.fn(() => new Promise(() => {})),
	getExecutorScriptPolicy: vi.fn(() => new Promise(() => {})),
}));

vi.mock('$lib/api/chats', () => ({
	validateStart: vi.fn().mockResolvedValue({ valid: true, isGitRepo: false }),
}));

vi.mock('$lib/api/chat-preambles', () => ({
	preambleSelectionPreview: vi.fn(async (request: { projectPath: string }) => ({
		success: true,
		canonicalProjectPath: request.projectPath,
		orderedPreambleIds: [],
		projection: { catalogRevision: 0, eligiblePreambles: [], unavailable: [] },
	})),
}));

function configureModels(
	catalog: ModelCatalogStore,
	models: ModelOption[],
	validated: boolean,
): void {
	catalog.agentMetadata = { claude: nativeCatalogAgent('claude', models) };
	catalog.agentModels = { claude: models };
	if (validated) catalog.lastValidatedAt = Date.now();
}

async function renderController(
	catalog: ModelCatalogStore,
	executorSnapshots: readonly ExecutorSnapshot[] = [localExecutor],
	snapshot = makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
	getWsLastConnectedAt?: () => number | null,
	onStartChat?: ConstructorParameters<typeof NewChatFormController>[0]['onStartChat'],
): Promise<{
	controller: NewChatFormController;
	executors: ExecutorsStore;
	unmount: () => void;
}> {
	const executors = new ExecutorsStore();
	executors.applySnapshot(executorSnapshots);
	const remoteSettings = new RemoteSettingsStore();
	remoteSettings.applySnapshot(snapshot);
	vi.spyOn(remoteSettings, 'refreshLatest').mockResolvedValue(remoteSettings.snapshot!);
	let controller!: NewChatFormController;
	const view = render(NewChatFormControllerTestHost, {
		getWsLastConnectedAt,
		onStartChat,
		catalog,
		executors,
		remoteSettings,
		onController: (value) => {
			controller = value;
		},
	});
	await waitFor(() => expect(controller.form.settingsLoaded).toBe(true));
	await tick();
	return { controller, executors, unmount: view.unmount };
}

describe('NewChatFormController', () => {
	beforeEach(() => {
		localStorage.clear();
		vi.mocked(getWorkspaceScriptPolicy).mockReset().mockImplementation(() => new Promise(() => {}));
		vi.mocked(getExecutorScriptPolicy).mockReset().mockImplementation(() => new Promise(() => {}));
	});

	afterEach(() => {
		cleanup();
		vi.restoreAllMocks();
		localStorage.clear();
	});

	it('retries a failed path on a socket-only reconnect and coalesces recovery events', async () => {
		const catalog = new ModelCatalogStore();
		configureModels(catalog, [{ value: 'opus', label: 'Opus' }], true);
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		const times = new SvelteMap([['ws', 1]]);
		const { controller, unmount } = await renderController(catalog, undefined, undefined, () => times.get('ws') ?? null);
		const retry = vi.spyOn(controller.form, 'retryPathValidation').mockImplementation(() => {
			controller.form.validationStatus = 'checking';
		});
		controller.form.validationStatus = 'error';
		await tick();
		expect(retry).not.toHaveBeenCalled();
		times.set('ws', 2);
		await tick();
		expect(retry).toHaveBeenCalledOnce();
		controller.form.validationStatus = 'error';
		window.dispatchEvent(new Event('online'));
		document.dispatchEvent(new Event('visibilitychange'));
		times.set('ws', 3);
		await tick();
		expect(retry).toHaveBeenCalledTimes(2);
		unmount();
		controller.form.validationStatus = 'error';
		times.set('ws', 4);
		await tick();
		expect(retry).toHaveBeenCalledTimes(2);
	});

	it('only retries failed checks on foreground recovery while mounted', async () => {
		const catalog = new ModelCatalogStore();
		configureModels(catalog, [{ value: 'opus', label: 'Opus' }], true);
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		const { controller, unmount } = await renderController(catalog);
		const retry = vi.spyOn(controller.form, 'retryPathValidation').mockImplementation(() => {});
		controller.form.validationStatus = 'invalid';
		window.dispatchEvent(new Event('online'));
		controller.form.validationStatus = 'error';
		const visibility = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
		document.dispatchEvent(new Event('visibilitychange'));
		expect(retry).not.toHaveBeenCalled();
		visibility.mockReturnValue('visible');
		document.dispatchEvent(new Event('visibilitychange'));
		expect(retry).toHaveBeenCalledOnce();
		unmount();
		window.dispatchEvent(new Event('online'));
		document.dispatchEvent(new Event('visibilitychange'));
		expect(retry).toHaveBeenCalledOnce();
	});

	it('keeps the chosen model when the selected executor catalog is confirmed later', async () => {
		const catalog = new ModelCatalogStore();
		configureModels(
			catalog,
			[
				{ value: 'opus', label: 'Opus' },
				{ value: 'kept', label: 'Kept' },
			],
			true,
		);
		const remoteCatalog = catalog.forExecutor(remoteExecutor.id);
		configureModels(
			remoteCatalog,
			[
				{ value: 'remote-default', label: 'Remote Default' },
				{ value: 'kept', label: 'Kept' },
			],
			false,
		);
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		vi.spyOn(remoteCatalog, 'refreshIfStale').mockResolvedValue();
		const { controller } = await renderController(catalog, [localExecutor, remoteExecutor]);

		controller.changeModel({
			executorId: 'local',
			agentId: 'claude',
			modelValue: 'kept',
			model: 'kept',
			apiProviderId: null,
			modelEndpointId: null,
			modelProtocol: null,
		});
		expect(controller.form.modelValue).toBe('kept');

		controller.form.selectExecutor(remoteExecutor.id);
		await tick();
		expect(controller.form.modelValue).toBe('remote-default');

		remoteCatalog.lastValidatedAt = Date.now();
		await waitFor(() => expect(controller.form.modelValue).toBe('kept'));
	});

	it('refreshes the selected catalog again when it is invalidated while open', async () => {
		const catalog = new ModelCatalogStore();
		configureModels(catalog, [{ value: 'opus', label: 'Opus' }], true);
		const refresh = vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		await renderController(catalog);

		refresh.mockClear();
		catalog.invalidate();
		await waitFor(() => expect(refresh).toHaveBeenCalledOnce());
	});

	it('reloads remote Script limits when the executor list changes', async () => {
		const catalog = new ModelCatalogStore();
		configureModels(catalog, [{ value: 'opus', label: 'Opus' }], true);
		const remoteCatalog = catalog.forExecutor(remoteExecutor.id);
		configureModels(remoteCatalog, [{ value: 'opus', label: 'Opus' }], true);
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		vi.spyOn(remoteCatalog, 'refreshIfStale').mockResolvedValue();
		const { controller, executors } = await renderController(catalog, [
			localExecutor,
			remoteExecutor,
		]);

		controller.form.selectExecutor(remoteExecutor.id);
		expect(getExecutorScriptPolicy).toHaveBeenCalledExactlyOnceWith(
			remoteExecutor.id,
			expect.any(AbortSignal),
		);
		const firstSignal = vi.mocked(getExecutorScriptPolicy).mock.calls[0][1];

		executors.applySnapshot([
			localExecutor,
			{ ...remoteExecutor, instanceId: 'changed-remote-instance' },
		]);
		expect(getExecutorScriptPolicy).toHaveBeenCalledTimes(2);
		expect(firstSignal.aborted).toBe(true);
		expect(getExecutorScriptPolicy).toHaveBeenLastCalledWith(remoteExecutor.id, expect.any(AbortSignal));
		expect(vi.mocked(getExecutorScriptPolicy).mock.calls[1][1].aborted).toBe(false);
	});

	it('ignores a model change from a different executor', async () => {
		const catalog = new ModelCatalogStore();
		catalog.agentMetadata = {
			claude: nativeCatalogAgent('claude', [{ value: 'opus', label: 'Opus' }]),
			codex: nativeCatalogAgent('codex', [{ value: 'gpt-5.4', label: 'GPT-5.4' }]),
		};
		catalog.agentModels = {
			claude: [{ value: 'opus', label: 'Opus' }],
			codex: [{ value: 'gpt-5.4', label: 'GPT-5.4' }],
		};
		catalog.lastValidatedAt = Date.now();
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		const { controller } = await renderController(catalog);

		controller.changeModel({
			executorId: remoteExecutor.id,
			agentId: 'codex',
			modelValue: 'gpt-5.4',
			model: 'gpt-5.4',
			apiProviderId: null,
			modelEndpointId: null,
			modelProtocol: null,
		});
		expect(controller.form.executorId).toBe('local');
		expect(controller.form.agentId).toBe('claude');
		expect(controller.form.modelValue).toBe('opus');
	});

	it('starts on a remote executor whose catalog is created when settings load', async () => {
		const catalog = new ModelCatalogStore();
		const remoteModels: ModelOption[] = [
			{ value: 'worker-default', label: 'Worker Default' },
			{ value: 'worker-model', label: 'Worker Model' },
		];
		let releaseRefresh!: () => void;
		const refreshGate = new Promise<void>((resolve) => {
			releaseRefresh = resolve;
		});
		let refreshStarted!: () => void;
		const refreshStartedPromise = new Promise<void>((resolve) => {
			refreshStarted = resolve;
		});
		vi.spyOn(ModelCatalogStore.prototype, 'refreshIfStale').mockImplementation(
			async function (this: ModelCatalogStore) {
				if (this.executorId !== remoteExecutor.id) return;
				refreshStarted();
				await refreshGate;
				this.agentMetadata = { claude: nativeCatalogAgent('claude', remoteModels) };
				this.agentModels = { claude: remoteModels };
				this.lastValidatedAt = Date.now();
			},
		);
		const snapshot = makeRemoteSettingsSnapshot({
			paths: {
				recentProjectPaths: [],
				byExecutor: {
					[remoteExecutor.id]: { recentPaths: ['/worker/project'], pinnedPaths: [] },
				},
			},
			recentAgentSettings: [
				{
					executorId: remoteExecutor.id,
					agentId: 'claude',
					model: 'worker-model',
					apiProviderId: null,
					modelEndpointId: null,
					modelProtocol: null,
				},
			],
		});
		const { controller } = await renderController(
			catalog,
			[localExecutor, remoteExecutor],
			snapshot,
		);
		controller.form.firstMessage = 'Synthetic remote prompt';
		controller.form.projectPath = '/worker/project';
		controller.form.validationStatus = 'valid';
		expect(controller.form.executorId).toBe(remoteExecutor.id);
		expect(controller.form.canSubmit).toBe(false);

		await refreshStartedPromise;
		releaseRefresh();
		await waitFor(() => expect(controller.form.canSubmit).toBe(true));
		expect(controller.form.agentSelectionError).toBeNull();
		expect(controller.form.agentId).toBe('claude');
		expect(controller.form.modelValue).toBe('worker-model');
	});

	it('closes without warnings while a catalog refresh is pending', async () => {
		const warnings = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const catalog = new ModelCatalogStore();
		configureModels(catalog, [{ value: 'opus', label: 'Opus' }], true);
		let releaseRefresh!: () => void;
		const refreshGate = new Promise<void>((resolve) => {
			releaseRefresh = resolve;
		});
		let refreshStarted!: () => void;
		const refreshStartedPromise = new Promise<void>((resolve) => {
			refreshStarted = resolve;
		});
		vi.spyOn(ModelCatalogStore.prototype, 'refreshIfStale').mockImplementation(
			async function (this: ModelCatalogStore) {
				if (this.executorId !== 'local') return;
				refreshStarted();
				await refreshGate;
				this.agentMetadata = { claude: nativeCatalogAgent('claude', [{ value: 'opus', label: 'Opus' }]) };
				this.agentModels = { claude: [{ value: 'opus', label: 'Opus' }] };
				this.lastValidatedAt = Date.now();
			},
		);
		const { unmount } = await renderController(catalog);
		await refreshStartedPromise;
		await unmount();
		releaseRefresh();
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(warnings).not.toHaveBeenCalled();
	});

	it('keeps draft scripts when switching to an executor without scripts and back', async () => {
		const catalog = new ModelCatalogStore();
		configureModels(catalog, [{ value: 'opus', label: 'Opus' }], true);
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		const { controller } = await renderController(catalog, [localExecutor, remoteExecutor]);
		const scriptId = '00000000-0000-4000-8000-0000000000b1';
		controller.form.projectPath = '/workspace/project';
		controller.form.validationStatus = 'valid';
		controller.form.scripts = [{ id: scriptId, name: 'release-notes' }];
		await tick();
		expect(controller.composer.attachedScripts).toHaveLength(1);

		controller.form.executorId = remoteExecutor.id;
		controller.form.projectPath = '/worker/project';
		await tick();
		expect(controller.composer.attachedScripts).toEqual([]);
		expect(controller.composer.preambleIdsWithScripts).toEqual([]);
		expect(controller.form.scripts).toHaveLength(1);

		controller.form.executorId = 'local';
		controller.form.projectPath = '/workspace/project';
		await tick();
		expect(controller.composer.attachedScripts.map((item) => item.id)).toEqual([scriptId]);
	});

	it('allows /s via submit and Send while preview loads and holds only chat start', async () => {
		const catalog = new ModelCatalogStore();
		configureModels(catalog, [{ value: 'opus', label: 'Opus' }], true);
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		const onStartChat = vi.fn();
		const { controller } = await renderController(
			catalog, [localExecutor, remoteExecutor], undefined, undefined, onStartChat,
		);
		controller.form.projectPath = '/workspace/project';
		controller.form.validationStatus = 'valid';
		controller.form.firstMessage = '/s review login';
		controller.form.scripts = [
			{ id: '00000000-0000-4000-8000-0000000000b1', name: 'release-notes' },
		];
		controller.form.preambles.choice = { mode: 'defaults' };
		controller.form.preambles.preview = null;
		controller.form.preambles.previewLoading = true;
		const expandCommand = vi.spyOn(controller.composer, 'expandCommand').mockImplementation(async () => {});
		await waitFor(() => expect(controller.form.canSubmit).toBe(true));
		await tick();

		expect(controller.scriptPreviewPendingStart).toBe(true);
		expect(controller.sendEnabled).toBe(true);
		controller.submit();
		expect(expandCommand).toHaveBeenCalledTimes(1);
		expect(onStartChat).not.toHaveBeenCalled();

		controller.form.firstMessage = 'Normal chat start';
		expect(controller.sendEnabled).toBe(false);
		controller.submit();
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('returns unknown selectionCount while defaults load or failed preview so This chat shows …', async () => {
		const catalog = new ModelCatalogStore();
		configureModels(catalog, [{ value: 'opus', label: 'Opus' }], true);
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		const { controller } = await renderController(catalog);
		controller.form.projectPath = '/workspace/project';
		controller.form.validationStatus = 'valid';
		controller.form.preambles.choice = { mode: 'defaults' };
		controller.form.preambles.preview = null;
		controller.form.preambles.previewLoading = true;
		expect(controller.composer.selectionCount).toBeUndefined();
		controller.form.preambles.previewLoading = false;
		controller.form.preambles.previewError = 'Offline';
		expect(controller.composer.selectionCount).toBeUndefined();
		controller.form.preambles.preview = {
			catalogRevision: 1,
			eligiblePreambles: [{ id: '00000000-0000-4000-8000-0000000000d1', title: 'House rules' }],
			unavailable: [],
		};
		expect(controller.composer.selectionCount).toBe(1);
	});

	it('waits for the form automatic preview with scripts and never starts twice on double submit', async () => {
		const catalog = new ModelCatalogStore();
		configureModels(catalog, [{ value: 'opus', label: 'Opus' }], true);
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		const onStartChat = vi.fn();
		const { controller } = await renderController(
			catalog, [localExecutor, remoteExecutor], undefined, undefined, onStartChat,
		);
		const scriptId = '00000000-0000-4000-8000-0000000000b1';
		const extraId = '00000000-0000-4000-8000-0000000000b2';
		controller.form.projectPath = '/workspace/project';
		controller.form.validationStatus = 'valid';
		controller.form.firstMessage = 'Ship it';
		controller.form.scripts = [{ id: extraId, name: 'Review' }, { id: scriptId, name: 'release-notes' }];
		controller.form.preambles.choice = { mode: 'defaults' };
		controller.form.preambles.preview = null;
		controller.form.preambles.previewLoading = true;
		await waitFor(() => expect(controller.form.canSubmit).toBe(true));
		await tick();

		expect(controller.composer.attachedScripts).toHaveLength(2);
		expect(controller.scriptPreviewPendingStart).toBe(true);
		controller.submit();
		controller.submit();
		expect(onStartChat).not.toHaveBeenCalled();

		controller.form.preambles.preview = {
			catalogRevision: 1, eligiblePreambles: [{ id: scriptId, title: 'Release' }], unavailable: [],
		};
		controller.form.preambles.previewLoading = false;
		await tick();
		expect(controller.scriptPreviewPendingStart).toBe(false);

		controller.submit();
		controller.submit();
		expect(onStartChat).toHaveBeenCalledTimes(1);
		const config = onStartChat.mock.calls[0][0] as { orderedPreambleIds?: string[] };
		expect(config.orderedPreambleIds).toEqual([scriptId, extraId]);
		expect(controller.form.scripts).toEqual([]);
	});

	it('keeps Start usable after a failed automatic preview and loads it again on submit', async () => {
		const catalog = new ModelCatalogStore();
		configureModels(catalog, [{ value: 'opus', label: 'Opus' }], true);
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		const onStartChat = vi.fn();
		const { controller } = await renderController(
			catalog, [localExecutor, remoteExecutor], undefined, undefined, onStartChat,
		);
		controller.form.projectPath = '/workspace/project';
		controller.form.validationStatus = 'valid';
		controller.form.firstMessage = 'Ship it';
		controller.form.scripts = [
			{ id: '00000000-0000-4000-8000-0000000000b1', name: 'release-notes' },
		];
		controller.form.preambles.choice = { mode: 'defaults' };
		controller.form.preambles.preview = null;
		controller.form.preambles.previewLoading = false;
		controller.form.preambles.previewError = 'Preview offline';
		await waitFor(() => expect(controller.form.canSubmit).toBe(true));
		await tick();

		const reload = vi.spyOn(controller.form.preambles, 'refreshPreview').mockResolvedValue();
		expect(controller.scriptPreviewPendingStart).toBe(false);
		controller.submit();
		expect(reload).toHaveBeenCalledTimes(1);
		expect(onStartChat).not.toHaveBeenCalled();
	});
});
