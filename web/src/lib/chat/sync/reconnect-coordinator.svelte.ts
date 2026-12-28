import type { PrimaryWsServerMessage } from '$shared/ws-protocol';
import { untrack } from 'svelte';
import {
	ChatSubscribedMessage,
	ReconnectStateMessage,
} from '$shared/ws-events';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import type { TranscriptMessage } from '$shared/chat-view';
import type {
	ChatTranscriptCache,
	ChatTranscriptCursor,
} from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import type { ConversationUiPort } from '$lib/chat/conversation/conversation-ui-state.svelte.js';
import type { ChatSessionsPort } from '$lib/chat/sessions/chat-sessions-contract.js';
import { getChatExecutionControl, getChatSnapshot } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import type { WsMessageConsumer, WsMessageContext, WsReply } from '$lib/ws/connection-types.js';
import type {
	CommittedTranscriptBatch,
	ConversationPanelBatchApplyResult,
} from '$lib/chat/conversation/conversation-panel-registry.svelte.js';
import type {
	TranscriptBufferedBatch,
	TranscriptReplayApplyResult,
} from '$lib/chat/transcript/transcript-reconnect-replay.js';
import type {
	ActiveTranscriptState,
	ChatSnapshotLoadOptions,
} from '$lib/chat/transcript/active-transcript-state.svelte.js';

interface ReconnectPanel {
	readonly transcript: Pick<ActiveTranscriptState,
		'captureReconnectReplayError' | 'clearReconnectReplayError'>;
}

interface ReconnectWsPort {
	isConnected: boolean;
	sendRequest(
		message: { type: 'reconnect-state-query' | 'chat-subscribe' } & Record<string, unknown>,
	): Promise<WsReply<ReconnectStateMessage | ChatSubscribedMessage>>;
	addMessageConsumer(consumer: WsMessageConsumer): () => void;
}

export interface ReconnectPanelRegistryPort {
	readonly transcriptCache: Pick<ChatTranscriptCache,
		'readAppliedCursor' | 'markValidated' | 'markStaleExcept' | 'trackReplayValidation'>;
	visibleChatIds(): readonly string[];
	visibleErroredChatIds(): readonly string[];
	panelsForChat(chatId: string): readonly ReconnectPanel[];
	hasReconnectReplay(chatId: string): boolean;
	hasInactiveWindow(chatId: string): boolean;
	markChatStale(chatId: string): void;
	handleViewReplacement(chatId: string): void;
	loadChatSnapshot(chatId: string, options?: ChatSnapshotLoadOptions): Promise<boolean>;
	invalidateChatSnapshot(chatId: string): void;
	beginReconnectReplay(chatId: string, transcriptViewId: string): number;
	applyReconnectReplayPage(
		token: number,
		chatId: string,
		batch: TranscriptBufferedBatch,
	): TranscriptReplayApplyResult | 'stale';
	finishReconnectReplay(token: number, chatId: string): TranscriptReplayApplyResult | 'stale';
	abortReconnectReplay(token: number, chatId: string): void;
	abortReconnectReplays(): void;
	discardFullscreenHiddenPanels(): void;
	clearResendExclusionsAfterRestart(): void;
	noticeRevisionFor(chatId: string): number;
	applyCommittedBatch(batch: CommittedTranscriptBatch): ConversationPanelBatchApplyResult;
}

type ReconnectConversationUiState = Pick<
	ConversationUiPort,
	| 'executionControlChatIds'
	| 'captureExecutionControlRemoval'
	| 'setExecutionControlFromRefresh'
	| 'captureExecutionResponse'
	| 'markExecutionControlSocketDisconnected'
	| 'confirmExecutionControlSocketInstance'
	| 'acceptsExecutionControlSocketObservation'
	| 'isExecutionControlSocketInstanceConfirmed'
	| 'getTransientFeed'
>;

