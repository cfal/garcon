import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { NewChatProjectsController } from '../new-chat-projects-controller';
import { NewChatFormState } from '../new-chat-form-state.svelte';
import { NewChatPromptDraft, NewChatPromptDraftStore } from '../new-chat-prompt-draft';
import * as chatsApi from '$lib/api/chats';
import { getWorkspaceScriptPolicy } from '$lib/api/script-permissions';
import * as preamblesApi from '$lib/api/chat-preambles';
import * as gitApi from '$lib/api/git';
import type { GitWorktreeItem } from '$lib/api/git';
import { browseDirectory } from '$lib/api/files';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { localExecutor, remoteExecutor, localScope, remoteScope } from '$lib/executors/__tests__/fixtures';
import type { AgentMetadata, ModelOption } from '$lib/agents/model-catalog-store.svelte';
import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types';
import type { RemoteSettingsSnapshot } from '$shared/settings';
import {
	findModelForSelection,
	modelValueForSelection,
	resolveModelSelection,
} from '../../../../test/model-catalog';

vi.mock('$lib/api/files', () => ({
	browseDirectory: vi.fn(),
}));

vi.mock('$lib/api/chats', () => ({
	validateStart: vi.fn(),
}));

vi.mock('$lib/api/script-permissions', () => ({
	getWorkspaceScriptPolicy: vi.fn(() => new Promise(() => {})),
	getExecutorScriptPolicy: vi.fn(() => new Promise(() => {})),
}));

vi.mock('$lib/api/chat-preambles', () => ({
	preambleSelectionPreview: vi.fn(),
}));

vi.mock('$lib/api/git', () => ({
	getGitWorktrees: vi.fn(),
	gitCreateWorktree: vi.fn(),
}));

type SnapshotOverrides = Partial<Omit<RemoteSettingsSnapshot, 'paths' | 'executionDefaults'>> & {
	paths?: Partial<RemoteSettingsSnapshot['paths']>;
	executionDefaults?: {
		global?: Partial<RemoteSettingsSnapshot['executionDefaults']['global']>;
		byAgent?: RemoteSettingsSnapshot['executionDefaults']['byAgent'];
	};
};

function makeSnapshot(overrides: SnapshotOverrides = {}): RemoteSettingsSnapshot {
	const snapshot: RemoteSettingsSnapshot = {
		version: 1,
		features: {
			transcriptSearch: { enabled: false },
		},
		ui: {},
		uiEffective: {},
		paths: { pinnedProjectPaths: [], browseStartPath: '', recentProjectPaths: [] },
		pinnedChatIds: [],
		recentAgentSettings: [
			{
				agentId: 'claude',
				model: 'opus',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
			},
		],
		executionDefaults: {
			global: {
				permissionMode: 'default',
				thinkingMode: 'none',
				agentSettingsById: {},
			},
			byAgent: {},
		},
		projectBasePath: '/workspace',
		telegram: {
			botTokenAvailable: false,
			botUsername: null,
			botFirstName: null,
			recipientUsername: null,
			recipientDisplayName: null,
			recipientLinked: false,
			pendingLink: false,
			linkUrl: null,
		},
	};
	return {
		...snapshot,
		...overrides,
		paths: {
			...snapshot.paths,
			...(overrides.paths ?? {}),
		},
		executionDefaults: {
			global: {
				...snapshot.executionDefaults.global,
				...(overrides.executionDefaults?.global ?? {}),
			},
			byAgent: {
				...snapshot.executionDefaults.byAgent,
				...(overrides.executionDefaults?.byAgent ?? {}),
			},
		},
	};
}

function makeMockRemoteSettings(snap?: RemoteSettingsSnapshot) {
	const store = {
		status: snap ? 'ready' : 'idle',
		isRefreshing: false,
		error: null,
		snapshot: snap ?? null,
		loadedAt: snap ? Date.now() : null,
		get hasSnapshot() {
			return this.snapshot !== null;
		},
		refreshLatest: vi.fn().mockResolvedValue(snap ?? makeSnapshot()),
		refresh: vi.fn().mockResolvedValue(snap ?? makeSnapshot()),
		update: vi.fn().mockResolvedValue(snap ?? makeSnapshot()),
		applySnapshot: vi.fn(),
		applyOptimisticSnapshot: vi.fn(),
	};
	store.applyOptimisticSnapshot.mockImplementation((next: RemoteSettingsSnapshot) => {
		const previous = store.snapshot;
		store.snapshot = next;
		return () => {
			if (store.snapshot === next) store.snapshot = previous;
		};
	});
	return store;
}

function deferred<T>() {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((res) => {
		resolve = res;
	});
	return { promise, resolve };
}

function modelsForAgent(agentId: string): ModelOption[] {
	if (agentId === 'claude') return [{ value: 'opus', label: 'Opus' }];
	if (agentId === 'codex') return [{ value: 'gpt-5.4', label: 'GPT-5.4' }];
	if (agentId === 'direct-anthropic-compatible') {
		return [
			{
				value: 'acme_anthropic:acme-sonnet',
				label: 'Acme: Acme Sonnet',
				rawModel: 'acme-sonnet',
				apiProviderId: 'acme',
				endpointId: 'acme_anthropic',
				protocol: 'anthropic-messages',
			},
		];
	}
	if (agentId === 'direct-openai-compatible') {
		return [
			{
				value: 'zai_openai:glm-5.1',
				label: 'Z.AI: GLM-5.1',
				rawModel: 'glm-5.1',
				apiProviderId: 'zai',
				endpointId: 'zai_openai',
				protocol: 'openai-compatible',
			},
		];
	}
	return [];
}

