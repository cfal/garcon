import {
	changeIntent,
	isPermissionReviewCancelled,
	type CatalogLookup,
	type PermissionReviews,
} from './permission-review.svelte.js';
import { updateChatModel, updateExecutionSettings } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import { effectiveExecutorId } from '$shared/executors';
import { withAgentSetting } from '$shared/agent-settings';
import {
	normalizeSupportedPermissionMode,
	normalizeSupportedThinkingMode,
} from '$shared/execution-defaults';
import type { AgentSettingDescriptor } from '$shared/agent-integration';
import type { JsonObject, JsonValue } from '$shared/json';
import type { PermissionMode, ThinkingMode } from '$lib/types/chat';
import type {
	ChatSetting,
	ChatSettingsPatch as SettingsPatch,
} from '$lib/chat/sessions/chat-settings-mutations.js';
import type {
	AgentSwitchSelection,
	ConversationAgentSwitchService,
} from './conversation-agent-switch-service.js';
import type { SessionControllerDeps } from './conversation-session-controller.svelte.js';
import { errorDetail } from './conversation-submission-helpers.js';
import type { ConversationAgentTarget } from './conversation-agent-target.js';
import type { PendingAgentHandoffPatch } from './pending-agent-handoff-store.svelte.js';
import * as m from '$lib/paraglide/messages.js';

export type PendingAgentSelectionSettings = Pick<
	ConversationAgentTarget,
	'patchPending' | 'executionSettingsLocked' | 'showsActiveAgentSettings'
>;

export interface ConversationSettingsControllerOptions {
	get sessions(): Pick<
		SessionControllerDeps['sessions'],
		| 'selectedChatId'
		| 'selectedChat'
		| 'byId'
		| 'isDraft'
		| 'patchDraftStartup'
		| 'patchChat'
		| 'quietRefreshChats'
		| 'settingsMutations'
	>;
	get agentState(): Pick<
		SessionControllerDeps['agentState'],
		| 'agentId'
		| 'executorId'
		| 'model'
		| 'apiProviderId'
		| 'modelEndpointId'
		| 'modelProtocol'
		| 'permissionMode'
		| 'thinkingMode'
		| 'agentSettings'
		| 'setAgentSettings'
		| 'setModelSelection'
	>;
	get modelCatalog(): Pick<
		SessionControllerDeps['modelCatalog'],
		| 'selectionFor'
		| 'selectionValueFor'
		| 'isLocalModel'
		| 'getModelForSelection'
		| 'getPermissionModes'
		| 'getThinkingModes'
	>;
	get chatState(): Pick<SessionControllerDeps['chatState'], 'appendLocalNoticeForChat'>;
	get agentSwitch(): Pick<ConversationAgentSwitchService, 'switchAgent'>;
	readonly reviews: PermissionReviews;
	readonly catalog?: CatalogLookup;
	readonly pendingAgentSelection: PendingAgentSelectionSettings;
}

export class ConversationSettingsController {
	constructor(private readonly options: ConversationSettingsControllerOptions) {}

	#appliesOutsideDurableOwner(chatId: string, patch: PendingAgentHandoffPatch): boolean {
		const pending = this.options.pendingAgentSelection;
		if (pending.patchPending(chatId, patch)) return true;
		if (!pending.executionSettingsLocked(chatId)) return false;

