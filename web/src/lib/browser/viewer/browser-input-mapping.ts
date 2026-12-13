import {
	BROWSER_INPUT_MODIFIERS,
	BROWSER_MAX_COORDINATE,
	BROWSER_MAX_TEXT_BYTES,
	type BrowserInputEvent,
	type BrowserKeyAction,
	type BrowserMouseAction,
	type BrowserMouseButton,
} from '$shared/browser';

export interface ViewerBox {
	readonly left: number;
	readonly top: number;
	readonly width: number;
	readonly height: number;
}

export interface PageSize {
	readonly width: number;
	readonly height: number;
}

export interface ViewportPoint {
	readonly x: number;
	readonly y: number;
}

export interface ModifierState {
	readonly altKey: boolean;
	readonly ctrlKey: boolean;
	readonly metaKey: boolean;
	readonly shiftKey: boolean;
}

export interface KeyState extends ModifierState {
	readonly key: string;
	readonly code: string;
	readonly repeat: boolean;
	readonly isComposing?: boolean;
	readonly keyCode?: number;
}

const MAX_KEY_BYTES = 64;
const LINE_HEIGHT_PX = 16;
const COMPOSITION_KEYS = new Set(['Process', 'Dead', 'Unidentified']);

export function browserModifiers(state: ModifierState): number {
	return (
		(state.altKey ? BROWSER_INPUT_MODIFIERS.alt : 0) |
		(state.ctrlKey ? BROWSER_INPUT_MODIFIERS.control : 0) |
		(state.metaKey ? BROWSER_INPUT_MODIFIERS.meta : 0) |
		(state.shiftKey ? BROWSER_INPUT_MODIFIERS.shift : 0)
	);
}

export function containedPageBox(element: ViewerBox, page: PageSize): ViewerBox {
	if (element.width <= 0 || element.height <= 0 || page.width <= 0 || page.height <= 0)
		return { left: element.left, top: element.top, width: 0, height: 0 };
	const scale = Math.min(element.width / page.width, element.height / page.height);
	const width = page.width * scale;
	const height = page.height * scale;
	return {
		left: element.left + (element.width - width) / 2,
		top: element.top + (element.height - height) / 2,
		width,
		height,
	};
}

function clamp(value: number, min: number, max: number): number {
	return Math.min(max, Math.max(min, value));
}

function round(value: number): number {
	return Math.round(value * 100) / 100;
}

export function mapClientPointToPage(
	clientX: number,
	clientY: number,
	element: ViewerBox,
	page: PageSize,
): ViewportPoint | null {
	const box = containedPageBox(element, page);
	if (box.width === 0 || box.height === 0) return null;
	return {
		x: round(clamp(((clientX - box.left) / box.width) * page.width, 0, page.width)),
		y: round(clamp(((clientY - box.top) / box.height) * page.height, 0, page.height)),
	};
}

export function isClientPointOnPage(
	clientX: number,
	clientY: number,
	element: ViewerBox,
	page: PageSize,
): boolean {
	const box = containedPageBox(element, page);
	return (
		box.width > 0 &&
		clientX >= box.left &&
		clientX <= box.left + box.width &&
		clientY >= box.top &&
		clientY <= box.top + box.height
	);
}

export function pageScale(element: ViewerBox, page: PageSize): number {
	const box = containedPageBox(element, page);
	return box.width > 0 ? page.width / box.width : 1;
}

export function mouseButton(button: number): BrowserMouseButton {
	if (button === 0) return 'left';
	if (button === 1) return 'middle';
	if (button === 2) return 'right';
	return 'none';
}

export function mouseButtons(buttons: number): number {
	return buttons & 0x1f;
}

export function mouseInput(
	action: BrowserMouseAction,
	point: ViewportPoint,
	pointer: ModifierState & { readonly button: number; readonly buttons: number },
	clickCount: number,
): BrowserInputEvent {
	return {
		kind: 'mouse',
		action,
		x: point.x,
		y: point.y,
		button: action === 'move' ? 'none' : mouseButton(pointer.button),
		buttons: mouseButtons(pointer.buttons),
		clickCount: action === 'move' ? 0 : clamp(clickCount, 1, 3),
		modifiers: browserModifiers(pointer),
	};
}

export interface WheelState extends ModifierState {
	readonly deltaX: number;
	readonly deltaY: number;
	readonly deltaMode: number;
}

export function wheelInput(
	point: ViewportPoint,
	wheel: WheelState,
	page: PageSize,
): BrowserInputEvent {
	const unit = wheel.deltaMode === 1 ? LINE_HEIGHT_PX : wheel.deltaMode === 2 ? page.height : 1;
	return {
		kind: 'wheel',
		x: point.x,
		y: point.y,
		deltaX: round(clamp(wheel.deltaX * unit, -BROWSER_MAX_COORDINATE, BROWSER_MAX_COORDINATE)),
		deltaY: round(clamp(wheel.deltaY * unit, -BROWSER_MAX_COORDINATE, BROWSER_MAX_COORDINATE)),
		modifiers: browserModifiers(wheel),
	};
}

function utf8Length(value: string): number {
	return new TextEncoder().encode(value).byteLength;
}

export function isComposingKey(state: KeyState): boolean {
	return state.isComposing === true || state.keyCode === 229 || COMPOSITION_KEYS.has(state.key);
}

export function keyInput(action: BrowserKeyAction, state: KeyState): BrowserInputEvent | null {
	if (isComposingKey(state) || state.key.length === 0) return null;
	if (utf8Length(state.key) > MAX_KEY_BYTES || utf8Length(state.code) > MAX_KEY_BYTES) return null;
	return {
		kind: 'key',
		action,
		key: state.key,
		code: state.code,
		modifiers: browserModifiers(state),
		repeat: action === 'down' && state.repeat,
	};
}

export function isPasteShortcut(state: KeyState): boolean {
	return (
		(state.ctrlKey || state.metaKey) &&
		!state.altKey &&
		(state.key === 'v' || state.key === 'V' || state.code === 'KeyV')
	);
}

export function textInputs(text: string): BrowserInputEvent[] {
	const events: BrowserInputEvent[] = [];
	let chunk = '';
	let chunkBytes = 0;
	for (const character of text) {
		const bytes = utf8Length(character);
		if (chunkBytes + bytes > BROWSER_MAX_TEXT_BYTES) {
			events.push({ kind: 'text', text: chunk });
			chunk = '';
			chunkBytes = 0;
		}
		chunk += character;
		chunkBytes += bytes;
	}
	if (chunk) events.push({ kind: 'text', text: chunk });
	return events;
}

const MULTI_CLICK_INTERVAL_MS = 500;
const MULTI_CLICK_DISTANCE_PX = 5;

export class ClickCounter {
	#last: { button: number; x: number; y: number; at: number; count: number } | null = null;

	press(button: number, clientX: number, clientY: number, atMs: number): number {
		const last = this.#last;
		const continues =
			last !== null &&
			last.button === button &&
			atMs - last.at <= MULTI_CLICK_INTERVAL_MS &&
			Math.hypot(clientX - last.x, clientY - last.y) <= MULTI_CLICK_DISTANCE_PX;
		const count = continues ? (last.count % 3) + 1 : 1;
		this.#last = { button, x: clientX, y: clientY, at: atMs, count };
		return count;
	}

	get current(): number {
		return this.#last?.count ?? 1;
	}

	reset(): void {
		this.#last = null;
	}
}
