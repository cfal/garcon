import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import { SidebarTouchPressController } from '../sidebar-touch-press-controller';

function touchEvent(type: string, x: number, y: number, identifier = 1): TouchEvent {
	return touchContactsEvent(type, [{ identifier, clientX: x, clientY: y }]);
}

function touch(type: string, y: number, identifier = 1): TouchEvent {
	return touchEvent(type, 0, y, identifier);
}

function touchContactsEvent(
	type: string,
	touches: readonly { identifier: number; clientX: number; clientY: number }[],
	changedTouches: readonly { identifier: number; clientX: number; clientY: number }[] = touches,
): TouchEvent {
	const event = new Event(type, { bubbles: true, cancelable: true });
	Object.defineProperties(event, {
		touches: { value: touches },
		changedTouches: { value: changedTouches },
	});
	return event as TouchEvent;
}

const reorderSource = { chatId: 'one', list: 'normal' } as const;
const cleanups: (() => void)[] = [];

function setup(
	input: {
		reorderable?: boolean;
		selectable?: boolean;
		viewport?: HTMLElement | null;
	} = {},
) {
	const { reorderable = true, selectable = false, viewport = null } = input;
	const callbacks = {
		onSelect: vi.fn(),
		onActivate: vi.fn(),
		onDragMoveStarted: vi.fn(),
		onMove: vi.fn(),
		onFinish: vi.fn(),
		onCancel: vi.fn(),
	};
	const row = document.createElement('div');
	document.body.append(row);
	const controller = new SidebarTouchPressController({
		resolveSource: () => ({ chatId: 'one', list: reorderable ? 'normal' : null }),
		canReorder: () => true,
		canSelect: () => selectable,
		viewport: () => viewport,
		...callbacks,
	});
	const detach = controller.attach(row);
	let disposed = false;
	const dispose = () => {
		if (disposed) return;
		disposed = true;
		detach();
		row.remove();
	};
	cleanups.push(dispose);
	return {
		...callbacks,
		row,
		dispose,
	};
}

function scrollableViewport(): HTMLElement {
	const viewport = document.createElement('div');
	vi.spyOn(viewport, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 320, 600));
	return viewport;
}

function clickRow(row: HTMLElement): boolean {
	return row.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
}

function expectSelectionRestored(): void {
	for (const element of [document.body, document.documentElement]) {
		for (const property of ['user-select', '-webkit-user-select', '-webkit-touch-callout']) {
			expect(element.style.getPropertyValue(property)).toBe('');
		}
		expect(element.style.getPropertyPriority('user-select')).toBe('');
	}
}

function aliasedWebKitUserSelect(style: CSSStyleDeclaration): CSSStyleDeclaration {
	const canonical = (property: string) =>
		property === '-webkit-user-select' ? 'user-select' : property;
	return new Proxy(style, {
		get(target, property, receiver) {
			switch (property) {
				case 'getPropertyValue':
					return (name: string) => target.getPropertyValue(canonical(name));
				case 'getPropertyPriority':
					return (name: string) => target.getPropertyPriority(canonical(name));
				case 'setProperty':
					return (name: string, value: string, priority?: string) =>
						target.setProperty(canonical(name), value, priority);
				case 'removeProperty':
					return (name: string) => target.removeProperty(canonical(name));
				default:
					return Reflect.get(target, property, receiver);
			}
		},
	});
}

