import {
	mockRunChat,
	mockUpdateChatModel,
	flushPromises,
	createRunningChat,
	createDeps,
} from './conversation-session-fixture.js';
import { describe, expect, it, vi } from 'vitest';
import { updateChatModel, updateExecutionSettings } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import { ConversationSessionController, type SessionControllerDeps } from '../conversation-session-controller.svelte.ts';
import type { ResolvedModelSelection } from '$shared/start-selection';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types.js';

describe('ConversationSessionController', () => {
	describe('pending settings recovery model repair', () => {
		const base = { chatId: 'chat-1', expectedAgentOwnershipEpoch: 'epoch-1' };
		const combinedGuard = { ifSettingsRecoveryPending: true };
		const routeB = {
			model: 'model-b',
			apiProviderId: 'provider-b',
			modelEndpointId: 'endpoint-b',
			modelProtocol: 'openai-compatible' as const,
		};
		const routeC = {
			...routeB,
			model: 'model-c',
			apiProviderId: 'provider-c',
			modelEndpointId: 'endpoint-c',
		};
		const routes: Record<string, ResolvedModelSelection> = {
			[routeB.model]: routeB,
			[routeC.model]: routeC,
		};
		const mockUpdateExecutionSettings = vi.mocked(updateExecutionSettings);

		function setup() {
			const chat = createRunningChat();
			const { deps } = createDeps(chat);
			deps.sessions.patchChat.mockImplementation(
				(chatId: string, patch: Partial<ChatSessionRecord>) => {
					Object.assign(deps.sessions.byId[chatId], patch);
				},
			);
			deps.modelCatalog.selectionFor.mockImplementation(
				(_agentId, model) =>
					routes[model] ?? {
						model,
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
			);
			mockUpdateChatModel.mockReset();
			mockUpdateChatModel.mockResolvedValue({ success: true, chatId: 'chat-1', ...routeB });
			mockUpdateExecutionSettings.mockReset();
			mockUpdateExecutionSettings.mockResolvedValue({
				success: true,
				chatId: 'chat-1',
				permissionMode: 'default',
				agentSettings: chat.agentSettings,
			});
			return { deps, controller: new ConversationSessionController(deps) };
		}

		async function settle(deps: SessionControllerDeps, chatId = 'chat-1') {
			await deps.sessions.settingsMutations.pendingFor(chatId);
			await flushPromises();
		}

		it('repairs with one model PATCH on the next explicit mode without automatic resubmission', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);
			expect(mockUpdateChatModel).toHaveBeenCalledOnce();
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({ ...base, ...routeB });
			expect(mockRunChat).not.toHaveBeenCalled();

			controller.handlePermissionModeChange('acceptEdits');
			await settle(deps);
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({
				...base,
				...routeB,
				...combinedGuard,
				permissionMode: 'acceptEdits',
			});
			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(deps.sessions.byId['chat-1']).toMatchObject({
				...routeB,
				permissionMode: 'acceptEdits',
			});
		});

		it('does not retain a model pick rejected with ordinary SESSION_BUSY', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Busy', 'SESSION_BUSY', undefined, true),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);
			expect(mockUpdateChatModel).toHaveBeenCalledOnce();

			controller.handlePermissionModeChange('acceptEdits');
			await settle(deps);
			expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				permissionMode: 'acceptEdits',
			});
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(1);
		});

		it.each(['accepted', 'rejected'] as const)(
			'clears the retained route on a superseding model pick (%s)',
			async (outcome) => {
				const { deps, controller } = setup();
				mockUpdateChatModel.mockRejectedValueOnce(
					new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
				);
				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
				await settle(deps);

				if (outcome === 'accepted')
					mockUpdateChatModel.mockResolvedValueOnce({ success: true, chatId: 'chat-1', ...routeC });
				else mockUpdateChatModel.mockRejectedValueOnce(new ApiError(409, 'Busy', 'SESSION_BUSY'));
				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeC.model });
				await settle(deps);

				controller.handlePermissionModeChange('plan');
				await settle(deps);
				expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
				expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
					...base,
					permissionMode: 'plan',
				});
				expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
			},
		);

		it('clears the retained route when the ownership epoch changes', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);

			deps.sessions.byId['chat-1'].agentOwnershipEpoch = 'epoch-2';
			controller.handlePermissionModeChange('acceptEdits');
			await settle(deps);
			expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				expectedAgentOwnershipEpoch: 'epoch-2',
				permissionMode: 'acceptEdits',
			});
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(1);
		});

		it('does not apply a retained route when another chat changes permission mode', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);

			const other = createRunningChat({ id: 'chat-2' });
			deps.sessions.byId[other.id] = other;
			deps.sessions.selectedChatId = other.id;
			deps.sessions.selectedChat = other;
			controller.handlePermissionModeChange('acceptEdits');
			await settle(deps, other.id);

			expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				chatId: 'chat-2',
				permissionMode: 'acceptEdits',
			});
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(1);
		});

		it('repairs B and consumes it when mode is chosen before a deferred 409 settles', async () => {
			const { deps, controller } = setup();
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof updateChatModel>>>();
			mockUpdateChatModel.mockReturnValueOnce(pending.promise);
			mockRunChat.mockResolvedValue({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-after-repair',
				chatId: 'chat-1',
				turnId: 'turn-after-repair',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			controller.handlePermissionModeChange('bypassPermissions');
			deps.composerState.inputText = 'Send after repair';
			const send = controller.submitForChat('chat-1');
			await flushPromises();
			expect(mockUpdateChatModel).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();
			expect(mockRunChat).not.toHaveBeenCalled();

			pending.reject(new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'));
			expect(await send).toBe('accepted');
			await settle(deps);

			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({
				...base,
				...routeB,
				...combinedGuard,
				permissionMode: 'bypassPermissions',
			});
			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();
			expect(mockRunChat).toHaveBeenCalledOnce();

			controller.handlePermissionModeChange('plan');
			await settle(deps);
			expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				permissionMode: 'plan',
			});
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
		});

		it.each(['held', 'in-flight'] as const)(
			'clears model B when a superseding local pick is rejected locally (%s)',
			async (stage) => {
				const { deps, controller } = setup();
				deps.modelCatalog.isLocalModel.mockImplementation(
					(_agentId?: string, model?: string) => model === 'local-c',
				);
				const pending = Promise.withResolvers<Awaited<ReturnType<typeof updateChatModel>>>();
				if (stage === 'held')
					mockUpdateChatModel.mockRejectedValueOnce(
						new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
					);
				else mockUpdateChatModel.mockReturnValueOnce(pending.promise);

				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
				if (stage === 'held') await settle(deps);

				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'local-c' });
				expect(mockUpdateChatModel).toHaveBeenCalledOnce();
				if (stage === 'in-flight') {
					pending.reject(
						new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
					);
					await settle(deps);
				}

				controller.handlePermissionModeChange('acceptEdits');
				await settle(deps);
				expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
				expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
					...base,
					permissionMode: 'acceptEdits',
				});
				expect(mockUpdateChatModel).toHaveBeenCalledTimes(1);
			},
		);

		it('repairs superseding model C rather than B when C and mode X queue behind another request', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);

			const busy = Promise.withResolvers<Awaited<ReturnType<typeof updateExecutionSettings>>>();
			mockUpdateExecutionSettings.mockReturnValueOnce(busy.promise);
			controller.handleThinkingModeChange('high');
			mockUpdateChatModel
				.mockRejectedValueOnce(
					new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
				)
				.mockResolvedValueOnce({
					success: true,
					chatId: 'chat-1',
					...routeC,
					permissionMode: 'plan',
				});

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeC.model });
			controller.handlePermissionModeChange('plan');
			expect(mockUpdateChatModel).toHaveBeenCalledOnce();

			busy.resolve({
				success: true,
				chatId: 'chat-1',
				thinkingMode: 'high',
				agentSettings: deps.sessions.byId['chat-1'].agentSettings,
			});
			await settle(deps);

			expect(mockUpdateChatModel).toHaveBeenCalledTimes(3);
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({
				...base,
				...routeC,
				...combinedGuard,
				permissionMode: 'plan',
			});
			expect(mockUpdateExecutionSettings).toHaveBeenCalledTimes(1);
		});

		it('drops the retained route when the saved permission mode changes externally', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);

			deps.sessions.byId['chat-1'].permissionMode = 'manualBypass';
			controller.handlePermissionModeChange('plan');
			await settle(deps);

			expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({ ...base, permissionMode: 'plan' });
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(1);
		});

		it('sends delayed Default against confirmed B so a queued send never runs in saved bypass', async () => {
			const { deps, controller } = setup();
			deps.sessions.byId['chat-1'].permissionMode = 'bypassPermissions';
			const delayedB = Promise.withResolvers<Awaited<ReturnType<typeof updateChatModel>>>();
			mockUpdateChatModel
				.mockReturnValueOnce(delayedB.promise)
				.mockResolvedValueOnce({ success: true, chatId: 'chat-1', ...routeC });
			mockRunChat.mockResolvedValue({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-send',
				chatId: 'chat-1',
				turnId: 'turn-send',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			controller.handlePermissionModeChange('default');
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeC.model });
			deps.composerState.inputText = 'Send after settings';
			const send = controller.submitForChat('chat-1');
			await flushPromises();
			expect(mockRunChat).not.toHaveBeenCalled();

			delayedB.resolve({
				success: true,
				chatId: 'chat-1',
				...routeB,
				permissionMode: 'bypassPermissions',
			});
			expect(await send).toBe('accepted');
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				permissionMode: 'default',
			});
			expect(mockRunChat).toHaveBeenCalledOnce();
			expect(deps.sessions.byId['chat-1'].permissionMode).toBe('default');
		});

		it('blocks a waiting send when the mode write fails even though superseding C succeeds', async () => {
			const { deps, controller } = setup();
			deps.sessions.byId['chat-1'].permissionMode = 'bypassPermissions';
			const delayedB = Promise.withResolvers<Awaited<ReturnType<typeof updateChatModel>>>();
			mockUpdateChatModel
				.mockReturnValueOnce(delayedB.promise)
				.mockResolvedValueOnce({ success: true, chatId: 'chat-1', ...routeC });
			mockUpdateExecutionSettings.mockRejectedValueOnce(
				new ApiError(409, 'Busy', 'SESSION_BUSY', undefined, true),
			);
			mockRunChat.mockResolvedValue({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-send',
				chatId: 'chat-1',
				turnId: 'turn-send',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			controller.handlePermissionModeChange('default');
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeC.model });
			deps.composerState.inputText = 'Send after settings';
			const send = controller.submitForChat('chat-1');

			delayedB.resolve({
				success: true,
				chatId: 'chat-1',
				...routeB,
				permissionMode: 'bypassPermissions',
			});

			expect(await send).toBe('rejected');
			expect(mockUpdateExecutionSettings).toHaveBeenCalledTimes(1);
			expect(mockRunChat).not.toHaveBeenCalled();
		});

		it('keeps chat 1 delayed recovery when chat 2 picks a model before the refusal arrives', async () => {
			const { deps, controller } = setup();
			const delayedB = Promise.withResolvers<Awaited<ReturnType<typeof updateChatModel>>>();
			mockUpdateChatModel
				.mockReturnValueOnce(delayedB.promise)
				.mockResolvedValueOnce({ success: true, chatId: 'chat-2', ...routeC });

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			const other = createRunningChat({ id: 'chat-2' });
			deps.sessions.byId[other.id] = other;
			deps.sessions.selectedChatId = other.id;
			deps.sessions.selectedChat = other;
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeC.model });

			deps.sessions.selectedChatId = 'chat-1';
			deps.sessions.selectedChat = deps.sessions.byId['chat-1'];
			delayedB.reject(new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'));
			await settle(deps, 'chat-1');
			await settle(deps, other.id);

			controller.handlePermissionModeChange('acceptEdits');
			await settle(deps, 'chat-1');

			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(3);
			expect(mockUpdateChatModel).toHaveBeenNthCalledWith(2, {
				chatId: 'chat-2',
				expectedAgentOwnershipEpoch: 'epoch-1',
				...routeC,
			});
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({
				...base,
				...routeB,
				...combinedGuard,
				permissionMode: 'acceptEdits',
			});
		});

		it('applies queued Bypass then Default after a delayed recovery refusal repairs to B', async () => {
			const { deps, controller } = setup();
			const delayedB = Promise.withResolvers<Awaited<ReturnType<typeof updateChatModel>>>();
			const delayedList = Promise.withResolvers<void>();
			mockUpdateChatModel.mockReturnValueOnce(delayedB.promise);
			deps.sessions.quietRefreshChats.mockImplementationOnce(() =>
				delayedList.promise.then(() => undefined),
			);

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			controller.handlePermissionModeChange('bypassPermissions');
			controller.handlePermissionModeChange('default');
			expect(deps.sessions.byId['chat-1'].model).toBe(routeB.model);

			delayedB.reject(new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'));
			await flushPromises();
			expect(mockUpdateChatModel).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();

			delayedList.resolve();
			await settle(deps);

			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({
				...base,
				...routeB,
				...combinedGuard,
				permissionMode: 'bypassPermissions',
			});
			expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				permissionMode: 'default',
			});
			expect(deps.sessions.byId['chat-1'].permissionMode).toBe('default');
		});

		it('refuses a queued mode after a lost combined repair reply marks the route uncertain', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);
			expect(deps.sessions.settingsMutations.pendingFor('chat-1')).toBeNull();
			expect(deps.sessions.byId['chat-1'].model).toBe('sonnet');

			const refreshStarted = Promise.withResolvers<void>();
			const refresh = Promise.withResolvers<void>();
			deps.sessions.quietRefreshChats.mockImplementationOnce(async () => {
				refreshStarted.resolve();
				await refresh.promise;
				Object.assign(deps.sessions.byId['chat-1'], { ...routeB, permissionMode: 'default' });
			});
			mockUpdateChatModel.mockRejectedValueOnce(new TypeError('Synthetic lost reply'));
			controller.handlePermissionModeChange('default');
			await refreshStarted.promise;
			expect(deps.sessions.byId['chat-1'].model).toBe('sonnet');
			expect(deps.sessions.byId['chat-1'].permissionMode).toBe('default');

			controller.handlePermissionModeChange('bypassPermissions');
			const batch = deps.sessions.settingsMutations.pendingFor('chat-1');
			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);

			refresh.resolve();
			expect(await batch).toBe(false);
			await settle(deps);
			expect(deps.sessions.settingsMutations.pendingFor('chat-1')).toBeNull();
			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({
				...base,
				...routeB,
				...combinedGuard,
				permissionMode: 'default',
			});
			expect(deps.sessions.byId['chat-1']).toMatchObject({
				model: routeB.model,
				permissionMode: 'default',
			});

			mockUpdateExecutionSettings.mockResolvedValueOnce({
				success: true,
				chatId: 'chat-1',
				permissionMode: 'acceptEdits',
				agentSettings: deps.sessions.byId['chat-1'].agentSettings,
			});
			controller.handlePermissionModeChange('acceptEdits');
			expect(await deps.sessions.settingsMutations.pendingFor('chat-1')).toBe(true);
			expect(mockUpdateExecutionSettings).toHaveBeenCalledTimes(1);
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				permissionMode: 'acceptEdits',
			});
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
			expect(deps.sessions.byId['chat-1'].permissionMode).toBe('acceptEdits');
		});
	});
});