export interface ChatReconnectCoordinatorOptions {
	ws: ReconnectWsPort;
	panels: ReconnectPanelRegistryPort;
	conversationUi: ReconnectConversationUiState;
	sessions: Pick<ChatSessionsPort, 'selectedChatId' | 'refreshAfterReconnect' | 'confirmController'>;
	getExecutionControl?: (chatId: string) => Promise<{ control: ChatExecutionControlState }>;
	getBackgroundCursors: (limit: number) => ChatTranscriptCursor[];
	markBackgroundStale: (chatId: string) => void;
	onBackgroundMessages?: (
		chatId: string,
		transcriptViewId: string,
		messages: TranscriptMessage[],
		firstOrdinal: number,
		lastOrdinal: number,
	) => Promise<boolean | void> | boolean | void;
}

const BACKGROUND_RESUME_LIMIT = 20;
const CONTROL_REFRESH_CONCURRENCY = 4;

interface TranscriptReplayInput {
	readonly chatId: string;
	readonly transcriptViewId: string;
	readonly afterOrdinal: number;
	readonly isCurrent: () => boolean;
	readonly apply: (message: ChatSubscribedMessage) => Promise<boolean | void> | boolean | void;
}

interface ReplayErrorCapture {
	readonly panel: ReconnectPanel;
	readonly transcriptViewId: string;
	readonly errorEpoch: number;
}

export class ChatReconnectCoordinator {
	#wasConnected = false;
	#hasConnectedBefore = false;
	#reconnectEpoch = 0;
	readonly #suppressedChats = new Map<string, symbol>();
	#suppressedRefreshEpoch: number | null = null;
	#foregroundRecovery: Promise<void> | null = null;

	constructor(private readonly options: ChatReconnectCoordinatorOptions) {}

	mount(): void {
		$effect(() => {
			const removeConsumer = this.options.ws.addMessageConsumer((data, context) =>
				this.#consumeAuthorityFrame(data, context),
			);
			return () => {
				removeConsumer();
				this.#reconnectEpoch += 1;
				this.#suppressedChats.clear();
			};
		});
		$effect(() => {
			const connected = this.options.ws.isConnected;
			untrack(() => {
				void this.handleConnectionState(connected);
			});
		});
	}

