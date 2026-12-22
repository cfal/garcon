import type { ChatSessionRecord } from './chat-session-types';

export class ChatPresentationFallbackState {
	#record = $state.raw<ChatSessionRecord | null>(null);

	get record(): ChatSessionRecord | null {
		return this.#record;
	}

	retainThroughReplacement(selectedId: string | null, current: ChatSessionRecord | undefined): void {
		const retained = this.#record?.id === selectedId ? this.#record : null;
		this.#record = selectedId ? (current ?? retained) : null;
	}

	forChat(chatId: string, current: ChatSessionRecord | undefined): ChatSessionRecord | null {
		if (current) return current;
		return this.#record?.id === chatId ? this.#record : null;
	}

	clearFor(chatId: string): boolean {
		if (this.#record?.id !== chatId) return false;
		this.#record = null;
		return true;
	}

	clear(): void {
		this.#record = null;
	}

	failReplacement(
		selectedId: string | null,
		currentRecords: Readonly<Record<string, ChatSessionRecord>>,
	): boolean {
		const provisional = this.#record;
		this.#record = null;
		return provisional !== null && selectedId === provisional.id && !currentRecords[provisional.id];
	}
}
