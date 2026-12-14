import type { BrowserInputEvent, BrowserViewport } from '$shared/browser';
import type { ViewerFrame, ResizeResult } from '$lib/ws/browser-transport.svelte.js';
import { createRandomId } from '$lib/utils/random-id';
import type { BrowserViewerPort } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
import type { BrowserTabRef } from '$lib/browser/tabs/browser-tab-reference.js';
import {
	ClickCounter,
	isClientPointOnPage,
	isPasteShortcut,
	keyInput,
	mapClientPointToPage,
	mouseInput,
	pageScale,
	textInputs,
	wheelInput,
	type KeyState,
	type ModifierState,
	type PageSize,
	type ViewerBox,
	type WheelState,
} from './browser-input-mapping.js';
import { sameViewport, viewportForSurface } from './browser-viewport-sizing.js';

export interface DecodedBrowserFrame {
	readonly width: number;
	readonly height: number;
	close(): void;
}

export interface BrowserFrameRenderer {
	draw(frame: DecodedBrowserFrame): void;
}

export interface BrowserPointerState extends ModifierState {
	readonly pointerId: number;
	readonly pointerType: string;
	readonly clientX: number;
	readonly clientY: number;
	readonly button: number;
	readonly buttons: number;
	readonly timeStamp: number;
}

export interface BrowserViewerControllerOptions {
	readonly port: BrowserViewerPort;
	readonly ref: BrowserTabRef;
	readonly inputEnabled: boolean;
	readonly resizeAllowed: boolean;
	readonly tabViewport: BrowserViewport | null;
	decodeFrame?(jpeg: Uint8Array<ArrayBuffer>): Promise<DecodedBrowserFrame>;
	devicePixelRatio?(): number;
	requestAnimationFrame?(callback: () => void): () => void;
	resizeDelayMs?: number;
}

const DEFAULT_RESIZE_DELAY_MS = 150;
const INITIAL_RESIZE_RETRY_MS = 250;
const RESIZE_TIMEOUT_MS = 5000;
const TAP_SLOP_PX = 8;

const MAX_UNFINISHED_DECODES = 2;
const DECODE_TIMEOUT_MS = 5000;

export function decodeJpegFrame(jpeg: Uint8Array<ArrayBuffer>): Promise<ImageBitmap> {
	return createImageBitmap(new Blob([jpeg], { type: 'image/jpeg' }));
}

export function canvasFrameRenderer(canvas: HTMLCanvasElement): BrowserFrameRenderer {
	const context = canvas.getContext('2d');
	return {
		draw(frame) {
			if (canvas.width !== frame.width) canvas.width = frame.width;
			if (canvas.height !== frame.height) canvas.height = frame.height;
			context?.drawImage(frame as unknown as CanvasImageSource, 0, 0);
		},
	};
}

function animationFrame(callback: () => void): () => void {
	const handle = requestAnimationFrame(callback);
	return () => cancelAnimationFrame(handle);
}

export class BrowserViewerController {
	hasFrame = $state(false);
	stale = $state(false);
	decodePaused = $state(false);
	page = $state<PageSize | null>(null);

