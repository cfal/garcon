import type { SidebarChatDragData } from './sidebar-pragmatic-dnd';

export interface SidebarTouchPressSource {
	chatId: string;
	/** Present when the row belongs to a reorder scope. */
	reorder: SidebarChatDragData | null;
}

interface SidebarTouchPressOptions {
	resolveSource(target: EventTarget | null): SidebarTouchPressSource | null;
	canReorder(): boolean;
	canSelect(chatId: string): boolean;
	viewport(): HTMLElement | null;
	scrollBy(delta: number): void;
	onSelect(chatId: string): void;
	onActivate(source: SidebarChatDragData): void;
	onMove(source: SidebarChatDragData, x: number, y: number): void;
	onFinish(source: SidebarChatDragData, x: number, y: number): void;
	onCancel(source: SidebarChatDragData): void;
}

// A press is pending until the long-press timer fires. It then either lifts the
// row for reordering or, where reordering is unavailable, selects it at once.
type TouchPressPhase =
	| { kind: 'pending' }
	| { kind: 'dragging'; source: SidebarChatDragData; moved: boolean }
	| { kind: 'selected' };

interface TouchPress {
	source: SidebarTouchPressSource;
	target: Element;
	identifier: number;
	startX: number;
	startY: number;
	x: number;
	y: number;
	timer: ReturnType<typeof setTimeout>;
	phase: TouchPressPhase;
}

const LONG_PRESS_MS = 360;
const MOVE_THRESHOLD = 10;
const AUTO_SCROLL_EDGE = 56;
const AUTO_SCROLL_MAX = 18;
const CLICK_SUPPRESSION_MS = 500;
const SELECTION_PROPERTIES = ['user-select', '-webkit-user-select', '-webkit-touch-callout'];

function guardSelection(): () => void {
	const restore = [document.body, document.documentElement].flatMap(({ style }) =>
		SELECTION_PROPERTIES.map((property) => {
			const value = style.getPropertyValue(property);
			const priority = style.getPropertyPriority(property);
			style.setProperty(property, 'none');
			return () => {
				if (value) style.setProperty(property, value, priority);
				else style.removeProperty(property);
			};
		}),
	);
	return () => {
		for (const reset of restore) reset();
	};
}

/**
 * Owns the sidebar's touch long press. Holding a row still and releasing it
 * enters multi-select with that chat; holding and then moving reorders it.
 */
export class SidebarTouchPressController {
	#press: TouchPress | null = null;
	#frame: number | null = null;
	#restoreSelection: (() => void) | undefined;
	#suppressClickUntil = 0;

	constructor(private readonly options: SidebarTouchPressOptions) {}

