import { describe, expect, it, vi } from 'vitest';
import { ScheduledPromptFormState } from '../scheduled-prompt-form-state.svelte';
import { localDateValue, localTimeValue } from '$lib/scheduling/local-schedule';
import {
	SCHEDULED_PROMPT_CHAT_ID_TOKEN,
	SCHEDULED_PROMPT_MAX_LENGTH,
	normalizeScheduledPromptDefinitionInput,
	type ScheduledPrompt,
} from '$shared/scheduled-prompts';
import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types';
import { ModelCatalogStore, type ModelOption } from '$lib/agents/model-catalog-store.svelte';
import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import { findModelForSelection } from '../../../../test/model-catalog';
import * as chatsApi from '$lib/api/chats';

interface CatalogOverrides {
	executionPolicy?: 'conversation' | 'literal' | null;
	getModels?(agentId: string): ModelOption[];
	getPermissionModes?: ModelCatalogStore['getPermissionModes'];
	getThinkingModes?: ModelCatalogStore['getThinkingModes'];
	refreshIfStale?(): Promise<void>;
	isValidated?: boolean;
	error?: string | null;
}

function createForm(
	existingIds = new Set(['123']),
	selectableAgentIds: () => readonly SessionAgentId[] = () => ['claude', 'codex'],
	catalogOverrides: CatalogOverrides = {},
): ScheduledPromptFormState {
	const sessions = {
		get byId() { return Object.fromEntries([...existingIds].map(id => [id, { agentId: 'claude', executorId: 'local' }])); },
		hasChat: (chatId: string) => existingIds.has(chatId),
		isDraft: () => false,
	};
	const getModels: (agentId: string) => ModelOption[] =
		catalogOverrides.getModels ?? (() => [{ value: 'gpt-5', label: 'GPT-5' }]);
	const getModelForSelection = (
		agentId: string,
		model: string,
		endpointId?: string | null,
	): ModelOption | null => findModelForSelection(getModels(agentId), model, endpointId);
	const modelCatalog = new ModelCatalogStore();
	vi.spyOn(modelCatalog, 'isValidated', 'get').mockImplementation(() => catalogOverrides.isValidated ?? true);
	vi.spyOn(modelCatalog, 'error', 'get').mockImplementation(() => catalogOverrides.error ?? null);
	Object.assign(modelCatalog, {
		getAgent: (id: string) => catalogOverrides.executionPolicy === null ? null : ({
			selectionLabel: 'Model', inputFormatByModel: {},
			id, label: id, executionPolicy: catalogOverrides.executionPolicy ?? 'conversation', defaultModel: 'gpt-5',
			supportsCompact: false, supportsFork: false, supportsForkAtMessage: false,
			supportsForkWhileRunning: false, supportsUpdateProjectPath: false, supportsSteering: false, supportsSingleQuery: true,
			supportsImages: false, fileAttachmentMimeTypes: [], acceptsApiProviderEndpoints: false,
			supportedProtocols: [], authLoginSupported: false, supportedPermissionModes: ['default'],
			supportedThinkingModes: ['none'], settings: [], defaultSettings: { ownerId: id, schemaVersion: 1, values: {} },
		}),
		forExecutor: () => modelCatalog,
		refreshIfStale: catalogOverrides.refreshIfStale ?? vi.fn(async () => {}),
		getSelectableAgents: () => [...selectableAgentIds()],
		getModels,
		getDefaultModel: () => 'gpt-5',
		getPermissionModes: catalogOverrides.getPermissionModes ?? (() => ['default', 'acceptEdits']),
		getThinkingModes: catalogOverrides.getThinkingModes ?? (() => ['none', 'high']),
		getAgentSettingsDescriptors: () => [],
		getDefaultAgentSettings: (agentId: string) => ({
			ownerId: agentId,
			schemaVersion: 1,
			values: {},
		}),
		getModelForSelection,
	} satisfies Partial<ModelCatalogStore>);
	const form = new ScheduledPromptFormState(modelCatalog, new RemoteSettingsStore(), sessions, {
		get selectableAgentIds() {
			return selectableAgentIds();
		},
	});
	form.startup.loadSettingsAndModels = vi.fn().mockResolvedValue(undefined);
	return form;
}

it('seeds create mode with the originating chat before startup completes', async () => {
	const form = createForm();
	const loading = Promise.withResolvers<void>();
	vi.mocked(form.startup.loadSettingsAndModels).mockReturnValue(loading.promise);
	const initialized = form.initialize(null, '123');
	expect(form.targetType).toBe('existing-chat');
	expect(form.existingChatId).toBe('123');
	expect(form.prompt).toBe('');
	loading.resolve();
	await initialized;
	form.prompt = 'Synthetic task';
	form.date = '2099-01-01';
	expect(form.buildDefinition()?.target).toEqual({
		type: 'existing-chat', chatId: '123', busyBehavior: 'queue',
	});
});

function existingPrompt(schedule: ScheduledPrompt['schedule']): ScheduledPrompt {
	return {
		id: 'prompt-a', enabled: true,
		schedule,
		target: { type: 'existing-chat', chatId: '123', busyBehavior: 'queue' },
		prompt: 'Continue the work',
		createdAt: '2029-01-01T00:00:00.000Z',
		updatedAt: '2029-01-01T00:00:00.000Z',
	};
}

it('blocks saving while a snippet expansion is pending', async () => {
	const form = createForm();
	await form.initialize(existingPrompt({ type: 'once', nextRunAt: '2030-01-02T09:00:00.000Z' }));
	expect(form.canSaveAt()).toBe(true);
	form.promptTransformPending = true;
	expect(form.canSaveAt()).toBe(false);
	form.promptTransformPending = false;
	expect(form.canSaveAt()).toBe(true);
});

