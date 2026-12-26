import type { PersistedChatOrderGroup } from '$shared/chat-order-contracts';
import { clamp } from '$lib/utils/clamp';
export interface SidebarTouchPressSource {
	chatId: string;
	list: PersistedChatOrderGroup | null;
}
export interface SidebarTouchDragSource {
	chatId: string;
	list: PersistedChatOrderGroup;
}
interface SidebarTouchPressOptions {
	resolveSource(target: EventTarget | null): SidebarTouchPressSource | null;
	canReorder(): boolean;
	canSelect(chatId: string): boolean;
	viewport(): HTMLElement | null;
	onSelect(chatId: string): void;
	onActivate(source: SidebarTouchDragSource, x: number, y: number): void;
	onDragMoveStarted?(source: SidebarTouchDragSource, startY: number): void;
	onMove(source: SidebarTouchDragSource, x: number, y: number): void;
	onFinish(source: SidebarTouchDragSource, x: number, y: number): void;
	onCancel(source: SidebarTouchDragSource): void;
}

type TouchPressPhase =
	| { kind: 'pending' }
	| { kind: 'dragging'; source: SidebarTouchDragSource; moved: boolean }
	| { kind: 'selected' };

type TouchTarget = Element & GlobalEventHandlers;

interface TouchPress {
	source: SidebarTouchPressSource;
	target: TouchTarget;
	identifier: number;
	startX: number;
	startY: number;
	x: number;
	y: number;
	timer: ReturnType<typeof setTimeout>;
	phase: TouchPressPhase;
}

interface ReportedTouch {
	readonly x: number;
	readonly y: number;
}

const LONG_PRESS_MS = 360;
const MOVE_THRESHOLD = 10;
const CLICK_SUPPRESSION_MS = 500;
const SELECTION_PROPERTIES = ['user-select', '-webkit-user-select', '-webkit-touch-callout'];

function guardSelection(): () => void {
	const styles = [document.body, document.documentElement].map(({ style }) => style);
	const snapshots = styles.flatMap((style) =>
		SELECTION_PROPERTIES.map((property) => ({
			style,
			property,
			value: style.getPropertyValue(property),
			priority: style.getPropertyPriority(property),
		})),
	);
	for (const { style, property } of snapshots) style.setProperty(property, 'none');
	return () => {
		for (const { style, property, value, priority } of snapshots) {
			if (value) style.setProperty(property, value, priority);
			else style.removeProperty(property);
		}
	};
}

function reportedTouch(press: TouchPress, viewport: HTMLElement | null): ReportedTouch {
	if (!viewport) return { x: press.x, y: press.y };
	const bounds = viewport.getBoundingClientRect();
	if (press.x < bounds.left || press.x > bounds.right) return { x: press.x, y: press.y };
	return {
		x: press.x,
		y: clamp(press.y, bounds.top, bounds.bottom),
	};
}

