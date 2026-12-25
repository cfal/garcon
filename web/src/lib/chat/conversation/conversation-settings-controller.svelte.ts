import { ApiError } from '$lib/api/client.js';
import { updateChatModel, updateExecutionSettings } from '$lib/api/chats.js';
import { effectiveExecutorId } from '$shared/executors';
import { withAgentSetting } from '$shared/agent-settings';
import {
	normalizeSupportedPermissionMode,
	normalizeSupportedThinkingMode,
} from '$shared/execution-defaults';
import type { AgentSettingDescriptor } from '$shared/agent-integration';
import { stableJsonStringify, type JsonObject, type JsonValue } from '$shared/json';
import type { ResolvedModelSelection } from '$shared/start-selection';
import type { PermissionMode, ThinkingMode } from '$shared/chat-modes';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type {
	ChatModelRoutePatch,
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
	readonly pendingAgentSelection: PendingAgentSelectionSettings;
}

interface HeldModelReplacement {
	readonly owner: string;
	readonly permissionMode: PermissionMode;
	readonly selection: ResolvedModelSelection;
	readonly source: string;
}

function isSettingsRecoveryRequired(error: unknown): boolean {
	return (
		error instanceof ApiError &&
		error.status === 409 &&
		error.errorCode === 'SETTINGS_RECOVERY_REQUIRED'
	);
}

function modelRoute(route: ChatModelRoutePatch): string {
	return stableJsonStringify([
		route.model,
		route.apiProviderId ?? null,
		route.modelEndpointId ?? null,
		route.modelProtocol ?? null,
	]);
}

function chatOwner(chat: ChatSessionRecord): string {
	return stableJsonStringify([
		chat.agentId,
		chat.agentOwnershipEpoch,
		effectiveExecutorId(chat.executorId),
		chat.projectPath,
	]);
}

function settingFailure(
	chatState: ConversationSettingsControllerOptions['chatState'],
	chatId: string,
	message: (detail: string) => string,
): (error: unknown) => void {
	return (error) =>
		chatState.appendLocalNoticeForChat(chatId, 'error', message(errorDetail(error)));
}

export class ConversationSettingsController {
	constructor(private readonly options: ConversationSettingsControllerOptions) {}