it('expires one-off admission and its preview at the same clock boundary', async () => {
	const form = createForm();
	await form.initialize(existingPrompt({ type: 'once', nextRunAt: '2030-01-01T09:00:00.000Z' }));
	const before = new Date('2030-01-01T08:59:30.000Z');
	const after = new Date('2030-01-01T09:00:30.000Z');

	expect(form.canSaveAt(before)).toBe(true);
	expect(form.schedulePreview(3, before).upcomingRuns).toEqual(['2030-01-01T09:00:00.000Z']);
	expect(form.canSaveAt(after)).toBe(false);
	expect(form.schedulePreview(3, after)).toMatchObject({ issue: 'past', upcomingRuns: [] });
	expect(form.buildDefinition(after)).toBeNull();
});

it('advances a recurring preview and stops admission once the final occurrence expires', async () => {
	const form = createForm();
	await form.initialize(existingPrompt({
		type: 'recurring',
		nextRunAt: '2030-01-01T09:00:00.000Z',
		intervalMinutes: 60,
		endAt: '2030-01-01T10:00:00.000Z',
	}));
	const beforeEnd = new Date('2030-01-01T09:00:30.000Z');
	const afterEnd = new Date('2030-01-01T10:00:30.000Z');

	expect(form.canSaveAt(beforeEnd)).toBe(true);
	expect(form.schedulePreview(3, beforeEnd).upcomingRuns).toEqual(['2030-01-01T10:00:00.000Z']);
	expect(form.canSaveAt(afterEnd)).toBe(false);
	expect(form.schedulePreview(3, afterEnd)).toMatchObject({ issue: 'end-before-start', upcomingRuns: [] });
	expect(form.buildDefinition(afterEnd)).toBeNull();
});

function newChatPrompt(
	target: Omit<Extract<ScheduledPrompt['target'], { type: 'new-chat' }>, 'preambleChoice'> &
		Partial<Pick<Extract<ScheduledPrompt['target'], { type: 'new-chat' }>, 'preambleChoice'>>,
): ScheduledPrompt {
	return {
		id: 'prompt-new-chat', enabled: true,
		schedule: { type: 'once', nextRunAt: '2030-01-02T09:00:00.000Z' },
		target: { preambleChoice: { mode: 'defaults' }, ...target },
		prompt: 'Continue the work',
		createdAt: '2029-01-01T00:00:00.000Z',
		updatedAt: '2029-01-01T00:00:00.000Z',
	};
}