describe('sidebar touch press', () => {
	beforeEach(() => {
		vi.useFakeTimers();
	});

	afterEach(() => {
		for (const cleanup of cleanups.splice(0)) cleanup();
		vi.restoreAllMocks();
		vi.useRealTimers();
	});

	it('allows scrolling before long press, blocks it during drag and removes listeners on detach', () => {
		const addListener = vi.spyOn(window, 'addEventListener');
		const { row, onActivate, onFinish, onCancel, dispose } = setup();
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
		expect(onActivate).toHaveBeenCalledExactlyOnceWith(reorderSource, 0, 0);
		expect(addListener.mock.calls.filter(([type]) => type === 'touchmove').at(-1)?.[2]).toEqual({
			passive: false,
		});
		expect(window.dispatchEvent(touch('touchmove', 20, 2))).toBe(true);
		expect(window.dispatchEvent(touch('touchmove', 20))).toBe(false);
		dispose();
		expect(onCancel).toHaveBeenCalledExactlyOnceWith(reorderSource);
		expect(window.dispatchEvent(touch('touchend', 20))).toBe(true);
		expect(onFinish).not.toHaveBeenCalled();
	});

	it('selects a reorderable row released in place instead of dropping it', () => {
		const { row, onSelect, onActivate, onFinish, onCancel, onDragMoveStarted } = setup({
			selectable: true,
		});
		row.dispatchEvent(touch('touchstart', 0));
		vi.advanceTimersByTime(360);
		expect(onActivate).toHaveBeenCalledOnce();
		expect(onSelect).not.toHaveBeenCalled();

		window.dispatchEvent(touch('touchmove', 4));
		expect(window.dispatchEvent(touch('touchend', 4))).toBe(false);
		expect(onCancel).toHaveBeenCalledExactlyOnceWith(reorderSource);
		expect(onSelect).toHaveBeenCalledExactlyOnceWith('one');
		expect(onFinish).not.toHaveBeenCalled();
		expect(onDragMoveStarted).not.toHaveBeenCalled();
		expect(clickRow(row)).toBe(false);

		row.dispatchEvent(touch('touchstart', 0));
		window.dispatchEvent(touch('touchend', 0));
		expect(clickRow(row)).toBe(true);
	});

	it('keeps receiving touches on a pressed target that has left the document', () => {
		const { row, onMove, onFinish, onCancel } = setup();
		const title = document.createElement('span');
		row.append(title);
		const reachedWindow = vi.fn();
		window.addEventListener('touchmove', reachedWindow);
		title.dispatchEvent(touchEvent('touchstart', 20, 100));
		vi.advanceTimersByTime(360);
		title.remove();
		title.dispatchEvent(touchEvent('touchmove', 20, 140));
		expect(onMove).toHaveBeenLastCalledWith(reorderSource, 20, 140);
		expect(reachedWindow).not.toHaveBeenCalled();
		expect(title.dispatchEvent(touchEvent('touchend', 20, 140))).toBe(false);
		expect(onFinish).toHaveBeenCalledExactlyOnceWith(reorderSource, 20, 140);
		expect(onCancel).not.toHaveBeenCalled();
		window.removeEventListener('touchmove', reachedWindow);
	});

	it('handles a touch that bubbles from the pressed target only once', () => {
		const { row, onMove, onFinish, onCancel } = setup();
		const title = document.createElement('span');
		row.append(title);
		title.dispatchEvent(touchEvent('touchstart', 20, 100));
		vi.advanceTimersByTime(360);
		const activated = onMove.mock.calls.length;
		title.dispatchEvent(touchEvent('touchmove', 20, 140));
		expect(onMove.mock.calls.length).toBe(activated + 1);
		expect(onMove).toHaveBeenLastCalledWith(reorderSource, 20, 140);
		title.dispatchEvent(touchEvent('touchend', 20, 140));
		expect(onFinish).toHaveBeenCalledExactlyOnceWith(reorderSource, 20, 140);
		title.dispatchEvent(touchEvent('touchmove', 20, 160));
		expect(onMove.mock.calls.length).toBe(activated + 1);
		expect(onCancel).not.toHaveBeenCalled();
	});

	it('snapshots every selection property before suppressing any of them', () => {
		const body = aliasedWebKitUserSelect(document.body.style);
		vi.spyOn(document.body, 'style', 'get').mockReturnValue(body);
		const { row } = setup();
		row.dispatchEvent(touch('touchstart', 0));
		expect(body.getPropertyValue('user-select')).toBe('none');
		window.dispatchEvent(touch('touchend', 0));
		expect(body.getPropertyValue('user-select')).toBe('');
		expect(document.body.style.getPropertyValue('-webkit-user-select')).toBe('');
	});

	it('restores the selection values and priorities that were in force', () => {
		onTestFinished(() => {
			document.body.style.removeProperty('user-select');
			document.documentElement.style.removeProperty('user-select');
		});
		document.body.style.setProperty('user-select', 'text', 'important');
		document.documentElement.style.setProperty('user-select', 'contain');
		const { row } = setup({ selectable: true });
		row.dispatchEvent(touch('touchstart', 0));
		expect(document.body.style.getPropertyValue('user-select')).toBe('none');
		expect(document.body.style.getPropertyPriority('user-select')).toBe('');
		expect(document.documentElement.style.getPropertyValue('user-select')).toBe('none');
		vi.advanceTimersByTime(360);
		window.dispatchEvent(touch('touchend', 0));
		expect(document.body.style.getPropertyValue('user-select')).toBe('text');
		expect(document.body.style.getPropertyPriority('user-select')).toBe('important');
		expect(document.documentElement.style.getPropertyValue('user-select')).toBe('contain');
	});

	it('cancels a pending press as soon as the document is hidden', () => {
		const { row, onActivate } = setup();
		row.dispatchEvent(touch('touchstart', 0));
		vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
		document.dispatchEvent(new Event('visibilitychange'));
		vi.advanceTimersByTime(1000);
		expect(onActivate).not.toHaveBeenCalled();
		expect(document.body.style.getPropertyValue('user-select')).toBe('');
	});

	it('keeps the press while the document stays visible', () => {
		const { row, onCancel } = setup();
		row.dispatchEvent(touch('touchstart', 0));
		vi.advanceTimersByTime(360);
		vi.spyOn(document, 'hidden', 'get').mockReturnValue(false);
		document.dispatchEvent(new Event('visibilitychange'));
		expect(onCancel).not.toHaveBeenCalled();
		expect(document.body.style.getPropertyValue('user-select')).toBe('none');
	});

	const edgeAutoScrollCancelCases: Array<{
		name: string;
		trigger: (context: { row: HTMLElement }) => void;
	}> = [
		{
			name: 'window blur',
			trigger: () => window.dispatchEvent(new Event('blur')),
		},
		{
			name: 'document visibilitychange to hidden',
			trigger: () => {
				vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
				document.dispatchEvent(new Event('visibilitychange'));
			},
		},
		{
			name: 'matching touchcancel',
			trigger: () => {
				window.dispatchEvent(touch('touchcancel', 595, 1));
			},
		},
		{
			name: 'second-finger touchstart',
			trigger: ({ row }) =>
				row.dispatchEvent(
					touchContactsEvent(
						'touchstart',
						[
							{ identifier: 1, clientX: 0, clientY: 595 },
							{ identifier: 2, clientX: 40, clientY: 595 },
						],
						[{ identifier: 2, clientX: 40, clientY: 595 }],
					),
				),
		},
	];

	it.each(edgeAutoScrollCancelCases)(
		'cancels active drag on $name and accepts a subsequent fresh touch drag',
		({ trigger }) => {
			const { row, onActivate, onMove, onCancel, onFinish, onSelect } = setup({
				selectable: true,
				viewport: scrollableViewport(),
			});
			row.dispatchEvent(touch('touchstart', 560, 1));
			vi.advanceTimersByTime(360);
			window.dispatchEvent(touch('touchmove', 595, 1));
			expect(document.body.style.getPropertyValue('user-select')).toBe('none');
			expect(document.documentElement.style.getPropertyValue('user-select')).toBe('none');

			trigger({ row });
			expect(onCancel).toHaveBeenCalledExactlyOnceWith(reorderSource);
			expect(onFinish).not.toHaveBeenCalled();
			expect(onSelect).not.toHaveBeenCalled();
			expectSelectionRestored();

			const movesAfterCancel = onMove.mock.calls.length;
			window.dispatchEvent(touch('touchmove', 598, 1));
			expect(onMove.mock.calls.length).toBe(movesAfterCancel);

			expect(window.dispatchEvent(touch('touchend', 598, 1))).toBe(true);
			expect(onFinish).not.toHaveBeenCalled();
			expect(onSelect).not.toHaveBeenCalled();
			expect(onCancel).toHaveBeenCalledTimes(1);

			row.dispatchEvent(touch('touchstart', 300, 2));
			vi.advanceTimersByTime(360);
			expect(onActivate).toHaveBeenCalledTimes(2);
			expect(document.body.style.getPropertyValue('user-select')).toBe('none');
			expect(document.documentElement.style.getPropertyValue('user-select')).toBe('none');
			window.dispatchEvent(touch('touchmove', 340, 2));
			expect(onMove).toHaveBeenLastCalledWith(reorderSource, 0, 340);
			expect(window.dispatchEvent(touch('touchend', 340, 2))).toBe(false);
			expect(onFinish).toHaveBeenCalledExactlyOnceWith(reorderSource, 0, 340);
			expect(onCancel).toHaveBeenCalledTimes(1);
			expect(onSelect).not.toHaveBeenCalled();
			expectSelectionRestored();
		},
	);

	it('keeps active drag running on touchcancel for an unrelated touch identifier', () => {
		const { row, onMove, onCancel, onFinish } = setup({
			selectable: true,
			viewport: scrollableViewport(),
		});
		row.dispatchEvent(touch('touchstart', 560, 1));
		vi.advanceTimersByTime(360);
		window.dispatchEvent(touch('touchmove', 595, 1));

		window.dispatchEvent(
			touchContactsEvent(
				'touchcancel',
				[{ identifier: 1, clientX: 0, clientY: 595 }],
				[{ identifier: 99, clientX: 40, clientY: 595 }],
			),
		);
		expect(onCancel).not.toHaveBeenCalled();
		expect(onFinish).not.toHaveBeenCalled();
		expect(document.body.style.getPropertyValue('user-select')).toBe('none');
		expect(document.documentElement.style.getPropertyValue('user-select')).toBe('none');

		const movesBefore = onMove.mock.calls.length;
		window.dispatchEvent(touch('touchmove', 590, 1));
		expect(onMove.mock.calls.length).toBe(movesBefore + 1);

		window.dispatchEvent(touch('touchcancel', 590, 1));
		expect(onCancel).toHaveBeenCalledExactlyOnceWith(reorderSource);
		expectSelectionRestored();
	});

	it('releases the window and document listeners when the press ends', () => {
		const removedWindow = vi.spyOn(window, 'removeEventListener');
		const removedDocument = vi.spyOn(document, 'removeEventListener');
		const { row } = setup();
		row.dispatchEvent(touch('touchstart', 0));
		removedWindow.mockClear();
		removedDocument.mockClear();
		row.dispatchEvent(touch('touchend', 0));
		expect(removedWindow.mock.calls.map(([type]) => type)).toEqual(
			expect.arrayContaining(['touchmove', 'touchend', 'blur']),
		);
		expect(removedDocument.mock.calls.map(([type]) => type)).toContain('visibilitychange');
	});

	it('clamps the reported height to the viewport while the finger stays above it', () => {
		const { row, onMove, onFinish } = setup({ viewport: scrollableViewport() });
		row.dispatchEvent(touchEvent('touchstart', 100, 300));
		vi.advanceTimersByTime(360);
		row.dispatchEvent(touchEvent('touchmove', 100, 650));
		expect(onMove).toHaveBeenLastCalledWith(reorderSource, 100, 600);
		row.dispatchEvent(touchEvent('touchmove', 100, -40));
		expect(onMove).toHaveBeenLastCalledWith(reorderSource, 100, 0);
		row.dispatchEvent(touchEvent('touchend', 100, -40));
		expect(onFinish).toHaveBeenCalledExactlyOnceWith(reorderSource, 100, 0);
	});

	it('reports the real position once the finger leaves the viewport sideways', () => {
		const { row, onMove, onFinish } = setup({ viewport: scrollableViewport() });
		row.dispatchEvent(touchEvent('touchstart', 100, 300));
		vi.advanceTimersByTime(360);
		row.dispatchEvent(touchEvent('touchmove', 400, 320));
		expect(onMove).toHaveBeenLastCalledWith(reorderSource, 400, 320);
		row.dispatchEvent(touchEvent('touchmove', 320, 650));
		expect(onMove).toHaveBeenLastCalledWith(reorderSource, 320, 600);
		row.dispatchEvent(touchEvent('touchend', 400, 650));
		expect(onFinish).toHaveBeenCalledExactlyOnceWith(reorderSource, 400, 650);
	});

	it('announces the first movement of a drag exactly once', () => {
		const { row, onDragMoveStarted } = setup({ viewport: scrollableViewport() });
		row.dispatchEvent(touchEvent('touchstart', 100, 300));
		vi.advanceTimersByTime(360);
		row.dispatchEvent(touchEvent('touchmove', 100, 305));
		expect(onDragMoveStarted).not.toHaveBeenCalled();
		row.dispatchEvent(touchEvent('touchmove', 100, 650));
		expect(onDragMoveStarted).toHaveBeenCalledExactlyOnceWith(reorderSource, 300);
		row.dispatchEvent(touchEvent('touchmove', 100, 680));
		expect(onDragMoveStarted).toHaveBeenCalledTimes(1);
	});

	it('drops a selectable row that moved after the long press', () => {
		const { row, onSelect, onFinish } = setup({ selectable: true });
		row.dispatchEvent(touch('touchstart', 0));
		vi.advanceTimersByTime(360);
		window.dispatchEvent(touch('touchmove', 40));
		window.dispatchEvent(touch('touchmove', 2));
		window.dispatchEvent(touch('touchend', 2));
		expect(onFinish).toHaveBeenCalledExactlyOnceWith(reorderSource, 0, 2);
		expect(onSelect).not.toHaveBeenCalled();
	});

	it('selects a row outside any reorder scope as soon as the long press fires', () => {
		const { row, onSelect, onActivate } = setup({ reorderable: false, selectable: true });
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
	});

	it('prevents contextmenu throughout a pending touch press and removes the guard once it ends', () => {
		vi.useFakeTimers();
		const { row, onActivate, onSelect, dispose } = setup({ selectable: true });
		let defaultPreventedAtBubble: boolean | undefined;
		const bubbleListener = (event: Event) => {
			defaultPreventedAtBubble = event.defaultPrevented;
		};
		row.addEventListener('contextmenu', bubbleListener);
		try {
			expect(
				row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })),
			).toBe(true);
			expect(defaultPreventedAtBubble).toBe(false);

			row.dispatchEvent(touch('touchstart', 0));
			vi.advanceTimersByTime(200);
			expect(onActivate).not.toHaveBeenCalled();
			expect(onSelect).not.toHaveBeenCalled();

			defaultPreventedAtBubble = undefined;
			expect(
				row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })),
			).toBe(false);
			expect(defaultPreventedAtBubble).toBe(true);

			window.dispatchEvent(touch('touchend', 0));
			defaultPreventedAtBubble = undefined;
			expect(
				row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })),
			).toBe(true);
			expect(defaultPreventedAtBubble).toBe(false);
		} finally {
			row.removeEventListener('contextmenu', bubbleListener);
			dispose();
		}
	});

	it('ignores presses on rows that can neither reorder nor select', () => {
		const { row, onSelect, onActivate } = setup({ reorderable: false });
		row.dispatchEvent(touch('touchstart', 0));
		vi.advanceTimersByTime(1000);
		expect(window.dispatchEvent(touch('touchend', 0))).toBe(true);
		expect(onSelect).not.toHaveBeenCalled();
		expect(onActivate).not.toHaveBeenCalled();
		expect(clickRow(row)).toBe(true);
	});

	it('ignores presses inside workflow rows', () => {
		const { row, onSelect, onActivate } = setup({ selectable: true });
		row.dataset.sidebarWorkflowKey = 'run:one';
		row.dispatchEvent(touch('touchstart', 0));
		vi.advanceTimersByTime(360);
		expect(onActivate).not.toHaveBeenCalled();
		expect(onSelect).not.toHaveBeenCalled();
		expect(window.dispatchEvent(touch('touchend', 0))).toBe(true);
		expect(clickRow(row)).toBe(true);
	});

	it('keeps presses on chat rows nested inside workflow rows', () => {
		const { row, onSelect } = setup({ reorderable: false, selectable: true });
		const workflowRow = document.createElement('div');
		workflowRow.dataset.sidebarWorkflowKey = 'run:one';
		document.body.append(workflowRow);
		workflowRow.append(row);
		row.dataset.sidebarVirtualRow = 'one';
		row.dispatchEvent(touch('touchstart', 0));
		vi.advanceTimersByTime(360);
		expect(onSelect).toHaveBeenCalledExactlyOnceWith('one');
		workflowRow.remove();
	});
});
