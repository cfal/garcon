import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { NewChatFormState } from '../new-chat-form-state.svelte';
import { NewChatScriptPermissionsState } from '../new-chat-script-permissions-state.svelte';
import { getExecutorScriptPolicy, getWorkspaceScriptPolicy } from '$lib/api/script-permissions';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import type { RemoteSettingsSnapshot } from '$shared/settings';
import { createExecutorStartupFixture, executorStartupSnapshot } from './executor-startup-fixture';
import type { NewChatStartupSeed } from '../new-chat-seed';

vi.mock('$lib/api/chats', () => ({ validateStart: vi.fn().mockResolvedValue({ valid: true, isGitRepo: false }) }));
vi.mock('$lib/api/chat-preambles', () => ({ preambleSelectionPreview: vi.fn() }));
vi.mock('$lib/api/script-permissions', () => ({
	getWorkspaceScriptPolicy: vi.fn(() => new Promise(() => {})),
	getExecutorScriptPolicy: vi.fn(() => new Promise(() => {})),
}));

describe('new chat executor initialization', () => {
	const forms: NewChatFormState[] = [];
	beforeEach(() => {
		localStorage.clear();
		vi.useFakeTimers();
	});
	afterEach(() => {
		for (const form of forms.splice(0)) form.dispose();
		vi.useRealTimers();
		vi.restoreAllMocks();
	});

	function fixture(scriptPermissions?: NewChatScriptPermissionsState) {
		const deps = createExecutorStartupFixture();
		const form: NewChatFormState = new NewChatFormState({
			...deps,
			scriptPermissions,
			get selectableAgentIds() {
				return deps.modelCatalog.forExecutor(form.executorId).getSelectableAgents();
			},
		});
		forms.push(form);
		return { ...deps, form };
	}

	it('does not start policy work for a late settings reply after disposal', async () => {
		vi.mocked(getWorkspaceScriptPolicy).mockClear();
		vi.mocked(getExecutorScriptPolicy).mockClear();
		const permissions = new NewChatScriptPermissionsState();
		const { form, remoteSettings } = fixture(permissions);
		const settings = Promise.withResolvers<RemoteSettingsSnapshot>();
		vi.spyOn(remoteSettings, 'refreshLatest').mockReturnValue(settings.promise);
		const loading = form.loadSettingsAndModels();
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(1);
		form.dispose();
		settings.resolve(executorStartupSnapshot());
		await loading;
		expect(getExecutorScriptPolicy).not.toHaveBeenCalled();
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(1);
	});

	it.each([false, true])('restores explicit startup before delayed defaults and catalog discovery (offline: %s)', async offline => {
		const { form, remoteCatalog, remoteSettings, executors } = fixture();
		const settings = Promise.withResolvers<RemoteSettingsSnapshot>();
		vi.spyOn(remoteSettings, 'refreshLatest').mockReturnValue(settings.promise);
		const discovery = Promise.withResolvers<void>();
		vi.mocked(remoteCatalog.refreshIfStale).mockReturnValue(discovery.promise);
		const models = remoteCatalog.agentModels;
		const metadata = remoteCatalog.agentMetadata;
		remoteCatalog.agentModels = {};
		remoteCatalog.agentMetadata = {};
		remoteCatalog.lastValidatedAt = null;
		if (offline) executors.applySnapshot([localExecutor, { ...remoteExecutor, availability: 'offline' }]);
		const seed: NewChatStartupSeed = {
			executorId: remoteExecutor.id, agentId: 'claude', projectPath: '/worker/seed',
			model: 'worker-edited', apiProviderId: null, modelEndpointId: null, modelProtocol: null,
			permissionMode: 'acceptEdits', thinkingMode: 'high', tags: ['review'],
			agentSettingsById: { claude: { ownerId: 'claude', schemaVersion: 1, values: {} } },
			preambleChoice: { mode: 'explicit', orderedPreambleIds: [] },
		};
		form.reseed('Scheduled prompt');
		form.restoreStartup(seed);
		const loading = form.loadSettingsAndModels();
		form.firstMessage = 'Edited scheduled prompt';
		form.projectPath = '/worker/edited';
		const snapshot = executorStartupSnapshot();
		snapshot.executionDefaults.global.agentSettingsById.claude = { ownerId: 'claude', schemaVersion: 1, values: { changed: true } };
		settings.resolve(snapshot);
		await loading;
		remoteCatalog.agentModels = models;
		remoteCatalog.agentMetadata = metadata;
		remoteCatalog.lastValidatedAt = Date.now();
		discovery.resolve();
		await discovery.promise;
		form.validateAllModelsAgainstLive();
		form.validationStatus = 'valid';
		expect(form.executorId).toBe(remoteExecutor.id);
		expect(form.agentId).toBe('claude');
		expect(form.modelValue).toBe('worker-edited');
		expect(form.projectPath).toBe('/worker/edited');
		expect(form.firstMessage).toBe('Edited scheduled prompt');
		expect(form.permissionMode).toBe('acceptEdits');
		expect(form.thinkingMode).toBe('high');
		expect(form.agentSettings).toEqual(seed.agentSettingsById.claude);
		expect(form.chatTags).toEqual(['review']);
		expect(form.preambles.creationFields).toEqual({ orderedPreambleIds: [] });
		expect(form.canSubmit).toBe(!offline);
		if (offline) expect(form.buildConfig()).toBeNull();
	});

	it.each(['permission', 'thinking'] as const)('blocks an unsupported restored %s mode instead of changing it on submit', async kind => {
		const { form } = fixture();
		await form.loadSettingsAndModels();
		form.restoreExecutionModes(kind === 'permission' ? 'plan' : 'default', kind === 'thinking' ? 'max' : 'none');
		form.validationStatus = 'valid';
		form.firstMessage = 'Synthetic prompt';
		expect(form.executionModeError).toContain('mode is unavailable');
		expect(form.canSubmit).toBe(false);
		expect(form.buildConfig()).toBeNull();
		if (kind === 'permission') form.setPermissionMode('default');
		else form.setThinkingMode('none');
		expect(form.executionModeError).toBeNull();
		expect(form.canSubmit).toBe(true);
		expect(form.buildConfig()).toMatchObject({ permissionMode: 'default', thinkingMode: 'none' });
	});

	it.each(['worker-edited', 'endpoint-b:worker-edited'])('accepts equivalent saved endpoint model identities: %s', async model => {
		const { form, remoteCatalog } = fixture();
		remoteCatalog.agentModels.claude.push({
			value: 'endpoint-b:worker-edited', label: 'Routed worker model', rawModel: 'worker-edited',
			apiProviderId: 'provider-b', endpointId: 'endpoint-b', protocol: 'openai-compatible',
		});
		const routing = { apiProviderId: 'provider-b', modelEndpointId: 'endpoint-b', modelProtocol: 'openai-compatible' as const };
		form.restoreStartup({
			model, ...routing, executorId: remoteExecutor.id, agentId: 'claude', projectPath: '/worker/seed',
			permissionMode: 'default', thinkingMode: 'none', agentSettingsById: {}, tags: [],
			preambleChoice: { mode: 'defaults' },
		});
		await form.loadSettingsAndModels();
		form.validationStatus = 'valid';
		form.firstMessage = 'Synthetic routed prompt';
		expect(form.modelSelectionTarget).toEqual({ model, ...routing });
		expect(form.modelSelectionError).toBeNull();
		expect(form.canSubmit).toBe(true);
		expect(form.buildConfig()).toMatchObject({ model: 'worker-edited', ...routing });
	});

	it.each([
		{ apiProviderId: 'provider-a', modelEndpointId: 'endpoint-b', modelProtocol: 'openai-compatible' },
		{ apiProviderId: 'provider-a', modelEndpointId: null, modelProtocol: null },
		{ apiProviderId: 'provider-b', modelEndpointId: 'endpoint-b', modelProtocol: 'anthropic-messages' },
	] as const)('blocks inconsistent restored routing without substituting the catalog selection: %j', async routing => {
		const { form, remoteCatalog } = fixture();
		const routedModel = {
			value: 'routed-worker-model', label: 'Routed worker model', rawModel: 'worker-edited',
			apiProviderId: 'provider-b', endpointId: 'endpoint-b', protocol: 'openai-compatible' as const,
		};
		remoteCatalog.agentModels.claude.push(routedModel);
		const selection = { model: 'worker-edited', ...routing };
		form.restoreStartup({
			...selection, executorId: remoteExecutor.id, agentId: 'claude', projectPath: '/worker/seed',
			permissionMode: 'default', thinkingMode: 'none', agentSettingsById: {}, tags: [],
			preambleChoice: { mode: 'defaults' },
		});
		await form.loadSettingsAndModels();
		form.validationStatus = 'valid';
		form.firstMessage = 'Synthetic routed prompt';
		expect(form.modelSelectionTarget).toEqual(selection);
		expect(form.canSubmit).toBe(false);
		expect(form.modelSelectionError).not.toBeNull();
		expect(form.buildConfig()).toBeNull();
		form.selectModel(routedModel.value);
		expect(form.canSubmit).toBe(true);
		expect(form.buildConfig()).toMatchObject({
			model: 'worker-edited', apiProviderId: 'provider-b',
			modelEndpointId: 'endpoint-b', modelProtocol: 'openai-compatible',
		});
	});

	it('restores the last executor before resolving its path, agent and model', async () => {
		const { form, modelCatalog, remoteCatalog } = fixture();
		await form.loadSettingsAndModels();
		expect(form.executorId).toBe(remoteExecutor.id);
		expect(form.projectPath).toBe('/worker/recent');
		expect(form.pinnedProjectPaths).toEqual(['/worker/pinned']);
		expect(form.agentId).toBe('codex');
		expect(form.modelValue).toBe('worker-saved');
		expect(modelCatalog.refreshIfStale).not.toHaveBeenCalled();
		expect(remoteCatalog.refreshIfStale).toHaveBeenCalled();
	});

	it('retains cached executor preferences when the fresh settings read fails', async () => {
		const { form, remoteSettings } = fixture();
		const failure = new Error('Settings unavailable');
		const warning = vi.spyOn(console, 'warn').mockImplementation(() => {});
		vi.mocked(remoteSettings.refreshLatest).mockRejectedValueOnce(failure);
		remoteSettings.error = failure.message;
		await form.loadSettingsAndModels();
		expect(form.settingsLoaded).toBe(true);
		expect(form.executorId).toBe(remoteExecutor.id);
		expect(form.projectPath).toBe('/worker/recent');
		expect(form.pinnedProjectPaths).toEqual(['/worker/pinned']);
		expect(form.agentId).toBe('codex');
		expect(form.modelValue).toBe('worker-saved');
		expect(remoteSettings.error).toBe(failure.message);
		expect(warning).toHaveBeenCalledWith('[NewChatFormState] Failed to load settings', failure);
	});

	it.each(['empty', 'local'] as const)('starts on Local with %s history', async kind => {
		const { form, remoteSettings } = fixture();
		const snapshot = executorStartupSnapshot();
		snapshot.recentAgentSettings = kind === 'empty' ? [] : snapshot.recentAgentSettings.slice(1);
		remoteSettings.applySnapshot(snapshot);
		await form.loadSettingsAndModels();
		expect(form.executorId).toBe('local');
		expect(form.projectPath).toBe('/local/recent');
	});

	it.each(['missing-model', 'missing-agent'] as const)('keeps the newest host despite its %s', async reason => {
		const { form, remoteCatalog } = fixture();
		if (reason === 'missing-agent') delete remoteCatalog.agentMetadata.codex;
		else remoteCatalog.agentModels.codex = [];
		await form.loadSettingsAndModels();
		expect(form.executorId).toBe(remoteExecutor.id);
		expect(form.projectPath).toBe('/worker/recent');
		expect(form.modelValue).not.toBe('local-saved');
	});

	it.each(['offline', 'disabled', 'missing'] as const)('preserves the remembered %s executor without permitting submission', async availability => {
		const { form, executors } = fixture();
		executors.applySnapshot(availability === 'missing' ? [localExecutor] : [localExecutor, {
			...remoteExecutor, enabled: availability !== 'disabled', availability: 'offline',
		}]);
		await form.loadSettingsAndModels();
		form.validationStatus = 'valid';
		form.firstMessage = 'Synthetic prompt';
		expect(form.executorId).toBe(remoteExecutor.id);
		expect(form.canSubmit).toBe(false);
		expect(form.buildConfig()).toBeNull();
	});

	it.each([
		['local', false], ['local', true], [remoteExecutor.id, false], [remoteExecutor.id, true],
	] as const)('preserves an explicit %s choice and edits while settings load (failed: %s)', async (executorId, failed) => {
		const { form, remoteSettings } = fixture();
		vi.spyOn(console, 'warn').mockImplementation(() => {});
		const settings = Promise.withResolvers<RemoteSettingsSnapshot>();
		vi.spyOn(remoteSettings, 'refreshLatest').mockReturnValue(settings.promise);
		const loading = form.loadSettingsAndModels();
		form.selectExecutor(executorId);
		form.projectPath = '/explicit/path';
		form.selectAgent('claude');
		form.selectModel(executorId === 'local' ? 'local-edited' : 'worker-edited');
		form.setThinkingMode('high');
		if (failed) settings.reject(new Error('Settings unavailable'));
		else settings.resolve(executorStartupSnapshot());
		await loading;
		expect(form.executorId).toBe(executorId);
		expect(form.projectPath).toBe('/explicit/path');
		expect(form.agentId).toBe('claude');
		expect(form.modelValue).toBe(executorId === 'local' ? 'local-edited' : 'worker-edited');
		expect(form.thinkingMode).toBe('high');
	});

	it('recognizes an explicit selection of the provisional Local host before loading', async () => {
		const { form } = fixture();
		form.selectExecutor('local');
		await form.loadSettingsAndModels();
		expect(form.executorId).toBe('local');
		expect(form.modelValue).toBe('local-saved');
	});

	it.each(['executor', 'model'] as const)('hydrates untouched execution defaults after an early %s choice', async choice => {
		const { form, remoteSettings } = fixture();
		const settings = Promise.withResolvers<RemoteSettingsSnapshot>();
		vi.spyOn(remoteSettings, 'refreshLatest').mockReturnValue(settings.promise);
		const loading = form.loadSettingsAndModels();
		if (choice === 'executor') form.selectExecutor(remoteExecutor.id);
		else form.selectModel('local-edited');
		const snapshot = executorStartupSnapshot();
		const saved = { ownerId: 'claude', schemaVersion: 1, values: { thinkingMode: 'auto' } };
		snapshot.executionDefaults.byAgent.claude = {
			permissionMode: 'acceptEdits', thinkingMode: 'high', agentSettingsById: { claude: saved },
		};
		settings.resolve(snapshot);
		await loading;
		expect(form.permissionMode).toBe('acceptEdits');
		expect(form.thinkingMode).toBe('high');
		expect(form.agentSettings).toEqual(saved);
	});

	it.each(['edited', 'restored'] as const)('preserves %s execution modes and agent settings during hydration', async kind => {
		const { form, remoteSettings } = fixture();
		const settings = Promise.withResolvers<RemoteSettingsSnapshot>();
		vi.spyOn(remoteSettings, 'refreshLatest').mockReturnValue(settings.promise);
		const loading = form.loadSettingsAndModels();
		form.setPermissionMode('acceptEdits');
		form.setThinkingMode('high');
		const explicit = { ownerId: 'claude', schemaVersion: 1, values: { thinkingMode: 'explicit' } };
		if (kind === 'restored') form.replaceAgentSettingsById({ claude: explicit });
		else form.setAgentSetting({ key: 'thinkingMode', label: 'Thinking', type: 'string' }, 'explicit');
		const snapshot = executorStartupSnapshot();
		snapshot.executionDefaults.global.agentSettingsById.claude = { ...explicit, values: { thinkingMode: 'workspace-default' } };
		settings.resolve(snapshot);
		await loading;
		expect(form.permissionMode).toBe('acceptEdits');
		expect(form.thinkingMode).toBe('high');
		expect(form.agentSettings).toEqual(explicit);
	});

	it.each(['permission', 'thinking'] as const)('hydrates the untouched mode when only %s was edited', async edited => {
		const { form, remoteSettings } = fixture();
		const snapshot = executorStartupSnapshot();
		snapshot.executionDefaults.byAgent.claude = { permissionMode: 'acceptEdits', thinkingMode: 'high' };
		remoteSettings.applySnapshot(snapshot);
		if (edited === 'permission') form.setPermissionMode('default');
		else form.setThinkingMode('none');
		await form.loadSettingsAndModels();
		expect(form.permissionMode).toBe(edited === 'permission' ? 'default' : 'acceptEdits');
		expect(form.thinkingMode).toBe(edited === 'thinking' ? 'none' : 'high');
	});

	it('does not move an entered Local directory to the remembered executor', async () => {
		const { form } = fixture();
		form.projectPath = '/local/explicit';
		await form.loadSettingsAndModels();
		expect(form.executorId).toBe('local');
		expect(form.projectPath).toBe('/local/explicit');
	});

	it.each(['permission', 'thinking'] as const)('applies the untouched mode default on agent switch after editing %s', async edited => {
		const { form, remoteSettings } = fixture();
		const snapshot = executorStartupSnapshot();
		snapshot.executionDefaults.byAgent.codex = { permissionMode: 'acceptEdits', thinkingMode: 'high' };
		remoteSettings.applySnapshot(snapshot);
		form.selectExecutor('local');
		await form.loadSettingsAndModels();
		if (edited === 'permission') form.setPermissionMode('default');
		else form.setThinkingMode('none');
		form.selectAgent('codex');
		expect(form.permissionMode).toBe(edited === 'permission' ? 'default' : 'acceptEdits');
		expect(form.thinkingMode).toBe(edited === 'thinking' ? 'none' : 'high');
	});

	it('restores a cold remote recent after discovery without borrowing Local models', async () => {
		const { form, remoteCatalog } = fixture();
		const discovery = Promise.withResolvers<void>();
		const savedModels = remoteCatalog.agentModels;
		const savedMetadata = remoteCatalog.agentMetadata;
		remoteCatalog.agentModels = {};
		remoteCatalog.agentMetadata = {};
		remoteCatalog.lastValidatedAt = null;
		vi.mocked(remoteCatalog.refreshIfStale).mockReturnValue(discovery.promise);
		await form.loadSettingsAndModels();
		expect(form.executorId).toBe(remoteExecutor.id);
		expect(form.modelSelectionPending).toBe(true);
		remoteCatalog.agentMetadata = savedMetadata;
		remoteCatalog.agentModels = savedModels;
		remoteCatalog.lastValidatedAt = Date.now();
		discovery.resolve();
		await discovery.promise;
		await vi.waitFor(() => expect(form.agentId).toBe('codex'));
		expect(form.modelValue).toBe('worker-saved');
	});

	it('ignores old discovery and new settings snapshots after an explicit host change', async () => {
		const { form, remoteCatalog, remoteSettings } = fixture();
		const discovery = Promise.withResolvers<void>();
		vi.mocked(remoteCatalog.refreshIfStale).mockReturnValue(discovery.promise);
		await form.loadSettingsAndModels();
		form.selectExecutor('local');
		form.selectModel('local-edited');
		form.projectPath = '/local/edited';
		remoteSettings.applySnapshot({ ...executorStartupSnapshot(), version: 2 });
		discovery.resolve();
		await discovery.promise;
		expect(form.executorId).toBe('local');
		expect(form.projectPath).toBe('/local/edited');
		expect(form.modelValue).toBe('local-edited');
	});

	it.each([false, true])('reconciles the remembered model after failed cold discovery (edited: %s)', async edited => {
		const { form, remoteCatalog } = fixture();
		const models = remoteCatalog.agentModels;
		const metadata = remoteCatalog.agentMetadata;
		remoteCatalog.agentModels = {};
		remoteCatalog.agentMetadata = {};
		remoteCatalog.lastValidatedAt = null;
		remoteCatalog.error = 'Executor unavailable';
		await form.loadSettingsAndModels();
		await Promise.resolve();
		expect(form.executorId).toBe(remoteExecutor.id);
		remoteCatalog.agentModels = models;
		remoteCatalog.agentMetadata = metadata;
		remoteCatalog.error = null;
		remoteCatalog.lastValidatedAt = Date.now();
		if (edited) {
			form.selectAgent('claude');
			form.selectModel('worker-edited');
		}
		form.validateAllModelsAgainstLive();
		expect(form.agentId).toBe(edited ? 'claude' : 'codex');
		expect(form.modelValue).toBe(edited ? 'worker-edited' : 'worker-saved');
	});
});