	#heldModelReplacements = new Map<string, HeldModelReplacement>();
	#modelChoices = new Map<string, symbol>();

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
		request: (
			epoch: string | undefined,
			confirmedModel: ChatModelRoutePatch | undefined,
		) => Promise<SettingsPatch>,
		onFailure: (error: unknown) => void,
	): void {
		const { sessions } = this.options;
		sessions.settingsMutations.change(chatId, setting, patch, {
			sessions,
			request,
			apply: (next) => this.#applyPatch(chatId, next),
			onFailure,
		});
	}

	async #patchModel(
		chatId: string,
		epoch: string | undefined,
		selection: ResolvedModelSelection,
		permissionMode?: PermissionMode,
	): Promise<SettingsPatch> {
		const response = await updateChatModel({
			chatId,
			expectedAgentOwnershipEpoch: epoch,
			...selection,
			...(permissionMode ? { ifSettingsRecoveryPending: true as const, permissionMode } : {}),
		});
		const mode = response.permissionMode ?? permissionMode;
		return {
			...(mode ? { permissionMode: mode } : {}),
			model: response.model,
			apiProviderId: response.apiProviderId ?? null,
			modelEndpointId: response.modelEndpointId ?? null,
			modelProtocol: response.modelProtocol ?? null,
		};
	}

	#beginModelChoice(chatId: string): symbol {
		const { byId } = this.options.sessions;
		for (const id of this.#heldModelReplacements.keys()) {
			if (!byId[id]) this.#heldModelReplacements.delete(id);
		}
		this.#heldModelReplacements.delete(chatId);
		const choice = Symbol(chatId);
		this.#modelChoices.set(chatId, choice);
		return choice;
	}

	#releaseModelChoice(chatId: string, choice: symbol): void {
		if (this.#modelChoices.get(chatId) === choice) this.#modelChoices.delete(chatId);
	}

	#discardModelChoice(chatId: string, choice: symbol): void {
		const pending = this.options.sessions.settingsMutations.pendingFor(chatId);
		if (pending) void pending.then(() => this.#releaseModelChoice(chatId, choice));
		else this.#releaseModelChoice(chatId, choice);
	}

	#isSuperseded(chatId: string, choice: symbol): boolean {
		const current = this.#modelChoices.get(chatId);
		return current !== undefined && current !== choice;
	}

	#heldReplacementFor(chatId: string): HeldModelReplacement | null {
		const held = this.#heldModelReplacements.get(chatId);
		if (!held) return null;
		const chat = this.options.sessions.byId[chatId];
		if (chat && chatOwner(chat) === held.owner && modelRoute(chat) === held.source) return held;
		this.#heldModelReplacements.delete(chatId);
		return null;
	}

	#heldReplacementForModeChoice(chatId: string): HeldModelReplacement | null {
		const held = this.#heldReplacementFor(chatId);
		const { byId, settingsMutations } = this.options.sessions;
		if (
			held &&
			settingsMutations.pendingFor(chatId) === null &&
			byId[chatId].permissionMode !== held.permissionMode
		) {
			this.#heldModelReplacements.delete(chatId);
			return null;
		}
		return held;
	}

	#reportModelFailure(
		chatId: string,
		selection: ResolvedModelSelection,
		choice: symbol,
		error: unknown,
	): void {
		const { sessions, chatState } = this.options;
		const chat = sessions.byId[chatId];
		if (!isSettingsRecoveryRequired(error) || !chat || this.#isSuperseded(chatId, choice)) {
			settingFailure(chatState, chatId, (detail) => m.chat_notice_failed_update_model({ detail }))(
				error,
			);
			return;
		}
		this.#heldModelReplacements.set(chatId, {
			owner: chatOwner(chat),
			permissionMode: chat.permissionMode,
			selection,
			source: modelRoute(chat),
		});
		chatState.appendLocalNoticeForChat(
			chatId,
			'info',
			m.chat_notice_model_awaiting_mode({ model: selection.model }),
		);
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
		this.#discardModelChoice(chatId, this.#beginModelChoice(chatId));
		void this.options.agentSwitch
			.switchAgent(chatId, next)
			.catch((error) =>
				this.options.chatState.appendLocalNoticeForChat(chatId, 'error', errorDetail(error)),
			);
	}

	handleModelChange(model: string): void {
		const { sessions, agentState, modelCatalog, chatState } = this.options;
		const chatId = sessions.selectedChatId;
		if (!chatId) return;
		const choice = this.#beginModelChoice(chatId);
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
			this.#discardModelChoice(chatId, choice);
			return;
		}
		if (this.#appliesOutsideDurableOwner(chatId, patch)) {
			this.#discardModelChoice(chatId, choice);
			return;
		}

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
			this.#discardModelChoice(chatId, choice);
			return;
		}

		this.#changeSetting(
			chatId,
			'model',
			selection,
			async (epoch) => {
				try {
					return await this.#patchModel(chatId, epoch, selection);
				} finally {
					this.#releaseModelChoice(chatId, choice);
				}
			},
			(error) => this.#reportModelFailure(chatId, selection, choice, error),
		);
	}

	handlePermissionModeChange(mode: PermissionMode): void {
		const { sessions, chatState } = this.options;
		const chatId = sessions.selectedChatId;
		if (!chatId) return;
		if (sessions.isDraft(chatId)) {
			sessions.patchDraftStartup(chatId, { permissionMode: mode });
			sessions.patchChat(chatId, { permissionMode: mode });
			return;
		}
		if (this.#appliesOutsideDurableOwner(chatId, { permissionMode: mode })) return;
		const held = this.#heldReplacementForModeChoice(chatId);
		const chat = sessions.byId[chatId];
		if (!chat) return;
		const owner = chatOwner(chat);
		const route = modelRoute(held?.selection ?? chat);
		const stale = () =>
			new ApiError(
				409,
				m.chat_notice_model_replacement_changed({
					model: held?.selection.model ?? chat.model ?? '',
				}),
				'STALE_CHAT_OWNERSHIP',
			);
		this.#changeSetting(
			chatId,
			'permissionMode',
			{ permissionMode: mode },
			async (epoch, confirmedModel) => {
				const current = sessions.byId[chatId];
				const replacement = this.#heldReplacementFor(chatId);
				if (replacement && modelRoute(replacement.selection) !== route) throw stale();
				if (
					!replacement &&
					(!current ||
						!confirmedModel ||
						chatOwner(current) !== owner ||
						modelRoute(confirmedModel) !== route)
				)
					throw stale();
				if (replacement) {
					try {
						return await this.#patchModel(chatId, epoch, replacement.selection, mode);
					} catch (error) {
						sessions.settingsMutations.modelRouteUncertain(chatId, epoch, replacement.selection);
						throw error;
					} finally {
						if (this.#heldModelReplacements.get(chatId) === replacement) {
							this.#heldModelReplacements.delete(chatId);
						}
					}
				}
				const response = await updateExecutionSettings({
					chatId,
					permissionMode: mode,
					expectedAgentOwnershipEpoch: epoch,
				});
				return { permissionMode: response.permissionMode ?? mode };
			},
			settingFailure(chatState, chatId, (detail) =>
				m.chat_notice_failed_update_permission_mode({ detail }),
			),
		);
	}

	handleThinkingModeChange(mode: ThinkingMode): void {
		const { sessions, chatState } = this.options;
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
			settingFailure(chatState, chatId, (detail) =>
				m.chat_notice_failed_update_thinking_mode({ detail }),
			),
		);
	}

	handleAgentSettingChange(descriptor: AgentSettingDescriptor, value: JsonValue): void {
		const { sessions, agentState, chatState } = this.options;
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
			settingFailure(chatState, chatId, (detail) =>
				m.chat_notice_failed_update_agent_mode({ detail }),
			),
		);
	}
}
