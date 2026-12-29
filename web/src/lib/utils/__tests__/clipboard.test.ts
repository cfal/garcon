import { afterEach, expect, it, vi } from 'vitest';
import { copyToClipboard } from '../clipboard';

const text = '  exact\ntext ';
const cleanups: (() => void)[] = [];

function override(target: object, key: string, value: unknown) {
	const original = Object.getOwnPropertyDescriptor(target, key);
	Object.defineProperty(target, key, { configurable: true, value });
	cleanups.push(() => {
		if (original) Object.defineProperty(target, key, original);
		else Reflect.deleteProperty(target, key);
	});
}

function copyEvent(data: unknown) {
	const event = new Event('copy', { bubbles: true, cancelable: true });
	Object.defineProperty(event, 'clipboardData', { value: data });
	return event;
}

afterEach(() => {
	for (const cleanup of cleanups.splice(0)) cleanup();
	vi.restoreAllMocks();
});

it('uses the async clipboard when available', async () => {
	const write = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue();
	const exec = vi.fn();
	override(document, 'execCommand', exec);
	expect(await copyToClipboard(text)).toBe(true);
	expect(write).toHaveBeenCalledWith(text);
	expect(exec).not.toHaveBeenCalled();
});

it.each(['missing', 'rejected'])('writes plain text before editor listeners when clipboard is %s', async (mode) => {
	if (mode === 'missing') override(navigator, 'clipboard', undefined);
	else vi.spyOn(navigator.clipboard, 'writeText').mockRejectedValue(new Error('Denied'));
	const editor = document.createElement('div');
	const button = document.createElement('button');
	editor.append(button);
	document.body.append(editor);
	cleanups.push(() => editor.remove());
	button.focus();
	const listener = vi.fn();
	editor.addEventListener('copy', listener);
	const data = { clearData: vi.fn(), setData: vi.fn() };
	const event = copyEvent(data);
	const stop = vi.spyOn(event, 'stopImmediatePropagation');
	const exec = vi.fn(() => {
		const input = editor.querySelector('textarea')!;
		expect(document.activeElement).toBe(input);
		expect(input.readOnly).toBe(true);
		expect([input.selectionStart, input.selectionEnd]).toEqual([0, text.length]);
		input.dispatchEvent(event);
		return true;
	});
	override(document, 'execCommand', exec);
	expect(await copyToClipboard(text, editor)).toBe(true);
	expect(exec).toHaveBeenCalledWith('copy');
	expect(event.defaultPrevented).toBe(true);
	expect(stop).toHaveBeenCalledOnce();
	expect(data.clearData).toHaveBeenCalledOnce();
	expect(data.setData).toHaveBeenCalledWith('text/plain', text);
	expect(listener).not.toHaveBeenCalled();
	expect(editor.querySelector('textarea')).toBeNull();
	expect(document.activeElement).toBe(button);
	button.dispatchEvent(copyEvent(data));
	expect(listener).toHaveBeenCalledOnce();
	expect(data.setData).toHaveBeenCalledOnce();
});

it('leaves the default textarea copy available without clipboard data', async () => {
	override(navigator, 'clipboard', undefined);
	const event = copyEvent(null);
	override(document, 'execCommand', () => document.activeElement!.dispatchEvent(event));
	expect(await copyToClipboard(text)).toBe(true);
	expect(event.defaultPrevented).toBe(false);
});

it('removes the listener and textarea even if the command throws', async () => {
	override(navigator, 'clipboard', undefined);
	override(document, 'execCommand', () => { throw new Error('Denied'); });
	expect(await copyToClipboard(text)).toBe(false);
	expect(document.querySelector('textarea')).toBeNull();
	expect(document.dispatchEvent(copyEvent({ clearData: vi.fn(), setData: vi.fn() }))).toBe(true);
});

it('skips stale fallback after a rejected async write', async () => {
	vi.spyOn(navigator.clipboard, 'writeText').mockRejectedValue(new Error('Denied'));
	const exec = vi.fn();
	override(document, 'execCommand', exec);
	expect(await copyToClipboard(text, undefined, () => false)).toBe(false);
	expect(exec).not.toHaveBeenCalled();
});

it('reports an event write even when the command returns false', async () => {
	override(navigator, 'clipboard', undefined);
	const data = { clearData: vi.fn(), setData: vi.fn() };
	override(document, 'execCommand', () => {
		document.activeElement!.dispatchEvent(copyEvent(data));
		return false;
	});
	expect(await copyToClipboard(text)).toBe(true);
	expect(data.setData).toHaveBeenCalledWith('text/plain', text);
});

it('restores a selected substring for repeated legacy copies', async () => {
	override(navigator, 'clipboard', undefined);
	const surface = document.createElement('pre');
	surface.textContent = 'first second';
	document.body.append(surface);
	const selection = window.getSelection()!;
	cleanups.push(() => {
		selection.removeAllRanges();
		surface.remove();
	});
	const range = document.createRange();
	range.setStart(surface.firstChild!, 6);
	range.setEnd(surface.firstChild!, 12);
	selection.removeAllRanges();
	selection.addRange(range);
	override(document, 'execCommand', () => {
		selection.removeAllRanges();
		return true;
	});
	for (let i = 0; i < 2; i++) {
		expect(await copyToClipboard(selection.toString())).toBe(true);
		expect(selection.toString()).toBe('second');
	}
});

it.each(['input', 'textarea'] as const)('restores focused %s without changing its selection', async (tag) => {
	override(navigator, 'clipboard', undefined);
	override(document, 'execCommand', () => true);
	const control = document.createElement(tag);
	document.body.append(control);
	cleanups.push(() => control.remove());
	control.value = 'abcdef';
	control.focus();
	control.setSelectionRange(1, 4);
	expect(await copyToClipboard(text)).toBe(true);
	expect(document.activeElement).toBe(control);
	expect([control.selectionStart, control.selectionEnd]).toEqual([1, 4]);
});
