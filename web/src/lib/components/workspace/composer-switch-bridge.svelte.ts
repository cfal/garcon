interface BridgeSurface {
	id: string;
	chatId: string | null;
}

interface AlignedChat {
	surfaceId: string;
	chatId: string;
}

interface ComposerSwitchBridgeUpdate {
	surface: BridgeSurface | null;
	selectedChatId: string | null;
	bound: boolean;
	presentable: boolean;
}

export class ComposerSwitchBridge {
	active = $state(false);
	#aligned: AlignedChat | null = null;
	#lagExpired = $state(false);
	#lagTimer: ReturnType<typeof setTimeout> | null = null;
	#lagKey: string | null = null;

	update({ surface, selectedChatId, bound, presentable }: ComposerSwitchBridgeUpdate): void {
		const surfaceId = surface?.id ?? null;
		const surfaceChatId = surface?.chatId ?? null;
		if (bound && surfaceId !== null && surfaceChatId !== null && selectedChatId !== null) {
			this.#aligned = { surfaceId, chatId: surfaceChatId };
			this.#clearLag();
			this.active = false;
			return;
		}
		const lagKey = this.#lagKeyFor(surfaceId, surfaceChatId, selectedChatId);
		this.#syncLagTimer(lagKey);
		const expired = this.#lagExpired;
		const aligned = this.#aligned;
		const next = Boolean(
			aligned &&
			surfaceId !== null &&
			surfaceChatId !== null &&
			selectedChatId !== null &&
			(surfaceId !== aligned.surfaceId || surfaceChatId !== aligned.chatId) &&
			presentable &&
			(surfaceChatId === selectedChatId || (selectedChatId === aligned.chatId && !expired)),
		);
		if (!bound && !next) this.#aligned = null;
		if (this.active !== next) this.active = next;
	}

	release(): void {
		this.#clearLag();
		this.#aligned = null;
		this.active = false;
	}

	#clearLag(): void {
		if (this.#lagTimer !== null) clearTimeout(this.#lagTimer);
		this.#lagTimer = null;
		this.#lagKey = null;
		this.#lagExpired = false;
	}

	#lagKeyFor(
		surfaceId: string | null,
		surfaceChatId: string | null,
		selectedChatId: string | null,
	): string | null {
		const aligned = this.#aligned;
		if (
			!aligned ||
			surfaceId === null ||
			surfaceChatId === null ||
			selectedChatId !== aligned.chatId ||
			surfaceChatId === selectedChatId
		)
			return null;
		return `${aligned.surfaceId}:${aligned.chatId}->${surfaceId}:${surfaceChatId}`;
	}

	#syncLagTimer(key: string | null): void {
		if (key === this.#lagKey) return;
		this.#clearLag();
		if (key !== null) {
			this.#lagKey = key;
			this.#lagTimer = setTimeout(() => {
				this.#lagTimer = null;
				if (this.#lagKey === key) this.#lagExpired = true;
			}, 0);
		}
	}
}
