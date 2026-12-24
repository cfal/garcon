import { afterEach, describe, expect, it, vi } from 'vitest';
import { getSidebarChatDragData } from '../sidebar-pragmatic-dnd';
import { SidebarTouchPressController } from '../sidebar-touch-press-controller';

function touch(type: string, y: number, identifier = 1): TouchEvent {
	const event = new Event(type, { bubbles: true, cancelable: true });
	const touches = [{ identifier, clientX: 0, clientY: y }];
	Object.defineProperties(event, {
		touches: { value: touches },
		changedTouches: { value: touches },
	});
	return event as TouchEvent;
}

const reorderSource = getSidebarChatDragData({
	chatId: 'one',
	list: 'normal',
	index: 0,
	instanceId: Symbol(),
	reorderScopeKey: 'normal',
});

function setup(input: { reorderable?: boolean; selectable?: boolean } = {}) {
	const { reorderable = true, selectable = false } = input;
	const callbacks = {
		onSelect: vi.fn(),
		onActivate: vi.fn(),
		onMove: vi.fn(),
		onFinish: vi.fn(),
		onCancel: vi.fn(),
	};
	const row = document.createElement('div');
	document.body.append(row);
	const controller = new SidebarTouchPressController({
		resolveSource: () => ({ chatId: 'one', reorder: reorderable ? reorderSource : null }),
		canReorder: () => true,
		canSelect: () => selectable,
		viewport: () => null,
		scrollBy: vi.fn(),
		...callbacks,
	});
	const detach = controller.attach(row);
	return {
		...callbacks,
		row,
		dispose() {
			detach();
			row.remove();
		},
	};
}

function clickRow(row: HTMLElement): boolean {
	return row.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
}

