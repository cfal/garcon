import { describe, expect, it } from 'vitest';
import {
	ClickCounter,
	browserModifiers,
	containedPageBox,
	isClientPointOnPage,
	isPasteShortcut,
	keyInput,
	mapClientPointToPage,
	mouseInput,
	textInputs,
	wheelInput,
} from '../browser-input-mapping.js';
import { viewportForSurface } from '../browser-viewport-sizing.js';

const noModifiers = { altKey: false, ctrlKey: false, metaKey: false, shiftKey: false };
const key = (overrides: Partial<Parameters<typeof keyInput>[1]> = {}) => ({
	...noModifiers,
	key: 'a',
	code: 'KeyA',
	repeat: false,
	...overrides,
});

describe('browser input mapping', () => {
	it('encodes modifiers as the DevTools bit set', () => {
		expect(browserModifiers(noModifiers)).toBe(0);
		expect(browserModifiers({ altKey: true, ctrlKey: true, metaKey: true, shiftKey: true })).toBe(
			15,
		);
		expect(browserModifiers({ ...noModifiers, ctrlKey: true, shiftKey: true })).toBe(10);
	});

	it('maps client points into page CSS pixels through the letterboxed page', () => {
		const element = { left: 100, top: 50, width: 800, height: 600 };
		const page = { width: 1600, height: 800 };
		expect(containedPageBox(element, page)).toEqual({
			left: 100,
			top: 150,
			width: 800,
			height: 400,
		});
		expect(mapClientPointToPage(500, 350, element, page)).toEqual({ x: 800, y: 400 });
		expect(mapClientPointToPage(100, 150, element, page)).toEqual({ x: 0, y: 0 });
		expect(isClientPointOnPage(500, 100, element, page)).toBe(false);
		expect(mapClientPointToPage(1000, 700, element, page)).toEqual({ x: 1600, y: 800 });
		expect(mapClientPointToPage(0, 0, { left: 0, top: 0, width: 0, height: 0 }, page)).toBeNull();
	});

	it('builds mouse events with the pressed button set and click count', () => {
		const pointer = { ...noModifiers, shiftKey: true, button: 2, buttons: 2 };
		expect(mouseInput('down', { x: 1, y: 2 }, pointer, 2)).toEqual({
			kind: 'mouse',
			action: 'down',
			x: 1,
			y: 2,
			button: 'right',
			buttons: 2,
			clickCount: 2,
			modifiers: 8,
		});
		expect(
			mouseInput('move', { x: 1, y: 2 }, { ...pointer, button: -1, buttons: 0 }, 5),
		).toMatchObject({
			button: 'none',
			clickCount: 0,
		});
	});

	it('counts double and triple clicks at one spot and restarts elsewhere', () => {
		const clicks = new ClickCounter();
		expect(clicks.press(0, 10, 10, 0)).toBe(1);
		expect(clicks.press(0, 11, 11, 200)).toBe(2);
		expect(clicks.press(0, 11, 11, 400)).toBe(3);
		expect(clicks.press(0, 11, 11, 600)).toBe(1);
		expect(clicks.press(0, 60, 60, 700)).toBe(1);
		expect(clicks.press(2, 60, 60, 750)).toBe(1);
	});

	it('scales line and page wheel deltas into pixels', () => {
		const page = { width: 800, height: 600 };
		expect(
			wheelInput({ x: 0, y: 0 }, { ...noModifiers, deltaX: 0, deltaY: 3, deltaMode: 1 }, page),
		).toMatchObject({
			deltaY: 48,
		});
		expect(
			wheelInput({ x: 0, y: 0 }, { ...noModifiers, deltaX: 0, deltaY: 1, deltaMode: 2 }, page),
		).toMatchObject({
			deltaY: 600,
		});
		expect(
			wheelInput({ x: 0, y: 0 }, { ...noModifiers, deltaX: 0, deltaY: 1e9, deltaMode: 0 }, page),
		).toMatchObject({ deltaY: 100_000 });
	});

	it('sends printable keys as key events and leaves composition to text events', () => {
		expect(keyInput('down', key({ repeat: true }))).toEqual({
			kind: 'key',
			action: 'down',
			key: 'a',
			code: 'KeyA',
			modifiers: 0,
			repeat: true,
		});
		expect(keyInput('up', key({ key: 'Enter', code: 'Enter', repeat: true }))).toMatchObject({
			repeat: false,
		});
		expect(keyInput('down', key({ isComposing: true }))).toBeNull();
		expect(keyInput('down', key({ keyCode: 229 }))).toBeNull();
		expect(keyInput('down', key({ key: 'Process' }))).toBeNull();
		expect(keyInput('down', key({ key: 'Dead' }))).toBeNull();
	});

	it('leaves paste to the platform paste event', () => {
		expect(isPasteShortcut(key({ key: 'v', code: 'KeyV', ctrlKey: true }))).toBe(true);
		expect(isPasteShortcut(key({ key: 'v', code: 'KeyV', metaKey: true }))).toBe(true);
		expect(isPasteShortcut(key({ key: 'v', code: 'KeyV' }))).toBe(false);
		expect(isPasteShortcut(key({ key: 'c', code: 'KeyC', ctrlKey: true }))).toBe(false);
	});

	it('splits long text within the per-event byte limit without splitting characters', () => {
		const text = 'é'.repeat(40_000);
		const events = textInputs(text);
		expect(events).toHaveLength(2);
		expect(events.map((event) => (event.kind === 'text' ? event.text : '')).join('')).toBe(text);
		expect(textInputs('')).toEqual([]);
	});

	it('sizes the tab viewport to the surface within the executor limits', () => {
		expect(viewportForSurface(2200, 1200, 2)?.deviceScaleFactor).toBe(1.77);
		expect(viewportForSurface(1024.7, 640.2, 2)).toEqual({
			width: 1024,
			height: 640,
			deviceScaleFactor: 2,
		});
		expect(viewportForSurface(100, 100, 4)).toEqual({
			width: 200,
			height: 150,
			deviceScaleFactor: 2,
		});
		expect(viewportForSurface(5000, 3000, 0.25)).toEqual({
			width: 3840,
			height: 2400,
			deviceScaleFactor: 0.5,
		});
		expect(viewportForSurface(0, 100, 1)).toBeNull();
	});
});
