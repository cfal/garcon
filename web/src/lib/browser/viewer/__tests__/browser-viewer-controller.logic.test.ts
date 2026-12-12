import { afterEach, describe, expect, it, vi } from 'vitest';
import type { BrowserFrameMessage, BrowserInputEvent, BrowserViewport } from '$shared/browser';
import type {
	BrowserFrameSink,
	BrowserViewerPort,
} from '$lib/browser/tabs/browser-tab-registry.svelte.js';
import {
	BrowserViewerController,
	type BrowserPointerState,
	type DecodedBrowserFrame,
} from '../browser-viewer-controller.svelte.js';

const ref = { executorId: 'local', runtimeId: 'runtime-1', tabId: 'tab-1' };
const box = { left: 0, top: 0, width: 800, height: 600 };

class FakeViewerPort implements BrowserViewerPort {
	streamConnected = true;
	sink: BrowserFrameSink | null = null;
	readonly acks: number[] = [];
	readonly inputs: BrowserInputEvent[] = [];
	readonly resizes: BrowserViewport[] = [];

	attachViewer(_ref: typeof ref, sink: BrowserFrameSink): () => void {
		this.sink = sink;
		return () => (this.sink = null);
	}

	ackFrame(_ref: typeof ref, seq: number): boolean {
		this.acks.push(seq);
		return true;
	}

	sendInput(_ref: typeof ref, event: BrowserInputEvent): boolean {
		this.inputs.push(event);
		return true;
	}

	resize(_ref: typeof ref, viewport: BrowserViewport): boolean {
		this.resizes.push(viewport);
		return true;
	}
}

function frame(seq: number): BrowserFrameMessage {
	return {
		type: 'browser-frame',
		executorId: 'local',
		runtimeId: 'runtime-1',
		tabId: 'tab-1',
		seq,
		dataBase64: `frame-${seq}`,
		width: 1600,
		height: 1200,
		viewportWidth: 800,
		viewportHeight: 600,
	};
}

function pointer(overrides: Partial<BrowserPointerState> = {}): BrowserPointerState {
	return {
		pointerId: 1,
		pointerType: 'mouse',
		clientX: 400,
		clientY: 300,
		button: 0,
		buttons: 1,
		timeStamp: 0,
		altKey: false,
		ctrlKey: false,
		metaKey: false,
		shiftKey: false,
		...overrides,
	};
}

function setup(
	state: {
		inputEnabled?: boolean;
		resizeAllowed?: boolean;
		tabViewport?: BrowserViewport | null;
	} = {},
) {
	const port = new FakeViewerPort();
	const options = {
		inputEnabled: state.inputEnabled ?? true,
		resizeAllowed: state.resizeAllowed ?? true,
		tabViewport: state.tabViewport ?? { width: 1280, height: 800, deviceScaleFactor: 1 },
	};
	const decodes = new Map<string, (frame: DecodedBrowserFrame) => void>();
	const drawn: string[] = [];
	const closed: string[] = [];
	const animationFrames: (() => void)[] = [];
	const controller = new BrowserViewerController({
		port,
		ref,
		get inputEnabled() {
			return options.inputEnabled;
		},
		get resizeAllowed() {
			return options.resizeAllowed;
		},
		get tabViewport() {
			return options.tabViewport;
		},
		decodeFrame: (data) => new Promise((resolve) => decodes.set(data, resolve)),
		devicePixelRatio: () => 1,
		requestAnimationFrame: (callback) => {
			animationFrames.push(callback);
			return () => undefined;
		},
		resizeDelayMs: 10,
	});
	controller.attachRenderer({
		draw: (image) => drawn.push((image as DecodedBrowserFrame & { id: string }).id),
	});
	function finishDecode(data: string): void {
		decodes.get(data)?.({
			id: data,
			width: 1600,
			height: 1200,
			close: () => closed.push(data),
		} as DecodedBrowserFrame);
		decodes.delete(data);
	}
	return { port, options, controller, decodes, drawn, closed, finishDecode, animationFrames };
}

