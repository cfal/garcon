export const USER_SCROLL_KEYS: ReadonlySet<string> = new Set([
	'ArrowDown',
	'ArrowUp',
	'End',
	'Home',
	'PageDown',
	'PageUp',
]);

export function observeUserScrollIntent(
	element: HTMLElement,
	onIntent: () => void,
	keys = USER_SCROLL_KEYS,
): () => void {
	const handleKeydown = (event: KeyboardEvent) => {
		if (keys.has(event.key)) onIntent();
	};
	element.addEventListener('wheel', onIntent, { passive: true });
	element.addEventListener('touchstart', onIntent, { passive: true });
	element.addEventListener('pointerdown', onIntent, { passive: true });
	element.addEventListener('keydown', handleKeydown);
	return () => {
		element.removeEventListener('wheel', onIntent);
		element.removeEventListener('touchstart', onIntent);
		element.removeEventListener('pointerdown', onIntent);
		element.removeEventListener('keydown', handleKeydown);
	};
}
