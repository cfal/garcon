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
	#confirmation = $state.raw<CheckedSession | null>(null);

	constructor(
		private readonly deps: SessionControllerDeps,
		private readonly pending: (chatId: string) => boolean,
		private readonly commit: (chatId: string, binding: NativeSessionBinding) => Promise<void>,
	) {}

	target(view: string | null, executors: Pick<ExecutorsStore, 'get'>) {
		const { sessions } = this.deps;
		const chat = sessions.selectedChat;
		if (!view || !chat || chat.id !== sessions.selectedChatId || chat.status === 'draft' ||
			isChatProcessing(chat) || this.pending(chat.id) || !chat.agentOwnershipEpoch) return null;
		const executorId = chat.executorId ?? 'local';
		if (!this.deps.canSubmitToExecutor(executorId) ||
			this.deps.modelCatalogForExecutor(executorId).getAgent(chat.agentId)?.executionPolicy !== 'conversation')
			return null;
		const executor = executors.get(executorId);
		return {
			chatId: chat.id, view, epoch: chat.agentOwnershipEpoch, executorId,
			instanceId: executor?.instanceId,
		};
	}

	clear(): void {
		this.#probe?.abort();
		this.#probe = null;
		this.#recovering = null;
		this.#current = null;
		this.cancel();
	}

	async check(chatId: string, viewId: string): Promise<void> {
		const { sessions } = this.deps;
		if (this.#recovering || this.pending(chatId) || sessions.selectedChatId !== chatId) return;
		this.#probe?.abort();
		const probe = new AbortController();
		this.#probe = probe;
		const status = await nativeSessionStatus(chatId, probe.signal).catch(() => null);
		if (probe.signal.aborted || sessions.selectedChatId !== chatId) return;
		this.#probe = null;
		if (!status) return;
		const { binding } = status;
		if (!binding || binding.agentOwnershipEpoch !== sessions.byId[chatId]?.agentOwnershipEpoch ||
			binding.transcriptViewId !== viewId) {
			this.clear();
			return;
		}
		const previous = this.#current;
		const sameBinding = previous !== null && previous.chatId === chatId &&
			previous.binding.agentOwnershipEpoch === binding.agentOwnershipEpoch &&
			previous.binding.transcriptViewId === binding.transcriptViewId &&
			previous.binding.sessionOrdinal === binding.sessionOrdinal;
		const missing = status.availability === 'missing' ||
			(status.availability === 'unknown' && sameBinding && previous.missing);
		this.#current = { chatId, binding, missing };
		if (this.#confirmation) this.#confirmation = sameBinding ? this.#current : null;
	}

	#selected(chatId: string): CheckedSession | null {
		const { sessions } = this.deps;
		const current = this.#current;
		return current?.chatId === chatId && sessions.selectedChatId === chatId &&
			sessions.byId[chatId]?.agentOwnershipEpoch === current.binding.agentOwnershipEpoch
			? current : null;
	}

	missing(chatId: string): boolean {
		return this.#selected(chatId)?.missing === true;
	}

	#eligible(chatId: string): CheckedSession | null {
		const current = this.#selected(chatId);
		const { sessions, conversationUi } = this.deps;
		const chat = sessions.byId[chatId];
		const queue = conversationUi.getExecutionControl(chatId)?.queue;
		if (!current || !chat || isChatProcessing(chat) || this.pending(chatId) || queue?.entries.length || queue?.pause ||
			this.deps.isProjectUnavailable?.(chatId) ||
			!this.deps.canSubmitToExecutor(chat.executorId ?? 'local')) return null;
		return current;
	}

	menuAction(chatId: string): (() => void) | undefined {
		const session = this.#eligible(chatId);
		if (!session) return;
		return () => {
			if (this.#eligible(chatId) === session) this.#confirmation = session;
		};
	}

	inlineAction(chatId: string): (() => void) | undefined {
		const session = this.#eligible(chatId);
		if (session?.missing) return () => void this.#recover(session);
	}

	get confirming(): boolean {
		const session = this.#confirmation;
		return session !== null && this.#eligible(session.chatId) === session;
	}

	cancelIfIneligible(): void {
		if (this.#confirmation && !this.confirming) this.cancel();
	}

	cancel(): void {
		this.#confirmation = null;
	}

	confirm(): void {
		const session = this.#confirmation;
		this.cancel();
		if (session) void this.#recover(session);
	}

	async #recover(session: CheckedSession): Promise<void> {
		const { chatId, binding } = session;
		if (this.#recovering || this.#eligible(chatId) !== session) return;
		this.#recovering = session;
		this.#probe?.abort();
		this.#probe = null;
		try {
			await this.commit(chatId, binding);
		} catch (error) {
			this.deps.chatState.appendLocalNoticeForChat(chatId, 'error', errorDetail(error));
		} finally {
			if (this.#recovering === session) {
				this.#recovering = null;
				if (this.deps.sessions.byId[chatId]?.agentOwnershipEpoch !== binding.agentOwnershipEpoch)
					this.clear();
				else await this.check(chatId, binding.transcriptViewId);
			}
		}
	}
}
