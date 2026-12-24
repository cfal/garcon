const LOADING_DELAY_MS = 150;

export function delayedLoading(getPendingChat: () => string | null) {
	const pendingChat = $derived(getPendingChat());
	let visibleFor = $state<string | null>(null);

	$effect(() => {
		const chat = pendingChat;
		if (chat === null) return;
		const timer = setTimeout(() => {
			visibleFor = chat;
		}, LOADING_DELAY_MS);
		return () => {
			clearTimeout(timer);
			visibleFor = null;
		};
	});

	return () => visibleFor !== null && visibleFor === pendingChat;
}
