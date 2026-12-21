import {
	changeIntent,
	PermissionReviews,
	type CatalogLookup,
} from '$lib/chat/conversation/permission-review.svelte.js';
import * as m from '$lib/paraglide/messages.js';
import { resolveArchiveReplacementChatId } from '$lib/chat/actions/archive-navigation';
import { forkFailureNotice, requestChatFork } from '$lib/chat/actions/fork-chat-request.js';
import { errorDetail } from '$lib/chat/conversation/conversation-submission-helpers.js';
import { HandoffForkConfirmationState } from '$lib/chat/conversation/handoff-fork-confirmation.svelte.js';
import { createClientChatId } from '$shared/client-chat-id';
import type { ChatArchiveMutation } from '$lib/chat/sessions/chat-sessions-contract';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type {
	ChatActionDialogsState,
	ChatProjectPathDialog,
} from './chat-action-dialogs-state.svelte';
import {
	getChatDetails,
	togglePinned,
	updateChatProjectPath,
	setChatParent,
} from '$lib/api/chats.js';
import { ApiError, ApiMutationOutcomeUnknownError } from '$lib/api/client.js';
import { resolveProject } from '$lib/api/project-resolution.js';
import { effectiveExecutorId } from '$shared/executors';
import type { ChatListEntry } from '$shared/chat-list';
import type { ChatTagsMutationResponse } from '$shared/chat-tag-mutations';

export interface ChatActionControllerDeps {
	catalog?: CatalogLookup;
	get chats(): ChatSessionRecord[];
	get displayedChatIds(): readonly string[];
	get selectedChatId(): string | null;
	projectPathRevision: (chatId: string) => number;
	pendingSettings: (chatId: string) => Promise<boolean> | null;
	onQuietRefresh: () => Promise<void> | void;
	isArchiveMutationPending: (chatId: string) => boolean;
	startArchivingChats: (chatIds: readonly string[]) => ChatArchiveMutation;
	startUnarchivingChats: (chatIds: readonly string[]) => ChatArchiveMutation;
	onSelectChat: (chatId: string) => void;
	onOpenForkedChat: (chatId: string, sourceChatId: string) => void;
	onNewChat: () => void;
	onDeleteChat: (chatId: string) => Promise<void> | void;
	onRenameChat: (chatId: string, newTitle: string) => Promise<void> | void;
	onProjectPathUpdated: (
		chatId: string,
		patch: { projectPath: string; permissionMode?: ChatSessionRecord['permissionMode'] },
	) => void;
	onUpsertServerChat: (entry: ChatListEntry) => void;
	replaceChatTags: (input: {
		chatId: string;
		expectedTags: readonly string[];
		tags: readonly string[];
	}) => Promise<ChatTagsMutationResponse>;
	onReloadChat?: (chatId: string) => Promise<void> | void;
	notifyError: (message: string) => void;
	showProgress: (key: string, message: string) => () => void;
	requestComposerFocus: () => void;
	requestSidebarRecenter: () => void;
}

export class ChatActionController {
	#projectPathRequestGeneration = new Map<string, symbol>();
	readonly #pendingForks = new Set<string>();
	readonly permissionReviews = new PermissionReviews();
	readonly handoffForkConfirmation = new HandoffForkConfirmationState();

	constructor(private readonly deps: ChatActionControllerDeps) {}

	async togglePinned(chatId: string): Promise<void> {
		if (this.deps.isArchiveMutationPending(chatId)) return;
		const chat = this.deps.chats.find((entry) => entry.id === chatId);
		const wasPinned = chat?.isPinned === true;
		await this.run(
			'Failed to toggle pinned:',
			(detail) => m.notifications_pin_chat_failed({ detail }),
			async () => {
				await togglePinned(chatId);
				await this.deps.onQuietRefresh();
				if (!wasPinned && this.deps.selectedChatId === chatId) {
					this.deps.requestSidebarRecenter();
				}
			},
		);
	}