		this.options.chatState.appendLocalNoticeForChat(
			chatId,
			'info',
			m.chat_notice_queued_agent_settings_locked(),
		);
		return true;
	}

	#changeSetting(
		chatId: string,
		setting: ChatSetting,
		patch: SettingsPatch,
		request: (epoch: string | undefined) => Promise<SettingsPatch>,
		failureMessage: (detail: string) => string,
	): void {
		const { sessions, chatState } = this.options;
		sessions.settingsMutations.change(chatId, setting, patch, {
			sessions,
			request,
			apply: (next) => this.#applyPatch(chatId, next),
			onFailure: (error) => {
				if (!isPermissionReviewCancelled(error))
					chatState.appendLocalNoticeForChat(chatId, 'error', failureMessage(errorDetail(error)));
			},
		});
	}

	#applyPatch(chatId: string, patch: SettingsPatch): void {
		const { sessions, agentState, modelCatalog } = this.options;
		sessions.patchChat(chatId, patch);
		if (
			sessions.selectedChatId !== chatId ||
			!this.options.pendingAgentSelection.showsActiveAgentSettings(chatId)
		)
			return;
		if ('model' in patch)
			agentState.setModelSelection({
				model: modelCatalog.selectionValueFor(
					agentState.agentId,
					patch.model ?? '',
					patch.modelEndpointId,
				),
				apiProviderId: patch.apiProviderId ?? null,
				modelEndpointId: patch.modelEndpointId ?? null,
				modelProtocol: patch.modelProtocol ?? null,
			});
		if ('permissionMode' in patch)
			agentState.permissionMode = normalizeSupportedPermissionMode(
				patch.permissionMode,
				modelCatalog.getPermissionModes(agentState.agentId),
			);
		if ('thinkingMode' in patch)
			agentState.thinkingMode = normalizeSupportedThinkingMode(
				patch.thinkingMode,
				modelCatalog.getThinkingModes(agentState.agentId, agentState.model),
			);
		if (patch.agentSettings) agentState.setAgentSettings(patch.agentSettings);
	}

	handleModelSelectionChange(next: AgentSwitchSelection): void {
		const chatId = this.options.sessions.selectedChatId;
		if (!chatId) return;
		const currentAgentId = this.options.agentState.agentId;
		if (
			next.agentId === currentAgentId &&
			effectiveExecutorId(next.executorId) ===
				effectiveExecutorId(this.options.agentState.executorId)
		) {
			this.handleModelChange(next.modelValue);
			return;
		}
		void this.options.agentSwitch.switchAgent(chatId, next).catch((error) => {
			if (!isPermissionReviewCancelled(error))
				this.options.chatState.appendLocalNoticeForChat(chatId, 'error', errorDetail(error));
		});
	}

	#settingsIntent(chatId: string, operation: 'permission' | 'settings', patch: SettingsPatch) {
		const { sessions, catalog } = this.options;
		const chat = sessions.byId[chatId];
		if (!chat) return null;
		const epoch = chat.agentOwnershipEpoch;
		return changeIntent(operation, chat, patch, catalog, () =>
			sessions.selectedChatId === chatId && sessions.byId[chatId]?.agentOwnershipEpoch === epoch
				? sessions.byId[chatId]
				: undefined,
		);
	}

	handleModelChange(model: string): void {
		const { sessions, agentState, modelCatalog, chatState } = this.options;
		const chatId = sessions.selectedChatId;
		if (!chatId) return;
		const agentId = agentState.agentId;
		const selection = modelCatalog.selectionFor(agentId, model);
		const thinkingMode = normalizeSupportedThinkingMode(
			agentState.thinkingMode,
			modelCatalog.getThinkingModes(agentId, model),
		);
		const patch = { ...selection, thinkingMode };
		if (sessions.isDraft(chatId)) {
			agentState.setModelSelection({
				model,
				apiProviderId: selection.apiProviderId,
				modelEndpointId: selection.modelEndpointId,
				modelProtocol: selection.modelProtocol,
			});
			agentState.thinkingMode = thinkingMode;
			sessions.patchDraftStartup(chatId, patch);
			sessions.patchChat(chatId, patch);
			return;
		}
		if (this.#appliesOutsideDurableOwner(chatId, patch)) return;

		const currentModel = sessions.selectedChat?.model ?? agentState.model;
		const currentEndpointId = sessions.selectedChat?.modelEndpointId ?? agentState.modelEndpointId;
		const previousSelection = modelCatalog.getModelForSelection(
			agentId,
			currentModel,
			currentEndpointId,
		);
		const wasLocal = modelCatalog.isLocalModel(agentId, currentModel, currentEndpointId);
		const isLocal = modelCatalog.isLocalModel(agentId, model, selection.modelEndpointId);
		if (previousSelection && wasLocal !== isLocal) {
			const target = isLocal ? m.chat_model_kind_local() : m.chat_model_kind_cloud();
			chatState.appendLocalNoticeForChat(
				chatId,
				'error',
				m.chat_notice_cannot_switch_model_mid_session({ target, model: selection.model }),
			);
			return;
		}

		const intent = this.#settingsIntent(chatId, 'settings', selection);
		this.#changeSetting(
			chatId,
			'model',
			selection,
			async (epoch) => {
				const request = {
					chatId,
					expectedAgentOwnershipEpoch: epoch,
					...selection,
				};
				const { response, mode } = await this.options.reviews.submit(
					intent,
					async (permissionConfirmation, mode) => {
						const response = await updateChatModel(
							permissionConfirmation
								? {
										...request,
										permissionMode: permissionConfirmation.target.permissionMode,
										permissionConfirmation,
									}
								: request,
						);
						return { response, mode: response.permissionMode ?? mode };
					},
				);
				return {
					...(mode ? { permissionMode: mode } : {}),
					model: response.model,
					apiProviderId: response.apiProviderId ?? null,
					modelEndpointId: response.modelEndpointId ?? null,
					modelProtocol: response.modelProtocol ?? null,
				};
			},
			(detail) => m.chat_notice_failed_update_model({ detail }),
		);
	}

	handlePermissionModeChange(mode: PermissionMode): void {
		const { sessions } = this.options;
		const chatId = sessions.selectedChatId;
		if (!chatId) return;
		if (sessions.isDraft(chatId)) {
			sessions.patchDraftStartup(chatId, { permissionMode: mode });
			sessions.patchChat(chatId, { permissionMode: mode });
			return;
		}
		if (this.#appliesOutsideDurableOwner(chatId, { permissionMode: mode })) return;
		const intent = this.#settingsIntent(chatId, 'permission', { permissionMode: mode });
		this.#changeSetting(
			chatId,
			'permissionMode',
			{ permissionMode: mode },
			async (epoch) => {
				if (!intent) throw new ApiError(409, m.chat_review_changed(), 'STALE_CHAT_OWNERSHIP');
				const request = { chatId, permissionMode: mode, expectedAgentOwnershipEpoch: epoch };
				const response = await this.options.reviews.submit(intent, (permissionConfirmation) =>
					updateExecutionSettings(
						permissionConfirmation ? { ...request, permissionConfirmation } : request,
					),
				);
				return { permissionMode: response.permissionMode ?? mode };
			},
			(detail) => m.chat_notice_failed_update_permission_mode({ detail }),
		);
	}

	handleThinkingModeChange(mode: ThinkingMode): void {
		const { sessions } = this.options;
		const chatId = sessions.selectedChatId;
		if (!chatId) return;
		if (sessions.isDraft(chatId)) {
			sessions.patchDraftStartup(chatId, { thinkingMode: mode });
			sessions.patchChat(chatId, { thinkingMode: mode });
			return;
		}
		if (this.#appliesOutsideDurableOwner(chatId, { thinkingMode: mode })) return;
		this.#changeSetting(
			chatId,
			'thinkingMode',
			{ thinkingMode: mode },
			async (epoch) => {
				const response = await updateExecutionSettings({
					chatId,
					thinkingMode: mode,
					expectedAgentOwnershipEpoch: epoch,
				});
				return { thinkingMode: response.thinkingMode ?? mode };
			},
			(detail) => m.chat_notice_failed_update_thinking_mode({ detail }),
		);
	}

	handleAgentSettingChange(descriptor: AgentSettingDescriptor, value: JsonValue): void {
		const { sessions, agentState } = this.options;
		const chatId = sessions.selectedChatId;
		if (!chatId) return;
		const previous = agentState.agentSettings;
		const next = withAgentSetting(previous, descriptor, value);
		if (next === previous) return;
		if (sessions.isDraft(chatId)) {
			agentState.setAgentSettings(next);
			sessions.patchDraftStartup(chatId, { agentSettings: next });
			sessions.patchChat(chatId, { agentSettings: next });
			return;
		}
		if (this.#appliesOutsideDurableOwner(chatId, { agentSettings: next })) return;
		const agentSettingsPatch: JsonObject = { [descriptor.key]: value };
		this.#changeSetting(
			chatId,
			'agentSettings',
			{ agentSettings: next },
			async (epoch) => {
				const response = await updateExecutionSettings({
					chatId,
					agentSettingsPatch,
					expectedAgentOwnershipEpoch: epoch,
				});
				return { agentSettings: response.agentSettings };
			},
			(detail) => m.chat_notice_failed_update_agent_mode({ detail }),
		);
	}
}