const mockModelCatalog = {
	forExecutor() {
		return this;
	},
	isValidated: true,
	isRefreshing: false,
	error: null as string | null,
	agentMetadata: {
		claude: { label: 'Claude' },
		codex: { label: 'Codex' },
		'direct-anthropic-compatible': { label: 'Direct (Anthropic)' },
		'direct-openai-compatible': { label: 'Direct (Chat Completions)' },
	},
	getAgent: vi.fn((agentId: string): Pick<AgentMetadata, 'label' | 'executionPolicy'> | null => {
		const metadata = Object.entries(mockModelCatalog.agentMetadata).find(
			([id]) => id === agentId,
		)?.[1];
		return metadata ? { ...metadata, executionPolicy: 'conversation' } : null;
	}),
	getAgents: vi.fn(() => ['claude', 'codex', 'direct-openai-compatible']),
	supportsImages: vi.fn(() => true),
	fileAttachmentMimeTypes: vi.fn(() => ['application/pdf', 'text/plain', 'text/markdown']),
	getSelectableAgents: vi.fn(() => [
		'claude',
		'codex',
		'direct-anthropic-compatible',
		'direct-openai-compatible',
	]),
	getDefaultModel: vi.fn((agentId: string) => {
		if (agentId === 'claude') return 'opus';
		if (agentId === 'codex') return 'gpt-5.4';
		if (agentId === 'direct-anthropic-compatible') return 'acme_anthropic:acme-sonnet';
		if (agentId === 'direct-openai-compatible') return 'zai_openai:glm-5.1';
		return '';
	}),
	getDefaultAgentSettings: vi.fn((agentId: string) => ({
		ownerId: agentId,
		schemaVersion: 1,
		values: agentId === 'claude' ? { thinkingMode: 'auto' } : {},
	})),
	getAgentSettingsDescriptors: vi.fn(() => []),
	getPermissionModes: vi.fn((agentId: string) =>
		agentId === 'claude'
			? ['default', 'acceptEdits', 'manualBypass', 'bypassPermissions', 'plan']
			: ['default', 'acceptEdits', 'manualBypass', 'bypassPermissions'],
	),
	getThinkingModes: vi.fn((agentId: string, model?: string) =>
		agentId === 'codex'
			? ['none', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra', ...(model === 'gpt-6.3-astra' || model === 'route:gpt-6.3-astra' ? ['persistent'] : [])]
			: ['none', 'low', 'medium', 'high', 'xhigh', 'max'],
	),
	getModels: vi.fn(modelsForAgent),
	getModelForSelection: vi.fn((agentId: string, model: string, endpointId?: string | null) =>
		findModelForSelection(mockModelCatalog.getModels(agentId), model, endpointId),
	),
	selectionFor: vi.fn((agentId: string, model: string, endpointId?: string | null) =>
		resolveModelSelection(mockModelCatalog.getModels(agentId), model, endpointId),
	),
	selectionValueFor: vi.fn((agentId: string, model: string, endpointId?: string | null) =>
		modelValueForSelection(mockModelCatalog.getModels(agentId), model, endpointId),
	),
	refreshIfStale: vi.fn().mockResolvedValue(undefined),
};

describe('NewChatFormState', () => {
	let formState: NewChatFormState;
	let mockRemoteSettings: ReturnType<typeof makeMockRemoteSettings>;
	let selectableAgentIds: SessionAgentId[];
	let executors: ExecutorsStore;

	beforeEach(() => {
		vi.useFakeTimers();
		mockModelCatalog.isValidated = true;
		mockModelCatalog.isRefreshing = false;
		mockModelCatalog.error = null;
		vi.mocked(gitApi.getGitWorktrees).mockReset();
		vi.mocked(gitApi.gitCreateWorktree).mockReset();
		mockModelCatalog.getSelectableAgents.mockImplementation(() => [
			'claude',
			'codex',
			'direct-anthropic-compatible',
			'direct-openai-compatible',
		]);
		mockModelCatalog.getModels.mockImplementation(modelsForAgent);
		mockModelCatalog.getDefaultModel.mockImplementation((agentId: string) => {
			if (agentId === 'claude') return 'opus';
			if (agentId === 'codex') return 'gpt-5.4';
			if (agentId === 'direct-anthropic-compatible') return 'acme_anthropic:acme-sonnet';
			if (agentId === 'direct-openai-compatible') return 'zai_openai:glm-5.1';
			return '';
		});
		mockModelCatalog.refreshIfStale.mockResolvedValue(undefined);
		selectableAgentIds = [
			'claude',
			'codex',
			'direct-anthropic-compatible',
			'direct-openai-compatible',
		];
		mockRemoteSettings = makeMockRemoteSettings();
		executors = new ExecutorsStore(async () => [localExecutor]);
		executors.applySnapshot([localExecutor, remoteExecutor]);
		formState = new NewChatFormState({
			executors,
			modelCatalog: mockModelCatalog as any,
			remoteSettings: mockRemoteSettings as any,
			get selectableAgentIds() {
				return selectableAgentIds;
			},
		});
	});

	it('loads limits through the default interactive policy state', async () => {
		vi.mocked(getWorkspaceScriptPolicy).mockClear();
		await formState.loadSettingsAndModels();
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledExactlyOnceWith(expect.any(AbortSignal));
		formState.dispose();
	});

	it('omits inherited Script permissions and carries an explicit launch choice', () => {
		formState.settingsLoaded = true;
		formState.projectPath = '/workspace/project';
		formState.validationStatus = 'valid';
		formState.firstMessage = 'Synthetic Script policy prompt';
		expect(formState.buildConfig()).not.toHaveProperty('chatScriptPermissions');
		formState.scriptPermissions.limitsStatus = 'ready';
		formState.scriptPermissions.setValue({ rules: { read_chats: 'deny' } });
		formState.scriptPermissions.limitsStatus = 'loading';
		expect(formState.canSubmit).toBe(false);
		expect(formState.buildConfig()).toBeNull();
		formState.scriptPermissions.limitsStatus = 'ready';
		expect(formState.buildConfig()).toMatchObject({
			chatScriptPermissions: { rules: { read_chats: 'deny' } },
		});
		formState.reseed('Next chat');
		expect(formState.buildConfig()).not.toHaveProperty('chatScriptPermissions');
	});

	it('launches named Script presets while limits load or fail and gates only Custom', () => {
		formState.settingsLoaded = true;
		formState.projectPath = '/workspace/project';
		formState.validationStatus = 'valid';
		formState.firstMessage = 'Synthetic Script preset prompt';
		formState.scriptPermissions.limitsStatus = 'loading';
		formState.scriptPermissions.setValue('standard');
		expect(formState.canSubmit).toBe(true);
		expect(formState.scriptPermissionError).toBeNull();
		expect(formState.buildConfig()).toMatchObject({ chatScriptPermissions: 'standard' });

		formState.scriptPermissions.limitsStatus = 'error';
		formState.scriptPermissions.setValue('read-only');
		expect(formState.canSubmit).toBe(true);
		expect(formState.buildConfig()).toMatchObject({ chatScriptPermissions: 'read-only' });

		formState.scriptPermissions.limitsStatus = 'ready';
		formState.scriptPermissions.setValue({ rules: { read_chats: 'allow' } });
		formState.scriptPermissions.limitsStatus = 'loading';
		expect(formState.canSubmit).toBe(false);
		expect(formState.scriptPermissionError).toBeTruthy();
		formState.scriptPermissions.limitsStatus = 'error';
		expect(formState.scriptPermissionError).toBe(
			'Script limits could not be loaded. Retry before using Custom permissions.',
		);
	});

	it('normalizes thinking when the next integration does not support the selected mode', () => {
		formState.selectAgent('codex');
		formState.setThinkingMode('ultra');

		formState.selectAgent('claude');

		expect(formState.thinkingMode).toBe('none');
	});

	it('clears Persistent when switching away from Astra in a new chat', () => {
		formState.selectAgent('codex');
		formState.selectModel('gpt-6.3-astra');
		formState.setThinkingMode('persistent');
		expect(formState.thinkingMode).toBe('persistent');
		formState.selectModel('gpt-6.2-sol');
		expect(formState.thinkingMode).toBe('none');
	});

	it('retains thinking modes supported by the selected integration', () => {
		formState.selectAgent('codex');
		formState.setThinkingMode('ultra');

		expect(formState.thinkingMode).toBe('ultra');
	});

	it('initializes with default values', () => {
		expect(formState.agentId).toBe('claude');
		expect(formState.validationStatus).toBe('idle');
		expect(formState.canSubmit).toBe(false);
	});

	it.each(['local', remoteExecutor.id])(
		'keeps a seeded project on %s and applies that executor startup defaults',
		async (executorId) => {
			const recent = { apiProviderId: null, modelEndpointId: null, modelProtocol: null };
			mockRemoteSettings.refreshLatest.mockResolvedValue(
				makeSnapshot({
					recentAgentSettings: [
						{
							...recent,
							executorId: executorId === 'local' ? remoteExecutor.id : 'local',
							agentId: 'claude',
							model: 'opus',
						},
						{ ...recent, executorId, agentId: 'codex', model: 'gpt-5.4' },
					],
					paths: { recentProjectPaths: ['/unrelated'] },
				}),
			);
			formState.reseed('Retained message');
			formState.seedProject({ executorId, projectPath: '/workspace/project' });
			await formState.loadSettingsAndModels();
			expect(formState.executorId).toBe(executorId);
			expect(formState.projectPath).toBe('/workspace/project');
			expect(formState.firstMessage).toBe('Retained message');
			expect(formState.agentId).toBe('codex');
			expect(formState.modelValue).toBe('gpt-5.4');
			expect(chatsApi.validateStart).toHaveBeenCalledWith('/workspace/project', { executorId });
		},
	);

	it('keeps an unavailable seeded project owner and blocks submit without falling back to Local', async () => {
		formState.reseed('Retained message');
		formState.seedProject({ executorId: 'removed-executor', projectPath: '/worker/project' });
		await formState.loadSettingsAndModels();
		expect(formState.executorId).toBe('removed-executor');
		expect(formState.projectPath).toBe('/worker/project');
		expect(formState.executorReady).toBe(false);
		expect(formState.canSubmit).toBe(false);
	});

	it('selects the saved pin with its owner while preserving prompt and attachments', () => {
		mockRemoteSettings.snapshot = makeSnapshot({
			paths: {
				pinnedProjectPaths: ['/same'],
				byExecutor: {
					[remoteExecutor.id]: { recentPaths: [], pinnedPaths: ['/same', '/exact '] },
				},
			},
		});
		const pins = new NewChatProjectsController(() => formState, executors, mockRemoteSettings);
		formState.projectPath = '/same';
		formState.firstMessage = 'Synthetic retained prompt';
		const image = new File(['synthetic'], 'synthetic.png', { type: 'image/png' });
		formState.attachedImages = [image];
		pins.select(remoteExecutor.id, '/exact ');
		expect(formState.executorId).toBe(remoteExecutor.id);
		expect(formState.projectPath).toBe('/exact ');
		expect(formState.firstMessage).toBe('Synthetic retained prompt');
		expect(formState.attachedImages).toEqual([image]);
		pins.select('local', '/same');
		expect(formState.executorId).toBe('local');
		expect(formState.projectPath).toBe('/same');
	});

	it('rejects stale pin selection after removal, disconnection or a pending pin write', () => {
		mockRemoteSettings.snapshot = makeSnapshot({
			paths: {
				byExecutor: {
					[remoteExecutor.id]: { recentPaths: [], pinnedPaths: ['/worker/pin'] },
				},
			},
		});
		const pins = new NewChatProjectsController(() => formState, executors, mockRemoteSettings);
		formState.projectPath = '/local';
		pins.select(remoteExecutor.id, '/removed-pin');
		expect(formState.executorId).toBe('local');
		executors.applySnapshot([localExecutor, { ...remoteExecutor, availability: 'offline' }]);
		pins.select(remoteExecutor.id, '/worker/pin');
		expect(formState.executorId).toBe('local');
		executors.applySnapshot([localExecutor]);
		pins.select(remoteExecutor.id, '/worker/pin');
		expect(formState.executorId).toBe('local');
		executors.applySnapshot([localExecutor, remoteExecutor]);
		formState.isUpdatingPinnedPath = true;
		pins.select(remoteExecutor.id, '/worker/pin');
		expect(formState.executorId).toBe('local');
		expect(formState.projectPath).toBe('/local');
	});
	it('preserves compatible models, prompt and attachments while adopting destination path preferences', async () => {
		mockRemoteSettings.snapshot = makeSnapshot({
			paths: {
				byExecutor: {
					[remoteExecutor.id]: {
						defaultPath: '/worker/default',
						recentPaths: ['/worker/recent'],
						pinnedPaths: ['/worker/pin'],
					},
				},
			},
		});
		mockModelCatalog.getModels.mockImplementation((agentId) =>
			agentId === 'claude'
				? [
						{ value: 'default', label: 'Default' },
						{ value: 'kept', label: 'Kept' },
					]
				: modelsForAgent(agentId),
		);
		formState.selectModel('kept');
		formState.firstMessage = 'Synthetic preserved prompt';
		const image = new File(['synthetic'], 'synthetic.png', { type: 'image/png' });
		formState.attachedImages = [image];
		formState.selectExecutor(remoteExecutor.id);
		expect(formState.projectPath).toBe('/worker/default');
		expect(formState.pinnedProjectPaths).toEqual(['/worker/pin']);
		expect(formState.modelValue).toBe('kept');
		expect(formState.firstMessage).toBe('Synthetic preserved prompt');
		expect(formState.attachedImages).toEqual([image]);
		await Promise.resolve();
		expect(formState.modelValue).toBe('kept');
		formState.dispose();
	});

	it('retains the compatible model through an intermediate uncached host', async () => {
		mockModelCatalog.getModels.mockImplementation(() =>
			formState.executorId === 'local'
				? [
						{ value: 'opus', label: 'Default' },
						{ value: 'kept', label: 'Kept' },
					]
				: [],
		);
		formState.selectModel('kept');
		mockModelCatalog.isValidated = false;
		const remoteRefresh = deferred<void>();
		mockModelCatalog.refreshIfStale.mockReturnValueOnce(remoteRefresh.promise);
		formState.selectExecutor(remoteExecutor.id);
		expect(formState.resolvedModelSelection).toBeNull();
		mockModelCatalog.isValidated = true;
		formState.selectExecutor('local');
		expect(formState.modelValue).toBe('kept');
		remoteRefresh.resolve();
		await remoteRefresh.promise;
		expect(formState.modelValue).toBe('kept');
		formState.dispose();
	});

	const routedAstraSelection = {
		model: 'gpt-6.3-astra',
		apiProviderId: 'route',
		modelEndpointId: 'route',
		modelProtocol: 'openai-compatible' as const,
	};

	function preparePersistentDraft() {
		formState.restoreSelection('codex', routedAstraSelection);
		formState.setThinkingMode('persistent');
		formState.settingsLoaded = true;
		formState.firstMessage = 'Start this task';
	}

	function useExecutorSpecificModels(includeRemoteAstra = false) {
		mockModelCatalog.getModels.mockImplementation(() =>
			formState.executorId === 'local' || includeRemoteAstra
				? [
						{
							value: 'route:gpt-6.3-astra',
							label: 'Routed Astra',
							rawModel: 'gpt-6.3-astra',
							apiProviderId: 'route',
							endpointId: 'route',
							protocol: 'openai-compatible',
						},
						{ value: 'gpt-5.4', label: 'GPT-5.4' },
					]
				: [{ value: 'gpt-5.4', label: 'GPT-5.4' }],
		);
	}

	it('normalizes Persistent after an explicit executor change settles on a fallback model', async () => {
		useExecutorSpecificModels();
		preparePersistentDraft();
		expect(formState.modelValue).toBe('route:gpt-6.3-astra');
		expect(formState.modelSelectionTarget).toEqual(routedAstraSelection);
		const refresh = deferred<void>();
		mockModelCatalog.refreshIfStale.mockReturnValueOnce(refresh.promise);
		mockModelCatalog.isValidated = false;

		formState.selectExecutor(remoteExecutor.id);

		expect(formState.thinkingMode).toBe('persistent');
		expect(formState.selectedModelsByAgent.codex).toBeUndefined();
		expect(formState.canSubmit).toBe(false);

		mockModelCatalog.isValidated = true;
		formState.validateAllModelsAgainstLive();
		formState.projectPath = '/valid/path';
		formState.validationStatus = 'valid';

		expect(formState.modelValue).toBe('gpt-5.4');
		expect(formState.thinkingMode).toBe('none');
		expect(formState.thinkingModes).toContain('none');
		expect(formState.executionModeError).toBeNull();
		expect(formState.canSubmit).toBe(true);
		expect(formState.buildConfig()).toMatchObject({
			executorId: remoteExecutor.id,
			model: 'gpt-5.4',
			thinkingMode: 'none',
		});
		refresh.resolve();
		await refresh.promise;
		formState.dispose();
	});

	it('preserves restored selections while their executor is unavailable', () => {
		useExecutorSpecificModels();
		preparePersistentDraft();
		executors.applySnapshot([localExecutor, { ...remoteExecutor, availability: 'offline' }]);

		formState.selectExecutor(remoteExecutor.id);
		formState.validateAllModelsAgainstLive();

		expect(formState.executorReady).toBe(false);
		expect(formState.thinkingMode).toBe('persistent');
		expect(formState.selectedModelsByAgent.codex).toBeUndefined();
		expect(formState.canSubmit).toBe(false);
		expect(formState.buildConfig()).toBeNull();

		executors.applySnapshot([localExecutor, remoteExecutor]);
		formState.validateAllModelsAgainstLive();
		formState.projectPath = '/valid/path';
		formState.validationStatus = 'valid';

		expect(formState.executorReady).toBe(true);
		expect(formState.modelValue).toBe('gpt-5.4');
		expect(formState.thinkingMode).toBe('none');
		expect(formState.canSubmit).toBe(true);
		expect(formState.buildConfig()).toMatchObject({
			executorId: remoteExecutor.id,
			model: 'gpt-5.4',
			thinkingMode: 'none',
		});
		formState.dispose();
	});

	it('normalizes Persistent when switching away from an unavailable restored selection', () => {
		mockModelCatalog.getModels.mockImplementation(() =>
			formState.executorId === 'local' ? [] : [{ value: 'gpt-5.4', label: 'GPT-5.4' }],
		);
		preparePersistentDraft();
		expect(formState.resolvedModelSelection).toBeNull();

		formState.selectExecutor(remoteExecutor.id);
		formState.projectPath = '/valid/path';
		formState.validationStatus = 'valid';

		expect(formState.modelValue).toBe('gpt-5.4');
		expect(formState.thinkingMode).toBe('none');
		expect(formState.canSubmit).toBe(true);
		expect(formState.buildConfig()).toMatchObject({
			executorId: remoteExecutor.id,
			model: 'gpt-5.4',
			thinkingMode: 'none',
		});
		formState.dispose();
	});

	it('keeps explicit fallback intent until an initially empty catalog is populated', async () => {
		let populated = false;
		mockModelCatalog.getModels.mockImplementation(() => {
			if (formState.executorId === 'local') {
				return [
					{
						value: 'route:gpt-6.3-astra',
						label: 'Routed Astra',
						rawModel: 'gpt-6.3-astra',
						apiProviderId: 'route',
						endpointId: 'route',
						protocol: 'openai-compatible',
					},
					{ value: 'gpt-5.4', label: 'GPT-5.4' },
				];
			}
			return populated ? [{ value: 'gpt-5.4', label: 'GPT-5.4' }] : [];
		});
		preparePersistentDraft();
		const refresh = deferred<void>();
		mockModelCatalog.refreshIfStale.mockReturnValueOnce(refresh.promise);

		formState.selectExecutor(remoteExecutor.id);

		expect(formState.selectedModelsByAgent.codex).toBeUndefined();
		expect(formState.thinkingMode).toBe('persistent');
		expect(formState.canSubmit).toBe(false);

		populated = true;
		refresh.resolve();
		await refresh.promise;
		await Promise.resolve();
		formState.projectPath = '/valid/path';
		formState.validationStatus = 'valid';

		expect(formState.selectedModelsByAgent.codex).toBe('gpt-5.4');
		expect(formState.modelValue).toBe('gpt-5.4');
		expect(formState.thinkingMode).toBe('none');
		expect(formState.canSubmit).toBe(true);
		expect(formState.buildConfig()).toMatchObject({
			executorId: remoteExecutor.id,
			model: 'gpt-5.4',
			thinkingMode: 'none',
		});
		formState.dispose();
	});

	it('restores a saved routed Astra while its executor is offline until the same model is available', () => {
		useExecutorSpecificModels(true);
		formState.settingsLoaded = true;
		formState.firstMessage = 'Start this task';
		executors.applySnapshot([localExecutor, { ...remoteExecutor, availability: 'offline' }]);

		formState.restoreStartup({
			...routedAstraSelection,
			executorId: remoteExecutor.id,
			agentId: 'codex',
			projectPath: '/valid/path',
			permissionMode: 'default',
			thinkingMode: 'persistent',
			agentSettingsById: {},
			tags: [],
			preambleChoice: { mode: 'defaults' },
		});

		expect(formState.executorReady).toBe(false);
		expect(formState.modelValue).toBe('route:gpt-6.3-astra');
		expect(formState.modelSelectionTarget).toEqual(routedAstraSelection);
		expect(formState.thinkingMode).toBe('persistent');
		expect(formState.canSubmit).toBe(false);
		expect(formState.buildConfig()).toBeNull();

		executors.applySnapshot([localExecutor, remoteExecutor]);
		formState.validateAllModelsAgainstLive();
		formState.projectPath = '/valid/path';
		formState.validationStatus = 'valid';

		expect(formState.executorReady).toBe(true);
		expect(formState.modelValue).toBe('route:gpt-6.3-astra');
		expect(formState.modelSelectionTarget).toEqual(routedAstraSelection);
		expect(formState.thinkingMode).toBe('persistent');
		expect(formState.canSubmit).toBe(true);
		expect(formState.buildConfig()).toMatchObject({
			...routedAstraSelection,
			executorId: remoteExecutor.id,
			thinkingMode: 'persistent',
		});
		formState.dispose();
	});

	it('does not let an out-of-order refresh clear a restored selection', async () => {
		useExecutorSpecificModels();
		preparePersistentDraft();
		const forExecutor = mockModelCatalog.forExecutor;
		const remoteCatalog = { ...mockModelCatalog };
		mockModelCatalog.forExecutor = () => remoteCatalog;
		const first = deferred<void>();
		const second = deferred<void>();
		mockModelCatalog.refreshIfStale
			.mockReturnValueOnce(first.promise)
			.mockReturnValueOnce(second.promise);
		mockModelCatalog.isValidated = false;
		remoteCatalog.isValidated = false;

		try {
			formState.selectExecutor(remoteExecutor.id);
			formState.selectExecutor('local');
			mockModelCatalog.isValidated = true;
			remoteCatalog.isValidated = true;

			second.resolve();
			await second.promise;
			await Promise.resolve();
			formState.projectPath = '/valid/path';
			formState.validationStatus = 'valid';
			expect(formState.modelValue).toBe('route:gpt-6.3-astra');
			expect(formState.modelSelectionTarget).toEqual(routedAstraSelection);
			expect(formState.thinkingMode).toBe('persistent');

			first.resolve();
			await first.promise;
			await Promise.resolve();

			expect(formState.modelValue).toBe('route:gpt-6.3-astra');
			expect(formState.modelSelectionTarget).toEqual(routedAstraSelection);
			expect(formState.thinkingMode).toBe('persistent');
			expect(formState.canSubmit).toBe(true);
			expect(formState.buildConfig()).toMatchObject({
				executorId: 'local',
				model: 'gpt-6.3-astra',
				apiProviderId: 'route',
				modelEndpointId: 'route',
				modelProtocol: 'openai-compatible',
				thinkingMode: 'persistent',
			});
		} finally {
			first.resolve();
			second.resolve();
			mockModelCatalog.forExecutor = forExecutor;
			formState.dispose();
		}
	});

	it('explicit restoration supersedes a pending executor-change model after failed discovery', async () => {
		mockModelCatalog.getModels.mockReturnValue([
			{ value: 'opus', label: 'Default' },
			{
				value: 'endpoint:saved',
				rawModel: 'saved',
				label: 'Saved',
				endpointId: 'endpoint',
				apiProviderId: 'provider',
				protocol: 'anthropic-messages',
			},
		]);
		mockModelCatalog.isValidated = false;
		mockModelCatalog.error = 'Discovery failed';
		formState.selectExecutor(remoteExecutor.id);
		const saved = {
			model: 'saved',
			modelEndpointId: 'endpoint',
			apiProviderId: 'provider',
			modelProtocol: 'anthropic-messages' as const,
		};
		formState.restoreSelection('claude', saved);
		await Promise.resolve();
		expect(formState.modelSelectionTarget).toEqual(saved);
		mockModelCatalog.isValidated = true;
		mockModelCatalog.error = null;
		formState.validateAllModelsAgainstLive();
		expect(formState.modelSelectionTarget).toEqual(saved);
		expect(formState.modelValue).toBe('endpoint:saved');
		formState.dispose();
	});

	it('validates a pinned path immediately without repeating it in the path effect', async () => {
		const pending = deferred<Awaited<ReturnType<typeof chatsApi.validateStart>>>();
		vi.mocked(chatsApi.validateStart).mockReturnValueOnce(pending.promise);
		formState.pinnedProjectPaths = ['/workspace/pinned'];
		const pins = new NewChatProjectsController(() => formState, executors, mockRemoteSettings);
		expect(pins.select('local', '/workspace/pinned')).toBe(true);
		expect(chatsApi.validateStart).toHaveBeenCalledExactlyOnceWith('/workspace/pinned', {
			executorId: 'local',
		});
		formState.validateChangedPath();
		await vi.advanceTimersByTimeAsync(300);
		expect(chatsApi.validateStart).toHaveBeenCalledTimes(1);
		pending.resolve({ valid: true });
		await vi.advanceTimersByTimeAsync(0);
		expect(formState.validationStatus).toBe('valid');
	});

	it('invalidates prior path confidence immediately while debouncing manual validation', async () => {
		formState.error = 'Previous error';
		formState.validationStatus = 'valid';
		formState.gitRepoStatus = 'git';
		formState.editProjectPath('/workspace/manual');
		expect(formState.projectPath).toBe('/workspace/manual');
		expect(formState.selectedProjectPath).toBe('/workspace/manual');
		expect(formState.error).toBeNull();
		expect(formState.validationStatus).toBe('checking');
		expect(chatsApi.validateStart).not.toHaveBeenCalled();
		formState.validateChangedPath();
		await vi.advanceTimersByTimeAsync(299);
		expect(chatsApi.validateStart).not.toHaveBeenCalled();
		await vi.advanceTimersByTimeAsync(1);
		expect(chatsApi.validateStart).toHaveBeenCalledExactlyOnceWith('/workspace/manual', {
			executorId: 'local',
		});
	});

	it('cancels typed-path debounce when a directory is explicitly selected and rechecks the same directory', async () => {
		formState.projectPath = '/workspace/typed';
		formState.validateChangedPath();
		expect(chatsApi.validateStart).not.toHaveBeenCalled();
		formState.selectProjectPath('/workspace/selected');
		expect(chatsApi.validateStart).toHaveBeenCalledExactlyOnceWith('/workspace/selected', {
			executorId: 'local',
		});
		formState.validateChangedPath();
		await vi.advanceTimersByTimeAsync(300);
		expect(chatsApi.validateStart).toHaveBeenCalledTimes(1);
		formState.selectProjectPath('/workspace/selected');
		expect(chatsApi.validateStart).toHaveBeenCalledTimes(2);
	});

	it('does not apply a selected-path response after typing another path before the effect runs', async () => {
		const pending = deferred<Awaited<ReturnType<typeof chatsApi.validateStart>>>();
		vi.mocked(chatsApi.validateStart).mockReturnValueOnce(pending.promise);
		formState.selectProjectPath('/workspace/selected');
		formState.projectPath = '/workspace/typed';
		pending.resolve({ valid: true });
		await vi.advanceTimersByTimeAsync(0);
		expect(formState.validationStatus).toBe('checking');
		formState.validateChangedPath();
		await vi.advanceTimersByTimeAsync(299);
		expect(chatsApi.validateStart).toHaveBeenCalledTimes(1);
		await vi.advanceTimersByTimeAsync(1);
		expect(chatsApi.validateStart).toHaveBeenLastCalledWith('/workspace/typed', {
			executorId: 'local',
		});
	});

	it('updates a selected remote base without resetting the draft and ignores old validation', async () => {
		executors.applySnapshot([localExecutor, remoteExecutor]);
		formState.selectExecutor(remoteExecutor.id);
		formState.projectPath = '/worker/typed';
		formState.firstMessage = 'Synthetic preserved prompt';
		const previous = formState.pathContextKey;
		const old = deferred<Awaited<ReturnType<typeof chatsApi.validateStart>>>();
		vi.mocked(chatsApi.validateStart)
			.mockReturnValueOnce(old.promise)
			.mockResolvedValueOnce({ valid: false, errorCode: 'outside_base_dir' });
		formState.validatePath();
		vi.advanceTimersByTime(300);
		executors.applySnapshot([
			localExecutor,
			{ ...remoteExecutor, instanceId: 'replacement', projectBasePath: '/narrow' },
		]);
		expect(formState.pathContextKey).not.toBe(previous);
		expect(formState.projectBasePath).toBe('/narrow');
		expect(formState.projectPath).toBe('/worker/typed');
		expect(formState.firstMessage).toBe('Synthetic preserved prompt');
		old.resolve({ valid: true });
		await Promise.resolve();
		expect(formState.validationStatus).not.toBe('valid');
		formState.validatePath();
		await vi.advanceTimersByTimeAsync(300);
		expect(formState.validationStatus).toBe('invalid');
		formState.dispose();
	});

	it('uses remote project preferences without invoking local browse or worktree IO', async () => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		mockRemoteSettings.snapshot = makeSnapshot({
			paths: {
				byExecutor: {
					[executorId]: { defaultPath: '/remote', pinnedPaths: ['/remote'], recentPaths: [] },
				},
			},
		});
		vi.mocked(browseDirectory).mockClear();
		formState.firstMessage = 'Keep this draft';
		formState.showBrowser = true;
		formState.selectExecutor(executorId);
		expect(formState.projectPath).toBe('/remote');
		expect(formState.pinnedProjectPaths).toEqual(['/remote']);
		expect(formState.firstMessage).toBe('Keep this draft');
		formState.handlePathFocus();
		await formState.handleTabCompletion();
		await formState.worktreePicker.open();
		await formState.worktreePicker.refresh();
		expect(formState.showBrowser).toBe(false);
		expect(formState.worktreePicker.isOpen).toBe(false);
		expect(browseDirectory).not.toHaveBeenCalled();
		expect(gitApi.getGitWorktrees).not.toHaveBeenCalled();
		formState.dispose();
	});

	it('discards Local path validation after switching executors with the same path text', async () => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		const oldResponse = deferred<Awaited<ReturnType<typeof chatsApi.validateStart>>>();
		vi.mocked(chatsApi.validateStart)
			.mockReturnValueOnce(oldResponse.promise)
			.mockResolvedValueOnce({ valid: false, errorCode: 'path_not_found' });
		mockRemoteSettings.snapshot = makeSnapshot({
			paths: {
				byExecutor: {
					[executorId]: { defaultPath: '/same', pinnedPaths: [], recentPaths: [] },
				},
			},
		});
		formState.projectPath = '/same';
		formState.validatePath();
		vi.advanceTimersByTime(300);
		formState.selectExecutor(executorId);
		oldResponse.resolve({ valid: true, isGitRepo: true });
		await Promise.resolve();
		expect(formState.validationStatus).toBe('checking');
		await vi.advanceTimersByTimeAsync(300);
		expect(chatsApi.validateStart).toHaveBeenLastCalledWith('/same', { executorId });
		expect(formState.validationStatus).toBe('invalid');
		expect(formState.gitRepoStatus).toBe('non-git');
		formState.dispose();
	});

	it('browses remote files and fences same-path tab completion across executors', async () => {
		const executorId = remoteExecutor.id;
		executors.applySnapshot([
			localExecutor,
			{
				...remoteExecutor,
				projectBasePath: '/same',
				executorServices: {
					files: true,
					git: false,
					gh: false,
					terminals: false,
					directoryCreation: true, browser: false, scriptEvaluation: true,
				},
			},
		]);
		const local = deferred<Awaited<ReturnType<typeof browseDirectory>>>();
		vi.mocked(browseDirectory)
			.mockReset()
			.mockReturnValueOnce(local.promise)
			.mockResolvedValueOnce([{ name: 'remote', path: '/same/remote', type: 'directory' }]);
		formState.projectPath = '/same/';
		const pending = formState.handleTabCompletion();
		formState.selectExecutor(executorId);
		formState.projectPath = '/same/';
		formState.handlePathFocus();
		expect(formState.showBrowser).toBe(true);
		local.resolve([{ name: 'local', path: '/same/local', type: 'directory' }]);
		await pending;
		expect(formState.projectPath).toBe('/same/');
		await formState.handleTabCompletion();
		expect(browseDirectory).toHaveBeenLastCalledWith('/same', undefined, executorId);
		expect(formState.projectPath).toBe('/same/remote/');
		await formState.worktreePicker.open();
		await formState.worktreePicker.refresh();
		expect(formState.worktreePicker.isOpen).toBe(false);
		expect(gitApi.getGitWorktrees).not.toHaveBeenCalled();
		formState.dispose();
	});

	it('routes worktrees to the draft executor and rejects publication from a replaced instance', async () => {
		const remote = {
			...remoteExecutor,
			executorServices: { ...remoteExecutor.executorServices, git: true },
		};
		executors.applySnapshot([localExecutor, remote]);
		formState.selectExecutor(remote.id);
		formState.projectPath = '/worker/project';
		const listing = deferred<Awaited<ReturnType<typeof gitApi.getGitWorktrees>>>();
		vi.mocked(gitApi.getGitWorktrees).mockReturnValueOnce(listing.promise);
		const loading = formState.worktreePicker.open();
		expect(gitApi.getGitWorktrees).toHaveBeenLastCalledWith(
			{ executorId: remote.id, projectPath: '/worker/project' },
			expect.any(Object),
		);
		executors.applySnapshot([localExecutor, { ...remote, instanceId: 'replacement' }]);
		listing.resolve({
			...remoteScope,
			worktrees: [
				{
					name: 'old',
					path: '/worker/old',
					branch: 'old',
					isCurrent: false,
					isMain: false,
					isPathMissing: false,
					lastModifiedAt: null,
				},
			],
		});
		await loading;
		expect(formState.worktreePicker.worktrees).toEqual([]);

		const creation = deferred<Awaited<ReturnType<typeof gitApi.gitCreateWorktree>>>();
		vi.mocked(gitApi.gitCreateWorktree).mockReturnValueOnce(creation.promise);
		const replacement = { ...remoteScope, instanceId: 'replacement' };
		vi.mocked(gitApi.getGitWorktrees).mockResolvedValueOnce({ ...replacement, worktrees: [] });
		await formState.worktreePicker.syncCatalog();
		const creating = formState.worktreePicker.create({ worktreePath: '/worker/feature', branch: 'feature' });
		formState.selectExecutor('local');
		formState.projectPath = '/local/draft';
		creation.resolve({ ...replacement, success: true, worktreePath: '/worker/feature' });
		await expect(creating).resolves.toEqual({
			target: { executorId: remote.id, projectPath: '/worker/project' },
			result: { createdPath: '/worker/feature' },
		});
		expect(gitApi.gitCreateWorktree).toHaveBeenLastCalledWith(
			{ executorId: remote.id, projectPath: '/worker/project' },
			{ worktreePath: '/worker/feature', branch: 'feature' },
		);
		expect(formState.projectPath).toBe('/local/draft');
	});

	it('ignores a worktree load superseded after the modal closes', async () => {
		const first = deferred<Awaited<ReturnType<typeof gitApi.getGitWorktrees>>>();
		const second = deferred<Awaited<ReturnType<typeof gitApi.getGitWorktrees>>>();
		let firstSignal: AbortSignal | null | undefined;
		vi.mocked(gitApi.getGitWorktrees)
			.mockImplementationOnce((_project, options) => {
				firstSignal = options?.signal;
				return first.promise;
			})
			.mockImplementationOnce(() => second.promise);

		formState.projectPath = '/workspace/repo-a';
		const firstLoad = formState.worktreePicker.open();
		formState.worktreePicker.close();
		expect(gitApi.getGitWorktrees).toHaveBeenCalledOnce();
		expect(firstSignal?.aborted).toBe(true);
		expect(formState.worktreePicker.isLoading).toBe(false);

		formState.projectPath = '/workspace/repo-b';
		const secondLoad = formState.worktreePicker.open();
		second.resolve({
			...localScope,
			worktrees: [
				{
					name: 'repo-b',
					path: '/workspace/repo-b',
					branch: 'main',
					isCurrent: true,
					isMain: true,
					isPathMissing: false,
					lastModifiedAt: '2026-07-15T10:00:00.000Z',
				},
			],
		});
		await secondLoad;

		first.resolve({
			...localScope,
			worktrees: [
				{
					name: 'repo-a',
					path: '/workspace/repo-a',
					branch: 'main',
					isCurrent: true,
					isMain: true,
					isPathMissing: false,
					lastModifiedAt: '2026-07-14T10:00:00.000Z',
				},
			],
		});
		await firstLoad;

		expect(formState.worktreePicker.worktrees.map((worktree) => worktree.path)).toEqual(['/workspace/repo-b']);
		expect(formState.worktreePicker.isLoading).toBe(false);
	});

	it('retains the known project inventory and draft when selecting an existing worktree', async () => {
		const item = {
			name: 'feature',
			path: '/workspace/feature',
			branch: 'feature',
			isCurrent: false,
			isMain: false,
			isPathMissing: false,
			lastModifiedAt: null,
		} satisfies GitWorktreeItem;
		formState.projectPath = '/workspace/main';
		formState.firstMessage = 'Keep this unsent draft';
		vi.mocked(gitApi.getGitWorktrees).mockResolvedValue({ ...localScope, worktrees: [item] });
		await formState.worktrees.load();
		formState.worktrees.selectListed(item.path);
		expect(formState.projectPath).toBe(item.path);
		expect(formState.selectedProjectPath).toBe('/workspace/main');
		expect(formState.firstMessage).toBe('Keep this unsent draft');
		expect(formState.worktrees.listed).toEqual([item]);
		expect(formState.validationStatus).toBe('checking');
		expect(gitApi.getGitWorktrees).toHaveBeenCalledOnce();
	});

	it('rejects missing and unlisted rows, and inventories from another project or executor generation', async () => {
		const item = {
			name: 'feature',
			path: '/workspace/feature',
			branch: 'feature',
			isCurrent: false,
			isMain: false,
			isPathMissing: false,
			lastModifiedAt: null,
		} satisfies GitWorktreeItem;
		formState.projectPath = '/workspace/main';
		vi.mocked(gitApi.getGitWorktrees).mockResolvedValue({
			...localScope,
			worktrees: [item, { ...item, path: '/workspace/missing', isPathMissing: true }],
		});
		await formState.worktrees.load();
		formState.worktrees.selectListed('/workspace/missing');
		formState.worktrees.selectListed('/workspace/not-listed');
		expect(formState.projectPath).toBe('/workspace/main');
		formState.projectPath = '/workspace/other';
		expect(formState.worktrees.listed).toEqual([]);
		formState.worktrees.selectListed(item.path);
		expect(formState.projectPath).toBe('/workspace/other');
		formState.projectPath = '/workspace/main';
		executors.applySnapshot([{ ...localExecutor, instanceId: 'replacement' }]);
		expect(formState.worktrees.listed).toEqual([]);
		formState.worktrees.selectListed(item.path);
		expect(formState.projectPath).toBe('/workspace/main');
	});

	it('does not publish a late worktree list after the selected project changes', async () => {
		const listing = deferred<Awaited<ReturnType<typeof gitApi.getGitWorktrees>>>();
		formState.projectPath = '/workspace/main';
		vi.mocked(gitApi.getGitWorktrees).mockReturnValueOnce(listing.promise);
		const loading = formState.worktrees.load();
		formState.projectPath = '/workspace/other';
		listing.resolve({
			...localScope,
			worktrees: [
				{
					name: 'old',
					path: '/workspace/old',
					branch: 'old',
					isCurrent: false,
					isMain: false,
					isPathMissing: false,
					lastModifiedAt: null,
				},
			],
		});
		await loading;
		expect(formState.worktrees.listed).toEqual([]);
		formState.worktrees.selectListed('/workspace/old');
		expect(formState.projectPath).toBe('/workspace/other');
	});

	it.each([localExecutor, {
		...remoteExecutor,
		executorServices: { ...remoteExecutor.executorServices, git: true },
	}])('rejects an inline worktree catalog ahead of the $kind executor snapshot', async (executor) => {
		const otherExecutors = executor.id === 'local' ? [] : [localExecutor];
		executors.applySnapshot([...otherExecutors, executor]);
		formState.selectExecutor(executor.id);
		formState.projectPath = '/project';
		const item = {
			name: 'feature', path: '/feature', branch: 'feature', isCurrent: false,
			isMain: false, isPathMissing: false, lastModifiedAt: null,
		} satisfies GitWorktreeItem;
		vi.mocked(gitApi.getGitWorktrees).mockResolvedValue({
			executorId: executor.id, instanceId: 'replacement', worktrees: [item],
		});
		await formState.worktrees.load();
		expect(formState.worktrees.listed).toEqual([]);
		expect(formState.worktrees.error).toBeTruthy();
		formState.worktrees.selectListed(item.path);
		expect(formState.projectPath).toBe('/project');
		executors.applySnapshot([...otherExecutors, { ...executor, instanceId: 'replacement' }]);
		await formState.worktrees.load();
		expect(formState.worktrees.listed).toEqual([item]);
		expect(formState.worktrees.error).toBeNull();
	});

	it.each([
		['C:\\repo\\feature ', 'C:/repo/feature ', true],
		['C:\\repo\\feature ', 'C:/repo/feature', false],
		['/repo/feature\\name', '/repo/feature/name', false],
	])('matches only drive-letter slash aliases: %s and %s', (selected, listed, matches) => {
		formState.projectPath = selected;
		expect(formState.worktrees.isSelected(listed)).toBe(matches);
	});

	it('loads startup defaults from server settings', async () => {
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				paths: { recentProjectPaths: ['/workspace/project'] },
				recentAgentSettings: [
					{
						agentId: 'codex',
						model: 'gpt-5.4',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
				executionDefaults: {
					byAgent: {
						codex: {
							permissionMode: 'acceptEdits',
							thinkingMode: 'medium',
							agentSettingsById: {
								codex: { ownerId: 'codex', schemaVersion: 1, values: { effort: 'high' } },
							},
						},
					},
				},
			}),
		);

		await formState.loadSettingsAndModels();

		expect(formState.settingsLoaded).toBe(true);
		expect(formState.agentId).toBe('codex');
		expect(formState.modelValue).toBe('gpt-5.4');
		expect(formState.permissionMode).toBe('acceptEdits');
		expect(formState.thinkingMode).toBe('medium');
		expect(formState.agentSettings).toEqual({
			ownerId: 'codex',
			schemaVersion: 1,
			values: { effort: 'high' },
		});
		expect(formState.projectPath).toBe('/workspace/project');
	});

	it.each([false, true])('preserves explicit edits (%s) while fresh startup defaults load', async (edited) => {
		const pending = deferred<RemoteSettingsSnapshot>();
		mockRemoteSettings.snapshot = makeSnapshot({ version: 1 });
		mockRemoteSettings.refreshLatest.mockReturnValueOnce(pending.promise);
		const loading = formState.loadSettingsAndModels();
		expect(formState.settingsLoaded).toBe(false);
		if (edited) {
			formState.selectExecutor('local');
			formState.selectAgent('codex');
			formState.projectPath = '/workspace/typed';
		}
		pending.resolve(makeSnapshot({
			version: 2,
			recentAgentSettings: [{
				executorId: remoteExecutor.id,
				agentId: 'claude',
				model: 'opus',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
			}],
		}));
		await loading;
		expect(mockRemoteSettings.refreshLatest).toHaveBeenCalledOnce();
		expect(formState.executorId).toBe(edited ? 'local' : remoteExecutor.id);
		expect(formState.agentId).toBe(edited ? 'codex' : 'claude');
		if (edited) expect(formState.projectPath).toBe('/workspace/typed');
	});

	it('uses the catalog permission modes for each integration', () => {
		formState.agentId = 'claude';
		expect(formState.permissionModes).toEqual([
			'default',
			'acceptEdits',
			'manualBypass',
			'bypassPermissions',
			'plan',
		]);

		formState.agentId = 'codex';
		expect(formState.permissionModes).toEqual([
			'default',
			'acceptEdits',
			'manualBypass',
			'bypassPermissions',
		]);
	});

	it('loads API provider startup defaults from server settings', async () => {
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				paths: { recentProjectPaths: ['/workspace/project'] },
				recentAgentSettings: [
					{
						agentId: 'direct-openai-compatible',
						model: 'glm-5.1',
						apiProviderId: 'zai',
						modelEndpointId: 'zai_openai',
						modelProtocol: 'openai-compatible',
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();

		expect(formState.agentId).toBe('direct-openai-compatible');
		expect(formState.modelValue).toBe('zai_openai:glm-5.1');
	});

	it('skips a direct startup recent when direct chats are unavailable', async () => {
		selectableAgentIds = ['claude', 'codex'];
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'direct-openai-compatible',
						model: 'glm-5.1',
						apiProviderId: 'zai',
						modelEndpointId: 'zai_openai',
						modelProtocol: 'openai-compatible',
					},
					{
						agentId: 'codex',
						model: 'gpt-5.4',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();

		expect(formState.agentId).toBe('codex');
		expect(formState.modelValue).toBe('gpt-5.4');
	});

	it('skips a startup recent whose endpoint no longer exposes the model', async () => {
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'claude',
						model: 'opus',
						apiProviderId: 'acme',
						modelEndpointId: 'acme_anthropic',
						modelProtocol: 'anthropic-messages',
					},
					{
						agentId: 'codex',
						model: 'gpt-5.4',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();

		expect(formState.agentId).toBe('codex');
		expect(formState.modelValue).toBe('gpt-5.4');
	});

	it('reselects the next valid recent after a cached endpoint model disappears', async () => {
		const refresh = deferred<void>();
		let catalogFresh = false;
		mockModelCatalog.getModels.mockImplementation((agentId: string) => {
			if (agentId !== 'codex' || catalogFresh) return modelsForAgent(agentId);
			return [
				{
					value: 'stale_openai:gpt-stale',
					label: 'Stale: GPT',
					rawModel: 'gpt-stale',
					apiProviderId: 'stale',
					endpointId: 'stale_openai',
					protocol: 'openai-compatible',
				},
			];
		});
		mockModelCatalog.refreshIfStale.mockImplementationOnce(async () => {
			await refresh.promise;
			catalogFresh = true;
		});
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'codex',
						model: 'gpt-stale',
						apiProviderId: 'stale',
						modelEndpointId: 'stale_openai',
						modelProtocol: 'openai-compatible',
					},
					{
						agentId: 'claude',
						model: 'opus',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();
		expect(formState.agentId).toBe('codex');
		expect(formState.modelValue).toBe('stale_openai:gpt-stale');

		refresh.resolve();
		await refresh.promise;
		await Promise.resolve();
		await Promise.resolve();

		expect(formState.agentId).toBe('claude');
		expect(formState.modelValue).toBe('opus');
	});

	it('preserves a user model selection while the catalog refreshes', async () => {
		const refresh = deferred<void>();
		mockModelCatalog.refreshIfStale.mockReturnValueOnce(refresh.promise);
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'codex',
						model: 'gpt-5.4',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();
		formState.selectAgent('claude');
		formState.selectModel('opus');
		refresh.resolve();
		await refresh.promise;
		await Promise.resolve();

		expect(formState.agentId).toBe('claude');
		expect(formState.modelValue).toBe('opus');
	});

	it('skips a stale native recent when refresh leaves only an endpoint with the same model', async () => {
		const refresh = deferred<void>();
		let catalogFresh = false;
		mockModelCatalog.getModels.mockImplementation((agentId: string) => {
			if (agentId !== 'codex') return modelsForAgent(agentId);
			if (!catalogFresh) return [{ value: 'shared-model', label: 'Shared Model' }];
			return [
				{
					value: 'live_openai:shared-model',
					label: 'Live: Shared Model',
					rawModel: 'shared-model',
					apiProviderId: 'live-provider',
					endpointId: 'live_openai',
					protocol: 'openai-compatible',
				},
			];
		});
		mockModelCatalog.refreshIfStale.mockImplementationOnce(async () => {
			await refresh.promise;
			catalogFresh = true;
		});
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'codex',
						model: 'shared-model',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
					{
						agentId: 'claude',
						model: 'opus',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();
		expect(formState.agentId).toBe('codex');
		expect(formState.modelValue).toBe('shared-model');

		refresh.resolve();
		await refresh.promise;
		await Promise.resolve();
		await Promise.resolve();

		expect(formState.agentId).toBe('claude');
		expect(formState.modelValue).toBe('opus');
	});

	it('blocks a user-touched endpoint selection that disappears during catalog refresh', async () => {
		const refresh = deferred<void>();
		let catalogFresh = false;
		mockModelCatalog.getModels.mockImplementation((agentId: string) => {
			if (agentId !== 'codex' || catalogFresh) return modelsForAgent(agentId);
			return [
				{
					value: 'stale_openai:gpt-stale',
					label: 'Stale: GPT',
					rawModel: 'gpt-stale',
					apiProviderId: 'stale',
					endpointId: 'stale_openai',
					protocol: 'openai-compatible',
				},
			];
		});
		mockModelCatalog.refreshIfStale.mockImplementationOnce(async () => {
			await refresh.promise;
			catalogFresh = true;
		});
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'codex',
						model: 'gpt-stale',
						apiProviderId: 'stale',
						modelEndpointId: 'stale_openai',
						modelProtocol: 'openai-compatible',
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();
		formState.selectModel('stale_openai:gpt-stale');
		formState.projectPath = '/valid/path';
		formState.validationStatus = 'valid';
		formState.firstMessage = 'Start this task';

		refresh.resolve();
		await refresh.promise;
		await Promise.resolve();
		await Promise.resolve();

		expect(formState.agentId).toBe('codex');
		expect(formState.modelValue).toBe('stale_openai:gpt-stale');
		expect(formState.modelSelectionError).toBe('Model unavailable');
		expect(formState.canSubmit).toBe(false);
		expect(formState.buildConfig()).toBeNull();

		formState.selectModel('gpt-5.4');
		expect(formState.modelSelectionError).toBeNull();
		expect(formState.canSubmit).toBe(true);
		expect(formState.buildConfig()?.model).toBe('gpt-5.4');
	});

	it('blocks a touched direct selection when its sole endpoint disappears', async () => {
		const refresh = deferred<void>();
		let catalogFresh = false;
		selectableAgentIds = ['direct-openai-compatible'];
		mockModelCatalog.getModels.mockImplementation((agentId: string) => {
			if (agentId === 'direct-openai-compatible' && catalogFresh) return [];
			return modelsForAgent(agentId);
		});
		mockModelCatalog.refreshIfStale.mockImplementationOnce(async () => {
			await refresh.promise;
			catalogFresh = true;
		});
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'direct-openai-compatible',
						model: 'glm-5.1',
						apiProviderId: 'zai',
						modelEndpointId: 'zai_openai',
						modelProtocol: 'openai-compatible',
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();
		formState.setThinkingMode('low');
		formState.projectPath = '/valid/path';
		formState.validationStatus = 'valid';
		formState.firstMessage = 'Start this task';

		expect(formState.canSubmit).toBe(true);
		expect(formState.modelSelectionTarget?.modelEndpointId).toBe('zai_openai');

		refresh.resolve();
		await refresh.promise;
		await Promise.resolve();
		await Promise.resolve();

		expect(formState.agentId).toBe('direct-openai-compatible');
		expect(formState.modelValue).toBe('zai_openai:glm-5.1');
		expect(formState.modelSelectionTarget).toMatchObject({
			model: 'glm-5.1',
			apiProviderId: 'zai',
			modelEndpointId: 'zai_openai',
			modelProtocol: 'openai-compatible',
		});
		expect(formState.modelSelectionError).toBe('Model unavailable');
		expect(formState.canSubmit).toBe(false);
		expect(formState.buildConfig()).toBeNull();
	});

	it('blocks a displayed automatic selection when its recent disappears after refresh', async () => {
		const refresh = deferred<void>();
		let catalogFresh = false;
		selectableAgentIds = ['codex'];
		mockModelCatalog.getModels.mockImplementation((agentId: string) => {
			if (agentId !== 'codex' || catalogFresh) return modelsForAgent(agentId);
			return [
				{
					value: 'stale_openai:gpt-stale',
					label: 'Stale: GPT',
					rawModel: 'gpt-stale',
					apiProviderId: 'stale',
					endpointId: 'stale_openai',
					protocol: 'openai-compatible',
				},
			];
		});
		mockModelCatalog.refreshIfStale.mockImplementationOnce(async () => {
			await refresh.promise;
			catalogFresh = true;
		});
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'codex',
						model: 'gpt-stale',
						apiProviderId: 'stale',
						modelEndpointId: 'stale_openai',
						modelProtocol: 'openai-compatible',
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();
		expect(formState.modelValue).toBe('stale_openai:gpt-stale');
		formState.projectPath = '/valid/path';
		formState.validationStatus = 'valid';
		formState.firstMessage = 'Start this task';

		refresh.resolve();
		await refresh.promise;
		await Promise.resolve();
		await Promise.resolve();

		expect(formState.agentId).toBe('codex');
		expect(formState.modelValue).toBe('stale_openai:gpt-stale');
		expect(formState.modelSelectionError).not.toBeNull();
		expect(formState.canSubmit).toBe(false);
		expect(formState.buildConfig()).toBeNull();
	});

	it('adopts the default agent when discovery finds no usable recent', async () => {
		const refresh = deferred<void>();
		selectableAgentIds = [];
		mockModelCatalog.refreshIfStale.mockImplementationOnce(async () => {
			await refresh.promise;
		});
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'codex',
						model: 'gpt-stale',
						apiProviderId: 'stale',
						modelEndpointId: 'stale_openai',
						modelProtocol: 'openai-compatible',
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();
		expect(formState.modelValue).toBe('opus');

		selectableAgentIds = ['claude', 'codex'];
		refresh.resolve();
		await refresh.promise;
		await Promise.resolve();
		await Promise.resolve();

		expect(formState.agentId).toBe('claude');
		expect(formState.modelValue).toBe('opus');
		expect(formState.modelSelectionError).toBeNull();
	});

	it.each(['local', '22222222-2222-4222-8222-222222222222'])(
		'blocks cached models on %s until catalog revalidation succeeds',
		async (executorId) => {
			await formState.loadSettingsAndModels();
			formState.selectExecutor(executorId);
			formState.projectPath = '/valid/path';
			formState.validationStatus = 'valid';
			formState.firstMessage = 'Synthetic initial prompt';
			expect(formState.canSubmit).toBe(true);
			expect(formState.buildConfig()).not.toBeNull();

			mockModelCatalog.isValidated = false;
			mockModelCatalog.isRefreshing = true;
			expect(formState.resolvedModelSelection).not.toBeNull();
			expect(formState.modelSelectionPending).toBe(true);
			expect(formState.canSubmit).toBe(false);
			expect(formState.buildConfig()).toBeNull();

			mockModelCatalog.isRefreshing = false;
			mockModelCatalog.error = 'Failed to fetch model catalog: 503';
			expect(formState.modelSelectionPending).toBe(false);
			expect(formState.modelSelectionError).toBe(mockModelCatalog.error);
			expect(formState.canSubmit).toBe(false);
			expect(formState.buildConfig()).toBeNull();
			expect(formState.firstMessage).toBe('Synthetic initial prompt');

			mockModelCatalog.isValidated = true;
			mockModelCatalog.error = null;
			expect(formState.canSubmit).toBe(true);
			expect(formState.buildConfig()?.firstMessage).toBe('Synthetic initial prompt');
		},
	);

	it('applies eligible startup recents after background catalog discovery', async () => {
		const refresh = deferred<void>();
		selectableAgentIds = [];
		mockModelCatalog.refreshIfStale.mockReturnValueOnce(refresh.promise);
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'direct-openai-compatible',
						model: 'chat-model',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
					{
						agentId: 'codex',
						model: 'gpt-5.4',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();
		selectableAgentIds = ['claude', 'codex'];
		refresh.resolve();
		await refresh.promise;
		await Promise.resolve();

		expect(formState.agentId).toBe('codex');
		expect(formState.modelValue).toBe('gpt-5.4');
	});

	it('applies a discovered recent even when the prompt was typed first', async () => {
		const refresh = deferred<void>();
		selectableAgentIds = [];
		mockModelCatalog.refreshIfStale.mockReturnValueOnce(refresh.promise);
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'codex',
						model: 'gpt-5.4',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();
		formState.projectPath = '/valid/path';
		formState.validationStatus = 'valid';
		formState.firstMessage = 'Start this task';

		selectableAgentIds = ['claude', 'codex'];
		refresh.resolve();
		await refresh.promise;
		await Promise.resolve();
		await Promise.resolve();

		expect(formState.agentId).toBe('codex');
		expect(formState.modelValue).toBe('gpt-5.4');
		expect(formState.modelSelectionError).toBeNull();
	});

	it('adopts a live model after discovery when the empty default was stored', async () => {
		const refresh = deferred<void>();
		let catalogFresh = false;
		selectableAgentIds = ['opencode'];
		mockModelCatalog.getModels.mockImplementation(() =>
			catalogFresh ? [{ value: 'glm-5.1', label: 'GLM-5.1' }] : [],
		);
		mockModelCatalog.getDefaultModel.mockImplementation(() => '');
		mockModelCatalog.refreshIfStale.mockImplementationOnce(async () => {
			await refresh.promise;
			catalogFresh = true;
		});
		mockRemoteSettings.refreshLatest.mockResolvedValue(makeSnapshot({ recentAgentSettings: [] }));

		await formState.loadSettingsAndModels();
		expect(formState.modelValue).toBe('');
		expect(formState.modelSelectionPending).toBe(true);

		refresh.resolve();
		await refresh.promise;
		await Promise.resolve();
		await Promise.resolve();

		expect(formState.modelValue).toBe('glm-5.1');
		expect(formState.modelSelectionError).toBeNull();
	});

	it('blocks a preserved native selection when only an endpoint exposes the same model', async () => {
		const refresh = deferred<void>();
		let catalogFresh = false;
		selectableAgentIds = ['codex'];
		mockModelCatalog.getModels.mockImplementation((agentId: string) => {
			if (agentId !== 'codex') return modelsForAgent(agentId);
			return catalogFresh
				? [
						{
							value: 'live_openai:gpt-shared',
							label: 'Live: GPT Shared',
							rawModel: 'gpt-shared',
							apiProviderId: 'live-provider',
							endpointId: 'live_openai',
							protocol: 'openai-compatible',
						},
					]
				: [{ value: 'gpt-shared', label: 'GPT Shared' }];
		});
		mockModelCatalog.refreshIfStale.mockImplementationOnce(async () => {
			await refresh.promise;
			catalogFresh = true;
		});
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'codex',
						model: 'gpt-shared',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();
		expect(formState.modelValue).toBe('gpt-shared');

		refresh.resolve();
		await refresh.promise;
		await Promise.resolve();
		await Promise.resolve();

		expect(formState.modelValue).toBe('gpt-shared');
		expect(formState.modelSelectionTarget?.modelEndpointId).toBeNull();
		expect(formState.modelSelectionError).not.toBeNull();
		expect(formState.buildConfig()).toBeNull();
	});

	it('loads Direct Anthropic startup defaults from server settings', async () => {
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				paths: { recentProjectPaths: ['/workspace/project'] },
				recentAgentSettings: [
					{
						agentId: 'direct-anthropic-compatible',
						model: 'acme-sonnet',
						apiProviderId: 'acme',
						modelEndpointId: 'acme_anthropic',
						modelProtocol: 'anthropic-messages',
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();

		expect(formState.agentId).toBe('direct-anthropic-compatible');
		expect(formState.modelValue).toBe('acme_anthropic:acme-sonnet');
	});

	it('falls back when Direct Anthropic has no endpoint models', async () => {
		mockModelCatalog.getSelectableAgents.mockReturnValue(['claude', 'codex']);
		selectableAgentIds = ['claude', 'codex'];
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				paths: { recentProjectPaths: ['/workspace/project'] },
				recentAgentSettings: [
					{
						agentId: 'direct-anthropic-compatible',
						model: 'acme-sonnet',
						apiProviderId: 'acme',
						modelEndpointId: 'acme_anthropic',
						modelProtocol: 'anthropic-messages',
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();

		expect(formState.agentId).toBe('claude');
		expect(formState.modelValue).toBe('opus');
	});

	it('ignores selection of an unavailable agent', () => {
		selectableAgentIds = ['claude', 'codex'];

		formState.selectAgent('direct-openai-compatible');

		expect(formState.agentId).toBe('claude');
	});

	it('reconciles a direct selection to the first available recent', async () => {
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'direct-openai-compatible',
						model: 'glm-5.1',
						apiProviderId: 'zai',
						modelEndpointId: 'zai_openai',
						modelProtocol: 'openai-compatible',
					},
					{
						agentId: 'codex',
						model: 'gpt-5.4',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);
		await formState.loadSettingsAndModels();
		expect(formState.agentId).toBe('direct-openai-compatible');

		selectableAgentIds = ['claude', 'codex'];
		formState.reconcileAgentSelection();

		expect(formState.agentId).toBe('codex');
		expect(formState.modelValue).toBe('gpt-5.4');
	});

	it('preserves a user-touched selection when its agent becomes unavailable', async () => {
		const refresh = deferred<void>();
		mockModelCatalog.refreshIfStale.mockReturnValueOnce(refresh.promise);
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'direct-openai-compatible',
						model: 'glm-5.1',
						apiProviderId: 'zai',
						modelEndpointId: 'zai_openai',
						modelProtocol: 'openai-compatible',
					},
				],
			}),
		);
		await formState.loadSettingsAndModels();
		formState.setThinkingMode('low');

		selectableAgentIds = ['claude', 'codex'];
		formState.reconcileAgentSelection();

		expect(formState.agentId).toBe('direct-openai-compatible');
		expect(formState.modelSelectionTarget).toMatchObject({
			model: 'glm-5.1',
			apiProviderId: 'zai',
			modelEndpointId: 'zai_openai',
		});
		expect(formState.canSubmit).toBe(false);
		expect(formState.buildConfig()).toBeNull();

		refresh.resolve();
		await refresh.promise;
	});

	it('falls back when startup defaults reference a non-agent API provider id', async () => {
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				paths: { recentProjectPaths: ['/workspace/project'] },
				recentAgentSettings: [
					{
						agentId: 'zai' as any,
						model: 'glm-5.1',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);

		await formState.loadSettingsAndModels();

		expect(formState.agentId).toBe('claude');
		expect(formState.modelValue).toBe('opus');
	});

	it('normalizes invalid startup defaults from server settings', async () => {
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				paths: { recentProjectPaths: ['/workspace/project'] },
				executionDefaults: {
					global: {
						permissionMode: 'bogus' as any,
						thinkingMode: 'very-hard' as any,
					},
				},
			}),
		);

		await formState.loadSettingsAndModels();

		expect(formState.permissionMode).toBe('default');
		expect(formState.thinkingMode).toBe('none');
		expect(formState.agentSettings.ownerId).toBe('claude');
	});

	it('does not replace manually touched execution modes when changing agent', async () => {
		mockRemoteSettings.refreshLatest.mockResolvedValue(
			makeSnapshot({
				recentAgentSettings: [
					{
						agentId: 'codex',
						model: 'gpt-5.4',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
				executionDefaults: {
					byAgent: {
						claude: {
							permissionMode: 'acceptEdits',
							thinkingMode: 'none',
						},
						codex: {
							permissionMode: 'bypassPermissions',
							thinkingMode: 'medium',
						},
					},
				},
			}),
		);

		await formState.loadSettingsAndModels();
		formState.setPermissionMode('manualBypass');
		formState.setThinkingMode('medium');
		formState.selectAgent('claude');

		expect(formState.permissionMode).toBe('manualBypass');
		expect(formState.thinkingMode).toBe('medium');
	});

	it('debounces directory validation', async () => {
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: false });

		formState.projectPath = '/fake/path';
		formState.validatePath();
		expect(formState.validationStatus).toBe('checking');
		expect(chatsApi.validateStart).not.toHaveBeenCalled();

		vi.advanceTimersByTime(500);
		await vi.runAllTimersAsync();

		expect(chatsApi.validateStart).toHaveBeenCalledWith('/fake/path', { executorId: 'local' });
		expect(formState.validationStatus).toBe('valid');
	});

	it('maps outside-base-dir validation errors to a specific message', async () => {
		vi.mocked(chatsApi.validateStart).mockResolvedValue({
			valid: false,
			error: 'Path is outside the allowed base directory',
			errorCode: 'outside_base_dir',
		});

		formState.projectPath = '/outside';
		formState.validatePath();
		vi.advanceTimersByTime(500);
		await vi.runAllTimersAsync();

		expect(formState.validationStatus).toBe('invalid');
		expect(formState.validationError).toBe('Path is outside the allowed base directory.');
	});

	it('computes canSubmit correctly', () => {
		formState.settingsLoaded = true;
		formState.projectPath = '/valid/path';
		formState.validationStatus = 'valid';
		expect(formState.canSubmit).toBe(false);

		formState.firstMessage = 'Start this task';
		expect(formState.canSubmit).toBe(true);

		formState.validationStatus = 'invalid';
		expect(formState.canSubmit).toBe(false);
	});

	it('tracks prompt and attachment revisions for atomic prompt transforms', () => {
		const initialRevision = formState.contentRevision;
		formState.firstMessage = 'Draft';
		expect(formState.contentRevision).toBe(initialRevision + 1);

		const attachment = new File(['image'], 'draft.png', { type: 'image/png' });
		formState.addImages([attachment]);
		expect(formState.contentRevision).toBe(initialRevision + 2);

		formState.removeImage(0);
		expect(formState.contentRevision).toBe(initialRevision + 3);
	});

	it('rejects an agent that becomes unavailable before submission', () => {
		formState.selectAgent('direct-openai-compatible');
		formState.settingsLoaded = true;
		formState.projectPath = '/valid/path';
		formState.validationStatus = 'valid';
		formState.firstMessage = 'Start this task';

		selectableAgentIds = ['claude', 'codex'];

		expect(formState.canSubmit).toBe(false);
		expect(formState.buildConfig()).toBeNull();
		expect(formState.error).toBe('The selected agent is not available for new chats.');
	});

	it('rejects submission while startup defaults are still loading', () => {
		formState.projectPath = '/valid/path';
		formState.validationStatus = 'valid';
		formState.firstMessage = 'Start this task';

		expect(formState.buildConfig()).toBeNull();
		expect(formState.error).toBe('Chat defaults are still loading.');
	});

	it('validates and submits exact paths without accepting whitespace-only input', async () => {
		formState.settingsLoaded = true;
		formState.projectPath = '/workspace/project ';
		formState.firstMessage = 'Synthetic task';
		formState.agentId = 'codex';
		formState.selectModel('gpt-5.4');
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: true });
		formState.validatePath();
		await vi.advanceTimersByTimeAsync(300);
		expect(chatsApi.validateStart).toHaveBeenLastCalledWith('/workspace/project ', {
			executorId: 'local',
		});
		expect(formState.buildConfig()?.projectPath).toBe('/workspace/project ');
		formState.projectPath = '   ';
		expect(formState.nonblankPath).toBe('');
		expect(formState.buildConfig()).toBeNull();
	});

	it('builds config without persisting startup defaults through app settings', () => {
		formState.settingsLoaded = true;
		formState.projectPath = '/valid/path';
		formState.validationStatus = 'valid';
		formState.firstMessage = 'Start this task';
		formState.agentId = 'codex';
		formState.selectModel('gpt-5.4');
		formState.permissionMode = 'acceptEdits';
		formState.thinkingMode = 'medium';
		formState.agentSettingsById = {
			codex: { ownerId: 'codex', schemaVersion: 1, values: { effort: 'high' } },
		};

		const config = formState.buildConfig();

		expect(config).toMatchObject({
			agentId: 'codex',
			projectPath: '/valid/path',
			model: 'gpt-5.4',
			permissionMode: 'acceptEdits',
			thinkingMode: 'medium',
			agentSettings: {
				ownerId: 'codex',
				schemaVersion: 1,
				values: { effort: 'high' },
			},
		});
		expect(mockRemoteSettings.update).not.toHaveBeenCalled();
	});

	it('tracks pending pinned path persistence', async () => {
		const pending = deferred<RemoteSettingsSnapshot>();
		mockRemoteSettings.update.mockReturnValueOnce(pending.promise);
		formState.projectPath = '/workspace/repo';

		const togglePromise = formState.togglePinnedPath();

		expect(formState.isUpdatingPinnedPath).toBe(true);
		expect(formState.pinnedProjectPaths).toEqual(['/workspace/repo']);

		pending.resolve(
			makeSnapshot({
				paths: { pinnedProjectPaths: ['/workspace/repo'] },
			}),
		);
		await togglePromise;

		expect(formState.isUpdatingPinnedPath).toBe(false);
	});

	it('rolls back optimistic pinned path changes when persistence fails', async () => {
		const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
		mockRemoteSettings.update.mockRejectedValueOnce(new Error('settings write failed'));
		formState.projectPath = '/workspace/repo';

		try {
			await formState.togglePinnedPath();

			expect(formState.pinnedProjectPaths).toEqual([]);
			expect(formState.isUpdatingPinnedPath).toBe(false);
		} finally {
			warnSpy.mockRestore();
		}
	});
});