async function settle(): Promise<void> {
	for (let turn = 0; turn < 5; turn += 1) await Promise.resolve();
}

afterEach(() => {
	vi.useRealTimers();
});

describe('BrowserViewerController', () => {
	it('draws the newest waiting frame and acknowledges each drawn frame after drawing', async () => {
		const { port, controller, decodes, drawn, closed, finishDecode } = setup();
		const stop = controller.watch();
		port.sink?.(frame(1));
		port.sink?.(frame(2));
		port.sink?.(frame(3));
		expect([...decodes.keys()]).toEqual(['frame-1']);
		expect(port.acks).toEqual([]);
		finishDecode('frame-1');
		await settle();
		expect(drawn).toEqual(['frame-1']);
		expect(port.acks).toEqual([1]);
		expect([...decodes.keys()]).toEqual(['frame-3']);
		finishDecode('frame-3');
		await settle();
		expect(drawn).toEqual(['frame-1', 'frame-3']);
		expect(closed).toEqual(['frame-1', 'frame-3']);
		expect(port.acks).toEqual([1, 3]);
		expect(controller.hasFrame).toBe(true);
		expect(controller.page).toEqual({ width: 800, height: 600 });
		stop();
		expect(port.sink).toBeNull();
	});

	it('maps pointer input to page coordinates and coalesces moves per animation frame', async () => {
		const { port, controller, finishDecode, animationFrames } = setup();
		controller.watch();
		port.sink?.(frame(1));
		finishDecode('frame-1');
		await settle();
		controller.pointerMove(pointer({ clientX: 100, clientY: 100, buttons: 0 }), box);
		controller.pointerMove(pointer({ clientX: 200, clientY: 150, buttons: 0 }), box);
		expect(port.inputs).toEqual([]);
		controller.pointerDown(pointer({ clientX: 400, clientY: 300 }), box);
		controller.pointerUp(pointer({ clientX: 400, clientY: 300, buttons: 0 }), box);
		expect(
			port.inputs.map((input) => (input.kind === 'mouse' ? [input.action, input.x, input.y] : [])),
		).toEqual([
			['move', 200, 150],
			['down', 400, 300],
			['up', 400, 300],
		]);
		animationFrames.splice(0).forEach((callback) => callback());
		expect(port.inputs).toHaveLength(3);
	});

	it('turns a touch drag into wheel scrolling and a tap into a click', async () => {
		const { port, controller, finishDecode } = setup();
		controller.watch();
		port.sink?.(frame(1));
		finishDecode('frame-1');
		await settle();
		const touch = { pointerType: 'touch', pointerId: 5 };
		const wide = { ...box, width: 1200 };
		controller.pointerDown(pointer({ ...touch, clientX: 10 }), wide);
		controller.pointerUp(pointer({ ...touch, clientX: 10, buttons: 0 }), wide);
		expect(port.inputs).toEqual([]);
		controller.pointerDown(pointer({ ...touch, clientY: 300 }), box);
		controller.pointerMove(pointer({ ...touch, clientY: 250 }), box);
		controller.pointerUp(pointer({ ...touch, clientY: 250, buttons: 0 }), box);
		expect(port.inputs).toEqual([
			{ kind: 'wheel', x: 400, y: 250, deltaX: 0, deltaY: 50, modifiers: 0 },
		]);
		port.inputs.length = 0;
		controller.pointerDown(pointer({ ...touch, clientX: 10, clientY: 20, timeStamp: 5_000 }), box);
		controller.pointerUp(
			pointer({ ...touch, clientX: 12, clientY: 21, buttons: 0, timeStamp: 5_050 }),
			box,
		);
		expect(
			port.inputs.map((input) => (input.kind === 'mouse' ? input.action : input.kind)),
		).toEqual(['move', 'down', 'up']);
	});

	it('forwards keys, releases them on blur, and sends committed text', async () => {
		const { port, controller } = setup();
		const keydown = {
			key: 'a',
			code: 'KeyA',
			repeat: false,
			altKey: false,
			ctrlKey: true,
			metaKey: false,
			shiftKey: false,
			defaultPrevented: false,
		};
		expect(controller.keyDown(keydown)).toBe(true);
		expect(controller.keyDown({ ...keydown, key: 'v', code: 'KeyV' })).toBe(false);
		expect(controller.keyDown({ ...keydown, key: 'k', code: 'KeyK', defaultPrevented: true })).toBe(
			false,
		);
		controller.releaseKeys();
		expect(controller.insertText('日本')).toBe(true);
		expect(port.inputs).toEqual([
			{ kind: 'key', action: 'down', key: 'a', code: 'KeyA', modifiers: 2, repeat: false },
			{ kind: 'key', action: 'up', key: 'a', code: 'KeyA', modifiers: 2, repeat: false },
			{ kind: 'text', text: '日本' },
		]);
		expect(controller.keyUp(keydown)).toBe(false);
	});

	it('sends no input while an agent holds the tab', async () => {
		const { port, options, controller, finishDecode } = setup({ inputEnabled: false });
		controller.watch();
		port.sink?.(frame(1));
		finishDecode('frame-1');
		await settle();
		controller.pointerDown(pointer(), box);
		expect(
			controller.keyDown({
				key: 'a',
				code: 'KeyA',
				repeat: false,
				altKey: false,
				ctrlKey: false,
				metaKey: false,
				shiftKey: false,
				defaultPrevented: false,
			}),
		).toBe(false);
		expect(controller.insertText('x')).toBe(false);
		expect(port.inputs).toEqual([]);
		options.inputEnabled = true;
		controller.pointerDown(pointer(), box);
		expect(port.inputs).toHaveLength(1);
	});

	it('retries a disconnected resize once on stream recovery', () => {
		vi.useFakeTimers();
		const { port, controller } = setup();
		controller.watch();
		const resize = vi.spyOn(port, 'resize').mockReturnValueOnce(false);
		controller.observeSurfaceSize(900, 500);
		vi.advanceTimersByTime(10);
		port.sink?.(frame(1));
		port.sink?.(frame(2));
		expect(resize).toHaveBeenCalledTimes(2);
	});

	it('two viewers stop resizing after sharing the reported viewport', async () => {
		vi.useFakeTimers();
		const viewers = [setup(), setup()];
		viewers.forEach(({ controller }, index) =>
			controller.observeSurfaceSize(800 + index * 100, 500),
		);
		vi.advanceTimersByTime(10);
		await Promise.resolve();
		for (const viewer of viewers) {
			viewer.options.tabViewport = { width: 900, height: 500, deviceScaleFactor: 1 };
			viewer.controller.syncViewport();
			expect(viewer.port.resizes).toHaveLength(1);
		}
	});

	it('allows a rejected resize to be requested again', async () => {
		const { port, controller } = setup();
		controller.observeSurfaceSize(900, 500);
		controller.syncViewport();
		await Promise.resolve();
		controller.observeSurfaceSize(900, 500);
		controller.syncViewport();
		expect(port.resizes).toHaveLength(2);
	});

	it('resizes the tab to the surface once, only while a person may change it', () => {
		vi.useFakeTimers();
		const { port, options, controller } = setup({ resizeAllowed: false });
		controller.observeSurfaceSize(900.4, 500.9);
		vi.advanceTimersByTime(10);
		expect(port.resizes).toEqual([]);
		options.resizeAllowed = true;
		controller.syncViewport();
		controller.syncViewport();
		expect(port.resizes).toEqual([{ width: 900, height: 500, deviceScaleFactor: 1 }]);
		options.tabViewport = { width: 900, height: 500, deviceScaleFactor: 1 };
		controller.observeSurfaceSize(900, 500);
		vi.advanceTimersByTime(10);
		expect(port.resizes).toHaveLength(1);
	});
});
