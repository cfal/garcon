export interface AnimationFrameResizeObserver {
	observe(target: Element, options?: ResizeObserverOptions): void;
	unobserve(target: Element): void;
	disconnect(): void;
}

export function createAnimationFrameResizeObserver(
	onResize: (entries: readonly ResizeObserverEntry[]) => void,
): AnimationFrameResizeObserver {
	const latestEntries = new Map<Element, ResizeObserverEntry>();
	let frame: number | null = null;
	const deliver = () => {
		frame = null;
		const entries = [...latestEntries.values()];
		latestEntries.clear();
		if (entries.length > 0) onResize(entries);
	};
	const observer = new ResizeObserver((entries) => {
		for (const entry of entries) latestEntries.set(entry.target, entry);
		frame ??= requestAnimationFrame(deliver);
	});
	return {
		observe: (target, options) => observer.observe(target, options),
		unobserve(target) {
			observer.unobserve(target);
			latestEntries.delete(target);
		},
		disconnect() {
			observer.disconnect();
			latestEntries.clear();
			if (frame !== null) cancelAnimationFrame(frame);
			frame = null;
		},
	};
}