function createFormState(
	selectableAgentIds: readonly string[] = ['claude'],
	promptDraft?: NewChatPromptDraft,
) {
	return new NewChatFormState({
		modelCatalog: mockModelCatalog as any,
		remoteSettings: makeMockRemoteSettings() as any,
		get selectableAgentIds() {
			return selectableAgentIds;
		},
		promptDraft,
	});
}

describe('NewChatFormState preamble selection', () => {
	beforeEach(() => {
		vi.useFakeTimers();
		vi.mocked(chatsApi.validateStart).mockReset();
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(preamblesApi.preambleSelectionPreview).mockReset();
	});

	afterEach(() => vi.useRealTimers());

	const ID_A = '3502b645-222b-49d2-ac39-1c91f9fb1174';
	const ID_B = '80becfa6-c9c7-4b31-9190-fd23c0bedf9c';

	function previewResponse(ids: readonly string[], eligible: readonly string[] = ids) {
		return {
			success: true as const,
			canonicalProjectPath: '/canonical/repo',
			orderedPreambleIds: [...ids],
			projection: {
				catalogRevision: 2,
				eligiblePreambles: eligible.map((id) => ({ id, title: `Title ${id}` })),
				unavailable: [],
			},
		};
	}

	it('clears the preview immediately when the path becomes empty or invalid', async () => {
		const formState = createFormState();
		formState.projectPath = '/repo';
		formState.validationStatus = 'valid';
		formState.preambles.preview = previewResponse([ID_A]).projection;

		formState.projectPath = '  ';
		formState.validatePath();
		expect(formState.preambles.preview).toBeNull();
		expect(formState.preambles.previewCount).toBe(0);

		formState.projectPath = '/repo';
		formState.validationStatus = 'valid';
		formState.preambles.preview = previewResponse([ID_A]).projection;
		formState.validationStatus = 'invalid';
		formState.validatePath();
		expect(formState.preambles.preview).toBeNull();
	});

	it('adopts a preview only when path and choice still match, ignoring reordered responses', async () => {
		const preview = vi
			.fn()
			.mockImplementationOnce(async () => {
				await new Promise((resolve) => setTimeout(resolve, 40));
				return previewResponse([ID_A]);
			})
			.mockImplementationOnce(async () => previewResponse([ID_A, ID_B]));
		vi.mocked(preamblesApi.preambleSelectionPreview).mockImplementation(preview);
		const formState = createFormState();
		formState.projectPath = '/repo';
		formState.validationStatus = 'valid';

		const first = formState.validatePath();
		await vi.advanceTimersByTimeAsync(310);
		formState.projectPath = '/other';
		const second = formState.validatePath();
		await vi.advanceTimersByTimeAsync(500);
		void first;
		void second;

		expect(formState.preambles.preview?.eligiblePreambles.map((entry) => entry.id)).toEqual([
			ID_A,
			ID_B,
		]);
		expect(formState.preambles.canonicalProjectPath).toBe('/canonical/repo');
		expect(formState.preambles.previewCount).toBe(2);
	});

	it('drops an explicit-choice preview response that raced a reset to defaults', async () => {
		const preview = vi.fn(async () => {
			await new Promise((resolve) => setTimeout(resolve, 30));
			return previewResponse([ID_A]);
		});
		vi.mocked(preamblesApi.preambleSelectionPreview).mockImplementation(preview);
		const formState = createFormState();
		formState.projectPath = '/repo';
		formState.validationStatus = 'valid';
		formState.preambles.setExplicit([ID_A]);
		await vi.advanceTimersByTimeAsync(320);
		formState.preambles.resetToDefaults();
		await vi.advanceTimersByTimeAsync(200);
		expect(formState.preambles.choice.mode).toBe('defaults');
		expect(formState.preambles.orderedIds).toBeUndefined();
	});

	it('omits orderedPreambleIds in defaults mode and sends explicit lists exactly', () => {
		const formState = createFormState();
		formState.projectPath = '/repo';
		formState.validationStatus = 'valid';
		formState.settingsLoaded = true;
		formState.firstMessage = 'hello';
		formState.validationStatus = 'valid';
		expect(formState.buildConfig()?.orderedPreambleIds).toBeUndefined();

		formState.preambles.setExplicit([ID_B, ID_A]);
		expect(formState.buildConfig()?.orderedPreambleIds).toEqual([ID_B, ID_A]);
	});

	it('refreshes untouched defaults for agent and tag changes without refetching explicit IDs', async () => {
		vi.mocked(preamblesApi.preambleSelectionPreview).mockImplementation(async (request) => {
			const ids =
				request.orderedPreambleIds ??
				(request.agentId === 'codex' || request.tags.includes('backend') ? [ID_B] : [ID_A]);
			return previewResponse(ids);
		});
		const formState = createFormState(['claude', 'codex']);
		formState.projectPath = '/repo';
		formState.validationStatus = 'valid';

		await formState.preambles.refreshPreview();
		expect(formState.preambles.preview?.eligiblePreambles.map((entry) => entry.id)).toEqual([ID_A]);
		formState.selectAgent('codex');
		expect(formState.preambles.preview).toBeNull();
		expect(formState.preambles.previewLoading).toBe(true);
		await vi.waitFor(() => {
			expect(formState.preambles.preview?.eligiblePreambles.map((entry) => entry.id)).toEqual([
				ID_B,
			]);
		});
		expect(preamblesApi.preambleSelectionPreview).toHaveBeenLastCalledWith({
			projectPath: '/repo',
			agentId: 'codex',
			executorId: 'local',
			tags: [],
		});

		formState.preambles.setExplicit([ID_B, ID_A]);
		await vi.waitFor(() => {
			expect(formState.preambles.preview?.eligiblePreambles.map((entry) => entry.id)).toEqual([
				ID_B,
				ID_A,
			]);
		});
		const explicitPreviewCalls = vi.mocked(preamblesApi.preambleSelectionPreview).mock.calls.length;
		formState.selectAgent('claude');
		expect(formState.addTag('Backend')).toBe(true);
		await Promise.resolve();
		expect(preamblesApi.preambleSelectionPreview).toHaveBeenCalledTimes(explicitPreviewCalls);
		expect(formState.preambles.choice).toEqual({
			mode: 'explicit',
			orderedPreambleIds: [ID_B, ID_A],
		});
		expect(formState.preambles.preview?.eligiblePreambles.map((entry) => entry.id)).toEqual([
			ID_B,
			ID_A,
		]);
	});

	it('ignores a preview response from an older agent and tag context', async () => {
		const first = deferred<ReturnType<typeof previewResponse>>();
		vi.mocked(preamblesApi.preambleSelectionPreview)
			.mockReturnValueOnce(first.promise)
			.mockResolvedValueOnce(previewResponse([ID_B]));
		const formState = createFormState(['claude', 'codex']);
		formState.projectPath = '/repo';
		formState.validationStatus = 'valid';

		const initial = formState.preambles.refreshPreview();
		formState.selectAgent('codex');
		await vi.waitFor(() => {
			expect(formState.preambles.preview?.eligiblePreambles.map((entry) => entry.id)).toEqual([
				ID_B,
			]);
		});
		first.resolve(previewResponse([ID_A]));
		await initial;

		expect(formState.preambles.preview?.eligiblePreambles.map((entry) => entry.id)).toEqual([ID_B]);
	});

	it('loads automatic defaults for a picker draft without changing the explicit choice', async () => {
		vi.mocked(preamblesApi.preambleSelectionPreview).mockResolvedValue(previewResponse([ID_A]));
		const formState = createFormState();
		formState.projectPath = '/repo';
		formState.validationStatus = 'valid';
		formState.preambles.setExplicit([ID_B]);

		const automaticPreview = await formState.preambles.loadAutomaticPreview();

		expect(automaticPreview.orderedPreambleIds).toEqual([ID_A]);
		expect(formState.preambles.choice).toEqual({
			mode: 'explicit',
			orderedPreambleIds: [ID_B],
		});
		expect(preamblesApi.preambleSelectionPreview).toHaveBeenLastCalledWith({
			projectPath: '/repo',
			agentId: 'claude',
			executorId: 'local',
			tags: [],
		});
	});

	it('restores automatic defaults when the form reopens with the same valid path', async () => {
		vi.mocked(preamblesApi.preambleSelectionPreview).mockResolvedValue(previewResponse([ID_A]));
		const formState = createFormState();
		formState.projectPath = '/repo';
		formState.validationStatus = 'valid';

		await formState.preambles.refreshPreview();
		expect(formState.preambles.previewCount).toBe(1);

		formState.reseed('next message');
		expect(formState.preambles.choice).toEqual({ mode: 'defaults' });
		expect(formState.preambles.previewLoading).toBe(true);
		await vi.waitFor(() => expect(formState.preambles.previewCount).toBe(1));
		expect(preamblesApi.preambleSelectionPreview).toHaveBeenLastCalledWith({
			projectPath: '/repo',
			agentId: 'claude',
			executorId: 'local',
			tags: [],
		});
	});
});