export class SidebarTouchPressController {
	#press: TouchPress | null = null;
	#handled = new WeakSet<TouchEvent>();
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
		const press = this.#press;
		if (press) {
			clearTimeout(press.timer);
			press.target.removeEventListener('touchmove', this.#move);
			press.target.removeEventListener('touchend', this.#end);
			press.target.removeEventListener('touchcancel', this.#cancelTouch);
		}
		this.#press = null;
		window.removeEventListener('touchmove', this.#move);
		window.removeEventListener('touchend', this.#end);
		window.removeEventListener('touchcancel', this.#cancelTouch);
		window.removeEventListener('blur', this.#blur);
		window.removeEventListener('contextmenu', this.#contextMenu, true);
		document.removeEventListener('visibilitychange', this.#visibilityChanged);
		this.#restoreSelection?.();
		this.#restoreSelection = undefined;
	}

	#canReorder(source: SidebarTouchPressSource): source is SidebarTouchDragSource {
		return source.list !== null && this.options.canReorder();
	}

	#start = (event: TouchEvent): void => {
		this.#suppressClickUntil = 0;
		if (event.touches.length !== 1) {
			this.cancel();
			return;
		}
		const pressed = event.target;
		const touch = event.changedTouches[0];
		if (!(pressed instanceof HTMLElement || pressed instanceof SVGElement) || !touch) return;
		const target: TouchTarget = pressed;
		const workflowRow = target.closest('[data-sidebar-workflow-key]');
		const chatRow = target.closest('[data-sidebar-virtual-row]');
		if (workflowRow && (!chatRow || chatRow === workflowRow)) return;
		const source = this.options.resolveSource(target);
		if (!source) return;
		if (!this.#canReorder(source) && !this.options.canSelect(source.chatId)) return;
		this.#clear();
		this.#restoreSelection = guardSelection();
		this.#press = {
			source,
			target,
			identifier: touch.identifier,
			startX: touch.clientX,
			startY: touch.clientY,
			x: touch.clientX,
			y: touch.clientY,
			phase: { kind: 'pending' },
			timer: setTimeout(this.#activate, LONG_PRESS_MS),
		};
		target.addEventListener('touchmove', this.#move, { passive: true });
		target.addEventListener('touchend', this.#end, { passive: false });
		target.addEventListener('touchcancel', this.#cancelTouch, { passive: true });
		window.addEventListener('touchmove', this.#move, { passive: true });
		window.addEventListener('touchend', this.#end, { passive: false });
		window.addEventListener('touchcancel', this.#cancelTouch, { passive: true });
		window.addEventListener('blur', this.#blur);
		window.addEventListener('contextmenu', this.#contextMenu, true);
		document.addEventListener('visibilitychange', this.#visibilityChanged);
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
			press.phase = { kind: 'dragging', source, moved: false };
			press.target.removeEventListener('touchmove', this.#move);
			press.target.addEventListener('touchmove', this.#move, { passive: false });
			window.removeEventListener('touchmove', this.#move);
			window.addEventListener('touchmove', this.#move, { passive: false });
			const { x, y } = this.#touchPoint(press);
			this.options.onActivate(source, x, y);
		} else if (this.options.canSelect(source.chatId)) {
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

	#touchPoint(press: TouchPress): ReportedTouch {
		return reportedTouch(press, this.options.viewport());
	}

	#movedBeyondThreshold(press: TouchPress): boolean {
		return Math.hypot(press.x - press.startX, press.y - press.startY) > MOVE_THRESHOLD;
	}

	#move = (event: TouchEvent): void => {
		if (this.#handled.has(event)) return;
		this.#handled.add(event);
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
		event.preventDefault();
		window.getSelection()?.removeAllRanges();
		const reported = this.#touchPoint(press);
		if (!phase.moved && this.#movedBeyondThreshold(press)) {
			phase.moved = true;
			this.options.onDragMoveStarted?.(phase.source, press.startY);
		}
		this.options.onMove(phase.source, reported.x, reported.y);
	};

	#end = (event: TouchEvent): void => {
		if (this.#handled.has(event)) return;
		this.#handled.add(event);
		const press = this.#press;
		const touch = press && this.#touchFor(event, press);
		if (!press || !touch) return;
		press.x = touch.clientX;
		press.y = touch.clientY;
		const reported = this.#touchPoint(press);
		this.#clear();
		const { phase } = press;
		if (phase.kind === 'pending') return;
		event.preventDefault();
		window.getSelection()?.removeAllRanges();
		this.#suppressClickUntil = performance.now() + CLICK_SUPPRESSION_MS;
		if (phase.kind !== 'dragging') return;
		if (phase.moved) {
			this.options.onFinish(phase.source, reported.x, reported.y);
			return;
		}
		this.options.onCancel(phase.source);
		if (this.options.canSelect(press.source.chatId)) this.options.onSelect(press.source.chatId);
	};

	#cancelTouch = (event: TouchEvent): void => {
		if (this.#handled.has(event)) return;
		this.#handled.add(event);
		if (this.#press && (!event.changedTouches?.length || this.#touchFor(event, this.#press)))
			this.cancel();
	};

	#blur = (): void => this.cancel();

	#visibilityChanged = (): void => {
		if (document.hidden) this.cancel();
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
}
