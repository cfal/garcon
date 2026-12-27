import { formatRequestErrorMessage } from '$lib/api/request-error-message.js';
import { RecentChatHistoryState } from './recent-chat-history.svelte.js';
import { ChatPresentationFallbackState } from './chat-presentation-fallback.svelte.js';
import { SvelteMap } from 'svelte/reactivity';
import {
	CHAT_LIST_RETRY_DELAYS_MS,
	ChatListFetchCoordinator,
	retryableChatListError,
	type ChatListFetchOutcome,
} from './chat-list-fetch-coordinator.js';

import {
	deleteChat as deleteChatApi,
	generateChatTitle,
	listChats,
	setChatArchived as setChatArchivedApi,
} from '$lib/api/chats.js';
import { ChatTitleController } from './chat-title-controller.js';
import { ChatSettingsMutations } from './chat-settings-mutations.js';
import { ChatSelectionWriter } from './chat-selection-writer.js';
import {
	EMPTY_WORKFLOW_LIST,
	type ChatSessionRecord,
	type ChatStartupConfig,
	type WorkflowListProjection,
} from '$lib/chat/sessions/chat-session-types';
import * as m from '$lib/paraglide/messages.js';
import type { ChatListEntry } from '$shared/chat-list';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import type { ChatProcessingEntry, ChatProcessingPhase } from '$shared/chat-types';
import type {
	ApplyChatTagDeltaRequest,
	ChatTagsMutationResponse,
	CommandTagMutationOutcome,
	RecoverChatTagsResponse,
	ReplaceChatTagsRequest,
	TransitionChatTagsRequest,
} from '$shared/chat-tag-mutations';
import {
	ChatArchiveProjectionState,
	insertIntoArchivedBand,
	type ArchiveMutationSettlement,
	type ChatArchiveProjectionOperation,
} from './chat-archive-projection-state.svelte.js';
import {
	ChatProjectBindingState,
	type ProjectPathChangedListener,
} from './chat-project-binding-state.js';
import { ChatTagMutationController } from './chat-tag-mutation-controller.js';
import type {
	ChatArchiveMutation,
	ChatListLoadStatus,
	ChatProcessingTransition,
	ChatSessionsPort,
	ChatSessionsStoreDeps,
	ChatTagReconciliationKind,
} from './chat-sessions-contract.js';
import {
	groupChatChildrenByParent,
	insertServerEntry,
	normalizeExecutionFields,
	reconcileActivityProjection,
	sameRecord,
	toDraftRecord,
	toRecord,
} from './chat-session-records.js';

type ActivityUpdate = Pick<ChatSessionRecord, 'activityStatus' | 'activeOrderAt'>;

