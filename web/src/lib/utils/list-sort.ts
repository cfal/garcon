import { tick } from 'svelte';
import { writable } from 'svelte/store';
import { perFormatLocale } from './format-locale.js';
import {
	getLocalStorageItem,
	removeLocalStorageItem,
	setLocalStorageItem,
	type LocalStorageKey,
} from './local-persistence.js';

type SortDirection = 'asc' | 'desc';
export type SortState = { key: string; direction: SortDirection };
type SortValue = string | number | null;

const collator = perFormatLocale(
	(locale) => new Intl.Collator(locale ?? 'en', { numeric: true, sensitivity: 'base' }),
);

const missing = (v: SortValue): boolean =>
	v === null || v === '' || (typeof v === 'number' && Number.isNaN(v));

export function createListSort<T>(
	storageKey: LocalStorageKey,
	defaults: Record<string, SortDirection>,
	valueOf: (item: T, key: string) => SortValue,
) {
	const keys = Object.keys(defaults);
	const read = (): SortState | null => {
		try {
			const r = JSON.parse(getLocalStorageItem(storageKey) ?? '') as Partial<SortState> | null;
			if (typeof r?.key !== 'string' || !keys.includes(r.key)) return null;
			return r.direction === 'asc' || r.direction === 'desc'
				? { key: r.key, direction: r.direction }
				: null;
		} catch {
			return null;
		}
	};
	const store = writable<SortState | null>(read());
	return {
		subscribe: store.subscribe,
		toggle: (key: string): void => {
			store.update((current) => {
				const dir = defaults[key] ?? 'asc';
				let next: SortState | null = { key, direction: dir };
				if (current?.key === key) {
					next =
						current.direction === dir ? { key, direction: dir === 'asc' ? 'desc' : 'asc' } : null;
				}
				if (next) setLocalStorageItem(storageKey, JSON.stringify(next));
				else removeLocalStorageItem(storageKey);
				return next;
			});
		},
		sort: (items: readonly T[], state: SortState | null): readonly T[] => {
			if (!state) return items;
			const sign = state.direction === 'asc' ? 1 : -1;
			const coll = collator();
			return items
				.map((item) => ({ item, value: valueOf(item, state.key) }))
				.sort((a, b) => {
					if (missing(a.value) || missing(b.value)) {
						return missing(a.value) ? (missing(b.value) ? 0 : 1) : -1;
					}
					const cmp =
						typeof a.value === 'string'
							? coll.compare(a.value, String(b.value))
							: Number(a.value) - Number(b.value);
					return cmp * sign;
				})
				.map(({ item }) => item);
		},
		keepFocus: async (run: () => Promise<unknown> | void): Promise<void> => {
			const el = document.activeElement;
			const sw =
				el instanceof HTMLElement &&
				el.getAttribute('role') === 'switch' &&
				el.matches(':focus-visible')
					? el
					: null;
			await run();
			await tick();
			if (sw && document.activeElement === document.body) sw.focus();
		},
	};
}
