import { ChatListAutohideState } from '../chat-list-autohide-state.svelte.js';

export function createAutohideHarness(initiallyActive = true) {
	let active = $state(initiallyActive);
	const autohide = new ChatListAutohideState({
		get active() {
			return active;
		},
	});
	return {
		autohide,
		setActive(value: boolean) {
			active = value;
		},
	};
}