export class ChatSessionsStore implements ChatSessionsPort {
	readonly settingsMutations = new ChatSettingsMutations();
	#baseById = $state.raw<Record<string, ChatSessionRecord>>({});
	#baseOrder = $state.raw<string[]>([]);
	#workflowList = $state.raw<WorkflowListProjection>(EMPTY_WORKFLOW_LIST);
	selectedChatId = $state<string | null>(null);
	lastSelectedChatId = $state<string | null>(null);
	readonly #recentHistory = new RecentChatHistoryState();
	startupByChatId = $state.raw<Record<string, ChatStartupConfig>>({});
	isLoadingChats = $state(true);
	chatListStatus = $state<ChatListLoadStatus>('loading');
	chatListError = $state<string | null>(null);
	#deps: ChatSessionsStoreDeps;
	#fetchController: AbortController | null = null;
	readonly #presentationFallback = new ChatPresentationFallbackState();
	readonly #fetchCoordinator = new ChatListFetchCoordinator({
		onLoadingIntent: () => {
			if (this.chatListStatus !== 'ready' || this.chatListError !== null) this.isLoadingChats = true;
		},
		onRetire: () => {
			this.#fetchController?.abort();
			this.isLoadingChats = false;
		},
		onClearList: () => this.#clearList(),
		onReplaceController: () => this.#replaceControllerCatalog(),
		execute: (showLoading, generation) => this.#runFetch(showLoading, generation),
	});
	#fetchActivityUpdates: Map<string, ActivityUpdate> | null = null;
	#fetchRemovedChatIds: Set<string> | null = null;
	#latestSuccessfulFetchGeneration = 0;
	readonly #refreshListeners = new Set<(generation: number) => void>();
	readonly #fetchStartListeners = new Set<(generation: number) => void>();
	#nextServerEntryGeneration = 0;
	readonly #titles: ChatTitleController;
	readonly #serverEntryGenerationByChatId = new Map<string, number>();
	readonly #serverEntryFetchGenerationByChatId = new Map<string, number>();
	readonly #tags: ChatTagMutationController;
	readonly #selectionWriter: ChatSelectionWriter;
	#processingSnapshot = $state.raw<Map<string, ChatProcessingPhase> | null>(null);
	readonly #processingOverrides = new SvelteMap<string, ChatProcessingPhase | null>();
	readonly #archiveProjection = new ChatArchiveProjectionState();
	readonly #projectBindings = new ChatProjectBindingState();

	#byId = $derived.by(() => this.#archiveProjection.projectRecords(this.#baseById));
	#order = $derived.by(() => this.#archiveProjection.projectOrder(this.#baseOrder, this.#byId));
	#sidebarOrder = $derived.by(() => {
		const archivedRunIds = new Set(
			this.#workflowList.workflowRuns.filter((run) => run.isArchived).map((run) => run.runId),
		);
		return this.#archiveProjection.projectSidebarOrder(
			this.#workflowList.sidebarOrder,
			this.#byId,
			archivedRunIds,
		);
	});

	#selectedChat = $derived.by(() => {
		if (!this.selectedChatId) return null;
		return this.#byId[this.selectedChatId] ?? null;
	});

	#orderedChats = $derived.by(() =>
		this.#order
			.map((id) => this.#byId[id])
			.filter((chat): chat is ChatSessionRecord => Boolean(chat)),
	);

	#childrenByParent = $derived(groupChatChildrenByParent(this.#orderedChats));

	get childrenByParent(): ReadonlyMap<string, readonly ChatSessionRecord[]> {
		return this.#childrenByParent;
	}

	constructor(deps: ChatSessionsStoreDeps = {}) {
		this.#deps = deps;
		this.#tags = new ChatTagMutationController({
			api: deps,
			getChat: chatId => this.#baseById[chatId],
			patchDraftTags: (chatId, tags) => this.patchDraftStartup(chatId, { tags }),
			patchTags: (chatId, tags) => this.patchChat(chatId, { tags }),
			refreshChats: () => this.quietRefreshChats(),
			entryGeneration: chatId => this.#serverEntryGenerationByChatId.get(chatId) ?? 0,
			fetchGeneration: () => this.#fetchCoordinator.generation,
		});
		this.#selectionWriter = new ChatSelectionWriter({
			deps,
			onConfirmed: (chatId) => { this.lastSelectedChatId = chatId; },
		});
		this.#titles = new ChatTitleController({
			sessions: this,
			deps,
			readServerEntryGeneration: () => this.#nextServerEntryGeneration,
		});
	}

	get selectedChat(): ChatSessionRecord | null {
		return this.#selectedChat;
	}

	get byId(): Record<string, ChatSessionRecord> {
		return this.#byId;
	}

	chatForPresentation(chatId: string): ChatSessionRecord | null {
		return this.#presentationFallback.forChat(chatId, this.#byId[chatId]);
	}

	set byId(records: Record<string, ChatSessionRecord>) {
		this.#baseById = records;
		this.#pruneSnapshotGenerations(records);
	}

	get order(): string[] {
		return this.#order;
	}

	set order(chatIds: string[]) {
		this.#baseOrder = chatIds;
	}

	get orderedChats(): ChatSessionRecord[] {
		return this.#orderedChats;
	}

	get workflowRuns(): readonly WorkflowSidebarRun[] {
		return this.#workflowList.workflowRuns;
	}

	get workflowRunsAvailable(): boolean {
		return this.#workflowList.workflowRunsAvailable;
	}

	get sidebarOrder(): readonly string[] {
		return this.#sidebarOrder;
	}

	get pendingTagMutationChatIds(): ReadonlySet<string> {
		return this.#tags.pendingTagMutationChatIds;
	}

	get tagRecoveryRequiredChatIds(): ReadonlySet<string> {
		return this.#tags.tagRecoveryRequiredChatIds;
	}

	tagReconciliationKind(chatId: string): ChatTagReconciliationKind {
		return this.#tags.tagReconciliationKind(chatId);
	}

	setSelectedChatId(chatId: string | null): void {
		if (this.#presentationFallback.record?.id !== chatId) this.#presentationFallback.clear();
		this.selectedChatId = chatId;
		if (chatId) this.#recentHistory.visit(chatId);
	}

	get recentChats(): readonly ChatSessionRecord[] {
		return this.#recentHistory.rankChats(this.#orderedChats);
	}

	setOwner(
		owner: string | null,
		options: { active?: boolean; verifiedLogout?: boolean } = {},
	): void {
		this.#fetchCoordinator.setOwner(owner, options);
	}

	setConnected(connected: boolean): void {
		this.#fetchCoordinator.setConnected(connected);
	}

	confirmController(serverInstanceId: string): void {
		this.#fetchCoordinator.confirmController(serverInstanceId);
	}

	#replaceControllerCatalog(): void {
		this.#presentationFallback.retainThroughReplacement(
			this.selectedChatId,
			this.selectedChatId ? this.#baseById[this.selectedChatId] : undefined,
		);
		this.lastSelectedChatId = null;
		this.#clearCatalog();
	}

	#clearList(): void {
		this.#presentationFallback.clear();
		this.selectedChatId = null;
		this.lastSelectedChatId = null;
		this.#clearCatalog();
	}

	#clearCatalog(): void {
		for (const chat of Object.values(this.#baseById)) {
			if (chat.status !== 'draft') this.#projectBindings.publish(chat.id, null);
		}
		this.#baseById = {};
		this.#baseOrder = [];
		this.#workflowList = EMPTY_WORKFLOW_LIST;
		this.startupByChatId = {};
		this.#processingSnapshot = null;
		this.#processingOverrides.clear();
		this.#latestSuccessfulFetchGeneration = 0;
		this.chatListStatus = 'loading';
		this.chatListError = null;
		this.isLoadingChats = false;
		this.#pruneSnapshotGenerations({});
	}

	#failFetch(): ChatListFetchOutcome {
		if (this.#presentationFallback.failReplacement(this.selectedChatId, this.#baseById)) {
			this.selectedChatId = null;
		}
		return 'failed';
	}

	async #runFetch(showLoading: boolean, fetchGeneration: number): Promise<ChatListFetchOutcome> {
		const ownerEpoch = this.#fetchCoordinator.authorityEpoch;
		const activityUpdates = new Map<string, ActivityUpdate>();
		this.#fetchActivityUpdates = activityUpdates;
		const removedChatIds = new Set<string>();
		this.#fetchRemovedChatIds = removedChatIds;
		const initial = this.chatListStatus !== 'ready';
		try {
			for (let attempt = 0; attempt <= CHAT_LIST_RETRY_DELAYS_MS.length; attempt += 1) {
				if (ownerEpoch !== this.#fetchCoordinator.authorityEpoch || !this.#fetchCoordinator.available) return 'abandoned';
				const controller = new AbortController();
				this.#fetchController = controller;
				if (showLoading || attempt > 0) this.isLoadingChats = true;
				if (attempt === 0 && showLoading && initial) this.chatListStatus = 'loading';
				try {
					const fetchChats = this.#deps.listChats ?? listChats;
					const projectPathRevisions = this.#projectBindings.captureRevisions();
					const serverEntryGeneration = this.#nextServerEntryGeneration;
					const titleRevision = this.#titles.revision;
					for (const listener of this.#fetchStartListeners) listener(fetchGeneration);
					const res = await fetchChats({ signal: controller.signal });
					if (ownerEpoch !== this.#fetchCoordinator.authorityEpoch || controller.signal.aborted) return 'abandoned';
					if (
						serverEntryGeneration !== this.#nextServerEntryGeneration ||
						titleRevision !== this.#titles.revision
					) {
						return 'superseded';
					}
					this.lastSelectedChatId =
						typeof res.lastSelectedChatId === 'string' ? res.lastSelectedChatId : null;
					this.#upsertFromServer((res.sessions ?? []).filter(entry => !removedChatIds.has(entry.id)), projectPathRevisions, fetchGeneration, activityUpdates);
					this.#presentationFallback.clear();
					const { workflowRuns, sidebarOrder, workflowRunsAvailable } = res;
					this.#workflowList = { workflowRuns, sidebarOrder, workflowRunsAvailable };
					this.#tags.reconciliation.settleFetch(fetchGeneration);
					this.#latestSuccessfulFetchGeneration = fetchGeneration;
					this.chatListStatus = 'ready';
					this.chatListError = null;
					for (const listener of this.#refreshListeners) listener(fetchGeneration);
					return 'accepted';
				} catch (err) {
					if (ownerEpoch !== this.#fetchCoordinator.authorityEpoch || controller.signal.aborted) return 'abandoned';
					this.chatListError = formatRequestErrorMessage(err);
					if (initial) this.chatListStatus = 'error';
					this.isLoadingChats = false;
					const retryDelay = CHAT_LIST_RETRY_DELAYS_MS[attempt];
					if (retryDelay === undefined || !retryableChatListError(err)) {
						const prefix = showLoading ? 'Failed to fetch chats' : 'Quiet refresh failed';
						console.error(`[ChatSessionsStore] ${prefix}:`, err);
						this.#deps.notifyError?.(m.notifications_refresh_chats_failed());
						return this.#failFetch();
					}
				} finally {
					if (this.#fetchController === controller) this.#fetchController = null;
					if (
						(showLoading || attempt > 0) &&
						!controller.signal.aborted &&
						ownerEpoch === this.#fetchCoordinator.authorityEpoch
					) {
						this.isLoadingChats = false;
					}
				}
				const retryDelay = CHAT_LIST_RETRY_DELAYS_MS[attempt];
				if (retryDelay === undefined) return this.#failFetch();
				if (!(await this.#fetchCoordinator.waitForRetry(retryDelay))) return 'abandoned';
			}
			return this.#failFetch();
		} finally {
			if (this.#fetchActivityUpdates === activityUpdates) this.#fetchActivityUpdates = null;
			if (this.#fetchRemovedChatIds === removedChatIds) this.#fetchRemovedChatIds = null;
		}
	}

	async refreshChats(): Promise<void> {
		await this.#fetchCoordinator.refresh(true);
	}

	async quietRefreshChats(): Promise<void> {
		await this.#fetchCoordinator.refresh(false);
	}

	async refreshAfterReconnect(initialConnection = false): Promise<void> {
		await this.#fetchCoordinator.refreshAfterReconnect(initialConnection, this.chatListStatus);
	}

	async retryChatList(): Promise<void> {
		const previous = this.#fetchController;
		const pending = this.#fetchCoordinator.refresh(true);
		this.#fetchCoordinator.cancelRetry();
		previous?.abort();
		await pending;
	}

	onChatListFetchStart(callback: (generation: number) => void): () => void {
		this.#fetchStartListeners.add(callback);
		return () => this.#fetchStartListeners.delete(callback);
	}

	onChatListRefresh(callback: (generation: number) => void): () => void {
		this.#refreshListeners.add(callback);
		return () => this.#refreshListeners.delete(callback);
	}

	onNextChatListRefresh(callback: () => void): () => void {
		const startedBefore = this.#fetchCoordinator.generation;
		const unsubscribe = this.onChatListRefresh((generation) => {
			if (generation <= startedBefore) return;
			unsubscribe();
			callback();
		});
		return unsubscribe;
	}

	async refreshOrderSnapshot(): Promise<boolean> {
		return this.#fetchCoordinator.refresh(false);
	}

	isArchiveMutationPending(chatId: string): boolean {
		return this.#archiveProjection.isPending(chatId);
	}

	isChatOptimisticallyArchived(chatId: string): boolean {
		return this.#archiveProjection.isOptimisticallyArchived(chatId);
	}

	startArchivingChats(chatIds: readonly string[]): ChatArchiveMutation {
		return this.#startArchiveMutation(chatIds, true);
	}

	startUnarchivingChats(chatIds: readonly string[]): ChatArchiveMutation {
		return this.#startArchiveMutation(chatIds, false);
	}

	#startArchiveMutation(chatIds: readonly string[], targetArchived: boolean): ChatArchiveMutation {
		const operation = this.#archiveProjection.admit(this.#byId, chatIds, targetArchived);
		return {
			chatIds: operation.chatIds,
			completion: this.#executeArchiveMutation(operation),
		};
	}

	async #executeArchiveMutation(operation: ChatArchiveProjectionOperation): Promise<void> {
		if (operation.chatIds.length === 0) return;
		const setRemoteArchived = this.#deps.setChatArchived ?? setChatArchivedApi;
		const settlements = await Promise.all(
			operation.chatIds.map((chatId) =>
				this.#settleArchiveMutation(chatId, operation.targetArchived, setRemoteArchived),
			),
		);
		await this.#fetchCoordinator.refresh(false);

		if (operation.targetArchived) {
			this.#applyAcknowledgedArchives(settlements);
		}
		this.#archiveProjection.complete(operation);

		for (const { chatId, result } of settlements) {
			if (result.status === 'rejected') throw result.reason;
			if (!result.value.success || result.value.isArchived !== operation.targetArchived) {
				throw new Error(`Archive mutation did not reach the requested state for ${chatId}`);
			}
		}
	}

	async #settleArchiveMutation(
		chatId: string,
		isArchived: boolean,
		setRemoteArchived: typeof setChatArchivedApi,
	): Promise<ArchiveMutationSettlement> {
		await Promise.resolve();
		let result: ArchiveMutationSettlement['result'];
		try {
			const value = await setRemoteArchived({ chatId, isArchived });
			result = { status: 'fulfilled', value };
		} catch (reason) {
			result = { status: 'rejected', reason };
		}

		return {
			chatId,
			result,
			requiredRefreshGeneration: this.#fetchCoordinator.generation + 1,
			serverEntryGenerationAtSettlement: this.#serverEntryGenerationByChatId.get(chatId) ?? 0,
		};
	}

	#applyAcknowledgedArchives(settlements: ArchiveMutationSettlement[]): void {
		const archivedIds: string[] = [];
		let nextById = this.#baseById;
		for (const settlement of settlements) {
			const { chatId } = settlement;
			if (!this.#shouldApplyAcknowledgedArchive(settlement)) continue;
			const chat = this.#baseById[chatId];
			if (!chat) continue;
			if (nextById === this.#baseById) nextById = { ...this.#baseById };
			nextById[chatId] = {
				...chat,
				isArchived: true,
				isPinned: false,
				orderGroup: 'archived',
			};
			archivedIds.push(chatId);
		}
		if (archivedIds.length === 0) return;

		const nextOrder = insertIntoArchivedBand(
			this.#baseOrder,
			archivedIds,
			(chatId) => nextById[chatId]?.orderGroup === 'archived',
		);
		const archivedRunIds = new Set(
			this.#workflowList.workflowRuns.filter((run) => run.isArchived).map((run) => run.runId),
		);
		const sidebarOrder = insertIntoArchivedBand(
			this.#workflowList.sidebarOrder,
			archivedIds,
			(id) => nextById[id]?.orderGroup === 'archived' || archivedRunIds.has(id),
		);
		this.#baseById = nextById;
		this.#baseOrder = nextOrder;
		this.#workflowList = { ...this.#workflowList, sidebarOrder };
	}

	#shouldApplyAcknowledgedArchive(settlement: ArchiveMutationSettlement): boolean {
		if (this.#latestSuccessfulFetchGeneration >= settlement.requiredRefreshGeneration) {
			return false;
		}
		const serverEntryGeneration = this.#serverEntryGenerationByChatId.get(settlement.chatId) ?? 0;
		if (serverEntryGeneration > settlement.serverEntryGenerationAtSettlement) {
			const sourceFetchGeneration = this.#serverEntryFetchGenerationByChatId.get(settlement.chatId);
			if (
				sourceFetchGeneration === undefined
				|| sourceFetchGeneration >= settlement.requiredRefreshGeneration
			) return false;
		}

		const { result } = settlement;
		return result.status === 'fulfilled' && result.value.success && result.value.isArchived;
	}

	async deleteRemoteChat(chatId: string): Promise<void> {
		try {
			const removeRemoteChat = this.#deps.deleteChat ?? deleteChatApi;
			await removeRemoteChat(chatId);
		} catch (err) {
			console.error('[ChatSessionsStore] Delete failed:', err);
			this.#deps.notifyError?.(err instanceof Error ? err.message : m.notifications_delete_chat_failed());
			await this.quietRefreshChats();
		}
	}

	renameChat(chatId: string, newTitle: string): Promise<boolean> {
		return this.#titles.renameChat(chatId, newTitle);
	}

	replaceChatTags(request: ReplaceChatTagsRequest): Promise<ChatTagsMutationResponse> {
		return this.#tags.replaceChatTags(request);
	}

	applyChatTagDelta(request: ApplyChatTagDeltaRequest): Promise<ChatTagsMutationResponse> {
		return this.#tags.applyChatTagDelta(request);
	}

	transitionChatTags(request: TransitionChatTagsRequest): Promise<ChatTagsMutationResponse> {
		return this.#tags.transitionChatTags(request);
	}

	recoverChatTags(chatId: string): Promise<RecoverChatTagsResponse> {
		return this.#tags.recoverChatTags(chatId);
	}

	retryTagReconciliation(chatId: string): Promise<void> {
		return this.#tags.retryTagReconciliation(chatId);
	}

	observeCommandTagMutation(chatId: string, outcome: CommandTagMutationOutcome): Promise<void> {
		return this.#tags.observeCommandTagMutation(chatId, outcome);
	}

	reconcileAcceptedHandoffProjection(entry: ChatListEntry): void {
		const current = this.#baseById[entry.id];
		if (!current) {
			this.#mergeServerEntry(entry, false);
		} else {
		this.patchChat(entry.id, {
				executorId: entry.executorId ?? 'local',
				projectPath: entry.projectPath,
				agentId: entry.agentId as ChatSessionRecord['agentId'],
				agentOwnershipEpoch: entry.agentOwnershipEpoch,
				model: entry.model,
				apiProviderId: entry.apiProviderId ?? null,
				modelEndpointId: entry.modelEndpointId ?? null,
				modelProtocol: entry.modelProtocol ?? null,
				permissionMode: entry.permissionMode,
				thinkingMode: entry.thinkingMode,
				agentSettings: entry.agentSettings,
			});
			this.#serverEntryGenerationByChatId.set(entry.id, ++this.#nextServerEntryGeneration);
			this.#serverEntryFetchGenerationByChatId.delete(entry.id);
		}
		void this.quietRefreshChats();
	}

	async generateChatTitleFromMessage(
		chatId: string,
		message: string,
		messageSeq?: number,
	): Promise<void> {
		try {
			const generateRemoteTitle = this.#deps.generateChatTitle ?? generateChatTitle;
			const response = await generateRemoteTitle({
				chatId,
				message,
				...(messageSeq === undefined ? {} : { messageSeq }),
			});
			this.patchChat(chatId, { title: response.title });
		} catch (err) {
			console.error('[ChatSessionsStore] Title generation failed:', err);
			this.#deps.notifyError?.(m.notifications_generate_chat_title_failed());
		}
	}

	rememberSelectedChat(chatId: string | null): void {
		this.#selectionWriter.remember(chatId);
	}

	hasChat(chatId: string): boolean {
		return chatId in this.#baseById;
	}

	isDraft(chatId: string): boolean {
		return this.#baseById[chatId]?.status === 'draft';
	}

	upsertFromServer(sessions: ChatListEntry[]): void {
		this.#upsertFromServer(sessions);
	}

	#upsertFromServer(
		sessions: ChatListEntry[],
		requestProjectPathRevisions?: ReadonlyMap<string, number>,
		fetchGeneration?: number,
		activityUpdates?: ReadonlyMap<string, ActivityUpdate>,
	): void {
		const nextById: Record<string, ChatSessionRecord> = {};
		const nextOrder: string[] = [];
		const previousServerChatIds = new Set(
			Object.values(this.#baseById)
				.filter((record) => record.status !== 'draft')
				.map((record) => record.id),
		);

		for (const [id, record] of Object.entries(this.#baseById)) {
			if (record.status === 'draft') {
				nextById[id] = record;
			}
		}

		const startupIdsToRemove: string[] = [];

		for (const session of sessions) {
			let next = toRecord(session);
			const activity = activityUpdates?.get(next.id);
			if (activity) Object.assign(next, activity);
			next.processingPhase = this.#resolveProcessing(next.id, next.processingPhase);
			next.isProcessing = next.processingPhase !== null;
			if (!next.isProcessing) next.activeOrderAt = undefined;
			const prev = this.#baseById[next.id];
			next = this.#projectBindings.reconcileFetchedRecord(next, prev, requestProjectPathRevisions);
			next = this.#tags.reconciliation.preserveSettledTags(next, prev, fetchGeneration);
			reconcileActivityProjection(prev, next);
			if (prev && sameRecord(prev, next)) {
				nextById[next.id] = prev;
			} else {
				nextById[next.id] = next;
			}
			nextOrder.push(next.id);
			this.#serverEntryGenerationByChatId.set(next.id, ++this.#nextServerEntryGeneration);
			if (fetchGeneration === undefined) {
				this.#serverEntryFetchGenerationByChatId.delete(next.id);
			} else {
				this.#serverEntryFetchGenerationByChatId.set(next.id, fetchGeneration);
			}

			if (this.startupByChatId[next.id]) {
				startupIdsToRemove.push(next.id);
			}
		}

		if (startupIdsToRemove.length > 0) {
			const startup = { ...this.startupByChatId };
			for (const id of startupIdsToRemove) {
				delete startup[id];
			}
			this.startupByChatId = startup;
		}

		const serverIdSet = new Set(nextOrder);
		for (const chatId of previousServerChatIds) {
			if (serverIdSet.has(chatId)) continue;
			this.#projectBindings.publish(chatId, null);
			this.#processingOverrides.delete(chatId);
			this.#processingSnapshot?.delete(chatId);
		}
		const draftOrder: string[] = [];
		for (const id of this.#baseOrder) {
			if (nextById[id]?.status === 'draft' && !serverIdSet.has(id)) {
				draftOrder.push(id);
			}
		}

		this.#baseById = nextById;
		this.#baseOrder = [...draftOrder, ...nextOrder];
		this.#pruneSnapshotGenerations(nextById);
		if (this.selectedChatId && !nextById[this.selectedChatId]) {
			this.#presentationFallback.clear();
			this.selectedChatId = null;
		}
	}

	createDraft(params: { id: string; projectPath: string; startup: ChatStartupConfig }): void {
		const { id, projectPath, startup } = params;
		const normalizedStartup = {
			...startup,
			...normalizeExecutionFields(startup),
		};

		const draft = toDraftRecord(id, projectPath, normalizedStartup, m.chat_sessions_new_session());

		this.#baseById = { ...this.#baseById, [id]: draft };
		this.#baseOrder = this.#baseOrder.includes(id) ? this.#baseOrder : [id, ...this.#baseOrder];
		this.startupByChatId = { ...this.startupByChatId, [id]: normalizedStartup };
		this.#presentationFallback.clear();
		this.selectedChatId = id;
	}

	patchDraftStartup(chatId: string, patch: Partial<ChatStartupConfig>): void {
		const chat = this.#baseById[chatId];
		if (!chat || chat.status !== 'draft') return;
		const startup = this.startupByChatId[chatId];
		if (!startup) return;
		const nextStartup = {
			...startup,
			...patch,
			...normalizeExecutionFields({ ...startup, ...patch }),
		};
		this.startupByChatId = {
			...this.startupByChatId,
			[chatId]: nextStartup,
		};
	}

	applyStartEntry(entry: ChatListEntry): void {
		this.#mergeServerEntry(entry, true);
		void this.quietRefreshChats();
	}

	upsertServerChat(entry: ChatListEntry): void {
		this.#mergeServerEntry(entry, false);
		void this.quietRefreshChats();
	}

	#mergeServerEntry(entry: ChatListEntry, clearStartup: boolean): void {
		this.#presentationFallback.clearFor(entry.id);
		const next = toRecord(entry);
		const previous = this.#baseById[entry.id];
		if (previous?.status === 'running') next.activityStatus = previous.activityStatus;
		this.#projectBindings.publishIfChanged(
			entry.id,
			previous?.projectPath,
			next.projectPath,
			previous?.executorId,
			next.executorId,
		);
		reconcileActivityProjection(previous, next);
		next.processingPhase = this.#resolveProcessing(entry.id, next.processingPhase);
		next.isProcessing = next.processingPhase !== null;
		if (!next.isProcessing) {
			next.activeOrderAt = undefined;
		} else if (previous?.activeOrderAt && previous.activeOrderAt > (next.activeOrderAt ?? '')) {
			next.activeOrderAt = previous.activeOrderAt;
		}
		const nextById = { ...this.#baseById, [entry.id]: next };
		const nextOrder = insertServerEntry(
			this.#baseOrder,
			nextById,
			entry.id,
			entry.orderGroup,
			previous,
		);
		this.#baseById = nextById;
		this.#baseOrder = nextOrder;
		this.#serverEntryGenerationByChatId.set(entry.id, ++this.#nextServerEntryGeneration);
		this.#serverEntryFetchGenerationByChatId.delete(entry.id);
		if ((clearStartup || previous?.status === 'draft') && this.startupByChatId[entry.id]) {
			const startup = { ...this.startupByChatId };
			delete startup[entry.id];
			this.startupByChatId = startup;
		}
	}

	applyServerDeletion(chatId: string): void {
		this.removeChat(chatId);
		this.#deps.onChatDeleted?.(chatId);
	}

	removeChat(chatId: string): void {
		if (this.#presentationFallback.clearFor(chatId) && this.selectedChatId === chatId) {
			this.selectedChatId = null;
		}
		this.#recentHistory.remove(chatId);
		this.#fetchActivityUpdates?.delete(chatId);
		this.#fetchRemovedChatIds?.add(chatId);
		this.#processingOverrides.delete(chatId);
		this.#processingSnapshot?.delete(chatId);
		this.#serverEntryFetchGenerationByChatId.delete(chatId);
		this.#tags.reconciliation.remove(chatId);
		if (!this.#baseById[chatId]) return;
		this.#projectBindings.publish(chatId, null);

		const nextById = { ...this.#baseById };
		delete nextById[chatId];

		const nextStartup = { ...this.startupByChatId };
		delete nextStartup[chatId];

		this.#baseById = nextById;
		this.startupByChatId = nextStartup;
		this.#baseOrder = this.#baseOrder.filter((id) => id !== chatId);
		this.#serverEntryGenerationByChatId.delete(chatId);

		if (this.selectedChatId === chatId) {
			this.selectedChatId = null;
		}
	}

	#pruneSnapshotGenerations(records: Readonly<Record<string, ChatSessionRecord>>): void {
		this.#recentHistory.prune(records);
		for (const chatId of this.#serverEntryGenerationByChatId.keys()) {
			if (records[chatId]) continue;
			this.#serverEntryGenerationByChatId.delete(chatId);
			this.#serverEntryFetchGenerationByChatId.delete(chatId);
		}
		for (const chatId of this.#fetchActivityUpdates?.keys() ?? []) {
			if (!records[chatId]) this.#fetchActivityUpdates?.delete(chatId);
		}
		this.#tags.reconciliation.pruneSettlements(records);
	}

	patchPreview(chatId: string, content: string, timestamp?: string): void {
		const chat = this.#baseById[chatId];
		if (!chat) return;
		if (timestamp && chat.lastActivityAt && timestamp < chat.lastActivityAt) return;
		const lastActivityAt = timestamp ?? chat.lastActivityAt;
		const isUnread = timestamp
			? Boolean(lastActivityAt && (!chat.lastReadAt || lastActivityAt > chat.lastReadAt))
			: chat.isUnread;
		if (
			(chat.lastMessage || '') === content &&
			chat.lastActivityAt === lastActivityAt &&
			chat.isUnread === isUnread
		)
			return;
		this.#baseById = {
			...this.#baseById,
			[chatId]: { ...chat, lastMessage: content, lastActivityAt, isUnread },
		};
	}

	patchActivity(chatId: string, timestamp: string): void {
		const chat = this.#baseById[chatId];
		if (!chat || (chat.lastActivityAt && timestamp < chat.lastActivityAt)) return;
		const isUnread = Boolean(!chat.lastReadAt || timestamp > chat.lastReadAt);
		if (chat.lastActivityAt === timestamp && chat.isUnread === isUnread) return;
		this.#baseById = {
			...this.#baseById,
			[chatId]: { ...chat, lastActivityAt: timestamp, isUnread },
		};
	}

	patchChat(chatId: string, patch: Partial<ChatSessionRecord>): void {
		const chat = this.#baseById[chatId];
		if ('activityStatus' in patch) {
			if (chat && !chat.isProcessing && patch.activeOrderAt) {
				patch = { ...patch, activeOrderAt: undefined };
			}
			this.#fetchActivityUpdates?.set(chatId, {
				activityStatus: patch.activityStatus ?? null,
				activeOrderAt: patch.activeOrderAt,
			});
			if (
				chat?.activityStatus === patch.activityStatus &&
				chat?.activeOrderAt === patch.activeOrderAt &&
				Object.keys(patch).every((key) => key === 'activityStatus' || key === 'activeOrderAt')
			) return;
		}
		if (!chat) return;
		this.#projectBindings.publishIfChanged(
			chatId,
			chat.projectPath,
			patch.projectPath ?? chat.projectPath,
			chat.executorId,
			'executorId' in patch ? patch.executorId : chat.executorId,
		);
		const nextChat = { ...chat, ...patch };
		if ('agentId' in patch || 'permissionMode' in patch || 'thinkingMode' in patch || 'agentSettings' in patch) {
			Object.assign(nextChat, normalizeExecutionFields(nextChat));
		}
		if (patch.title !== undefined) this.#titles.noteConfirmation();
		this.#baseById = {
			...this.#baseById,
			[chatId]: nextChat,
		};
	}

	projectPathRevision(chatId: string): number {
		return this.#projectBindings.revision(chatId);
	}

	onProjectPathChanged(listener: ProjectPathChangedListener): () => void {
		return this.#projectBindings.subscribe(listener);
	}

	patchLastReadAt(chatId: string, lastReadAt: string): void {
		const chat = this.#baseById[chatId];
		if (!chat) return;
		const reconciledLastReadAt =
			chat.lastReadAt && chat.lastReadAt > lastReadAt ? chat.lastReadAt : lastReadAt;
		const isUnread = Boolean(chat.lastActivityAt && chat.lastActivityAt > reconciledLastReadAt);
		if (chat.lastReadAt === reconciledLastReadAt && chat.isUnread === isUnread) return;
		this.#baseById = {
			...this.#baseById,
			[chatId]: { ...chat, lastReadAt: reconciledLastReadAt, isUnread },
		};
	}

	isChatProcessing(chatId: string): boolean {
		return this.processingPhase(chatId) !== null;
	}

	processingPhase(chatId: string): ChatProcessingPhase | null {
		return this.#resolveProcessing(chatId, this.#baseById[chatId]?.processingPhase ?? null);
	}

	applyProcessingEvent(
		chatId: string,
		phase: ChatProcessingPhase | null,
	): ChatProcessingTransition {
		const previousPhase = this.processingPhase(chatId);
		this.#processingOverrides.set(chatId, phase);
		const chat = this.#baseById[chatId];
		if (!chat) return { chatId, previousPhase, phase };

		if (chat.processingPhase !== phase || chat.isProcessing !== (phase !== null)) {
			this.#baseById = {
				...this.#baseById,
				[chatId]: withProcessingPhase(chat, phase),
			};
		}
		return { chatId, previousPhase, phase };
	}

	reconcileProcessing(entries: readonly ChatProcessingEntry[]): ChatProcessingTransition[] {
		const snapshot = new Map(entries.map((entry) => [entry.chatId, entry.phase]));
		const chatIds = new Set([
			...Object.keys(this.#baseById),
			...(this.#processingSnapshot?.keys() ?? []),
			...this.#processingOverrides.keys(),
			...snapshot.keys(),
		]);
		const transitions = [...chatIds].map((chatId) => ({
			chatId,
			previousPhase: this.processingPhase(chatId),
			phase: snapshot.get(chatId) ?? null,
		}));
		this.#processingSnapshot = snapshot;
		this.#processingOverrides.clear();

		let nextById = this.#baseById;

		for (const [id, record] of Object.entries(this.#baseById)) {
			const phase = snapshot.get(id) ?? null;
			if (record.processingPhase !== phase || record.isProcessing !== (phase !== null)) {
				if (nextById === this.#baseById) nextById = { ...this.#baseById };
				nextById[id] = withProcessingPhase(record, phase);
			}
		}

		if (nextById !== this.#baseById) {
			this.#baseById = nextById;
		}
		return transitions.filter((transition) => transition.previousPhase !== transition.phase);
	}

	#resolveProcessing(
		chatId: string,
		restValue: ChatProcessingPhase | null,
	): ChatProcessingPhase | null {
		const override = this.#processingOverrides.get(chatId);
		if (override !== undefined) return override;
		if (this.#processingSnapshot) return this.#processingSnapshot.get(chatId) ?? null;
		return restValue;
	}
}

function withProcessingPhase(chat: ChatSessionRecord, phase: ChatProcessingPhase | null): ChatSessionRecord {
	return {
		...chat,
		isProcessing: phase !== null,
		processingPhase: phase,
		activeOrderAt: phase !== null && chat.isProcessing ? chat.activeOrderAt : undefined,
	};
}

export function createChatSessionsStore(deps: ChatSessionsStoreDeps = {}): ChatSessionsStore {
	return new ChatSessionsStore(deps);
}
