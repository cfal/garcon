import { ApiError } from '$lib/api/client.js';
import {
	PermissionReviews,
	permissionDestination,
	permissionSource,
	type CatalogLookup,
} from '../permission-review.svelte.js';
import { ChatSettingsMutations } from '$lib/chat/sessions/chat-settings-mutations.js';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { updateChatModel, updateExecutionSettings } from '$lib/api/chats.js';
import * as m from '$lib/paraglide/messages.js';
import type { AgentSettingDescriptor, AgentSettingsEnvelope } from '$shared/agent-integration';
import type { ExecutionSettingsPatchResponse } from '$shared/chat-command-contracts';
import type { ResolvedModelSelection } from '$shared/start-selection';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { ChatListEntry, ChatListResponse } from '$shared/chat-list';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
import {
	ConversationSettingsController,
	type ConversationSettingsControllerOptions,
	type PendingAgentSelectionSettings,
} from '../conversation-settings-controller.svelte.js';

vi.mock('$lib/api/chats.js', () => ({
	updateChatModel: vi.fn(),
	updateExecutionSettings: vi.fn(),
}));

function deferred<T>() {
	let resolve!: (value: T) => void;
	let reject!: (reason: unknown) => void;
	const promise = new Promise<T>((resolvePromise, rejectPromise) => {
		resolve = resolvePromise;
		reject = rejectPromise;
	});
	return { promise, resolve, reject };
}

function chat(): ChatSessionRecord {
	return {
		id: 'chat-1',
		parentChatId: null,
		lineage: null,
		projectPath: '/repo',
		orderGroup: 'normal',
		title: 'Chat',
		agentId: 'claude',
		model: 'opus',
		apiProviderId: null,
		modelEndpointId: null,
		modelProtocol: null,
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: { effort: 'low' } },
		createdAt: null,
		lastActivityAt: null,
		lastReadAt: null,
		isPinned: false,
		isArchived: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'running',
		agentOwnershipEpoch: 'epoch-1',
		tags: [],
	};
}

const effort = {
	key: 'effort',
	type: 'enum',
	label: 'Effort',
	options: [
		{ value: 'low', label: 'Low' },
		{ value: 'high', label: 'High' },
	],
} satisfies AgentSettingDescriptor;

function createHarness() {
	const selectedChat = chat();
	const sessions = {
		settingsMutations: new ChatSettingsMutations(),
		byId: { [selectedChat.id]: selectedChat },
		selectedChatId: selectedChat.id as string | null,
		selectedChat,
		isDraft: vi.fn(() => false),
		patchDraftStartup: vi.fn(),
		quietRefreshChats: vi.fn(async (): Promise<void> => {}),
		patchChat: vi.fn((chatId: string, patch: Partial<ChatSessionRecord>) => {
			Object.assign(sessions.byId[chatId], patch);
		}),
	};
	const agentState = {
		executorId: 'local',
		agentId: 'claude' as const,
		model: 'opus',
		apiProviderId: null,
		modelEndpointId: null,
		modelProtocol: null,
		permissionMode: selectedChat.permissionMode,
		thinkingMode: selectedChat.thinkingMode,
		agentSettings: selectedChat.agentSettings,
		setAgentSettings: vi.fn((settings: AgentSettingsEnvelope) => {
			agentState.agentSettings = settings;
		}),
		setModelSelection: vi.fn((selection: ResolvedModelSelection) => {
			Object.assign(agentState, selection);
		}),
	};
	const modelCatalog = {
		getModelForSelection: vi.fn<
			ConversationSettingsControllerOptions['modelCatalog']['getModelForSelection']
		>(() => ({ value: 'opus', label: 'Opus' })),
		selectionFor: vi.fn((_agentId: string, model: string): ResolvedModelSelection => ({
			model,
			apiProviderId: null,
			modelEndpointId: null,
			modelProtocol: null,
		})),
		selectionValueFor: vi.fn((_: unknown, model: string) => model),
		isLocalModel: vi.fn<ConversationSettingsControllerOptions['modelCatalog']['isLocalModel']>(
			() => false,
		),
		getPermissionModes: vi.fn(() => ['default', 'plan', 'bypassPermissions'] as const),
		getThinkingModes: vi.fn(() => ['none', 'high', 'medium'] as const),
	};
	const chatState = { appendLocalNoticeForChat: vi.fn() };
	const agentSwitch = { switchAgent: vi.fn(async () => undefined) };
	const pendingAgentSelection = {
		showsActiveAgentSettings: vi.fn(() => true),
		patchPending: vi.fn<PendingAgentSelectionSettings['patchPending']>(() => false),
		executionSettingsLocked: vi.fn<PendingAgentSelectionSettings['executionSettingsLocked']>(
			() => false,
		),
	} satisfies PendingAgentSelectionSettings;
	const options = {
		reviews: new PermissionReviews(),
		catalog: () => ({
			isValidated: true,
			apiProviderCatalog: [{ id: 'provider', revision: 4 }],
			selectionFor: modelCatalog.selectionFor,
		}),
		get sessions() {
			return sessions;
		},
		get agentState() {
			return agentState;
		},
		get modelCatalog() {
			return modelCatalog;
		},
		get chatState() {
			return chatState;
		},
		get agentSwitch() {
			return agentSwitch;
		},
		pendingAgentSelection,
	} satisfies ConversationSettingsControllerOptions;
	return {
		options,
		controller: new ConversationSettingsController(options),
		modelCatalog,
		chatState,
		sessions,
		agentState,
		pendingAgentSelection,
	};
}

