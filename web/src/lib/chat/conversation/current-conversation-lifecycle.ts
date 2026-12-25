import type { ChatProcessingPhase } from '$shared/chat-types';
import type { ConversationLifecyclePort } from './conversation-lifecycle-registry.svelte.js';
import type {
	LoadingStatus,
	StoppingSnapshot,
} from './conversation-lifecycle-state.svelte.js';

export class CurrentConversationLifecycle {
	constructor(
		private readonly options: {
			lifecycles: ConversationLifecyclePort;
			getSelectedChatId: () => string | null;
		},
	) {}

	get currentChatId(): string | null {
		return this.options.getSelectedChatId();
	}

	get loadingStatus(): LoadingStatus | null {
		const chatId = this.currentChatId;
		if (!chatId) return null;
		return this.options.lifecycles.get(chatId)?.loadingStatus ?? null;
	}

	beginTurn(chatId: string): void {
		this.options.lifecycles.beginTurn(chatId);
	}

	beginStopping(chatId: string, requestId: string): StoppingSnapshot | null {
		return this.options.lifecycles.beginStopping(chatId, requestId);
	}

	clearTurnStatus(chatId: string): void {
		this.options.lifecycles.clearTurnStatus(chatId);
	}

	restoreStopping(chatId: string, requestId: string, snapshot: StoppingSnapshot | null): void {
		this.options.lifecycles.restoreStopping(chatId, requestId, snapshot);
	}

	applyProcessingPhase(chatId: string, phase: ChatProcessingPhase | null): void {
		this.options.lifecycles.applyProcessingPhase(chatId, phase);
	}
}