describe('NewChatFormState prompt draft', () => {
	beforeEach(() => localStorage.clear());

	function image(name: string): File {
		return new File(['image'], name, { type: 'image/png' });
	}

	it('seeds the reopened form from the prompt and attachments retained by the closed one', () => {
		const drafts = new NewChatPromptDraftStore();
		const closed = createFormState(['claude'], new NewChatPromptDraft(drafts));
		closed.reseed('');
		closed.firstMessage = 'Unsent prompt';
		const kept = image('kept.png');
		closed.addImages([kept, image('removed.png')]);
		closed.removeImage(1);
		const oldUrl = closed.attachmentPreviewUrls.get(kept);
		closed.revokeAllImageUrls();

		const reopened = createFormState(['claude'], new NewChatPromptDraft(drafts));
		reopened.reseed('');

		expect(reopened.firstMessage).toBe('Unsent prompt');
		expect(reopened.attachedImages).toEqual([kept]);
		expect(reopened.attachmentPreviewUrls.get(kept)).toEqual(expect.any(String));
		expect(reopened.attachmentPreviewUrls.get(kept)).not.toBe(oldUrl);
		reopened.revokeAllImageUrls();
	});

	it('shows an explicit prefill instead of the retained draft', () => {
		const drafts = new NewChatPromptDraftStore();
		const closed = createFormState(['claude'], new NewChatPromptDraft(drafts));
		closed.reseed('');
		closed.firstMessage = 'Unsent prompt';
		closed.addImages([image('diagram.png')]);

		const prefilled = createFormState(['claude'], new NewChatPromptDraft(drafts));
		prefilled.reseed('Prefilled prompt');

		expect(prefilled.firstMessage).toBe('Prefilled prompt');
		expect(prefilled.attachedImages).toEqual([]);
	});

	it('leaves storage untouched for forms without a prompt draft', () => {
		const formState = createFormState();
		formState.reseed('');
		formState.firstMessage = 'Scheduled prompt';
		formState.dispose();

		expect(localStorage.length).toBe(0);
	});

	it('keeps a removed project card out of the list without clearing its target', async () => {
		const formState = createFormState();
		formState.projectPath = '/workspace/implicit';
		expect(formState.projectCardPath).toBeNull();
		formState.selectProjectPath('/workspace/selected');
		formState.dismissProjectCard('/workspace/other');
		expect(formState.projectCardPath).toBe('/workspace/selected');
		formState.dismissProjectCard('/workspace/selected');
		expect(formState.projectCardPath).toBeNull();
		expect(formState.selectedProjectPath).toBe('/workspace/selected');
		expect(formState.projectPath).toBe('/workspace/selected');
		vi.mocked(gitApi.getGitWorktrees).mockResolvedValue({ ...localScope, worktrees: [] });
		await formState.worktreePicker.open();
		formState.worktreePicker.select('/workspace/worktree');
		expect(formState.projectPath).toBe('/workspace/worktree');
		expect(formState.selectedProjectPath).toBe('/workspace/selected');
		expect(formState.projectCardPath).toBeNull();
		formState.selectProjectPath('/workspace/selected');
		expect(formState.projectCardPath).toBe('/workspace/selected');
		formState.reseed('');
		expect(formState.projectCardPath).toBeNull();
	});
});
