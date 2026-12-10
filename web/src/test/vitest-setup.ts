import { setTimeout as delay } from 'node:timers/promises';
import { afterAll } from 'vitest';

const BITS_UI_BODY_SCROLL_CLEANUP_DELAY_MS = 30;

function installMemoryLocalStorage(): void {
	const data: Record<string, string> = {};

	globalThis.localStorage = {
		get length() {
			return Object.keys(data).length;
		},
		clear() {
			for (const key of Object.keys(data)) {
				delete data[key];
			}
		},
		getItem(key: string) {
			return Object.hasOwn(data, key) ? data[key] : null;
		},
		setItem(key: string, value: string) {
			data[key] = String(value);
		},
		removeItem(key: string) {
			delete data[key];
		},
		key(index: number) {
			const keys = Object.keys(data);
			return keys[index] ?? null;
		},
	} as Storage;
}

const ls = globalThis.localStorage;
if (!ls || typeof ls.clear !== 'function') {
	installMemoryLocalStorage();
}

const rejectUnexpectedFetch: typeof fetch = (input) =>
	Promise.reject(new Error(`Unexpected network request in test: ${String(input)}`));

globalThis.fetch = rejectUnexpectedFetch;

const happyDomAnimate = Element.prototype.animate;
Element.prototype.animate = function animate(...args) {
	const animation = happyDomAnimate.apply(this, args);
	animation.finished.catch(() => undefined);
	return animation;
};

afterAll(async () => {
	await delay(BITS_UI_BODY_SCROLL_CLEANUP_DELAY_MS);
});
