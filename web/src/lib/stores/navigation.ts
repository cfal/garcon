import { createActionSignal } from '$lib/utils/action-signal';

export class NavigationStore {
	#navigateChatAbove = createActionSignal();
	#navigateChatBelow = createActionSignal();

	onNavigateChatAboveRequested(cb: () => void): () => void {
		return this.#navigateChatAbove.subscribe(cb);
	}

	onNavigateChatBelowRequested(cb: () => void): () => void {
		return this.#navigateChatBelow.subscribe(cb);
	}

	requestNavigateChatAbove(): void {
		this.#navigateChatAbove.emit();
	}

	requestNavigateChatBelow(): void {
		this.#navigateChatBelow.emit();
	}
}

export function createNavigationStore(): NavigationStore {
	return new NavigationStore();
}
