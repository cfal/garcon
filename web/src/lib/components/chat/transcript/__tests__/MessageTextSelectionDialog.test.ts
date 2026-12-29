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
	render(MessageTextSelectionDialog, { open: true, text, onClose: vi.fn() });
	const surface = screen.getByRole('region');
	const button = screen.getByRole('button', { name: 'Copy' });
	const select = (start: number, end: number, node = surface.firstChild!) => {
		const range = document.createRange();
		range.setStart(node, start);
		range.setEnd(node, end);
		window.getSelection()!.removeAllRanges();
		window.getSelection()!.addRange(range);
	};
	return { surface, button, select };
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
	await fireEvent.pointerDown(button);
	window.getSelection()!.removeAllRanges();
	await fireEvent.pointerUp(button);
	await fireEvent.pointerLeave(button);
	await fireEvent.click(button);
	expect(copyToClipboard.mock.calls[0][0]).toBe('second');
	await fireEvent.click(button);
	expect(copyToClipboard.mock.calls[1][0]).toBe(text);
});

it('prefers a live selection over the pointer snapshot', async () => {
	const { button, select } = setup();
	select(0, 5);
	await fireEvent.pointerDown(button);
	select(5, 7);
	await fireEvent.click(button);
	expect(copyToClipboard.mock.calls[0][0]).toBe('  ');
});

it.each(['outside', 'keyboard', 'cancel'])('clears a stale selection on %s', async (action) => {
	const { button, surface, select } = setup();
	select(0, 5);
	await fireEvent.pointerDown(button);
	window.getSelection()!.removeAllRanges();
	if (action === 'outside') await fireEvent.pointerDown(surface);
	if (action === 'keyboard') await fireEvent.keyDown(button, { key: 'Enter' });
	if (action === 'cancel') await fireEvent.pointerCancel(button);
	await fireEvent.click(button);
	expect(copyToClipboard.mock.calls[0][0]).toBe(text);
});