	attach = (element: HTMLElement): (() => void) => {
		element.addEventListener('touchstart', this.#start, { passive: true });
		element.addEventListener('click', this.#click, true);
		return () => {
			element.removeEventListener('touchstart', this.#start);
			element.removeEventListener('click', this.#click, true);
			this.cancel();
		};
	};

	cancel(): void {
		const phase = this.#press?.phase;
		this.#clear();
		if (phase?.kind === 'dragging') this.options.onCancel(phase.source);
	}

	sourceUnmounted(chatId: string): void {
		if (this.#press?.source.chatId === chatId && this.#press.phase.kind === 'pending')
			this.cancel();
	}

	#clear(): void {
		if (this.#press) clearTimeout(this.#press.timer);
		this.#press = null;
		if (this.#frame !== null) cancelAnimationFrame(this.#frame);
		this.#frame = null;
		window.removeEventListener('touchmove', this.#move);
		window.removeEventListener('touchend', this.#end);
		window.removeEventListener('touchcancel', this.#cancelTouch);
		window.removeEventListener('contextmenu', this.#contextMenu, true);
		this.#restoreSelection?.();
		this.#restoreSelection = undefined;
	}

	#canReorder(source: SidebarTouchPressSource): source is SidebarTouchPressSource & {
		reorder: SidebarChatDragData;
	} {
		return source.reorder !== null && this.options.canReorder();
	}

	#start = (event: TouchEvent): void => {
		// A previous press's synthesized click precedes any new touch, so later
		// clicks belong to this touch and must reach the row.
		this.#suppressClickUntil = 0;
		if (event.touches.length !== 1) {
			this.cancel();
			return;
		}
		const source = this.options.resolveSource(event.target);
		const touch = event.changedTouches[0];
		if (!(event.target instanceof Element) || !source || !touch) return;
		if (!this.#canReorder(source) && !this.options.canSelect(source.chatId)) return;
		this.#clear();
		this.#restoreSelection = guardSelection();
		this.#press = {
			source,
			target: event.target,
			identifier: touch.identifier,
			startX: touch.clientX,
			startY: touch.clientY,
			x: touch.clientX,
			y: touch.clientY,
			phase: { kind: 'pending' },
			timer: setTimeout(this.#activate, LONG_PRESS_MS),
		};
		window.addEventListener('touchmove', this.#move, { passive: true });
		window.addEventListener('touchend', this.#end, { passive: false });
		window.addEventListener('touchcancel', this.#cancelTouch, { passive: true });
		window.addEventListener('contextmenu', this.#contextMenu, true);
	};

	#activate = (): void => {
		const press = this.#press;
		if (!press) return;
		if (!press.target.isConnected) {
			this.#clear();
			return;
		}
		window.getSelection()?.removeAllRanges();
		const { source } = press;
		if (this.#canReorder(source)) {
			press.phase = { kind: 'dragging', source: source.reorder, moved: false };
			window.removeEventListener('touchmove', this.#move);
			window.addEventListener('touchmove', this.#move, { passive: false });
			this.options.onActivate(source.reorder);
			this.options.onMove(source.reorder, press.x, press.y);
		} else if (this.options.canSelect(source.chatId)) {
			// Stays tracked until release so the trailing click does not toggle the row.
			press.phase = { kind: 'selected' };
			this.options.onSelect(source.chatId);
		} else {
			this.#clear();
		}
	};

	#touchFor(event: TouchEvent, press: TouchPress): Touch | undefined {
		for (const touch of event.changedTouches) {
			if (touch.identifier === press.identifier) return touch;
		}
	}

	#movedBeyondThreshold(press: TouchPress): boolean {
		return Math.hypot(press.x - press.startX, press.y - press.startY) > MOVE_THRESHOLD;
	}

	#move = (event: TouchEvent): void => {
		const press = this.#press;
		const touch = press && this.#touchFor(event, press);
		if (!press || !touch) return;
		press.x = touch.clientX;
		press.y = touch.clientY;
		const { phase } = press;
		if (phase.kind === 'pending') {
			if (this.#movedBeyondThreshold(press)) this.cancel();
			return;
		}
		if (phase.kind !== 'dragging') return;
		if (this.#movedBeyondThreshold(press)) phase.moved = true;
		event.preventDefault();
		window.getSelection()?.removeAllRanges();
		this.options.onMove(phase.source, press.x, press.y);
		if (phase.moved) this.#scheduleAutoScroll();
	};

	#end = (event: TouchEvent): void => {
		const press = this.#press;
		const touch = press && this.#touchFor(event, press);
		if (!press || !touch) return;
		this.#clear();
		const { phase } = press;
		if (phase.kind === 'pending') return;
		event.preventDefault();
		window.getSelection()?.removeAllRanges();
		this.#suppressClickUntil = performance.now() + CLICK_SUPPRESSION_MS;
		if (phase.kind !== 'dragging') return;
		if (phase.moved) {
			this.options.onFinish(phase.source, touch.clientX, touch.clientY);
			return;
		}
		// Ends the drag first so selection is judged without this press's own drag.
		this.options.onCancel(phase.source);
		if (this.options.canSelect(press.source.chatId)) this.options.onSelect(press.source.chatId);
	};

	#cancelTouch = (event: TouchEvent): void => {
		if (this.#press && (!event.changedTouches?.length || this.#touchFor(event, this.#press)))
			this.cancel();
	};

	#contextMenu = (event: Event): void => {
		if (
			(this.#press && this.#press.phase.kind !== 'pending') ||
			performance.now() < this.#suppressClickUntil
		)
			event.preventDefault();
	};

	#click = (event: MouseEvent): void => {
		if (performance.now() >= this.#suppressClickUntil) return;
		event.preventDefault();
		event.stopPropagation();
	};

	#scheduleAutoScroll(): void {
		this.#frame ??= requestAnimationFrame(this.#autoScroll);
	}

	#autoScroll = (): void => {
		this.#frame = null;
		const press = this.#press;
		const viewport = this.options.viewport();
		// A press held still near an edge may still become a selection, so the list
		// scrolls only once the finger has actually dragged the row.
		if (press?.phase.kind !== 'dragging' || !press.phase.moved || !viewport) return;
		const { source } = press.phase;
		const { top, bottom } = viewport.getBoundingClientRect();
		let delta = 0;
		if (press.y < top + AUTO_SCROLL_EDGE)
			delta = -Math.ceil(Math.min(AUTO_SCROLL_MAX, (top + AUTO_SCROLL_EDGE - press.y) / 3));
		else if (press.y > bottom - AUTO_SCROLL_EDGE)
			delta = Math.ceil(Math.min(AUTO_SCROLL_MAX, (press.y - bottom + AUTO_SCROLL_EDGE) / 3));
		if (!delta) return;
		this.options.scrollBy(delta);
		this.options.onMove(source, press.x, press.y);
		this.#scheduleAutoScroll();
	};
}
