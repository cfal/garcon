import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import MessageTextSelectionDialog from '../MessageTextSelectionDialog.svelte';

const copyToClipboard = vi.hoisted(() => vi.fn().mockResolvedValue(true));
vi.mock('$lib/utils/clipboard', () => ({ copyToClipboard }));

const text = 'first  second';

afterEach(() => {
	window.getSelection()?.removeAllRanges();
	copyToClipboard.mockClear();
});

function setup() {
	const view = render(MessageTextSelectionDialog, { open: true, text, onClose: vi.fn() });
	const surface = screen.getByRole('region');
	const button = screen.getByRole('button', { name: 'Copy' });
	const select = (start: number, end: number, node = surface.firstChild!) => {
		const range = document.createRange();
		range.setStart(node, start);
		range.setEnd(node, end);
		window.getSelection()!.removeAllRanges();
		window.getSelection()!.addRange(range);
	};
	return { surface, button, select, view };
}

it('writes only the exact selection for native copy and ignores outside or collapsed selections', async () => {
	const { surface, select } = setup();
	const data = { clearData: vi.fn(), setData: vi.fn() };
	async function copy() {
		const event = new Event('copy', { bubbles: true, cancelable: true });
		Object.defineProperty(event, 'clipboardData', { value: data });
		await fireEvent(surface, event);
		return event.defaultPrevented;
	}
	select(5, 7);
	expect(await copy()).toBe(true);
	expect(data.setData).toHaveBeenCalledWith('text/plain', '  ');
	select(0, 0);
	expect(await copy()).toBe(false);
	select(0, 1, screen.getByRole('heading').firstChild!);
	expect(await copy()).toBe(false);
	expect(data.clearData).toHaveBeenCalledOnce();
	expect(data.setData).toHaveBeenCalledOnce();
});

it('retains a pointer selection across focus collapse and touch leave for just one click', async () => {
	const { button, select } = setup();
	select(7, 13);
	await fireEvent.pointerDown(button, { pointerId: 1, button: 0 });
	window.getSelection()!.removeAllRanges();
	await fireEvent.pointerUp(button, { pointerId: 1 });
	await fireEvent.pointerLeave(button);
	await fireEvent.click(button);
	expect(copyToClipboard.mock.calls[0][0]).toBe('second');
	await fireEvent.click(button);
	expect(copyToClipboard.mock.calls[1][0]).toBe(text);
});

it('prefers a live selection over the pointer snapshot', async () => {
	const { button, select } = setup();
	select(0, 5);
	await fireEvent.pointerDown(button, { pointerId: 1, button: 0 });
	select(5, 7);
	await fireEvent.click(button);
	expect(copyToClipboard.mock.calls[0][0]).toBe('  ');
});

it.each(['outside', 'keyboard', 'cancel', 'drag-off', 'window blur', 'button blur', 'outside cancel'])('clears a stale selection on %s', async (action) => {
	const { button, surface, select } = setup();
	select(0, 5);
	await fireEvent.pointerDown(button, { pointerId: 1, button: 0 });
	window.getSelection()!.removeAllRanges();
	if (action === 'drag-off') await fireEvent.pointerUp(surface, { pointerId: 1 });
	if (action === 'outside cancel') await fireEvent.pointerCancel(surface, { pointerId: 1 });
	if (action === 'window blur') window.dispatchEvent(new Event('blur'));
	if (action === 'button blur') await fireEvent.blur(button);
	if (action === 'outside') await fireEvent.pointerDown(surface);
	if (action === 'keyboard') await fireEvent.keyDown(button, { key: 'Enter' });
	if (action === 'cancel') await fireEvent.pointerCancel(button);
	await fireEvent.click(button);
	expect(copyToClipboard.mock.calls[0][0]).toBe(text);
});

it.each(['Select All', 'dialog'])('intercepts native copy targeted at %s', async (target) => {
	const { select } = setup();
	const element = target === 'dialog' ? screen.getByRole('dialog') : screen.getByRole('button', { name: target });
	element.focus();
	select(0, 5);
	const data = { clearData: vi.fn(), setData: vi.fn() };
	const event = new Event('copy', { bubbles: true, cancelable: true });
	Object.defineProperty(event, 'clipboardData', { value: data });
	await fireEvent(element, event);
	expect(event.defaultPrevented).toBe(true);
	expect(data.setData).toHaveBeenCalledWith('text/plain', 'first');
});

it('clamps the final line at the footer boundary but rejects selected footer text', async () => {
	const { surface, button } = setup();
	const cancel = screen.getByRole('button', { name: 'Cancel' });
	const selection = window.getSelection()!;
	const range = document.createRange();
	range.setStart(surface.firstChild!, 7);
	range.setEnd(cancel.parentElement!, 0);
	selection.removeAllRanges();
	selection.addRange(range);
	await fireEvent.click(button);
	expect(copyToClipboard.mock.calls[0][0]).toBe('second');
	range.setEndAfter(cancel);
	selection.removeAllRanges();
	selection.addRange(range);
	await fireEvent.click(button);
	expect(copyToClipboard.mock.calls[1][0]).toBe(text);
});

it('discards a snapshot when the source changes', async () => {
	const { view, button, select } = setup();
	select(0, 5);
	await fireEvent.pointerDown(button, { pointerId: 1, button: 0 });
	window.getSelection()!.removeAllRanges();
	await view.rerender({ text: 'updated' });
	await fireEvent.click(button);
	expect(copyToClipboard.mock.calls[0][0]).toBe('updated');
});
