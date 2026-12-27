import { afterEach, expect, it, onTestFinished, vi } from 'vitest';
import { draggable } from '@atlaskit/pragmatic-drag-and-drop/adapter/element-adapter';
import { bindSidebarDesktopReorder } from '../sidebar-desktop-reorder-controller';
import { getSidebarChatDragData } from '../sidebar-pragmatic-dnd';

function setup(canReorder = true, initialMove?: number) {
	vi.useFakeTimers();
	const root = document.createElement('div');
	const child = document.createElement('div');
	root.append(child);
	document.body.append(root);
	const instanceId = Symbol();
	const data = getSidebarChatDragData({
		chatId: 'a',
		list: 'normal',
		instanceId,
	});
	const preview = vi.fn(),
		finish = vi.fn();
	const stop = bindSidebarDesktopReorder(root, {
		instanceId,
		canReorder: () => canReorder,
		preview,
		finish,
	});
	const release = draggable({ element: child, getInitialData: () => data });
	const transfer = new DataTransfer();
	function send(type: string, y: number, target: HTMLElement = child) {
		const event = new MouseEvent(type, {
			clientX: 10,
			clientY: y,
			bubbles: true,
			cancelable: true,
		});
		Object.defineProperty(event, 'dataTransfer', { value: transfer });
		target.dispatchEvent(event);
		return event.defaultPrevented;
	}
	onTestFinished(() => {
		send('dragend', 30);
		stop();
		release();
		root.remove();
	});
	send('dragstart', 30);
	if (initialMove !== undefined) {
		const pot = document.createElement('div');
		pot.setAttribute('data-pdnd-honey-pot', '');
		document.body.append(pot);
		const original = Object.getOwnPropertyDescriptor(document, 'elementsFromPoint');
		Object.defineProperty(document, 'elementsFromPoint', {
			configurable: true,
			value: () => [pot, child],
		});
		try {
			send('dragenter', initialMove, pot);
			expect(preview).not.toHaveBeenCalled();
		} finally {
			pot.remove();
			if (original) Object.defineProperty(document, 'elementsFromPoint', original);
			else Reflect.deleteProperty(document, 'elementsFromPoint');
		}
	}
	vi.advanceTimersByTime(32);
	return {
		send,
		preview,
		finish,
		data,
	};
}
let current: ReturnType<typeof setup>;
afterEach(() => {
	vi.useRealTimers();
});
it('replays the first move through the honey pot after drag start', () => {
	current = setup(true, 5);
	expect(current.preview).toHaveBeenCalledExactlyOnceWith({ x: 10, y: 5, live: true });
});
it('projects a lone child dragenter immediately and deduplicates identical input', () => {
	current = setup();
	const { send, preview } = current;
	send('dragenter', 125);
	expect(preview).toHaveBeenLastCalledWith({ x: 10, y: 125, live: true });
	const count = preview.mock.calls.length;
	send('dragover', 125);
	expect(preview).toHaveBeenCalledTimes(count);
});
it('keeps the newer dragenter across the next frame', () => {
	current = setup();
	const { send, preview } = current;
	send('dragover', 145);
	expect(preview).toHaveBeenLastCalledWith({ x: 10, y: 145, live: true });
	send('dragenter', 210);
	vi.advanceTimersByTime(32);
	expect(preview).toHaveBeenLastCalledWith({ x: 10, y: 210, live: true });
});
it('rejects ineligible drops while still completing the source monitor', () => {
	current = setup(false);
	const { send, finish, data } = current;
	expect(send('dragover', 120)).toBe(false);
	send('dragend', 120);
	expect(finish).toHaveBeenCalledExactlyOnceWith(data);
});
it('reports leave, re-entry and final coordinates before detaching', () => {
	current = setup();
	const { send, preview, finish, data } = current;
	send('dragover', 40);
	send('dragenter', 80, document.body);
	expect(preview).toHaveBeenLastCalledWith({ x: 10, y: 80, live: false });
	send('dragenter', 110);
	expect(preview).toHaveBeenLastCalledWith({ x: 10, y: 110, live: true });
	send('drop', 130);
	expect(finish).toHaveBeenCalledExactlyOnceWith(data);
	send('dragover', 150);
	expect(preview).toHaveBeenLastCalledWith({ x: 10, y: 130, live: true });
});