	#consumeAuthorityFrame(message: PrimaryWsServerMessage, context: WsMessageContext): boolean {
		switch (message.type) {
			case 'chat-session-deleted':
				this.#suppressedChats.delete(message.chatId);
				return false;
			case 'chat-transcript-replaced': {
				if (this.#suppressedChats.has(message.chatId)) {
					this.#suppressedChats.set(message.chatId, Symbol());
				}
				return false;
			}
			case 'ws-pong': {
				if (context.requestStartedAt === undefined) return false;
				const decision = this.#confirmSocketInstance(message.serverInstanceId, context.requestStartedAt);
				if (decision !== null) {
					if (decision === 'restart') void this.#refreshChatsAfterConfirmation();
					void this.#refreshSuppressedChats(message.serverInstanceId);
				}
				return false;
			}
			case 'chat-execution-control-updated':
			case 'chat-transient-feed-mutation': {
				if (context.connectionStartedAt === undefined) return false;
				const serverInstanceId = message.type === 'chat-execution-control-updated'
					? message.control.serverInstanceId
					: message.serverInstanceId;
				if (this.options.conversationUi.acceptsExecutionControlSocketObservation(serverInstanceId, context.connectionStartedAt)) return false;
				this.#suppressedChats.set(message.chatId, Symbol());
				return true;
			}
			default:
				return false;
		}
	}

	#confirmSocketInstance(serverInstanceId: string, probeStartedAt: number) {
		const decision = this.options.conversationUi.confirmExecutionControlSocketInstance(serverInstanceId, probeStartedAt);
		if (decision === 'restart') this.options.panels.clearResendExclusionsAfterRestart();
		if (decision !== null) this.options.sessions.confirmController(serverInstanceId);
		return decision;
	}

	async handleConnectionState(connected: boolean): Promise<void> {
		if (!connected) {
			this.#wasConnected = false;
			this.#reconnectEpoch += 1;
			this.options.panels.abortReconnectReplays();
			this.options.panels.discardFullscreenHiddenPanels();
			this.options.conversationUi.markExecutionControlSocketDisconnected();
			return;
		}
		if (this.#wasConnected) return;
		this.#wasConnected = true;
		await this.#handleConnected();
	}

	recoverVisibleErroredPanels(): Promise<void> {
		if (this.#foregroundRecovery) return this.#foregroundRecovery;
		if (!this.options.ws.isConnected) return Promise.resolve();
		const epoch = this.#reconnectEpoch;
		const pending = this.#recoverVisibleErroredPanels(epoch).finally(() => {
			if (this.#foregroundRecovery === pending) this.#foregroundRecovery = null;
		});
		this.#foregroundRecovery = pending;
		return pending;
	}

	async #recoverVisibleErroredPanels(epoch: number): Promise<void> {
		const panels = this.options.panels;
		const chatIds = panels.visibleErroredChatIds();
		await Promise.all(chatIds.map(async chatId => {
			if (epoch !== this.#reconnectEpoch || panels.hasReconnectReplay(chatId)) return;
			panels.invalidateChatSnapshot(chatId);
			try {
				await panels.loadChatSnapshot(chatId, { force: true });
			} catch {
				if (epoch === this.#reconnectEpoch) panels.markChatStale(chatId);
			}
		}));
	}

	async #handleConnected(): Promise<void> {
		const chatId = this.options.sessions.selectedChatId;

		if (!this.#hasConnectedBefore) {
			this.#hasConnectedBefore = true;
			const epoch = ++this.#reconnectEpoch;
			const globalState = await this.#reconcileGlobalState(chatId, epoch, true);
			if (epoch === this.#reconnectEpoch) await globalState.controlRefresh;
			return;
		}

		const epoch = ++this.#reconnectEpoch;
		await this.#reconcileAfterReconnect(chatId, epoch);
	}

	async #reconcileAfterReconnect(selectedChatId: string | null, epoch: number): Promise<void> {
		const visibleChatIds = [...this.options.panels.visibleChatIds()];
		const excludedBackgroundChatIds = new Set(visibleChatIds);
		const globalReconciliation = this.#reconcileGlobalState(selectedChatId, epoch);
		const visibleResume = this.#resumeRenderedChats(visibleChatIds, epoch);
		const backgroundResume = this.#resumeBackgroundChats(excludedBackgroundChatIds, epoch);
		const [, globalState] = await Promise.all([
			Promise.all([visibleResume, backgroundResume]),
			globalReconciliation,
		]);
		if (epoch === this.#reconnectEpoch) await globalState.controlRefresh;
	}

	async #resumeRenderedChats(chatIds: readonly string[], epoch: number): Promise<void> {
		await Promise.all(chatIds.map((chatId) => this.#resumeRenderedChat(chatId, epoch)));
	}

	async #resumeRenderedChat(chatId: string, epoch: number): Promise<void> {
		const panels = this.options.panels;
		const cursor = panels.transcriptCache.readAppliedCursor(chatId);
		panels.invalidateChatSnapshot(chatId);
		panels.markChatStale(chatId);
		if (!cursor?.transcriptViewId) {
			await this.#loadRenderedSnapshot(chatId, epoch);
			return;
		}
		const replayToken = panels.beginReconnectReplay(chatId, cursor.transcriptViewId);
		const validation = panels.transcriptCache.trackReplayValidation(chatId);
		const erroredPanels = this.#captureReplayErrors(chatId);
		try {
			const message = await this.#replayTranscript({
				chatId,
				transcriptViewId: cursor.transcriptViewId,
				afterOrdinal: cursor.lastOrdinal,
				isCurrent: () => epoch === this.#reconnectEpoch && panels.panelsForChat(chatId).length > 0,
				apply: (page) =>
					panels.applyReconnectReplayPage(replayToken, chatId, {
						transcriptViewId: page.transcriptViewId,
						messages: page.messages,
						firstOrdinal: page.firstOrdinal,
						lastOrdinal: page.lastOrdinal,
						resendCandidates: page.resendCandidates,
						noticeRevision: panels.noticeRevisionFor(chatId),
					}) === 'applied',
			});
			if (!message) return;
			if (!validation.isCurrent()) throw new Error('Transcript continuity changed during replay');
			const replayResult = panels.finishReconnectReplay(replayToken, chatId);
			if (replayResult === 'stale') return;
			if (
				replayResult !== 'applied' ||
				!this.#cacheReachedReplayFrontier(chatId, cursor.transcriptViewId, message.throughOrdinal)
			) {
				await this.#loadRenderedSnapshot(chatId, epoch);
				return;
			}
			panels.transcriptCache.markValidated(chatId);
			for (const captured of erroredPanels) {
				captured.panel.transcript.clearReconnectReplayError(
					captured.transcriptViewId,
					captured.errorEpoch,
				);
			}
		} catch {
			panels.abortReconnectReplay(replayToken, chatId);
			if (epoch === this.#reconnectEpoch) await this.#loadRenderedSnapshot(chatId, epoch);
		} finally {
			validation.release();
			panels.abortReconnectReplay(replayToken, chatId);
		}
	}

	#captureReplayErrors(chatId: string): ReplayErrorCapture[] {
		const captured: ReplayErrorCapture[] = [];
		for (const panel of this.options.panels.panelsForChat(chatId)) {
			const error = panel.transcript.captureReconnectReplayError();
			if (!error) continue;
			captured.push({
				panel,
				transcriptViewId: error.transcriptViewId,
				errorEpoch: error.errorEpoch,
			});
		}
		return captured;
	}

	#cacheReachedReplayFrontier(chatId: string, transcriptViewId: string, throughOrdinal: number): boolean {
		const applied = this.options.panels.transcriptCache.readAppliedCursor(chatId);
		return applied !== null
			&& applied.transcriptViewId === transcriptViewId
			&& applied.lastOrdinal >= throughOrdinal;
	}

	async #loadRenderedSnapshot(chatId: string, epoch: number): Promise<void> {
		const panels = this.options.panels;
		if (epoch !== this.#reconnectEpoch) return;
		panels.invalidateChatSnapshot(chatId);
		try {
			await panels.loadChatSnapshot(chatId, { force: true });
		} catch {
			if (epoch === this.#reconnectEpoch) panels.markChatStale(chatId);
		}
	}

	async #reconcileGlobalState(
		selectedChatId: string | null,
		epoch: number,
		initialConnection = false,
	): Promise<{ controlRefresh: Promise<void> }> {
		const { controlRefresh } = await this.#requestReconnectState(
			this.#knownControlChatIds(selectedChatId),
			epoch,
		);
		if (epoch !== this.#reconnectEpoch) {
			return { controlRefresh: Promise.resolve() };
		}

		await this.#refreshChatsAfterConfirmation(initialConnection);
		if (epoch !== this.#reconnectEpoch) {
			return { controlRefresh: Promise.resolve() };
		}

		return { controlRefresh };
	}

	async #requestReconnectState(
		controlChatIds: string[],
		epoch: number,
	): Promise<{ controlRefresh: Promise<void> }> {
		try {
			const probeStartedAt = performance.now();
			const removals = new Map(controlChatIds.map(chatId => [chatId, this.options.conversationUi.captureExecutionControlRemoval(chatId)]));
			const { message } = await this.options.ws.sendRequest({
				type: 'reconnect-state-query',
				controlChatIds,
			});
			if (!(message instanceof ReconnectStateMessage) || epoch !== this.#reconnectEpoch) {
				throw new Error('Unexpected reconnect-state response');
			}
			if (this.#confirmSocketInstance(message.serverInstanceId, probeStartedAt) === null) {
				throw new Error('Reconnect authority changed during the query');
			}

			const requestedChatIds = new Set(controlChatIds);
			const returnedChatIds = new Set<string>();
			const unavailableChatIds: string[] = [];
			for (const result of message.controlResults) {
				if (!requestedChatIds.has(result.chatId)) continue;
				returnedChatIds.add(result.chatId);
				if (result.outcome === 'snapshot') {
					this.options.conversationUi.setExecutionControlFromRefresh(result.chatId, result.control);
				} else if (result.outcome === 'not-found') {
					if (!removals.get(result.chatId)?.()) unavailableChatIds.push(result.chatId);
				} else {
					unavailableChatIds.push(result.chatId);
				}
			}
			for (const chatId of controlChatIds) {
				if (!returnedChatIds.has(chatId)) unavailableChatIds.push(chatId);
			}
			void this.#refreshSuppressedChats(message.serverInstanceId);

			return {
				controlRefresh: this.#refreshControls(unavailableChatIds, epoch),
			};
		} catch {
			return {
				controlRefresh: this.#refreshControls(controlChatIds, epoch),
			};
		}
	}

	async #refreshControl(chatId: string, expectedEpoch?: number): Promise<void> {
		const response = this.options.conversationUi.captureExecutionResponse();
		try {
			const result = await (this.options.getExecutionControl ?? getChatExecutionControl)(chatId);
			if (expectedEpoch !== undefined && expectedEpoch !== this.#reconnectEpoch) return;
			response.setExecutionControlFromRefresh(chatId, result.control);
		} catch {
		}
	}

	async #refreshSuppressedChats(serverInstanceId: string): Promise<void> {
		const epoch = this.#reconnectEpoch;
		if (this.#suppressedRefreshEpoch === epoch || this.#suppressedChats.size === 0) return;
		this.#suppressedRefreshEpoch = epoch;
		try {
			const chats = [...this.#suppressedChats];
			for (let index = 0; index < chats.length; index += CONTROL_REFRESH_CONCURRENCY) {
				if (epoch !== this.#reconnectEpoch) return;
				await Promise.all(chats.slice(index, index + CONTROL_REFRESH_CONCURRENCY)
					.map(([chatId, token]) => this.#refreshSuppressedChat(chatId, token, serverInstanceId, epoch)));
			}
		} finally {
			if (this.#suppressedRefreshEpoch === epoch) this.#suppressedRefreshEpoch = null;
		}
	}

	async #refreshSuppressedChat(chatId: string, token: symbol, serverInstanceId: string, epoch: number): Promise<void> {
		const { conversationUi: ui, panels } = this.options;
		const isCurrent = () => epoch === this.#reconnectEpoch && this.#suppressedChats.get(chatId) === token;
		if (!isCurrent()) return;
		const response = ui.captureExecutionResponse();
		const capturedViewId = panels.transcriptCache.readAppliedCursor(chatId)?.transcriptViewId;
		const capturedTransientViewId = ui.getTransientFeed(chatId)?.transcriptViewId;
		try {
			const snapshot = await getChatSnapshot(chatId, 1);
			if (!isCurrent() || snapshot.control.serverInstanceId !== serverInstanceId
				|| !ui.isExecutionControlSocketInstanceConfirmed(serverInstanceId)) return;
			response.setExecutionControlFromRefresh(chatId, snapshot.control);
			if (panels.transcriptCache.readAppliedCursor(chatId)?.transcriptViewId !== capturedViewId
				|| ui.getTransientFeed(chatId)?.transcriptViewId !== capturedTransientViewId) return;
			response.setTransientFeedFromSnapshot(snapshot.transientFeed);
			if (capturedViewId && snapshot.transcript.availability === 'available' && snapshot.transcript.transcriptViewId !== capturedViewId) {
				panels.handleViewReplacement(chatId);
				if (panels.panelsForChat(chatId).length > 0) {
					panels.invalidateChatSnapshot(chatId);
					const loaded = await panels.loadChatSnapshot(chatId);
					if (!loaded) return;
					if (panels.transcriptCache.readAppliedCursor(chatId)?.transcriptViewId !== snapshot.transcript.transcriptViewId) return;
				}
			}
			if (isCurrent()) this.#suppressedChats.delete(chatId);
		} catch (error) {
			if (isCurrent() && error instanceof ApiError && error.status === 404) this.#suppressedChats.delete(chatId);
		}
	}

	#knownControlChatIds(selectedChatId: string | null): string[] {
		return [
			...(selectedChatId ? [selectedChatId] : []),
			...this.options.conversationUi.executionControlChatIds,
		].filter((chatId, index, all) => chatId && all.indexOf(chatId) === index);
	}

	async #refreshControls(chatIds: string[], epoch: number): Promise<void> {
		for (let index = 0; index < chatIds.length; index += CONTROL_REFRESH_CONCURRENCY) {
			if (epoch !== this.#reconnectEpoch) return;
			await Promise.all(
				chatIds
					.slice(index, index + CONTROL_REFRESH_CONCURRENCY)
					.map((chatId) => this.#refreshControl(chatId, epoch)),
			);
		}
	}

	async #resumeBackgroundChats(excludedChatIds: Set<string>, epoch: number): Promise<void> {
		const cursors = this.options
			.getBackgroundCursors(BACKGROUND_RESUME_LIMIT + excludedChatIds.size)
			.filter((cursor) => !excludedChatIds.has(cursor.chatId))
			.filter((cursor) => cursor.transcriptViewId && cursor.lastOrdinal > 0)
			.slice(0, BACKGROUND_RESUME_LIMIT);
		const cache = this.options.panels.transcriptCache;
		cache.markStaleExcept(excludedChatIds);
		const validations = new Map(cursors.map((cursor) => [cursor.chatId, cache.trackReplayValidation(cursor.chatId)]));
		const replayTokens = this.#beginParkedBackgroundReplays(cursors);

		let shouldRefresh = false;
		try {
			for (const cursor of cursors) {
				if (epoch !== this.#reconnectEpoch) return;
				const replayToken = replayTokens.get(cursor.chatId) ?? null;
				try {
					const validation = validations.get(cursor.chatId)!;
					if (!validation.isCurrent()) throw new Error('Transcript continuity changed before replay');
					const message = await this.#replayTranscript({
						chatId: cursor.chatId,
						transcriptViewId: cursor.transcriptViewId,
						afterOrdinal: cursor.lastOrdinal,
						isCurrent: () => epoch === this.#reconnectEpoch,
						apply: (page) => this.#applyBackgroundReplayPage(cursor.chatId, page, replayToken),
					});
					if (!message) return;
					if (replayToken !== null) {
						const result = this.options.panels.finishReconnectReplay(replayToken, cursor.chatId);
						replayTokens.delete(cursor.chatId);
						if (result !== 'applied') {
							throw new Error('Retained transcript replay could not finish');
						}
					}
					const reachedFrontier = this.#cacheReachedReplayFrontier(
						cursor.chatId, cursor.transcriptViewId, message.throughOrdinal,
					);
					if (!validation.isCurrent() || !reachedFrontier) {
						throw new Error('Transcript replay did not establish continuity');
					}
					cache.markValidated(cursor.chatId);
					shouldRefresh = message.throughOrdinal > cursor.lastOrdinal || shouldRefresh;
				} catch {
					if (replayToken !== null) {
						this.options.panels.abortReconnectReplay(replayToken, cursor.chatId);
						replayTokens.delete(cursor.chatId);
					}
					if (epoch !== this.#reconnectEpoch) return;
					this.options.markBackgroundStale(cursor.chatId);
					if (this.options.panels.panelsForChat(cursor.chatId).length > 0) {
						await this.#loadRenderedSnapshot(cursor.chatId, epoch);
					}
					shouldRefresh = true;
				}
			}
		} finally {
			for (const validation of validations.values()) validation.release();
			for (const [chatId, replayToken] of replayTokens) {
				this.options.panels.abortReconnectReplay(replayToken, chatId);
			}
		}

		if (epoch === this.#reconnectEpoch && shouldRefresh) {
			await this.#refreshChatsAfterConfirmation();
		}
	}

	#beginParkedBackgroundReplays(cursors: readonly ChatTranscriptCursor[]): Map<string, number> {
		const replayTokens = new Map<string, number>();
		for (const cursor of cursors) {
			if (!this.options.panels.hasInactiveWindow(cursor.chatId)) continue;
			replayTokens.set(
				cursor.chatId,
				this.options.panels.beginReconnectReplay(cursor.chatId, cursor.transcriptViewId),
			);
		}
		return replayTokens;
	}

	#applyBackgroundReplayPage(
		chatId: string,
		page: ChatSubscribedMessage,
		replayToken: number | null = null,
	): Promise<boolean | void> | boolean | void {
		const panels = this.options.panels;
		if (replayToken === null) {
			const hasWindow = panels.panelsForChat(chatId).length > 0 || panels.hasInactiveWindow(chatId);
			if (!hasWindow) {
				return this.options.onBackgroundMessages?.(
					chatId,
					page.transcriptViewId,
					page.messages,
					page.firstOrdinal,
					page.lastOrdinal,
				);
			}
		}

		const batch = {
			transcriptViewId: page.transcriptViewId,
			messages: page.messages,
			firstOrdinal: page.firstOrdinal,
			lastOrdinal: page.lastOrdinal,
			resendCandidates: page.resendCandidates,
			noticeRevision: panels.noticeRevisionFor(chatId),
		};
		if (replayToken !== null) {
			return panels.applyReconnectReplayPage(replayToken, chatId, batch) === 'applied';
		}
		const result = panels.applyCommittedBatch({ chatId, ...batch });
		return result.kind === 'applied' && result.localRecoverySurfaceIds.length === 0;
	}

	async #refreshChatsAfterConfirmation(initialConnection = false): Promise<void> {
		try {
			await this.options.sessions.refreshAfterReconnect(initialConnection);
		} catch (error) {
			console.warn('[ChatReconnectCoordinator] Chat-list refresh failed', error);
		}
	}

	async #subscribe(
		chatId: string,
		transcriptViewId: string,
		afterOrdinal: number,
		throughOrdinal?: number,
	): Promise<ChatSubscribedMessage> {
		const { message } = await this.options.ws.sendRequest({
			type: 'chat-subscribe',
			chatId,
			transcriptViewId,
			afterOrdinal,
			...(throughOrdinal === undefined ? {} : { throughOrdinal }),
		});
		if (
			!(message instanceof ChatSubscribedMessage) ||
			message.chatId !== chatId ||
			message.transcriptViewId !== transcriptViewId
		) {
			throw new Error('Unexpected chat-subscribe response');
		}
		return message;
	}

	async #replayTranscript(input: TranscriptReplayInput): Promise<ChatSubscribedMessage | null> {
		let afterOrdinal = input.afterOrdinal;
		let throughOrdinal: number | undefined;
		while (input.isCurrent()) {
			const response = this.options.conversationUi.captureExecutionResponse();
			const message = await this.#subscribe(
				input.chatId,
				input.transcriptViewId,
				afterOrdinal,
				throughOrdinal,
			);
			if (!input.isCurrent()) return null;
			if (message.firstOrdinal !== afterOrdinal + 1) {
				throw new Error('Transcript replay page does not continue its requested cursor');
			}
			if (throughOrdinal !== undefined && message.throughOrdinal !== throughOrdinal) {
				throw new Error('Transcript replay watermark changed during continuation');
			}
			throughOrdinal ??= message.throughOrdinal;
			if (
				message.nextAfterOrdinal < afterOrdinal ||
				(message.hasMore && message.nextAfterOrdinal === afterOrdinal)
			) {
				throw new Error('Transcript replay page did not advance its requested cursor');
			}

			const applied = await input.apply(message);
			if (applied === false) throw new Error('Transcript replay page could not be applied');
			if (!input.isCurrent()) return null;
			response.setTransientFeedFromSnapshot(message.transientFeed);
			if (!message.hasMore) return message;
			afterOrdinal = message.nextAfterOrdinal;
		}
		return null;
	}
}