describe('ScheduledPromptFormState', () => {
	it.each(['checking', 'valid'] as const)('preserves %s path validation when saved startup settings finish loading', async (status) => {
		vi.useFakeTimers();
		const form = createForm();
		const loading = Promise.withResolvers<void>();
		vi.mocked(form.startup.loadSettingsAndModels).mockReturnValue(loading.promise);
		vi.spyOn(form.startup.preambles, 'refreshPreview').mockResolvedValue();
		const validation = Promise.withResolvers<chatsApi.ValidateStartResponse>();
		const validate = vi.spyOn(chatsApi, 'validateStart').mockReturnValue(validation.promise);
		try {
			const initializing = form.initialize(newChatPrompt({
				type: 'new-chat', agentId: 'codex', projectPath: '/local/saved', model: 'gpt-5',
				apiProviderId: null, modelEndpointId: null, modelProtocol: null,
				permissionMode: 'default', thinkingMode: 'none', agentSettingsById: {}, tags: [],
			}));
			form.startup.selectProjectPath('/local/selected');
			if (status === 'valid') validation.resolve({ valid: true });
			await vi.advanceTimersByTimeAsync(0);
			expect(form.startup.validationStatus).toBe(status);
			loading.resolve();
			await initializing;
			expect(form.startup.validationStatus).toBe(status);
			await vi.advanceTimersByTimeAsync(300);
			expect(validate).toHaveBeenCalledExactlyOnceWith('/local/selected', { executorId: 'local', signal: expect.any(AbortSignal) });
			validation.resolve({ valid: true });
			await vi.advanceTimersByTimeAsync(0);
			expect(form.startup.validationStatus).toBe('valid');
		} finally {
			form.dispose();
			vi.restoreAllMocks();
			vi.useRealTimers();
		}
	});

	it('restores names and custom titles while omitting disabled or hidden drafts', async () => {
		const form = createForm();
		form.startup.validateChangedPath = vi.fn();
		const prompt = newChatPrompt({
			type: 'new-chat', agentId: 'codex', projectPath: '/workspace/project', model: 'gpt-5',
			apiProviderId: null, modelEndpointId: null, modelProtocol: null,
			permissionMode: 'default', thinkingMode: 'none', agentSettingsById: {}, tags: [],
			chatTitleTemplate: 'Review {{current_date}} {{current_date_local}}',
		});
		prompt.name = 'Private {{current_date}} label';
		await form.initialize(prompt);
		form.startup.settingsLoaded = true;
		form.startup.validationStatus = 'valid';
		const now = new Date('2029-12-01T00:00:00.000Z');
		expect(form.taskName).toBe(prompt.name);
		expect(form.customTitleEnabled).toBe(true);
		expect(form.buildDefinition(now)).toMatchObject({ name: prompt.name, prompt: prompt.prompt,
			target: { chatTitleTemplate: 'Review {{current_date}} {{current_date_local}}' } });
		form.customTitleTemplate = '';
		expect(form.canSaveAt(now)).toBe(false);
		expect(form.buildDefinition(now)).toBeNull();
		form.customTitleEnabled = false;
		expect(form.canSaveAt(now)).toBe(true);
		expect(form.buildDefinition(now)?.target).not.toHaveProperty('chatTitleTemplate');
		form.customTitleEnabled = true;
		form.targetType = 'existing-chat';
		form.existingChatId = '123';
		expect(form.canSaveAt(now)).toBe(true);
		expect(form.buildDefinition(now)).toMatchObject({ name: prompt.name, target: { type: 'existing-chat' } });
		expect(form.buildDefinition(now)?.target).not.toHaveProperty('chatTitleTemplate');
		form.targetType = 'new-chat';
		expect(form.canSaveAt(now)).toBe(false);
		form.customTitleTemplate = '  Valid {{chat_id}} title  ';
		expect(form.buildDefinition(now)?.target).toMatchObject({ chatTitleTemplate: 'Valid {{chat_id}} title' });
		form.taskName = 'a'.repeat(121);
		expect(form.canSaveAt(now)).toBe(false);
		expect(form.buildDefinition(now)).toBeNull();
		form.taskName = '   ';
		expect(form.canSaveAt(now)).toBe(true);
		expect(form.buildDefinition(now)).not.toHaveProperty('name');
	});

	it('hydrates and validates static task names on existing-chat schedules', async () => {
		const form = createForm();
		const prompt = existingPrompt({ type: 'once', nextRunAt: '2030-01-02T09:00:00.000Z' });
		prompt.name = 'Daily review';
		await form.initialize(prompt);
		expect(form.taskName).toBe(prompt.name);
		form.taskName = ' Changed name ';
		expect(form.buildDefinition()?.name).toBe('Changed name');
		form.taskName = 'two\nlines';
		expect(form.canSaveAt()).toBe(false);
		expect(form.buildDefinition()).toBeNull();
	});
	it('does not restore the old scheduled target over edits made during catalog discovery', async () => {
		const discovery = Promise.withResolvers<void>();
		const form = createForm(undefined, undefined, {
			refreshIfStale: () => discovery.promise,
			getModels: () => [
				{ value: 'gpt-5', label: 'Saved remote model' },
				{ value: 'local-model', label: 'Local model' },
			],
		});
		form.startup.validateChangedPath = vi.fn();
		const initializing = form.initialize(newChatPrompt({
			type: 'new-chat', executorId: '22222222-2222-4222-8222-222222222222',
			agentId: 'codex', projectPath: '/remote/project', model: 'gpt-5',
			apiProviderId: null, modelEndpointId: null, modelProtocol: null,
			permissionMode: 'acceptEdits', thinkingMode: 'high', agentSettingsById: {}, tags: [],
		}));
		await vi.waitFor(() => expect(form.startup.executorId).not.toBe('local'));
		form.startup.selectExecutor('local');
		form.startup.projectPath = '/local/explicit-edit';
		form.startup.selectModel('local-model');
		form.startup.setPermissionMode('default');
		form.startup.setThinkingMode('none');
		form.startup.chatTags = ['edited'];
		discovery.resolve();
		await initializing;
		form.startup.settingsLoaded = true;
		form.startup.validationStatus = 'valid';
		expect(form.buildDefinition(new Date('2029-12-01T00:00:00Z'))?.target).toMatchObject({
			projectPath: '/local/explicit-edit', model: 'local-model',
			permissionMode: 'default', thinkingMode: 'none', tags: ['edited'],
		});
		expect(form.startup.executorId).toBe('local');
		form.dispose();
	});

	it('restores saved execution modes before a cold executor catalog arrives', async () => {
		const discovery = Promise.withResolvers<void>();
		let loaded = false;
		const form = createForm(undefined, undefined, {
			refreshIfStale: () => discovery.promise,
			get isValidated() { return loaded; },
			getModels: () => loaded ? [{ value: 'gpt-5', label: 'Saved model' }] : [],
			getPermissionModes: () => loaded ? ['default', 'acceptEdits'] : [],
			getThinkingModes: () => loaded ? ['none', 'high'] : [],
		});
		form.startup.validateChangedPath = vi.fn();
		await form.initialize(newChatPrompt({
			type: 'new-chat', executorId: '22222222-2222-4222-8222-222222222222',
			agentId: 'codex', projectPath: '/remote/project', model: 'gpt-5',
			apiProviderId: null, modelEndpointId: null, modelProtocol: null,
			permissionMode: 'acceptEdits', thinkingMode: 'high', agentSettingsById: {}, tags: [],
		}));
		form.startup.settingsLoaded = true;
		form.startup.validationStatus = 'valid';
		expect(form.startup.permissionMode).toBe('acceptEdits');
		expect(form.startup.thinkingMode).toBe('high');
		expect(form.canSaveAt()).toBe(false);
		loaded = true;
		discovery.resolve();
		await discovery.promise;
		expect(form.buildDefinition(new Date('2029-12-01T00:00:00Z'))?.target).toMatchObject({
			permissionMode: 'acceptEdits', thinkingMode: 'high', model: 'gpt-5',
		});
		form.dispose();
	});

	it.each(['local', '22222222-2222-4222-8222-222222222222'])('requires a validated catalog for a cached %s new-chat target', (executorId) => {
		const catalog: CatalogOverrides = { isValidated: true };
		const form = createForm(undefined, undefined, catalog);
		form.startup.executorId = executorId;
		form.startup.settingsLoaded = true;
		form.startup.validationStatus = 'valid';
		form.startup.agentId = 'codex';
		form.startup.projectPath = '/workspace/project';
		form.startup.selectedModelsByAgent = { codex: 'gpt-5' };
		form.date = '2030-01-02';
		form.time = '09:00';
		form.prompt = 'Synthetic scheduled prompt';
		const now = new Date('2030-01-01T00:00:00.000Z');
		expect(form.canSaveAt()).toBe(true);
		expect(form.buildDefinition(now)).not.toBeNull();

		catalog.isValidated = false;
		expect(form.startup.resolvedModelSelection).not.toBeNull();
		expect(form.startup.modelSelectionPending).toBe(true);
		expect(form.canSaveAt()).toBe(false);
		expect(form.buildDefinition(now)).toBeNull();

		catalog.error = 'Failed to fetch model catalog: 503';
		expect(form.startup.modelSelectionError).toBe(catalog.error);
		expect(form.canSaveAt()).toBe(false);
		expect(form.buildDefinition(now)).toBeNull();

		catalog.isValidated = true;
		catalog.error = null;
		expect(form.canSaveAt()).toBe(true);
		expect(form.buildDefinition(now)?.prompt).toBe('Synthetic scheduled prompt');
	});

	it('builds new schedules with execution-time preamble defaults and exact project paths', () => {
		const form = createForm();
		form.targetType = 'new-chat';
		form.startup.settingsLoaded = true;
		form.startup.validationStatus = 'valid';
		form.startup.agentId = 'codex';
		form.startup.projectPath = '/workspace/project ';
		form.startup.selectedModelsByAgent = { codex: 'gpt-5' };
		form.date = '2030-01-02';
		form.time = '09:00';
		form.prompt = 'Review the project';

		const definition = form.buildDefinition(new Date('2030-01-01T00:00:00.000Z'));

		expect(definition?.target).toMatchObject({
			type: 'new-chat',
			projectPath: '/workspace/project ',
			preambleChoice: { mode: 'defaults' },
		});
		expect(normalizeScheduledPromptDefinitionInput(definition)?.target).toMatchObject({ projectPath: '/workspace/project ' });
	});
	it('rejects ineligible agents for new-chat targets', () => {
		let selectableAgentIds: readonly SessionAgentId[] = ['claude', 'codex'];
		const form = createForm(new Set(['123']), () => selectableAgentIds);
		form.targetType = 'new-chat';
		form.startup.settingsLoaded = true;
		form.startup.validationStatus = 'valid';
		form.startup.agentId = 'direct-openai-compatible';
		form.startup.selectedModelsByAgent = {
			'direct-openai-compatible': 'gpt-5',
		};

		expect(form.targetValid).toBe(false);

		selectableAgentIds = ['claude', 'codex', 'direct-openai-compatible'];
		expect(form.targetValid).toBe(true);
	});

	it('uses one validation gate for missing chats and slash commands', () => {
		const existingIds = new Set<string>();
		const form = createForm(existingIds);
		const tomorrow = new Date();
		tomorrow.setDate(tomorrow.getDate() + 1);
		form.date = localDateValue(tomorrow);
		form.time = localTimeValue(tomorrow);
		form.targetType = 'existing-chat';
		form.existingChatId = '123';
		form.prompt = 'Continue the work';

		expect(form.canSaveAt()).toBe(false);
		existingIds.add('123');
		expect(form.canSaveAt()).toBe(true);
		form.prompt = '/compact first';
		expect(form.canSaveAt()).toBe(false);
	});

	it('normalizes mixed scheduled prompt line endings without locking the editor', async () => {
		const form = createForm();
		await form.initialize({
			...existingPrompt({ type: 'once', nextRunAt: '2099-01-02T09:00:00.000Z' }),
			prompt: 'First\r\nSecond\nThird\r',
		});
		expect(form.prompt).toBe('First\nSecond\nThird\n');
		expect(form.hasChanges).toBe(false);
		expect(form.buffer.readOnly).toBe(false);
	});

	it('preserves literal scheduled source including slash prefixes and template-looking text', async () => {
		const form = createForm(undefined, undefined, { executionPolicy: 'literal' });
		await form.initialize(existingPrompt({ type: 'once', nextRunAt: '2099-01-02T09:00:00.000Z' }));
		const source = '/markdown printf "{{chat_id}}"  \n';
		form.prompt = source;
		expect(form.canSaveAt()).toBe(true);
		expect(form.buildDefinition()?.prompt).toBe(source);
	});

	it('preserves unknown-policy existing schedules without allowing unknown new-chat selection', async () => {
		const form = createForm(undefined, undefined, { executionPolicy: null });
		await form.initialize(existingPrompt({ type: 'once', nextRunAt: '2099-01-02T09:00:00.000Z' }));
		form.prompt = '  /usr/bin/printf "{{chat_id}}"  \n';
		expect(form.executionPolicy).toBeNull();
		expect(form.canSaveAt()).toBe(true);
		expect(form.buildDefinition()?.prompt).toBe(form.prompt);
		form.targetType = 'new-chat';
		expect(form.canSaveAt()).toBe(false);
	});

	it.each(['conversation', 'literal'] as const)('validates the saved rather than discarded whitespace for %s prompts', async (executionPolicy) => {
		const form = createForm(undefined, undefined, { executionPolicy });
		await form.initialize(existingPrompt({ type: 'once', nextRunAt: '2099-01-02T09:00:00.000Z' }));
		form.prompt = ' '.repeat(SCHEDULED_PROMPT_MAX_LENGTH) + 'printf result\n';
		expect(form.canSaveAt()).toBe(executionPolicy === 'conversation');
		if (executionPolicy === 'conversation') expect(form.buildDefinition()?.prompt).toBe('printf result');
	});

	it('validates the prompt length after chat ID substitution', () => {
		const form = createForm();
		const tomorrow = new Date();
		tomorrow.setDate(tomorrow.getDate() + 1);
		form.date = localDateValue(tomorrow);
		form.time = localTimeValue(tomorrow);
		form.targetType = 'existing-chat';
		form.existingChatId = '123';
		form.prompt = `${'x'.repeat(
			SCHEDULED_PROMPT_MAX_LENGTH - SCHEDULED_PROMPT_CHAT_ID_TOKEN.length,
		)}${SCHEDULED_PROMPT_CHAT_ID_TOKEN}`;

		expect(form.prompt).toHaveLength(SCHEDULED_PROMPT_MAX_LENGTH);
		expect(form.promptError).toBe('The prompt is too long after variables are inserted.');
		expect(form.canSaveAt()).toBe(false);

		form.prompt = `${'x'.repeat(SCHEDULED_PROMPT_MAX_LENGTH - 16)}${SCHEDULED_PROMPT_CHAT_ID_TOKEN}`;
		expect(form.promptError).toBeNull();
		expect(form.canSaveAt()).toBe(true);
	});

	it.each(['conversation', 'literal'] as const)('validates template expansion on the normalized %s source', async (executionPolicy) => {
		const form = createForm(undefined, undefined, { executionPolicy });
		await form.initialize(existingPrompt({ type: 'once', nextRunAt: '2099-01-02T09:00:00.000Z' }));
		form.prompt = ' '.repeat(100) + 'x'.repeat(SCHEDULED_PROMPT_MAX_LENGTH - 100 - '{{chat_id}} '.length) + '{{chat_id}} ';
		expect(form.canSaveAt()).toBe(executionPolicy === 'conversation');
		if (executionPolicy === 'conversation') expect(form.buildDefinition()?.prompt).toBe(form.prompt.trim());
	});

	it('starts a recurring schedule at the visible date and time of a converted one-off prompt', async () => {
		const form = createForm();
		const original = new Date(2030, 0, 20, 9, 0, 0, 0);
		await form.initialize(existingPrompt({ type: 'once', nextRunAt: original.toISOString() }));
		form.scheduleType = 'recurring';
		const now = new Date(2030, 0, 1, 8, 0, 0, 0);

		const definition = form.buildDefinition(now);

		expect(definition?.schedule.type).toBe('recurring');
		if (definition?.schedule.type !== 'recurring') throw new Error('Expected recurring schedule');
		expect(definition.schedule.firstRunAtUtc).toBe(original.toISOString());
	});

	it('starts a new recurring schedule on the chosen date instead of the next matching time', () => {
		const form = createForm();
		form.scheduleType = 'recurring';
		form.targetType = 'existing-chat';
		form.existingChatId = '123';
		form.prompt = 'Continue the work';
		form.setIntervalMinutes(60);
		form.date = '2030-01-05';
		form.time = '14:30';
		const now = new Date(2030, 0, 1, 8, 0, 0, 0);

		expect(form.buildDefinition(now)?.schedule).toEqual({
			type: 'recurring',
			intervalMinutes: 60,
			firstRunAtUtc: new Date(2030, 0, 5, 14, 30, 0, 0).toISOString(),
			endAtUtc: null,
		});
	});

	it('advances an untouched recurring anchor that passed while the form was open', async () => {
		const form = createForm();
		const nextRunAt = new Date(2030, 0, 1, 9, 0, 0, 0).toISOString();
		await form.initialize(
			existingPrompt({ type: 'recurring', intervalMinutes: 90, nextRunAt, endAt: null }),
		);

		const definition = form.buildDefinition(new Date(2030, 0, 1, 10, 0, 30, 0));

		expect(definition?.schedule).toMatchObject({
			type: 'recurring',
			firstRunAtUtc: new Date(2030, 0, 1, 10, 30, 0, 0).toISOString(),
		});
	});

	it('previews upcoming runs and names why a schedule cannot be saved', () => {
		const form = createForm();
		const now = new Date(2030, 0, 1, 8, 0, 0, 0);
		expect(form.schedulePreview(3, now)).toEqual({
			issue: 'incomplete',
			field: 'date',
			upcomingRuns: [],
			endAt: null,
		});

		form.date = '2030-01-01';
		form.time = '07:00';
		expect(form.scheduleIssue(now)).toBe('past');

		form.time = '09:00';
		expect(form.schedulePreview(3, now)).toEqual({
			issue: null,
			upcomingRuns: [new Date(2030, 0, 1, 9, 0, 0, 0).toISOString()],
			endAt: null,
		});

		form.scheduleType = 'recurring';
		form.setIntervalMinutes(60);
		form.recurrenceEnd = 'until';
		form.endDate = '2030-01-01';
		form.time = '10:00';
		expect(form.schedulePreview(3, now)).toEqual({
			issue: null,
			upcomingRuns: [new Date(2030, 0, 1, 10, 0, 0, 0).toISOString()],
			endAt: new Date(2030, 0, 1, 10, 0, 0, 0).toISOString(),
		});

		form.recurrenceEnd = 'forever';
		expect(form.schedulePreview(3, now).upcomingRuns).toEqual([
			new Date(2030, 0, 1, 10, 0, 0, 0).toISOString(),
			new Date(2030, 0, 1, 11, 0, 0, 0).toISOString(),
			new Date(2030, 0, 1, 12, 0, 0, 0).toISOString(),
		]);

		form.recurrenceEnd = 'until';
		form.endDate = '2029-12-31';
		expect(form.scheduleIssue(now)).toBe('end-before-start');

		form.intervalAmount = 0;
		expect(form.scheduleIssue(now)).toBe('interval');
	});

	it.each([
		[15, 'minutes', 15],
		[60, 'hours', 1],
		[1440, 'days', 1],
		[10080, 'weeks', 1],
	] as const)('expresses a %i-minute interval in its largest whole unit', (intervalMinutes, unit, amount) => {
		const form = createForm();
		form.setIntervalMinutes(intervalMinutes);

		expect(form.intervalUnit).toBe(unit);
		expect(form.intervalAmount).toBe(amount);
		expect(form.intervalMinutes).toBe(intervalMinutes);
	});

	it('builds minute, hourly and daily intervals through one minute contract', () => {
		const form = createForm();
		form.scheduleType = 'recurring';
		form.targetType = 'existing-chat';
		form.existingChatId = '123';
		form.prompt = 'Continue the work';
		form.intervalUnit = 'hours';
		form.intervalAmount = 6;
		form.date = '2030-01-01';
		form.time = '09:00';
		const now = new Date(2030, 0, 1, 8, 0, 0, 0);

		const hourly = form.buildDefinition(now);
		expect(hourly?.schedule).toMatchObject({ type: 'recurring', intervalMinutes: 360 });

		form.intervalUnit = 'days';
		form.intervalAmount = 2;
		const daily = form.buildDefinition(now);
		expect(daily?.schedule).toMatchObject({ type: 'recurring', intervalMinutes: 2880 });

		form.intervalAmount = 3_651;
		expect(form.buildDefinition(now)).toBeNull();

		form.intervalAmount = 1.5;
		expect(form.buildDefinition(now)).toBeNull();

		form.intervalUnit = 'minutes';
		for (const intervalMinutes of [1, 5, 90, 3650 * 1440]) {
			form.intervalAmount = intervalMinutes;
			expect(form.buildDefinition(now)?.schedule).toMatchObject({ intervalMinutes });
		}
		for (const invalid of [0, 1.5, 3650 * 1440 + 1]) {
			form.intervalAmount = invalid;
			expect(form.buildDefinition(now)).toBeNull();
		}
	});

	it('hydrates 90 minutes exactly and preserves UTC anchors when units change', async () => {
		const form = createForm();
		const nextRunAt = '2030-01-02T09:00:00.000Z';
		const endAt = '2030-01-03T10:00:00.000Z';
		await form.initialize(
			existingPrompt({ type: 'recurring', intervalMinutes: 90, nextRunAt, endAt }),
		);
		expect(form.intervalUnit).toBe('minutes');
		expect(form.intervalAmount).toBe(90);
		const now = new Date('2030-01-01T00:00:00.000Z');
		expect(form.buildDefinition(now)?.schedule).toEqual({
			type: 'recurring',
			intervalMinutes: 90,
			firstRunAtUtc: nextRunAt,
			endAtUtc: endAt,
		});
		form.intervalUnit = 'hours';
		form.intervalAmount = 2;
		expect(form.buildDefinition(now)?.schedule).toEqual({
			type: 'recurring',
			intervalMinutes: 120,
			firstRunAtUtc: nextRunAt,
			endAtUtc: endAt,
		});
	});

	it('preserves an unchanged recurring UTC end instant', async () => {
		const form = createForm();
		const nextRunAt = new Date(2030, 0, 2, 9, 0, 0, 0).toISOString();
		const endAt = new Date(2030, 0, 10, 10, 0, 0, 0).toISOString();
		await form.initialize(
			existingPrompt({ type: 'recurring', intervalMinutes: 2880, nextRunAt, endAt }),
		);

		const definition = form.buildDefinition(new Date(2030, 0, 1, 8, 0, 0, 0));

		expect(definition?.schedule.type).toBe('recurring');
		if (definition?.schedule.type !== 'recurring') throw new Error('Expected recurring schedule');
		expect(form.intervalUnit).toBe('days');
		expect(form.intervalAmount).toBe(2);
		expect(definition.schedule.intervalMinutes).toBe(2880);
		expect(definition.schedule.endAtUtc).toBe(endAt);
	});

	it('hydrates non-day intervals as hours', async () => {
		const form = createForm();
		const nextRunAt = new Date(2030, 0, 2, 9, 0, 0, 0).toISOString();
		await form.initialize(
			existingPrompt({ type: 'recurring', intervalMinutes: 300, nextRunAt, endAt: null }),
		);

		expect(form.intervalUnit).toBe('hours');
		expect(form.intervalAmount).toBe(5);
		expect(form.buildDefinition(new Date(2030, 0, 1, 8, 0, 0, 0))?.schedule).toMatchObject({
			type: 'recurring',
			intervalMinutes: 300,
			firstRunAtUtc: nextRunAt,
		});
	});

	it('keeps the saved remote endpoint after failed discovery and retry during schedule editing', async () => {
		const catalog: CatalogOverrides = {
			isValidated: false, error: 'Discovery failed',
			getModels: () => [
				{ value: 'gpt-5', label: 'Default' },
				{ value: 'endpoint:saved', rawModel: 'saved', label: 'Saved', endpointId: 'endpoint', apiProviderId: 'provider', protocol: 'openai-compatible' },
			],
		};
		const form = createForm(new Set(), () => ['claude'], catalog);
		form.startup.validateChangedPath = vi.fn();
		const target = {
			type: 'new-chat' as const, executorId: '22222222-2222-4222-8222-222222222222',
			agentId: 'claude', projectPath: '/worker', model: 'saved',
			apiProviderId: 'provider', modelEndpointId: 'endpoint', modelProtocol: 'openai-compatible' as const,
			permissionMode: 'default' as const, thinkingMode: 'none' as const, agentSettingsById: {}, tags: [],
		};
		await form.initialize(newChatPrompt(target));
		expect(form.startup.modelSelectionError).toBe('Discovery failed');
		catalog.isValidated = true;
		catalog.error = null;
		form.startup.validateAllModelsAgainstLive();
		form.startup.settingsLoaded = true;
		form.startup.validationStatus = 'valid';
		expect(form.buildDefinition(new Date('2029-12-01T00:00:00Z'))?.target).toMatchObject(target);
		form.dispose();
	});

	it('blocks a stale endpoint target until another model is explicitly selected', async () => {
		const form = createForm(new Set(['123']), () => ['claude', 'codex'], {
			getModels: () => [
				{ value: 'native-model', label: 'Native Model' },
				{
					value: 'live_openai:shared-model',
					label: 'Live: Shared Model',
					rawModel: 'shared-model',
					apiProviderId: 'live-provider',
					endpointId: 'live_openai',
					protocol: 'openai-compatible',
				},
			],
		});
		form.startup.validateChangedPath = vi.fn();
		const scheduledPrompt = newChatPrompt({
			type: 'new-chat',
			agentId: 'codex',
			projectPath: '/workspace/project',
			model: 'shared-model',
			apiProviderId: 'stale-provider',
			modelEndpointId: 'stale_openai',
			modelProtocol: 'openai-compatible',
			permissionMode: 'acceptEdits',
			thinkingMode: 'high',
			agentSettingsById: {},
			tags: [],
		});

		await form.initialize(scheduledPrompt);
		form.startup.settingsLoaded = true;
		form.startup.validationStatus = 'valid';

		expect(form.startup.modelSelectionTarget).toMatchObject({
			model: 'shared-model',
			apiProviderId: 'stale-provider',
			modelEndpointId: 'stale_openai',
		});
		expect(form.startup.modelSelectionError).toBe('Model unavailable');
		expect(form.targetValid).toBe(false);
		expect(form.buildDefinition(new Date('2029-12-01T00:00:00.000Z'))).toBeNull();

		form.startup.selectModel('live_openai:shared-model', {
			model: 'shared-model',
			apiProviderId: 'live-provider',
			modelEndpointId: 'live_openai',
			modelProtocol: 'openai-compatible',
		});

		expect(form.startup.modelSelectionError).toBeNull();
		expect(form.targetValid).toBe(true);
		expect(form.buildDefinition(new Date('2029-12-01T00:00:00.000Z'))?.target).toMatchObject({
			type: 'new-chat',
			model: 'shared-model',
			apiProviderId: 'live-provider',
			modelEndpointId: 'live_openai',
		});
	});

	it('preserves a scheduled endpoint target when refresh removes it after initialization', async () => {
		let catalogFresh = false;
		let finishRefresh!: () => void;
		const refresh = new Promise<void>((resolve) => {
			finishRefresh = resolve;
		});
		const form = createForm(new Set(['123']), () => ['claude', 'codex'], {
			getModels: () =>
				catalogFresh
					? [{ value: 'native-model', label: 'Native Model' }]
					: [
							{
								value: 'stale_openai:scheduled-model',
								label: 'Stale: Scheduled Model',
								rawModel: 'scheduled-model',
								apiProviderId: 'stale-provider',
								endpointId: 'stale_openai',
								protocol: 'openai-compatible',
							},
						],
		});
		form.startup.loadSettingsAndModels = vi.fn(async () => {
			form.startup.settingsLoaded = true;
			void refresh.then(() => {
				catalogFresh = true;
				form.startup.validateAllModelsAgainstLive();
			});
		});
		form.startup.validateChangedPath = vi.fn();
		const scheduledPrompt = newChatPrompt({
			type: 'new-chat',
			agentId: 'codex',
			projectPath: '/workspace/project',
			model: 'scheduled-model',
			apiProviderId: 'stale-provider',
			modelEndpointId: 'stale_openai',
			modelProtocol: 'openai-compatible',
			permissionMode: 'acceptEdits',
			thinkingMode: 'high',
			agentSettingsById: {},
			tags: [],
		});

		await form.initialize(scheduledPrompt);
		form.startup.validationStatus = 'valid';
		expect(form.targetValid).toBe(true);

		finishRefresh();
		await refresh;
		await Promise.resolve();

		expect(form.startup.modelSelectionTarget?.modelEndpointId).toBe('stale_openai');
		expect(form.startup.modelSelectionError).toBe('Model unavailable');
		expect(form.targetValid).toBe(false);
		expect(form.buildDefinition(new Date('2029-12-01T00:00:00.000Z'))).toBeNull();
	});

	it('blocks a stale native target when only an endpoint exposes the same raw model', async () => {
		const form = createForm(new Set(['123']), () => ['claude', 'codex'], {
			getModels: () => [
				{
					value: 'live_openai:shared-model',
					label: 'Live: Shared Model',
					rawModel: 'shared-model',
					apiProviderId: 'live-provider',
					endpointId: 'live_openai',
					protocol: 'openai-compatible',
				},
			],
		});
		form.startup.validateChangedPath = vi.fn();
		const scheduledPrompt = newChatPrompt({
			type: 'new-chat',
			agentId: 'codex',
			projectPath: '/workspace/project',
			model: 'shared-model',
			apiProviderId: null,
			modelEndpointId: null,
			modelProtocol: null,
			permissionMode: 'acceptEdits',
			thinkingMode: 'high',
			agentSettingsById: {},
			tags: [],
		});

		await form.initialize(scheduledPrompt);
		form.startup.settingsLoaded = true;
		form.startup.validationStatus = 'valid';

		expect(form.startup.agentId).toBe('codex');
		expect(form.startup.modelSelectionError).toBe('Model unavailable');
		expect(form.targetValid).toBe(false);
		expect(form.buildDefinition(new Date('2029-12-01T00:00:00.000Z'))).toBeNull();
	});

	it('preserves an unavailable scheduled agent until explicit reselection', async () => {
		const selectableAgentIds = ['claude', 'codex'] as const;
		const form = createForm(new Set(['123']), () => selectableAgentIds, {
			getModels: (agentId) => {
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
				return [{ value: 'gpt-5', label: 'GPT-5' }];
			},
		});
		form.startup.validateChangedPath = vi.fn();
		const scheduledPrompt = newChatPrompt({
			type: 'new-chat',
			agentId: 'direct-openai-compatible',
			projectPath: '/workspace/project',
			model: 'glm-5.1',
			apiProviderId: 'zai',
			modelEndpointId: 'zai_openai',
			modelProtocol: 'openai-compatible',
			permissionMode: 'default',
			thinkingMode: 'none',
			agentSettingsById: {},
			tags: [],
		});

		await form.initialize(scheduledPrompt);
		form.startup.settingsLoaded = true;
		form.startup.validationStatus = 'valid';
		form.startup.reconcileAgentSelection(selectableAgentIds);

		expect(form.startup.agentId).toBe('direct-openai-compatible');
		expect(form.startup.modelSelectionTarget).toMatchObject({
			model: 'glm-5.1',
			apiProviderId: 'zai',
			modelEndpointId: 'zai_openai',
		});
		expect(form.targetValid).toBe(false);
		expect(form.buildDefinition(new Date('2029-12-01T00:00:00.000Z'))).toBeNull();

		form.startup.selectAgent('codex');
		form.startup.selectModel('gpt-5');

		expect(form.targetValid).toBe(true);
		expect(form.buildDefinition(new Date('2029-12-01T00:00:00.000Z'))?.target).toMatchObject({
			type: 'new-chat',
			agentId: 'codex',
			model: 'gpt-5',
			apiProviderId: null,
			modelEndpointId: null,
		});
	});

	it('hydrates and rebuilds new-chat tags when editing a scheduled prompt', async () => {
		const orderedPreambleIds = [
			'00000000-0000-4000-8000-000000000002',
			'00000000-0000-4000-8000-000000000001',
		];
		const form = createForm();
		form.startup.selectAgent = vi.fn();
		form.startup.setPermissionMode = vi.fn();
		form.startup.setThinkingMode = vi.fn();
		form.startup.replaceAgentSettingsById = vi.fn();
		form.startup.validateChangedPath = vi.fn();
		const scheduledPrompt: ScheduledPrompt = {
			id: 'tagged-prompt', enabled: true,
			schedule: { type: 'once', nextRunAt: '2030-01-02T09:00:00.000Z' },
			target: {
				type: 'new-chat',
				agentId: 'codex',
				projectPath: '/workspace/project',
				model: 'gpt-5',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
				permissionMode: 'acceptEdits',
				thinkingMode: 'high',
				agentSettingsById: {
					codex: { ownerId: 'codex', schemaVersion: 1, values: {} },
				},
				tags: ['qa', 'review-needed'],
				preambleChoice: { mode: 'explicit', orderedPreambleIds },
			},
			prompt: 'Review the project',
			createdAt: '2029-01-01T00:00:00.000Z',
			updatedAt: '2029-01-01T00:00:00.000Z',
		};

		await form.initialize(scheduledPrompt);

		expect(form.startup.chatTags).toEqual(['qa', 'review-needed']);
		expect(form.startup.preambles.choice).toEqual({
			mode: 'explicit',
			orderedPreambleIds,
		});
		form.startup.settingsLoaded = true;
		form.startup.validationStatus = 'valid';
		form.startup.agentId = 'codex';
		form.prompt = scheduledPrompt.prompt;
		const definition = form.buildDefinition(new Date('2029-12-01T00:00:00.000Z'));
		expect(definition?.target).toMatchObject({
			type: 'new-chat',
			tags: ['qa', 'review-needed'],
			preambleChoice: { mode: 'explicit', orderedPreambleIds },
		});
	});
});

