import { expect, it, vi } from 'vitest';
import { observeUserScrollIntent, USER_SCROLL_KEYS } from '../user-scroll-intent.js';

const pointerEvents = ['wheel', 'touchstart', 'pointerdown'];

it('reports pointer and scroll key input until it is stopped', () => {
	const element = document.createElement('div');
	const onIntent = vi.fn();
	const stop = observeUserScrollIntent(element, onIntent);
	const useEverything = () => {
		for (const type of pointerEvents) element.dispatchEvent(new Event(type));
		for (const key of USER_SCROLL_KEYS) element.dispatchEvent(new KeyboardEvent('keydown', { key }));
	};
	useEverything();
	expect(onIntent).toHaveBeenCalledTimes(pointerEvents.length + USER_SCROLL_KEYS.size);
	onIntent.mockClear();
	stop();
	useEverything();
	expect(onIntent).not.toHaveBeenCalled();
});

it('ignores other keys unless they are requested', () => {
	const element = document.createElement('div');
	const usual = vi.fn();
	const withSpace = vi.fn();
	observeUserScrollIntent(element, usual);
	observeUserScrollIntent(element, withSpace, new Set([' ']));
	for (const key of [' ', 'a']) element.dispatchEvent(new KeyboardEvent('keydown', { key }));
	expect(usual).not.toHaveBeenCalled();
	expect(withSpace).toHaveBeenCalledOnce();
});
