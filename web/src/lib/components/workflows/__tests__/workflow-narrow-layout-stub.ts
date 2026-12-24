import { vi } from 'vitest';

export const NARROW_LAYOUT_MEDIA = '(width < 40rem)';

export function stubNarrowLayout(initial: boolean): {
	set(matches: boolean): void;
	listeners(): number;
} {
	const queries = new Map<string, ReturnType<typeof createQuery>>();
	const createQuery = (media: string) => {
		const listeners = new Set<() => void>();
		return {
			matches: media === NARROW_LAYOUT_MEDIA ? initial : false,
			media,
			onchange: null,
			addEventListener: (_type: 'change', callback: () => void) => {
				listeners.add(callback);
			},
			removeEventListener: (_type: 'change', callback: () => void) => {
				listeners.delete(callback);
			},
			dispatchEvent: () => true,
			addListener: () => undefined,
			removeListener: () => undefined,
			fire() {
				for (const callback of [...listeners]) callback();
			},
			count: () => listeners.size,
		};
	};
	vi.spyOn(window, 'matchMedia').mockImplementation((media) => {
		let query = queries.get(media);
		if (!query) {
			query = createQuery(media);
			queries.set(media, query);
		}
		return query as unknown as MediaQueryList;
	});
	return {
		set(matches) {
			const query = queries.get(NARROW_LAYOUT_MEDIA);
			if (!query) return;
			query.matches = matches;
			query.fire();
		},
		listeners: () => queries.get(NARROW_LAYOUT_MEDIA)?.count() ?? 0,
	};
}