it('ignores late automatic model selection until a manual choice', async () => {
	const form = createForm(undefined, undefined, {
		getModels: () => [{ value: 'automatic', label: 'Automatic' }],
	});
	await form.initialize(null);
	form.startup.applyResolvedModel(form.startup.agentId, 'automatic');
	expect(form.startup.modelValue).toBe('automatic');
	expect(form.hasChanges).toBe(false);
	form.startup.selectAgent('codex');
	expect(form.hasChanges).toBe(true);
});

it('only compares settings for the selected agent', async () => {
	const form = createForm();
	form.startup.selectAgent('claude');
	await form.initialize(null);
	form.startup.agentSettingsById = {
		...form.startup.agentSettingsById,
		codex: { ownerId: 'codex', schemaVersion: 1, values: {} },
	};
	expect(form.hasChanges).toBe(false);
	form.startup.agentSettingsById = {
		...form.startup.agentSettingsById,
		claude: { ownerId: 'claude', schemaVersion: 1, values: { speed: 'fast' } },
	};
	expect(form.hasChanges).toBe(true);
});

it('is clean again after returning to the stored model selection', async () => {
	const form = createForm();
	const model = { model: 'gpt-5', apiProviderId: null, modelEndpointId: null, modelProtocol: null };
	form.startup.restoreSelection('claude', model);
	await form.initialize(null);
	form.startup.selectModel('other');
	expect(form.hasChanges).toBe(true);
	const picked = { ...model, label: 'GPT-5' };
	form.startup.selectModel('gpt-5', picked);
	expect(form.hasChanges).toBe(false);
});