	readonly #options: BrowserViewerControllerOptions;
	readonly #clicks = new ClickCounter();
	readonly #pressedKeys = new Map<string, KeyState>();
	readonly #pressedButtons = new Set<number>();
	#renderer: BrowserFrameRenderer | null = null;
	#decoding = false;
	#recovering = false;
	#unfinished = 0;
	#activeDecode: { frame: ViewerFrame; controller: AbortController; retry: boolean } | null = null;
	#stop: (() => void) | null = null;
	#pendingFrame: ViewerFrame | null = null;
	#pendingMove: BrowserInputEvent | null = null;
	#cancelMoveFlush: (() => void) | null = null;
	#touch: {
		pointerId: number;
		startX: number;
		startY: number;
		lastX: number;
		lastY: number;
		moved: boolean;
	} | null = null;
	#surfaceSize: { width: number; height: number } | null = null;
	#resizePending = true;
	#viewportUncertain = false;
	#interrupted: BrowserViewport | null = null;
	#reconnectViewport: BrowserViewport | null = null;
	#attempt: { id: string; viewport: BrowserViewport } | null = null;
	#deadline: ReturnType<typeof setTimeout> | null = null;
	#retryDelay = INITIAL_RESIZE_RETRY_MS;
	#resizeTimer: ReturnType<typeof setTimeout> | null = null;
	#watching = false;
	#destroyed = false;

	constructor(options: BrowserViewerControllerOptions) {
		this.#options = options;
	}

	attachRenderer(renderer: BrowserFrameRenderer): () => void {
		this.#renderer = renderer;
		return () => {
			if (this.#renderer === renderer) this.#renderer = null;
		};
	}

	watch(): () => void {
		if (this.#destroyed || this.decodePaused) return () => {};
		this.#stop?.();
		const detach = this.#options.port.attachViewer(
			this.#options.ref,
			(frame) => this.#receiveFrame(frame),
			(result) => this.#resizeResult(result),
			(viewport) => {
				const interrupted = this.#reconnectViewport;
				this.#reconnectViewport = null;
				if (!interrupted || !sameViewport(interrupted, viewport)) return;
				this.#resizePending = true;
				this.syncViewport();
			},
			this.#recovering ? 'decoder-recovery' : 'open',
		);
		this.#recovering = false;
		this.#watching = true;
		this.syncViewport();
		const stop = () => {
			if (this.#stop !== stop) return;
			this.#stop = null;
			this.#activeDecode?.controller.abort();
			this.stale = this.hasFrame;
			detach();
			this.#watching = false;
			this.#interruptResize();
			this.#pendingFrame?.consume();
			this.#pendingFrame = null;
		};
		this.#stop = stop;
		return stop;
	}

	observeSurfaceSize(width: number, height: number): void {
		this.#surfaceSize = { width, height };
		this.#resizePending = true;
		if (this.#resizeTimer) clearTimeout(this.#resizeTimer);
		this.#resizeTimer = setTimeout(() => {
			this.#resizeTimer = null;
			this.syncViewport();
		}, this.#options.resizeDelayMs ?? DEFAULT_RESIZE_DELAY_MS);
	}

	syncViewport(): void {
		const { resizeAllowed, tabViewport } = this.#options;
		const size = this.#surfaceSize;
		if (
			this.#destroyed ||
			!this.#watching ||
			!resizeAllowed ||
			!tabViewport ||
			!size ||
			!this.#options.port.streamConnected
		) {
			if (!resizeAllowed) this.#resizePending = true;
			this.#interruptResize();
			return;
		}
		if (!this.#resizePending || this.#deadline) return;
		const target = this.#desiredViewport(size);
		if (!target || (!this.#viewportUncertain && sameViewport(target, tabViewport))) {
			this.#resizePending = false;
			return;
		}
		const id = createRandomId();
		this.#attempt = { id, viewport: target };
		if (this.#options.port.resize(this.#options.ref, target, id)) {
			this.#viewportUncertain = true;
			this.#deadline = setTimeout(() => this.#retryResize(), RESIZE_TIMEOUT_MS);
		} else this.#retryResize();
	}

	#desiredViewport(size: PageSize): BrowserViewport | null {
		const ratio = this.#options.devicePixelRatio?.() ?? globalThis.devicePixelRatio ?? 1;
		return viewportForSurface(size.width, size.height, ratio);
	}

	#interruptResize(): void {
		if (this.#attempt) this.#interrupted = this.#attempt.viewport;
		this.#clearAttempt();
	}

	#clearAttempt(): void {
		if (this.#deadline) clearTimeout(this.#deadline);
		this.#deadline = null;
		this.#attempt = null;
	}

	#retryResize(): void {
		this.#interruptResize();
		this.#deadline = setTimeout(() => {
			this.#deadline = null;
			this.syncViewport();
		}, this.#retryDelay);
		this.#retryDelay = Math.min(RESIZE_TIMEOUT_MS, this.#retryDelay * 2);
	}

	#resizeResult(result: ResizeResult | null): boolean {
		if (this.#destroyed || !this.#watching) return false;
		if (!result) {
			this.#interruptResize();
			this.#reconnectViewport = this.#interrupted;
			this.#interrupted = null;
			if (this.#resizePending) this.syncViewport();
			return false;
		}
		if (!this.#resizePending) return false;
		const { ref } = this.#options;
		if (
			result.resizeId !== this.#attempt?.id ||
			result.executorId !== ref.executorId ||
			result.tabId !== ref.tabId ||
			result.runtimeId !== ref.runtimeId
		)
			return false;
		const size = this.#surfaceSize;
		const desired = size && this.#desiredViewport(size);
		const { viewport } = this.#attempt;
		const superseded = desired !== null && !sameViewport(viewport, desired);
		if (!result.ok || (this.#reconnectViewport && sameViewport(this.#reconnectViewport, viewport))) {
			this.#reconnectViewport = null;
		}
		this.#interrupted = null;
		this.#clearAttempt();
		if (!result.ok && result.retryable) {
			this.#retryResize();
			return true;
		}
		this.#viewportUncertain = superseded;
		this.#retryDelay = INITIAL_RESIZE_RETRY_MS;
		this.#resizePending = superseded;
		if (superseded) this.syncViewport();
		return !superseded;
	}

	pointerDown(pointer: BrowserPointerState, box: ViewerBox): void {
		const page = this.page;
		if (!page || !this.#options.inputEnabled) return;
		if (!isClientPointOnPage(pointer.clientX, pointer.clientY, box, page)) return;
		if (pointer.pointerType === 'touch') {
			this.#touch = {
				pointerId: pointer.pointerId,
				startX: pointer.clientX,
				startY: pointer.clientY,
				lastX: pointer.clientX,
				lastY: pointer.clientY,
				moved: false,
			};
			return;
		}
		const point = mapClientPointToPage(pointer.clientX, pointer.clientY, box, page);
		if (!point) return;
		const clickCount = this.#clicks.press(
			pointer.button,
			pointer.clientX,
			pointer.clientY,
			pointer.timeStamp,
		);
		if (this.#send(mouseInput('down', point, pointer, clickCount)))
			this.#pressedButtons.add(pointer.button);
	}

	pointerMove(pointer: BrowserPointerState, box: ViewerBox): void {
		const page = this.page;
		if (!page || !this.#options.inputEnabled) return;
		const touch = this.#touch;
		if (pointer.pointerType === 'touch') {
			if (!touch || touch.pointerId !== pointer.pointerId) return;
			if (Math.hypot(pointer.clientX - touch.startX, pointer.clientY - touch.startY) > TAP_SLOP_PX)
				touch.moved = true;
			if (!touch.moved) return;
			const scale = pageScale(box, page);
			const point = mapClientPointToPage(pointer.clientX, pointer.clientY, box, page);
			if (point)
				this.#send(
					wheelInput(
						point,
						{
							...pointer,
							deltaX: (touch.lastX - pointer.clientX) * scale,
							deltaY: (touch.lastY - pointer.clientY) * scale,
							deltaMode: 0,
						},
						page,
					),
				);
			touch.lastX = pointer.clientX;
			touch.lastY = pointer.clientY;
			return;
		}
		if (pointer.buttons === 0 && !isClientPointOnPage(pointer.clientX, pointer.clientY, box, page))
			return;
		const point = mapClientPointToPage(pointer.clientX, pointer.clientY, box, page);
		if (!point) return;
		this.#pendingMove = mouseInput('move', point, pointer, 0);
		this.#cancelMoveFlush ??= (this.#options.requestAnimationFrame ?? animationFrame)(() => {
			this.#cancelMoveFlush = null;
			this.#flushMove();
		});
	}

	pointerUp(pointer: BrowserPointerState, box: ViewerBox): void {
		const page = this.page;
		if (!page || !this.#options.inputEnabled) return;
		if (pointer.pointerType === 'touch') {
			const touch = this.#touch;
			this.#touch = null;
			if (!touch || touch.pointerId !== pointer.pointerId || touch.moved) return;
			const point = mapClientPointToPage(touch.startX, touch.startY, box, page);
			if (!point) return;
			const tap = { ...pointer, button: 0 };
			const clickCount = this.#clicks.press(0, touch.startX, touch.startY, pointer.timeStamp);
			this.#send(mouseInput('move', point, { ...tap, buttons: 0 }, 0));
			this.#send(mouseInput('down', point, { ...tap, buttons: 1 }, clickCount));
			this.#send(mouseInput('up', point, { ...tap, buttons: 0 }, clickCount));
			return;
		}
		if (!this.#pressedButtons.delete(pointer.button)) return;
		const point = mapClientPointToPage(pointer.clientX, pointer.clientY, box, page);
		if (!point) return;
		this.#send(mouseInput('up', point, pointer, this.#clicks.current));
	}

	pointerCancel(pointer: BrowserPointerState): void {
		if (this.#touch?.pointerId === pointer.pointerId) this.#touch = null;
	}

	wheel(wheel: WheelState & { clientX: number; clientY: number }, box: ViewerBox): boolean {
		const page = this.page;
		if (!page || !this.#options.inputEnabled) return false;
		const point = mapClientPointToPage(wheel.clientX, wheel.clientY, box, page);
		if (!point) return false;
		return this.#send(wheelInput(point, wheel, page));
	}

	keyDown(event: KeyState & { readonly defaultPrevented: boolean }): boolean {
		if (event.defaultPrevented || !this.#options.inputEnabled || isPasteShortcut(event))
			return false;
		const input = keyInput('down', event);
		if (!input || !this.#send(input)) return false;
		this.#pressedKeys.set(event.code || event.key, event);
		return true;
	}

	keyUp(event: KeyState): boolean {
		const id = event.code || event.key;
		if (!this.#pressedKeys.delete(id)) return false;
		const input = keyInput('up', event);
		return input ? this.#send(input) : false;
	}

	insertText(text: string): boolean {
		if (!this.#options.inputEnabled) return false;
		let sent = false;
		for (const input of textInputs(text)) sent = this.#send(input) || sent;
		return sent;
	}

	releaseKeys(): void {
		const pressed = [...this.#pressedKeys.values()];
		this.#pressedKeys.clear();
		for (const event of pressed) {
			const input = keyInput('up', event);
			if (input) this.#options.port.sendInput(this.#options.ref, input);
		}
	}

	destroy(): void {
		this.#destroyed = true;
		this.#stop?.();
		this.#interruptResize();
		this.#pendingFrame?.consume();
		this.#cancelMoveFlush?.();
		this.#cancelMoveFlush = null;
		if (this.#resizeTimer) clearTimeout(this.#resizeTimer);
		this.#resizeTimer = null;
		this.#pendingFrame = null;
		this.#renderer = null;
	}

	#flushMove(): void {
		const move = this.#pendingMove;
		this.#pendingMove = null;
		if (move) this.#send(move, false);
	}

	#send(input: BrowserInputEvent, flushMove = true): boolean {
		if (this.#destroyed || !this.#options.inputEnabled) return false;
		if (flushMove && !(input.kind === 'mouse' && input.action === 'move')) this.#flushMove();
		return this.#options.port.sendInput(this.#options.ref, input);
	}

	#receiveFrame(frame: ViewerFrame): void {
		if (this.#destroyed || !frame.isCurrent()) return frame.consume();
		if (this.#resizePending && !this.#resizeTimer) this.syncViewport();
		if (this.#decoding) {
			this.#pendingFrame?.consume();
			this.#pendingFrame = frame;
			const active = this.#activeDecode;
			if (active && (active.retry || !active.frame.isCurrent())) active.controller.abort();
			return;
		}
		void this.#drawFrames(frame);
	}

	async #drawFrames(first: ViewerFrame): Promise<void> {
		this.#decoding = true;
		let frame: ViewerFrame | null = first;
		try {
			while (frame && !this.#destroyed) {
				await this.#drawFrame(frame);
				frame = this.#pendingFrame;
				this.#pendingFrame = null;
			}
		} finally {
			this.#decoding = false;
		}
	}

	#decodeSettled(): void {
		this.#unfinished--;
		this.decodePaused = false;
	}

	async #decode(frame: ViewerFrame, signal: AbortSignal): Promise<DecodedBrowserFrame | null> {
		const decode = this.#options.decodeFrame ?? decodeJpegFrame;
		const work = decode(frame.jpeg);
		this.#unfinished++;
		let expired = false;
		let expire!: () => void;
		const deadline = new Promise<null>((resolve) => {
			expire = () => {
				expired = true;
				resolve(null);
			};
		});
		const timer = setTimeout(expire, DECODE_TIMEOUT_MS);
		signal.addEventListener('abort', expire, { once: true });
		try {
			const result = work.then(
				(image) => {
					this.#decodeSettled();
					if (!expired) return image;
					image.close();
					return null;
				},
				(error) => {
					this.#decodeSettled();
					throw error;
				},
			);
			return await Promise.race([result, deadline]);
		} finally {
			clearTimeout(timer);
			signal.removeEventListener('abort', expire);
		}
	}

	async #drawFrame(frame: ViewerFrame): Promise<void> {
		let retryTimedOut = false;
		try {
			if (!frame.isCurrent()) return;
			const controller = new AbortController();
			const active = { frame, controller, retry: false };
			this.#activeDecode = active;
			const { signal } = controller;
			let image = await this.#decode(frame, signal);
			if (!image && !signal.aborted && frame.isCurrent()) {
				this.stale = this.hasFrame;
				if (!this.#pendingFrame && this.#unfinished < MAX_UNFINISHED_DECODES) {
					active.retry = true;
					image = await this.#decode(frame, signal);
					retryTimedOut = !image && !signal.aborted && frame.isCurrent();
				}
			}
			if (!image) return;
			try {
				if (signal.aborted || !this.#watching || !frame.isCurrent() || !this.#renderer) return;
				this.#renderer.draw(image);
				this.page = { width: frame.viewportWidth, height: frame.viewportHeight };
				this.hasFrame = true;
				this.stale = false;
			} finally {
				image.close();
			}
		} catch {
			if (frame.isCurrent()) this.stale = this.hasFrame;
			console.warn('Failed to draw a browser frame');
		} finally {
			this.#activeDecode = null;
			frame.consume();
			if (retryTimedOut || this.#unfinished >= MAX_UNFINISHED_DECODES) {
				this.#recovering = true;
				this.decodePaused = true;
				this.#stop?.();
			}
		}
	}
}
