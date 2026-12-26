import { expect, it, vi } from 'vitest';
import { observeUserScrollIntent } from '../user-scroll-intent.js';

const pointerEvents = ['wheel', 'touchstart', 'pointerdown'];
const keys = ['ArrowDown', 'ArrowUp', 'End', 'Home', 'PageDown', 'PageUp'];

it('reports pointer and scroll key input until it is stopped', () => {
	const element = document.createElement('div');
	const onIntent = vi.fn();
	const stop = observeUserScrollIntent(element, onIntent);
	const useEverything = () => {
		for (const type of pointerEvents) element.dispatchEvent(new Event(type));
		for (const key of keys) element.dispatchEvent(new KeyboardEvent('keydown', { key }));
	};
	useEverything();
	expect(onIntent).toHaveBeenCalledTimes(pointerEvents.length + keys.length);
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
