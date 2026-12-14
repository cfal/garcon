import type { NativeSessionBinding } from '$shared/chat-command-contracts';
import { isChatProcessing } from '$lib/chat/sessions/chat-processing.js';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { nativeSessionStatus } from '$lib/api/chats.js';
import type { SessionControllerDeps } from './conversation-session-controller-types.js';
import { errorDetail } from './conversation-submission-helpers.js';

interface CheckedSession {
	chatId: string;
	binding: NativeSessionBinding;
	missing: boolean;
}

export class NativeSessionRecovery {
	#probe: AbortController | null = null;
	#recovering: CheckedSession | null = null;
	#current = $state.raw<CheckedSession | null>(null);
	#confirmationOpen = $state(false);

	constructor(
		private readonly deps: SessionControllerDeps,
		private readonly pending: (chatId: string) => boolean,
		private readonly commit: (chatId: string, binding: NativeSessionBinding) => Promise<void>,
	) {}

	target(view: string | null, executors: Pick<ExecutorsStore, 'get'>) {
		const { sessions } = this.deps;
		const chat = sessions.selectedChat;
		if (!view || !chat || chat.id !== sessions.selectedChatId || chat.status === 'draft') return null;
		if (isChatProcessing(chat) || this.pending(chat.id) || !chat.agentOwnershipEpoch) return null;
		const executorId = chat.executorId ?? 'local';
		if (!this.deps.canSubmitToExecutor(executorId)) return null;
		const agent = this.deps.modelCatalogForExecutor(executorId).getAgent(chat.agentId);
		if (agent?.executionPolicy !== 'conversation') return null;
		return {
			chatId: chat.id,
			view,
			epoch: chat.agentOwnershipEpoch,
			executorId,
			instanceId: executors.get(executorId)?.instanceId,
		};
	}

	#abortProbe(): void {
		this.#probe?.abort();
		this.#probe = null;
	}

	clear(): void {
		this.#abortProbe();
		this.#recovering = null;
		this.#current = null;
		this.cancel();
	}

	async check(chatId: string, viewId: string): Promise<void> {
		const { sessions } = this.deps;
		if (this.#recovering || this.pending(chatId) || sessions.selectedChatId !== chatId) return;
		this.#abortProbe();
		const probe = new AbortController();
		this.#probe = probe;
		const status = await nativeSessionStatus(chatId, probe.signal).catch(() => null);
		if (probe.signal.aborted || sessions.selectedChatId !== chatId) return;
		this.#probe = null;
		if (!status) return;
		const { binding, availability } = status;
		if (
			!binding ||
			binding.agentOwnershipEpoch !== sessions.byId[chatId]?.agentOwnershipEpoch ||
			binding.transcriptViewId !== viewId
		) {
			this.clear();
			return;
		}
		const previous = this.#selected(chatId);
		const sameBinding =
			previous !== null &&
			previous.binding.transcriptViewId === viewId &&
			previous.binding.sessionOrdinal === binding.sessionOrdinal;
		if (!sameBinding) this.cancel();
		const missing = availability === 'missing' || (availability === 'unknown' && sameBinding && previous.missing);
		this.#current = { chatId, binding, missing };
	}

	#selected(chatId: string): CheckedSession | null {
		const { sessions } = this.deps;
		const current = this.#current;
		if (current?.chatId !== chatId || sessions.selectedChatId !== chatId) return null;
		if (sessions.byId[chatId]?.agentOwnershipEpoch !== current.binding.agentOwnershipEpoch) return null;
		return current;
	}

	missing(chatId: string): boolean {
		return this.#selected(chatId)?.missing === true;
	}

	#eligible(chatId: string): CheckedSession | null {
		const current = this.#selected(chatId);
		const { sessions, conversationUi } = this.deps;
		const chat = sessions.byId[chatId];
		const queue = conversationUi.getExecutionControl(chatId)?.queue;
		if (!current || !chat || isChatProcessing(chat) || this.pending(chatId)) return null;
		if (queue?.entries.length || queue?.pause || this.deps.isProjectUnavailable?.(chatId)) return null;
		if (!this.deps.canSubmitToExecutor(chat.executorId ?? 'local')) return null;
		return current;
	}

	menuAction(chatId: string): (() => void) | undefined {
		const session = this.#eligible(chatId);
		if (!session) return;
		return () => {
			if (this.#eligible(chatId) === session) this.#confirmationOpen = true;
		};
	}

	inlineAction(chatId: string): (() => void) | undefined {
		const session = this.#eligible(chatId);
		if (session?.missing) return () => void this.#recover(session);
	}

	get confirming(): boolean {
		return this.#confirmationOpen && this.#current !== null && this.#eligible(this.#current.chatId) !== null;
	}

	cancelIfIneligible(): void {
		if (this.#confirmationOpen && !this.confirming) this.cancel();
	}

	cancel(): void {
		this.#confirmationOpen = false;
	}

	confirm(): void {
		if (!this.#confirmationOpen) return;
		this.cancel();
		if (this.#current) void this.#recover(this.#current);
	}

	async #recover(session: CheckedSession): Promise<void> {
		const { chatId, binding } = session;
		if (this.#recovering || this.#eligible(chatId) !== session) return;
		this.#recovering = session;
		this.#abortProbe();
		try {
			await this.commit(chatId, binding);
		} catch (error) {
			this.deps.chatState.appendLocalNoticeForChat(chatId, 'error', errorDetail(error));
		} finally {
			if (this.#recovering === session) {
				this.#recovering = null;
				if (this.deps.sessions.byId[chatId]?.agentOwnershipEpoch !== binding.agentOwnershipEpoch) {
					this.clear();
				} else {
					await this.check(chatId, binding.transcriptViewId);
				}
			}
		}
	}
}
