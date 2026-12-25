import * as m from '$lib/paraglide/messages.js';
import type { ChatProcessingPhase } from '$shared/chat-types';

type TurnPhase = ChatProcessingPhase | 'idle';

export interface LoadingStatus {
	text: string;
	canInterrupt: boolean;
}

export interface StoppingSnapshot {
	phase: TurnPhase;
}

export class ConversationLifecycleState {
	phase = $state<TurnPhase>('idle');
	currentChatId = $state<string | null>(null);
	#stop: { requestId: string; startedAt: number } | null = null;

	get loadingStatus(): LoadingStatus | null {
		switch (this.phase) {
			case 'idle':
				return null;
			case 'running':
				return { text: m.chat_loading_processing(), canInterrupt: true };
			case 'reconnecting':
				return { text: m.chat_loading_reconnecting(), canInterrupt: true };
			case 'stopping':
				return { text: m.chat_loading_stopping(), canInterrupt: false };
		}
	}

	setCurrentChatId(id: string | null): void {
		this.currentChatId = id;
	}

	beginTurn(chatId: string): void {
		this.currentChatId = chatId;
		this.applyProcessingPhase(chatId, 'running');
	}

	beginTurnFromReply(chatId: string): void {
		if (this.phase === 'idle') this.beginTurn(chatId);
	}

	clearTurnStatus(chatId: string): void {
		this.applyProcessingPhase(chatId, null);
	}

	beginStopping(chatId: string, requestId: string): StoppingSnapshot | null {
		if (this.currentChatId !== chatId) return null;
		const snapshot = { phase: this.phase };
		this.#stop = { requestId, startedAt: Date.now() };
		this.phase = 'stopping';
		return snapshot;
	}

	restoreStopping(chatId: string, requestId: string, snapshot: StoppingSnapshot | null): void {
		if (!snapshot || this.currentChatId !== chatId || this.#stop?.requestId !== requestId) return;
		this.#stop = null;
		this.phase = snapshot.phase;
	}

	applyProcessingSnapshotPhase(
		chatId: string,
		phase: ChatProcessingPhase | null,
		sentAt: number | null,
	): void {
		if (phase === 'running' && this.#stop && sentAt !== null && sentAt <= this.#stop.startedAt) return;
		this.applyProcessingPhase(chatId, phase);
	}

	applyProcessingPhase(chatId: string, phase: ChatProcessingPhase | null): void {
		if (this.currentChatId !== chatId) return;
		if (phase !== 'stopping') this.#stop = null;
		this.phase = phase ?? 'idle';
	}
}