const apiRoute = {
	model: 'opus',
	apiProviderId: 'provider',
	modelEndpointId: 'endpoint',
	modelProtocol: 'openai-compatible' as const,
};

const permissionNarrowing = [
	['bypassPermissions', 'default'],
	['default', 'plan'],
] as const;

function useApiRoute(
	harness: ReturnType<typeof createHarness>,
	permissionMode: ChatSessionRecord['permissionMode'],
) {
	Object.assign(harness.sessions.selectedChat, { ...apiRoute, permissionMode });
	Object.assign(harness.agentState, { ...apiRoute, permissionMode });
	harness.modelCatalog.selectionFor.mockReturnValue(apiRoute);
}

describe('ConversationSettingsController', () => {
	beforeEach(() => {
		vi.resetAllMocks();
		vi.mocked(updateChatModel).mockImplementation(async (request) => ({
			success: true,
			...request,
		}));
		vi.mocked(updateExecutionSettings).mockResolvedValue({
			success: true,
			chatId: 'chat-1',
			agentSettings: chat().agentSettings,
		});
	});

	it.each([
		['default', 'bypassPermissions'],
		['bypassPermissions', 'default'],
		['default', 'plan'],
	] as const)('binds %s to %s on the first request', async (before, permissionMode) => {
		const { controller, sessions, agentState } = createHarness();
		sessions.selectedChat.permissionMode = agentState.permissionMode = before;
		const source = permissionDestination(sessions.selectedChat)!;
		controller.handlePermissionModeChange(permissionMode);
		expect(await sessions.settingsMutations.pendingFor('chat-1')).toBe(true);
		expect(updateExecutionSettings).toHaveBeenCalledOnce();
		expect(updateExecutionSettings).toHaveBeenCalledWith({
			chatId: 'chat-1',
			expectedAgentOwnershipEpoch: 'epoch-1',
			permissionMode,
			permissionConfirmation: {
				operation: 'settings',
				chatId: 'chat-1',
				agentOwnershipEpoch: 'epoch-1',
				requestId: null,
				source,
				target: { ...source, permissionMode },
			},
		});
		expect(sessions.selectedChat.permissionMode).toBe(permissionMode);
	});

	it.each(['STALE_CHAT_OWNERSHIP', 'PERMISSION_REVIEW_REQUIRED'])(
		'refreshes without retrying %s',
		async (code) => {
			const { controller, options, sessions } = createHarness();
			vi.mocked(updateExecutionSettings).mockRejectedValueOnce(new ApiError(409, 'Changed', code));
			controller.handlePermissionModeChange('plan');
			expect(await sessions.settingsMutations.pendingFor('chat-1')).toBe(false);
			expect(updateExecutionSettings).toHaveBeenCalledOnce();
			expect(options.reviews.prompt).toBeNull();
			expect(sessions.quietRefreshChats).toHaveBeenCalledOnce();
			expect(sessions.selectedChat.permissionMode).toBe('default');
		},
	);

	it.each(permissionNarrowing)(
		'binds an API-backed %s to %s change on the first request',
		async (before, permissionMode) => {
			const harness = createHarness();
			useApiRoute(harness, before);
			const { controller, options, sessions } = harness;
			const source = permissionDestination(sessions.selectedChat, options.catalog)!;
			controller.handlePermissionModeChange(permissionMode);
			expect(await sessions.settingsMutations.pendingFor('chat-1')).toBe(true);
			expect(updateExecutionSettings).toHaveBeenCalledOnce();
			expect(updateExecutionSettings).toHaveBeenCalledWith({
				chatId: 'chat-1',
				expectedAgentOwnershipEpoch: 'epoch-1',
				permissionMode,
				permissionConfirmation: {
					operation: 'settings',
					chatId: 'chat-1',
					agentOwnershipEpoch: 'epoch-1',
					requestId: null,
					source,
					target: { ...source, permissionMode },
				},
			});
			expect(sessions.selectedChat.permissionMode).toBe(permissionMode);
		},
	);

	for (const { condition, isValidated, assigned, selected } of [
		{
			condition: 'an invalidated executor catalog',
			isValidated: false,
			assigned: true,
			selected: true,
		},
		{
			condition: 'a provider unassigned from the executor',
			isValidated: true,
			assigned: false,
			selected: true,
		},
		{
			condition: 'an endpoint missing from the executor catalog',
			isValidated: true,
			assigned: true,
			selected: false,
		},
	] as const) {
		it.each(permissionNarrowing)(
			`rejects an unbound %s to %s change against ${condition} without sending`,
			async (before, permissionMode) => {
				const harness = createHarness();
				useApiRoute(harness, before);
				const { options, sessions, agentState, modelCatalog, chatState } = harness;
				const catalog: CatalogLookup = () => ({
					isValidated,
					apiProviderCatalog: assigned ? [{ id: 'provider', revision: 4 }] : [],
					selectionFor: selected ? modelCatalog.selectionFor : () => null,
				});
				new ConversationSettingsController({ ...options, catalog }).handlePermissionModeChange(
					permissionMode,
				);

				expect(updateExecutionSettings).not.toHaveBeenCalled();
				expect(await sessions.settingsMutations.pendingFor('chat-1')).toBe(false);
				expect(sessions.patchChat).toHaveBeenNthCalledWith(1, 'chat-1', { permissionMode });
				expect(sessions.patchChat).toHaveBeenLastCalledWith('chat-1', { permissionMode: before });
				expect(sessions.selectedChat.permissionMode).toBe(before);
				expect(agentState.permissionMode).toBe(before);
				expect(sessions.quietRefreshChats).toHaveBeenCalledOnce();
				expect(options.reviews.prompt).toBeNull();
				expect(chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
					'chat-1',
					'error',
					m.chat_notice_failed_update_permission_mode({ detail: m.chat_review_changed() }),
				);
			},
		);
	}

	for (const apiProviderId of ['unassigned', 'provider']) {
		it.each(['default', 'bypassPermissions', null] as const)(
			`leaves missing model on ${apiProviderId} with %s`,
			async (permissionMode) => {
				const { controller, options, sessions, agentState, modelCatalog } = createHarness();
				const previous = {
					apiProviderId,
					modelEndpointId: 'old',
					modelProtocol: 'openai-compatible',
					permissionMode: 'bypassPermissions',
				};
				Object.assign(sessions.selectedChat, previous);
				Object.assign(agentState, previous);
				modelCatalog.getModelForSelection.mockReturnValue(null);
				modelCatalog.isLocalModel.mockImplementation(
					(_, model) => apiProviderId === 'provider' && model === 'opus',
				);
				const source = { ...permissionSource(sessions.selectedChat)!, providerRevision: 4 };
				const selection = modelCatalog.selectionFor('claude', 'sonnet');
				const target = { ...source, ...selection, providerRevision: null };
				const confirmation = {
					operation: 'settings',
					chatId: 'chat-1',
					agentOwnershipEpoch: 'epoch-1',
					requestId: null,
					source,
					target,
				};
				vi.mocked(updateChatModel).mockRejectedValueOnce(
					new ApiError(409, 'Review', 'PERMISSION_REVIEW_REQUIRED', undefined, false, {
						permissionReview: { confirmation, supportedModes: ['default', 'bypassPermissions'] },
					}),
				);
				controller.handleModelChange('sonnet');
				await vi.waitFor(() => expect(options.reviews.prompt?.alternatives).toEqual(['default']));
				expect(vi.mocked(updateChatModel).mock.calls[0]?.[0]).not.toHaveProperty('permissionMode');
				options.reviews.choose(permissionMode);
				if (!permissionMode) {
					expect(await sessions.settingsMutations.pendingFor('chat-1')).toBe(false);
					expect(updateChatModel).toHaveBeenCalledOnce();
					expect(sessions.selectedChat).toMatchObject(previous);
					return;
				}
				expect(await sessions.settingsMutations.pendingFor('chat-1')).toBe(true);
				expect(updateChatModel).toHaveBeenLastCalledWith(
					expect.objectContaining({
						permissionMode,
						permissionConfirmation: { ...confirmation, target: { ...target, permissionMode } },
					}),
				);
				expect(sessions.selectedChat).toMatchObject({ ...selection, permissionMode });
			},
		);
	}

	it.each([true, false])(
		'commits a safer endpoint mode with the model only on success (%s)',
		async (accepted) => {
			const { controller, options, sessions, agentState, modelCatalog } = createHarness();
			sessions.selectedChat.permissionMode = agentState.permissionMode = 'bypassPermissions';
			const source = permissionDestination(sessions.selectedChat)!;
			const selection = {
				model: 'sonnet',
				apiProviderId: 'provider',
				modelEndpointId: 'endpoint',
				modelProtocol: 'openai-compatible' as const,
			};
			modelCatalog.selectionFor.mockReturnValue(selection);
			const confirmation = {
				operation: 'settings',
				chatId: 'chat-1',
				agentOwnershipEpoch: 'epoch-1',
				requestId: null,
				source,
				target: { ...source, ...selection, providerRevision: 4 },
			};
			vi.mocked(updateChatModel).mockRejectedValueOnce(
				new ApiError(409, 'Review', 'PERMISSION_REVIEW_REQUIRED', undefined, false, {
					permissionReview: { confirmation, supportedModes: ['default', 'bypassPermissions'] },
				}),
			);
			if (accepted)
				vi.mocked(updateChatModel).mockResolvedValueOnce({
					success: true,
					chatId: 'chat-1',
					...selection,
				});
			else vi.mocked(updateChatModel).mockRejectedValueOnce(new ApiError(409, 'Stale'));
			controller.handleModelChange('sonnet');
			await vi.waitFor(() => expect(options.reviews.prompt?.alternatives).toEqual(['default']));
			options.reviews.choose('default');
			expect(await sessions.settingsMutations.pendingFor('chat-1')).toBe(accepted);
			expect(updateChatModel).toHaveBeenLastCalledWith({
				chatId: 'chat-1',
				expectedAgentOwnershipEpoch: 'epoch-1',
				...selection,
				permissionMode: 'default',
				permissionConfirmation: {
					...confirmation,
					target: { ...confirmation.target, permissionMode: 'default' },
				},
			});
			for (const displayed of [agentState, sessions.selectedChat]) {
				expect(displayed.model).toBe(accepted ? 'sonnet' : 'opus');
				expect(displayed.permissionMode).toBe(accepted ? 'default' : 'bypassPermissions');
			}
		},
	);

	for (const setting of ['model', 'permission', 'thinking', 'agentSettings'] as const) {
		it.each([
			[false, false],
			[true, false],
			[false, true],
			[true, true],
		])(
			`reconciles rapid ${setting} changes against confirmed values (first=%s, second=%s)`,
			async (firstAccepted, secondAccepted) => {
				type Response = Awaited<ReturnType<typeof updateChatModel>> &
					ExecutionSettingsPatchResponse;
				const first = deferred<Response>();
				const second = deferred<Response>();
				vi.mocked(updateChatModel)
					.mockReturnValueOnce(first.promise)
					.mockReturnValueOnce(second.promise);
				vi.mocked(updateExecutionSettings)
					.mockReturnValueOnce(first.promise)
					.mockReturnValueOnce(second.promise);
				const { controller, sessions, agentState } = createHarness();
				const original = { ...sessions.selectedChat };
				const choices = [
					{
						model: 'sonnet',
						permissionMode: 'plan',
						thinkingMode: 'high',
						agentSettings: { ...original.agentSettings, values: { effort: 'high' } },
					},
					{
						model: 'haiku',
						permissionMode: 'bypassPermissions',
						thinkingMode: 'medium',
						agentSettings: { ...original.agentSettings, values: { effort: 'low' } },
					},
				] as const;
				for (const choice of choices) {
					if (setting === 'model') controller.handleModelChange(choice.model);
					if (setting === 'permission')
						controller.handlePermissionModeChange(choice.permissionMode);
					if (setting === 'thinking') controller.handleThinkingModeChange(choice.thinkingMode);
					if (setting === 'agentSettings')
						controller.handleAgentSettingChange(effort, choice.agentSettings.values.effort);
				}
				const api = setting === 'model' ? updateChatModel : updateExecutionSettings;
				expect(api).toHaveBeenCalledTimes(1);
				if (firstAccepted) first.resolve({ success: true, chatId: original.id, ...choices[0] });
				else first.reject(new Error('Synthetic first rejection'));
				await vi.waitFor(() => expect(api).toHaveBeenCalledTimes(2));
				if (secondAccepted) second.resolve({ success: true, chatId: original.id, ...choices[1] });
				else second.reject(new Error('Synthetic second rejection'));
				expect(await sessions.settingsMutations.pendingFor(original.id)).toBe(secondAccepted);
				const expected = secondAccepted ? choices[1] : firstAccepted ? choices[0] : original;
				const field =
					setting === 'permission'
						? 'permissionMode'
						: setting === 'thinking'
							? 'thinkingMode'
							: setting;
				expect(sessions.selectedChat[field]).toEqual(expected[field]);
				expect(agentState[field]).toEqual(expected[field]);
				expect(sessions.settingsMutations.pendingFor(original.id)).toBeNull();
				expect(sessions.quietRefreshChats).toHaveBeenCalledOnce();
			},
		);
	}

	it('clears an unsupported draft effort in the composer and startup settings', () => {
		const { controller, sessions, agentState } = createHarness();
		sessions.isDraft.mockReturnValue(true);
		agentState.thinkingMode = 'persistent';
		controller.handleModelChange('sonnet');
		expect(agentState.thinkingMode).toBe('none');
		expect(sessions.selectedChat.thinkingMode).toBe('none');
		expect(sessions.patchDraftStartup).toHaveBeenCalledWith(
			'chat-1',
			expect.objectContaining({
				model: 'sonnet',
				thinkingMode: 'none',
			}),
		);
	});

	it('reconciles a committed model whose reply was lost without replaying the write', async () => {
		const { controller, sessions, agentState } = createHarness();
		vi.mocked(updateChatModel).mockRejectedValueOnce(new TypeError('Synthetic lost reply'));
		sessions.quietRefreshChats.mockImplementation(async () => {
			sessions.selectedChat.model = 'sonnet';
		});
		controller.handleModelChange('sonnet');
		expect(await sessions.settingsMutations.pendingFor('chat-1')).toBe(false);
		expect(sessions.selectedChat.model).toBe('sonnet');
		expect(agentState.model).toBe('sonnet');
		expect(updateChatModel).toHaveBeenCalledOnce();
	});

	it('reconciles the actual permission mode when a model reply is lost', async () => {
		const { controller, sessions, agentState } = createHarness();
		agentState.permissionMode = sessions.selectedChat.permissionMode = 'bypassPermissions';
		vi.mocked(updateChatModel).mockRejectedValueOnce(new TypeError('Lost reply'));
		sessions.quietRefreshChats.mockImplementation(async () => {
			Object.assign(sessions.selectedChat, { model: 'sonnet', permissionMode: 'plan' });
		});
		controller.handleModelChange('sonnet');
		await sessions.settingsMutations.pendingFor('chat-1');
		expect(agentState).toMatchObject({ model: 'sonnet', permissionMode: 'plan' });
	});

	it('keeps the confirmed baseline when reconciliation also fails', async () => {
		const { controller, sessions, agentState } = createHarness();
		vi.mocked(updateChatModel).mockRejectedValue(new TypeError('Synthetic offline'));
		sessions.quietRefreshChats.mockRejectedValueOnce(new TypeError('Synthetic refresh failure'));
		controller.handleModelChange('sonnet');
		controller.handleModelChange('haiku');
		expect(await sessions.settingsMutations.pendingFor('chat-1')).toBe(false);
		expect(sessions.selectedChat.model).toBe('opus');
		expect(agentState.model).toBe('opus');
		expect(sessions.settingsMutations.pendingFor('chat-1')).toBeNull();
	});

	it('reconciles a newer choice made while the previous authoritative refresh is pending', async () => {
		const { controller, sessions, agentState } = createHarness();
		const refresh = deferred<void>();
		sessions.quietRefreshChats.mockImplementationOnce(async () => {
			await refresh.promise;
			sessions.selectedChat.model = 'sonnet';
		});
		controller.handleModelChange('sonnet');
		await vi.waitFor(() => expect(sessions.quietRefreshChats).toHaveBeenCalledOnce());
		vi.mocked(updateChatModel).mockRejectedValueOnce(new Error('Synthetic latest rejection'));
		controller.handleModelChange('haiku');
		refresh.resolve();
		expect(await sessions.settingsMutations.pendingFor('chat-1')).toBe(false);
		expect(sessions.selectedChat.model).toBe('sonnet');
		expect(agentState.model).toBe('sonnet');
		expect(sessions.settingsMutations.pendingFor('chat-1')).toBeNull();
	});

	it('keeps confirmed values independent across overlapping setting groups', async () => {
		const { controller, sessions, agentState } = createHarness();
		const model = deferred<Awaited<ReturnType<typeof updateChatModel>>>();
		vi.mocked(updateChatModel).mockReturnValueOnce(model.promise);
		vi.mocked(updateExecutionSettings).mockRejectedValueOnce(
			new Error('Synthetic permission rejection'),
		);
		controller.handleModelChange('sonnet');
		controller.handlePermissionModeChange('plan');
		model.resolve({ success: true, chatId: 'chat-1', model: 'sonnet' });
		expect(await sessions.settingsMutations.pendingFor('chat-1')).toBe(false);
		expect(sessions.selectedChat).toMatchObject({ model: 'sonnet', permissionMode: 'default' });
		expect(agentState).toMatchObject({ model: 'sonnet', permissionMode: 'default' });
		expect(sessions.settingsMutations.pendingFor('chat-1')).toBeNull();
	});

	it('lets the server validate repair of an unavailable local-model selection', () => {
		const { controller, sessions, modelCatalog, chatState } = createHarness();
		sessions.selectedChat.model = 'old-local';
		sessions.selectedChat.modelEndpointId = 'unassigned_endpoint';
		modelCatalog.getModelForSelection.mockReturnValue(null);
		modelCatalog.isLocalModel.mockImplementation((_, model) => model === 'replacement');
		modelCatalog.selectionFor.mockReturnValue({
			model: 'replacement',
			apiProviderId: 'assigned',
			modelEndpointId: 'assigned_endpoint',
			modelProtocol: 'anthropic-messages',
		});

		controller.handleModelChange('replacement');

		expect(updateChatModel).toHaveBeenCalledWith({
			chatId: 'chat-1',
			expectedAgentOwnershipEpoch: 'epoch-1',
			model: 'replacement',
			apiProviderId: 'assigned',
			modelEndpointId: 'assigned_endpoint',
			modelProtocol: 'anthropic-messages',
		});
		expect(chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
	});

	it('refreshes committed settings after an older chat-list request completes', async () => {
		const entry: ChatListEntry = {
			...chat(),
			orderGroup: 'normal',
			model: 'opus',
			activity: { createdAt: null, lastActivityAt: null, lastReadAt: null },
			preview: { lastMessage: '' },
			isActive: false,
			agentOwnershipEpoch: 'epoch-1',
		};
		const stale = deferred<ChatListResponse>();
		const latest: ChatListResponse = {
			sessions: [{ ...entry, permissionMode: 'bypassPermissions' }],
			total: 1,
			lastSelectedChatId: entry.id,
			workflowRuns: [],
			sidebarOrder: [entry.id],
		};
		const fetchChats = vi.fn().mockReturnValueOnce(stale.promise).mockResolvedValue(latest);
		const sessions = new ChatSessionsStore({ listChats: fetchChats });
		sessions.upsertFromServer([entry]);
		sessions.selectedChatId = entry.id;
		const before = sessions.quietRefreshChats();
		const { options } = createHarness();
		const controller = new ConversationSettingsController({ ...options, sessions });
		controller.handlePermissionModeChange('bypassPermissions');
		await vi.waitFor(() => expect(updateExecutionSettings).toHaveBeenCalledOnce());
		await Promise.resolve();
		stale.resolve({
			sessions: [entry],
			total: 1,
			lastSelectedChatId: entry.id,
			workflowRuns: [],
			sidebarOrder: [entry.id],
		});
		await before;
		await sessions.settingsMutations.pendingFor(entry.id);
		expect(fetchChats).toHaveBeenCalledTimes(2);
		expect(sessions.selectedChat?.permissionMode).toBe('bypassPermissions');
	});

	it('still blocks a known cloud-to-local switch before updating the chat', () => {
		const { controller, modelCatalog, chatState } = createHarness();
		modelCatalog.isLocalModel.mockImplementation((_, model) => model === 'local-model');

		controller.handleModelChange('local-model');

		expect(updateChatModel).not.toHaveBeenCalled();
		expect(chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			expect.any(String),
		);
	});

	it('serializes settings requests and ignores a superseded response', async () => {
		const first = deferred<ExecutionSettingsPatchResponse>();
		const second = deferred<ExecutionSettingsPatchResponse>();
		vi.mocked(updateExecutionSettings)
			.mockReturnValueOnce(first.promise)
			.mockReturnValueOnce(second.promise);
		const { controller, sessions, agentState } = createHarness();

		controller.handleAgentSettingChange(effort, 'high');
		controller.handleAgentSettingChange(effort, 'low');
		expect(updateExecutionSettings).toHaveBeenCalledTimes(1);
		const latest = { ownerId: 'claude', schemaVersion: 1, values: { effort: 'low' } };
		second.resolve({ success: true, chatId: 'chat-1', agentSettings: latest });
		await second.promise;
		await Promise.resolve();
		first.resolve({
			success: true,
			chatId: 'chat-1',
			agentSettings: { ownerId: 'claude', schemaVersion: 1, values: { effort: 'high' } },
		});
		await first.promise;
		await sessions.settingsMutations.pendingFor('chat-1');

		expect(agentState.agentSettings).toEqual(latest);
		expect(sessions.patchChat).toHaveBeenLastCalledWith('chat-1', { agentSettings: latest });
	});

	it('keeps pending settings and the rollback baseline when the conversation controller is replaced', async () => {
		const first = deferred<ExecutionSettingsPatchResponse>();
		const second = deferred<ExecutionSettingsPatchResponse>();
		vi.mocked(updateExecutionSettings)
			.mockReturnValueOnce(first.promise)
			.mockReturnValueOnce(second.promise);
		const { controller, options, sessions, agentState } = createHarness();
		controller.handleAgentSettingChange(effort, 'high');
		const waiting = sessions.settingsMutations.pendingFor('chat-1');
		new ConversationSettingsController(options).handleAgentSettingChange(effort, 'low');
		expect(updateExecutionSettings).toHaveBeenCalledOnce();
		const confirmed = { ...chat().agentSettings, values: { effort: 'high', thinking: 'enabled' } };
		first.resolve({ success: true, chatId: 'chat-1', agentSettings: confirmed });
		await vi.waitFor(() => expect(updateExecutionSettings).toHaveBeenCalledTimes(2));
		second.reject(new Error('Synthetic latest rejection'));
		expect(await waiting).toBe(false);
		expect(sessions.selectedChat.agentSettings).toEqual(confirmed);
		expect(agentState.agentSettings).toEqual(confirmed);
		expect(sessions.settingsMutations.pendingFor('chat-1')).toBeNull();
	});

	it.each(['model', 'permission', 'thinking', 'agentSettings'] as const)(
		'keeps a late %s failure out of another chat composer',
		async (setting) => {
			const pending = deferred<never>();
			vi.mocked(updateChatModel).mockReturnValueOnce(pending.promise);
			vi.mocked(updateExecutionSettings).mockReturnValueOnce(pending.promise);
			const { controller, sessions, agentState, chatState } = createHarness();
			if (setting === 'model') controller.handleModelChange('sonnet');
			if (setting === 'permission') controller.handlePermissionModeChange('plan');
			if (setting === 'thinking') controller.handleThinkingModeChange('high');
			if (setting === 'agentSettings') controller.handleAgentSettingChange(effort, 'high');
			sessions.selectedChatId = 'chat-2';
			agentState.model = 'other-model';
			agentState.permissionMode = 'bypassPermissions';
			agentState.thinkingMode = 'medium';
			const otherSettings = { ownerId: 'codex', schemaVersion: 1, values: { speed: 'ultrafast' } };
			agentState.agentSettings = otherSettings;
			pending.reject(new Error('Synthetic rejection'));
			await pending.promise.catch(() => undefined);
			await sessions.settingsMutations.pendingFor('chat-1');
			expect(agentState).toMatchObject({
				model: 'other-model',
				permissionMode: 'bypassPermissions',
				thinkingMode: 'medium',
				agentSettings: otherSettings,
			});
			expect(chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				expect.any(String),
			);
		},
	);

	it.each(['model', 'permission', 'thinking'] as const)(
		'ignores a superseded %s failure before sending the newer request',
		async (setting) => {
			const pending = deferred<never>();
			vi.mocked(updateChatModel).mockReturnValueOnce(pending.promise);
			vi.mocked(updateExecutionSettings).mockReturnValueOnce(pending.promise).mockResolvedValue({
				success: true,
				chatId: 'chat-1',
				agentSettings: chat().agentSettings,
			});
			const { controller, sessions, agentState, chatState } = createHarness();
			if (setting === 'model') {
				controller.handleModelChange('sonnet');
				controller.handleModelChange('new-model');
			}
			if (setting === 'permission') {
				controller.handlePermissionModeChange('plan');
				controller.handlePermissionModeChange('bypassPermissions');
			}
			if (setting === 'thinking') {
				controller.handleThinkingModeChange('high');
				controller.handleThinkingModeChange('medium');
			}
			await Promise.resolve();
			await Promise.resolve();
			const latest = { ...sessions.selectedChat };
			const model = agentState.model;
			pending.reject(new Error('Synthetic stale rejection'));
			await pending.promise.catch(() => undefined);
			await sessions.settingsMutations.pendingFor('chat-1');
			expect(sessions.selectedChat).toEqual(latest);
			expect(agentState.model).toBe(model);
			expect(chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		},
	);

	it('does not roll back settings across a durable ownership change', async () => {
		const pending = deferred<never>();
		vi.mocked(updateChatModel).mockReturnValueOnce(pending.promise);
		const { controller, sessions, agentState } = createHarness();
		controller.handleModelChange('sonnet');
		sessions.selectedChat.agentOwnershipEpoch = 'epoch-2';
		sessions.selectedChat.model = 'destination-model';
		agentState.model = 'destination-model';
		pending.reject(new Error('Synthetic stale rejection'));
		await pending.promise.catch(() => undefined);
		await sessions.settingsMutations.pendingFor('chat-1');
		expect(agentState.model).toBe('destination-model');
		expect(sessions.selectedChat.model).toBe('destination-model');
	});

	it('keeps submission pending until a successful write and its authoritative refresh settle', async () => {
		const request = deferred<Awaited<ReturnType<typeof updateChatModel>>>();
		const refresh = deferred<void>();
		vi.mocked(updateChatModel).mockReturnValueOnce(request.promise);
		const { controller, sessions } = createHarness();
		sessions.quietRefreshChats.mockReturnValueOnce(refresh.promise);
		controller.handleModelChange('sonnet');
		const settled = vi.fn();
		const waiting = sessions.settingsMutations.pendingFor('chat-1')!.then(settled);
		await Promise.resolve();
		expect(settled).not.toHaveBeenCalled();
		request.resolve({ success: true, chatId: 'chat-1', model: 'sonnet' });
		await vi.waitFor(() => expect(sessions.quietRefreshChats).toHaveBeenCalledOnce());
		expect(settled).not.toHaveBeenCalled();
		refresh.resolve();
		await waiting;
		expect(settled).toHaveBeenCalledWith(true);
	});

	it('applies started-chat settings to a pending agent pick instead of the durable owner', () => {
		const { controller, pendingAgentSelection, sessions } = createHarness();
		pendingAgentSelection.patchPending.mockReturnValue(true);

		controller.handlePermissionModeChange('plan');
		controller.handleThinkingModeChange('high');
		controller.handleAgentSettingChange(effort, 'high');
		controller.handleModelChange('sonnet');

		expect(pendingAgentSelection.patchPending.mock.calls).toEqual([
			['chat-1', { permissionMode: 'plan' }],
			['chat-1', { thinkingMode: 'high' }],
			['chat-1', { agentSettings: { ...chat().agentSettings, values: { effort: 'high' } } }],
			[
				'chat-1',
				{
					model: 'sonnet',
					apiProviderId: null,
					modelEndpointId: null,
					modelProtocol: null,
					thinkingMode: 'none',
				},
			],
		]);
		expect(updateExecutionSettings).not.toHaveBeenCalled();
		expect(updateChatModel).not.toHaveBeenCalled();
		expect(sessions.settingsMutations.pendingFor('chat-1')).toBeNull();
	});

	it('leaves the durable owner untouched while a queued switch target is displayed', () => {
		const { controller, pendingAgentSelection } = createHarness();
		pendingAgentSelection.executionSettingsLocked.mockReturnValue(true);

		controller.handlePermissionModeChange('plan');
		controller.handleModelChange('sonnet');

		expect(updateExecutionSettings).not.toHaveBeenCalled();
		expect(updateChatModel).not.toHaveBeenCalled();
	});
});