it('compares automatic startup values after a first save', async () => {
	const form = createForm();
	await form.initialize(null);
	form.startup.settingsLoaded = true;
	form.startup.validationStatus = 'valid';
	form.startup.agentId = 'codex';
	form.startup.projectPath = '/workspace/project';
	form.date = '2030-01-02';
	form.prompt = 'Continue the work';
	const target = form.buildDefinition(new Date('2030-01-01T00:00:00Z'))?.target;
	if (target?.type !== 'new-chat') throw new Error('Expected new chat');
	form.captureSave()(newChatPrompt(target));
	expect(form.hasChanges).toBe(false);
	form.startup.setPermissionMode('acceptEdits');
	expect(form.hasChanges).toBe(true);
	form.startup.setPermissionMode('default');
	expect(form.hasChanges).toBe(false);
});

it('preserves an untouched literal command when renaming its schedule', async () => {
	const form = createForm(undefined, undefined, { executionPolicy: 'literal' });
	const source = "printf 'one\rtwo'\r\n";
	await form.initialize({
		...existingPrompt({ type: 'once', nextRunAt: '2099-01-02T09:00:00.000Z' }),
		prompt: source,
	});
	expect(form.hasChanges).toBe(false);
	form.taskName = 'new name';
	expect(form.buildDefinition()?.prompt).toBe(source);
	form.prompt = 'edited';
	expect(form.buildDefinition()?.prompt).toBe('edited');
	form.prompt = source;
	expect(form.buildDefinition()?.prompt).toBe(source);
});