describe('sidebar touch press', () => {
	afterEach(() => {
		vi.restoreAllMocks();
		vi.useRealTimers();
	});

	it('allows scrolling before long press, blocks it during drag and removes listeners on detach', () => {
		vi.useFakeTimers();
		const addListener = vi.spyOn(window, 'addEventListener');
		const { row, onActivate, onFinish, onCancel, dispose } = setup();
		try {
			row.dispatchEvent(touch('touchstart', 0));
			expect(
				addListener.mock.calls
					.filter(([type]) => type === 'touchmove')
					.map(([, , options]) => options),
			).toEqual([{ passive: true }]);
			expect(window.dispatchEvent(touch('touchmove', 20))).toBe(true);
			vi.advanceTimersByTime(360);
			expect(onActivate).not.toHaveBeenCalled();

			row.dispatchEvent(touch('touchstart', 0));
			vi.advanceTimersByTime(360);
			expect(onActivate).toHaveBeenCalledExactlyOnceWith(reorderSource);
			expect(addListener.mock.calls.filter(([type]) => type === 'touchmove').at(-1)?.[2]).toEqual({
				passive: false,
			});
			expect(window.dispatchEvent(touch('touchmove', 20, 2))).toBe(true);
			expect(window.dispatchEvent(touch('touchmove', 20))).toBe(false);
		} finally {
			dispose();
		}
		expect(onCancel).toHaveBeenCalledExactlyOnceWith(reorderSource);
		expect(window.dispatchEvent(touch('touchend', 20))).toBe(true);
		expect(onFinish).not.toHaveBeenCalled();
	});

	it('selects a reorderable row released in place instead of dropping it', () => {
		vi.useFakeTimers();
		const { row, onSelect, onActivate, onFinish, onCancel, dispose } = setup({ selectable: true });
		try {
			row.dispatchEvent(touch('touchstart', 0));
			vi.advanceTimersByTime(360);
			expect(onActivate).toHaveBeenCalledOnce();
			expect(onSelect).not.toHaveBeenCalled();

			window.dispatchEvent(touch('touchmove', 4));
			expect(window.dispatchEvent(touch('touchend', 4))).toBe(false);
			expect(onCancel).toHaveBeenCalledExactlyOnceWith(reorderSource);
			expect(onSelect).toHaveBeenCalledExactlyOnceWith('one');
			expect(onFinish).not.toHaveBeenCalled();
			expect(clickRow(row)).toBe(false);

			row.dispatchEvent(touch('touchstart', 0));
			window.dispatchEvent(touch('touchend', 0));
			expect(clickRow(row)).toBe(true);
		} finally {
			dispose();
		}
	});

	it('auto-scrolls an edge press only after it moves', () => {
		vi.useFakeTimers();
		const frames: FrameRequestCallback[] = [];
		vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => {
			frames.push(callback);
			return frames.length;
		});
		const runFrames = () => {
			for (const frame of frames.splice(0)) frame(0);
		};
		const viewport = document.createElement('div');
		vi.spyOn(viewport, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 320, 600));
		const scrollBy = vi.fn();
		const onSelect = vi.fn();
		const row = document.createElement('div');
		document.body.append(row);
		const controller = new SidebarTouchPressController({
			resolveSource: () => ({ chatId: 'one', reorder: reorderSource }),
			canReorder: () => true,
			canSelect: () => true,
			viewport: () => viewport,
			scrollBy,
			onSelect,
			onActivate: vi.fn(),
			onMove: vi.fn(),
			onFinish: vi.fn(),
			onCancel: vi.fn(),
		});
		const detach = controller.attach(row);
		try {
			row.dispatchEvent(touch('touchstart', 590));
			vi.advanceTimersByTime(360);
			runFrames();
			window.dispatchEvent(touch('touchmove', 586));
			runFrames();
			expect(scrollBy).not.toHaveBeenCalled();

			window.dispatchEvent(touch('touchend', 586));
			expect(onSelect).toHaveBeenCalledExactlyOnceWith('one');

			row.dispatchEvent(touch('touchstart', 560));
			vi.advanceTimersByTime(360);
			window.dispatchEvent(touch('touchmove', 595));
			runFrames();
			expect(scrollBy).toHaveBeenCalled();
		} finally {
			detach();
			row.remove();
		}
	});

	it('drops a selectable row that moved after the long press', () => {
		vi.useFakeTimers();
		const { row, onSelect, onFinish, dispose } = setup({ selectable: true });
		try {
			row.dispatchEvent(touch('touchstart', 0));
			vi.advanceTimersByTime(360);
			window.dispatchEvent(touch('touchmove', 40));
			window.dispatchEvent(touch('touchmove', 2));
			window.dispatchEvent(touch('touchend', 2));
			expect(onFinish).toHaveBeenCalledExactlyOnceWith(reorderSource, 0, 2);
			expect(onSelect).not.toHaveBeenCalled();
		} finally {
			dispose();
		}
	});

	it('selects a row outside any reorder scope as soon as the long press fires', () => {
		vi.useFakeTimers();
		const { row, onSelect, onActivate, dispose } = setup({ reorderable: false, selectable: true });
		try {
			row.dispatchEvent(touch('touchstart', 0));
			vi.advanceTimersByTime(359);
			expect(onSelect).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);
			expect(onSelect).toHaveBeenCalledExactlyOnceWith('one');
			expect(onActivate).not.toHaveBeenCalled();

			expect(window.dispatchEvent(touch('touchmove', 40))).toBe(true);
			expect(window.dispatchEvent(touch('touchend', 40))).toBe(false);
			expect(clickRow(row)).toBe(false);
			expect(onSelect).toHaveBeenCalledOnce();
		} finally {
			dispose();
		}
	});

	it('ignores presses on rows that can neither reorder nor select', () => {
		vi.useFakeTimers();
		const { row, onSelect, onActivate, dispose } = setup({ reorderable: false });
		try {
			row.dispatchEvent(touch('touchstart', 0));
			vi.advanceTimersByTime(1000);
			expect(window.dispatchEvent(touch('touchend', 0))).toBe(true);
			expect(onSelect).not.toHaveBeenCalled();
			expect(onActivate).not.toHaveBeenCalled();
			expect(clickRow(row)).toBe(true);
		} finally {
			dispose();
		}
	});

	it('ignores presses inside workflow rows', () => {
		vi.useFakeTimers();
		const { row, onSelect, onActivate, dispose } = setup({ selectable: true });
		try {
			row.dataset.sidebarWorkflowKey = 'run:one';
			row.dispatchEvent(touch('touchstart', 0));
			vi.advanceTimersByTime(360);
			expect(onActivate).not.toHaveBeenCalled();
			expect(onSelect).not.toHaveBeenCalled();
			expect(window.dispatchEvent(touch('touchend', 0))).toBe(true);
			expect(clickRow(row)).toBe(true);
		} finally {
			dispose();
		}
	});

	it('keeps presses on chat rows nested inside workflow rows', () => {
		vi.useFakeTimers();
		const { row, onSelect, dispose } = setup({ reorderable: false, selectable: true });
		const workflowRow = document.createElement('div');
		workflowRow.dataset.sidebarWorkflowKey = 'run:one';
		try {
			document.body.append(workflowRow);
			workflowRow.append(row);
			row.dataset.sidebarVirtualRow = 'one';
			row.dispatchEvent(touch('touchstart', 0));
			vi.advanceTimersByTime(360);
			expect(onSelect).toHaveBeenCalledExactlyOnceWith('one');
		} finally {
			dispose();
			workflowRow.remove();
		}
	});
});