	async toggleArchive(chatId: string): Promise<void> {
		const chat = this.deps.chats.find((entry) => entry.id === chatId);
		if (!chat || this.deps.isArchiveMutationPending(chatId)) return;
		const wasArchived = chat.isArchived;
		const isArchivingSelectedChat = !wasArchived && this.deps.selectedChatId === chatId;
		let replacementChatId: string | null = null;
		if (isArchivingSelectedChat) {
			replacementChatId = resolveArchiveReplacementChatId({
				archivingChatId: chatId,
				displayedChatIds: this.deps.displayedChatIds,
				isSelectableChat: (candidateId) => !this.deps.isArchiveMutationPending(candidateId),
			});
		}

		const mutation = wasArchived
			? this.deps.startUnarchivingChats([chatId])
			: this.deps.startArchivingChats([chatId]);
		if (!mutation.chatIds.includes(chatId)) return;

		if (isArchivingSelectedChat) {
			if (replacementChatId) this.deps.onSelectChat(replacementChatId);
			else this.deps.onNewChat();
		}

		await this.run(
			'Failed to toggle archive:',
			(detail) => m.notifications_archive_chat_failed({ detail }),
			async () => {
				await mutation.completion;
				if (wasArchived && this.deps.selectedChatId === chatId) {
					this.deps.requestSidebarRecenter();
				}
			},
		);
	}

	async confirmDelete(dialogs: ChatActionDialogsState): Promise<void> {
		const confirmation = dialogs.chatDeleteConfirmation;
		if (!confirmation) return;
		dialogs.clearDeleteConfirmation();
		await this.deps.onDeleteChat(confirmation.chatId);
	}

	async confirmRename(dialogs: ChatActionDialogsState, newName: string): Promise<void> {
		const confirmation = dialogs.chatRenameConfirmation;
		if (!confirmation) return;
		dialogs.clearRename();
		await this.deps.onRenameChat(confirmation.chatId, newName.trim());
		if (confirmation.chatId === this.deps.selectedChatId) {
			this.deps.requestComposerFocus();
		}
	}

	async loadDetails(chatId: string, dialogs: ChatActionDialogsState): Promise<void> {
		try {
			const details = await getChatDetails(chatId);
			dialogs.completeDetails(chatId, {
				firstMessage: details.firstMessage,
				createdAt: details.createdAt,
				lastActivityAt: details.lastActivityAt,
				agentSessionId: details.agentSessionId,
				transcriptSource: details.transcriptSource,
				carryOverSegments: details.carryOver?.segments ?? [],
			});
		} catch (error) {
			const message = error instanceof Error ? error.message : String(error);
			dialogs.failDetails(chatId, message || m.sidebar_details_error_loading());
		}
	}

	async updateTags(
		chatId: string,
		baseTags: readonly string[],
		tags: readonly string[],
	): Promise<void> {
		await this.deps.replaceChatTags({ chatId, expectedTags: baseTags, tags });
	}