it('clears changes after one save when switching a literal prompt to a conversation', async () => {
	const catalog: CatalogOverrides = { executionPolicy: 'literal' };
	const form = createForm(new Set(['123', '456']), undefined, catalog);
	const saved = existingPrompt({ type: 'once', nextRunAt: '2099-01-02T09:00:00.000Z' });
	await form.initialize({ ...saved, prompt: 'echo hello\n' });
	expect(form.buildDefinition()?.prompt).toBe('echo hello\n');

	form.existingChatId = '456';
	catalog.executionPolicy = 'conversation';
	expect(form.hasChanges).toBe(true);
	const submitted = form.buildDefinition();
	form.captureSave()({
		...saved,
		target: { type: 'existing-chat', chatId: '456', busyBehavior: 'queue' },
		prompt: 'echo hello',
	});
	expect(form.hasChanges).toBe(false);
	expect(submitted?.prompt).toBe('echo hello');
});

describe('snippetContextKey', () => {
	it('includes existing chat ID, path and agent choices but not check state', () => {
		const form = createForm(new Set(['123', '124']));
		form.targetType = 'existing-chat';
		form.existingChatId = '123';
		const key123 = form.snippetContextKey;
		form.existingChatId = '124';
		expect(form.snippetContextKey).not.toBe(key123);

		form.targetType = 'new-chat';
		form.startup.projectPath = '/repo-a';
		const keyA = form.snippetContextKey;
		form.startup.projectPath = '/repo-b';
		expect(form.snippetContextKey).not.toBe(keyA);

		const before = form.snippetContextKey;
		form.startup.validationStatus = 'checking';
		form.startup.validationStatus = 'valid';
		expect(form.snippetContextKey).toBe(before);
	});
});