	async updateProjectPath(target: ChatProjectPathDialog, projectPath: string): Promise<void> {
		const { chatId, currentProjectPath: expectedProjectPath } = target;
		const executorId = effectiveExecutorId(target.executorId);
		const matchesOwner = (chat: ChatSessionRecord | undefined) =>
			chat?.status === target.status &&
			chat.agentOwnershipEpoch === target.agentOwnershipEpoch &&
			effectiveExecutorId(chat.executorId) === executorId;
		const chat = this.deps.chats.find((entry) => entry.id === chatId);
		if (!matchesOwner(chat) || chat?.projectPath !== expectedProjectPath) {
			throw new Error(m.sidebar_project_path_errors_target_changed());
		}
		const initialPermissionMode = chat.permissionMode;
		const expectedRevision = this.deps.projectPathRevision(chatId);
		const generation = Symbol();
		this.#projectPathRequestGeneration.set(chatId, generation);
		let nextPath: string;
		let nextMode: ChatSessionRecord['permissionMode'] | undefined;
		try {
			if (target.status === 'draft') {
				const result = await resolveProject(
					{ kind: 'path', executorId, projectPath },
					new AbortController().signal,
				);
				if (result.resolution.kind !== 'available')
					throw new Error(m.workspace_project_unavailable());
				nextPath = result.resolution.effectiveProjectKey;
			} else {
				if (!target.agentOwnershipEpoch)
					throw new Error(m.sidebar_project_path_errors_target_changed());
				const selected = this.deps.selectedChatId;
				const intent = changeIntent('project', chat, { projectPath }, this.deps.catalog, () => {
					const live = this.deps.chats.find((entry) => entry.id === chatId);
					return matchesOwner(live) &&
						this.deps.selectedChatId === selected &&
						this.deps.projectPathRevision(chatId) === expectedRevision &&
						this.#projectPathRequestGeneration.get(chatId) === generation
						? live
						: undefined;
				});
				const request = {
					chatId,
					projectPath,
					expectedProjectPath,
					expectedExecutorId: executorId,
					expectedAgentOwnershipEpoch: target.agentOwnershipEpoch,
				};
				const result = await this.permissionReviews.submit(
					intent,
					async (permissionConfirmation, mode) => {
						const response = await updateChatProjectPath(
							permissionConfirmation ? { ...request, permissionConfirmation } : request,
						);
						return { projectPath: response.projectPath, mode };
					},
				);
				nextPath = result.projectPath;
				nextMode = result.mode;
			}
			if (this.#projectPathRequestGeneration.get(chatId) !== generation) return;
		} catch (error) {
			if (
				target.status !== 'draft' &&
				(!(error instanceof ApiError) ||
					error.status >= 500 ||
					error.errorCode === 'STALE_CHAT_OWNERSHIP')
			) {
				await this.deps.onQuietRefresh();
			}
			throw error;
		} finally {
			if (this.#projectPathRequestGeneration.get(chatId) === generation) {
				this.#projectPathRequestGeneration.delete(chatId);
			}
		}
		const current = this.deps.chats.find((entry) => entry.id === chatId);
		if (!matchesOwner(current)) return;
		if (
			nextMode !== undefined &&
			(this.deps.projectPathRevision(chatId) !== expectedRevision ||
				current?.permissionMode !== initialPermissionMode)
		) {
			await this.deps.onQuietRefresh();
			return;
		}
		const currentProjectPath = current?.projectPath;
		if (
			currentProjectPath !== nextPath &&
			(currentProjectPath !== expectedProjectPath ||
				this.deps.projectPathRevision(chatId) !== expectedRevision)
		)
			return;
		this.deps.onProjectPathUpdated(chatId, {
			projectPath: nextPath,
			...(nextMode ? { permissionMode: nextMode } : {}),
		});
	}

	async setParent(chatId: string, parentChatId: string | null): Promise<void> {
		try {
			await setChatParent({ chatId, parentChatId });
		} catch (error) {
			if (error instanceof ApiMutationOutcomeUnknownError) await this.deps.onQuietRefresh();
			throw error;
		}
		await this.deps.onQuietRefresh();
	}

	async forkChat(sourceChatId: string): Promise<void> {
		if (this.#pendingForks.has(sourceChatId)) return;
		this.#pendingForks.add(sourceChatId);
		const dismiss = this.deps.showProgress(`fork:${sourceChatId}`, m.chat_notice_forking_chat());
		try {
			const pending = this.deps.pendingSettings(sourceChatId);
			if (pending) {
				const source = this.deps.chats.find((chat) => chat.id === sourceChatId);
				if (!source) return;
				const { agentId, executorId, agentOwnershipEpoch } = source;
				if (!(await pending)) return;
				const current = this.deps.chats.find((chat) => chat.id === sourceChatId);
				if (
					!current ||
					current.agentId !== agentId ||
					current.executorId !== executorId ||
					current.agentOwnershipEpoch !== agentOwnershipEpoch
				)
					return;
			}
			const result = await requestChatFork({ sourceChatId, chatId: createClientChatId() }, () =>
				this.handoffForkConfirmation.ask(),
			);
			if (!result) return;
			this.deps.onUpsertServerChat(result.chat);
			this.deps.onOpenForkedChat(result.chat.id, sourceChatId);
		} catch (error) {
			console.error('Failed to fork chat:', error);
			this.deps.notifyError(forkFailureNotice(error));
		} finally {
			dismiss();
			this.#pendingForks.delete(sourceChatId);
		}
	}

	async reloadChat(chatId: string): Promise<void> {
		if (!this.deps.onReloadChat) return;
		await this.run(
			'Failed to reload chat from native history:',
			(detail) => m.sidebar_chats_reload_failed({ detail }),
			async () => {
				await this.deps.onReloadChat?.(chatId);
			},
		);
	}

	private async run(
		logMessage: string,
		failureMessage: (detail: string) => string,
		fn: () => Promise<void>,
	): Promise<void> {
		try {
			await fn();
		} catch (error) {
			console.error(logMessage, error);
			this.deps.notifyError(failureMessage(errorDetail(error)));
		}
	}
}
